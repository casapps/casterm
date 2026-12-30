//! Private per-system-user web token storage.

use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::support::error::{CastermError, Result};

const TOKEN_FILE: &str = "user.token";
const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Reads the user's token or creates one atomically without displaying it.
pub fn load_or_create(config_dir: &Path) -> Result<String> {
    load_or_create_with_status(config_dir).map(|(token, _)| token)
}

/// Reads the user's token or creates one and reports whether it was new.
pub fn load_or_create_with_status(config_dir: &Path) -> Result<(String, bool)> {
    fs::create_dir_all(config_dir)?;
    set_private_directory_permissions(config_dir)?;
    let path = config_dir.join(TOKEN_FILE);
    match read_token(&path) {
        Ok(token) => return Ok((token, false)),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        Err(_) => {}
    }

    let token = generate_token()?;
    let temporary = temporary_path(&path);
    let _temporary_guard = TemporaryFileGuard(temporary.clone());
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    match fs::hard_link(&temporary, &path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return read_token(&path)
                .map(|token| (token, false))
                .map_err(Into::into);
        }
        Err(error) => return Err(error.into()),
    }
    fs::remove_file(&temporary)?;
    sync_directory(config_dir)?;
    set_private_file_permissions(&path)?;
    Ok((token, true))
}

/// Atomically replaces the user's private token file.
pub fn replace(config_dir: &Path, token: &str) -> Result<()> {
    validate_token(token)?;
    fs::create_dir_all(config_dir)?;
    set_private_directory_permissions(config_dir)?;
    let path = config_dir.join(TOKEN_FILE);
    let temporary = temporary_path(&path);
    let _temporary_guard = TemporaryFileGuard(temporary.clone());
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, &path)?;
    sync_directory(config_dir)?;
    set_private_file_permissions(&path)?;
    Ok(())
}

/// Returns the lowercase SHA-256 digest accepted by the local registry.
pub fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Enrolls an existing token without blocking an application startup path.
pub fn schedule_enrollment(token: String) {
    let result = std::thread::Builder::new()
        .name("casterm-token-enrollment".into())
        .spawn(move || {
            if let Err(error) = crate::app::instance_socket::registry_token_request(
                "token.set",
                serde_json::json!({"hash":hash(&token)}),
            ) {
                tracing::debug!(error = %error, "system-user token enrollment will retry on a later server start");
            }
        });
    if let Err(error) = result {
        tracing::warn!(error = %error, "could not start system-user token enrollment");
    }
}

/// Creates a sys_ token with 32 unbiased base62 characters.
pub fn generate_token() -> Result<String> {
    let mut token = String::with_capacity(36);
    token.push_str("sys_");
    while token.len() < 36 {
        let mut bytes = [0_u8; 64];
        getrandom::fill(&mut bytes).map_err(|error| {
            CastermError::Config(format!("secure random source unavailable: {error}"))
        })?;
        for byte in bytes {
            if byte < 248 {
                token.push(ALPHABET[(byte % 62) as usize] as char);
                if token.len() == 36 {
                    break;
                }
            }
        }
    }
    Ok(token)
}

fn read_token(path: &Path) -> std::io::Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "user token path is not a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "user token file is not owned by the current user",
            ));
        }
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "user token file permissions are not private",
            ));
        }
    }
    let token = fs::read_to_string(path)?;
    validate_token(&token).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "user token file is invalid",
        )
    })?;
    Ok(token)
}

fn validate_token(token: &str) -> Result<()> {
    if token.len() != 36
        || !token.starts_with("sys_")
        || !token[4..].bytes().all(|byte| ALPHABET.contains(&byte))
    {
        return Err(CastermError::Config("invalid system-user token".into()));
    }
    Ok(())
}

fn temporary_path(path: &Path) -> PathBuf {
    path.with_file_name(format!(".user.token.{}.tmp", uuid::Uuid::new_v4()))
}

struct TemporaryFileGuard(PathBuf);

impl Drop for TemporaryFileGuard {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(error = %error, "could not remove temporary system-user token file");
        }
    }
}

#[cfg(unix)]
fn set_private_directory_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_dir() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "user config directory is not a current-user directory",
        ));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn set_private_directory_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_private_file_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "user token path is not a current-user regular file",
        ));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_private_file_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> std::io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_private_valid_and_stable_until_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let (token, created) = load_or_create_with_status(directory.path()).unwrap();
        assert!(created);
        assert!(token.starts_with("sys_"));
        assert_eq!(token.len(), 36);
        let (existing, created) = load_or_create_with_status(directory.path()).unwrap();
        assert!(!created);
        assert_eq!(existing, token);
        assert_eq!(hash(&token).len(), 64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(directory.path().join(TOKEN_FILE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn replacement_is_validated_and_visible_after_atomic_write() {
        let directory = tempfile::tempdir().unwrap();
        let first = load_or_create(directory.path()).unwrap();
        let second = generate_token().unwrap();
        assert_ne!(first, second);
        replace(directory.path(), &second).unwrap();
        assert_eq!(load_or_create(directory.path()).unwrap(), second);
        assert!(replace(directory.path(), "invalid").is_err());
    }
}
