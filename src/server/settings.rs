use serde::{Deserialize, Serialize};
use std::{
    fs,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
};

use crate::support::error::{CastermError, Result};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ServerSettings {
    pub server: ServerSection,
    #[serde(skip)]
    pub token: String,
    #[serde(skip)]
    pub token_valid: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ServerSection {
    pub address: String,
    pub port: u16,
}

impl Default for ServerSection {
    fn default() -> Self {
        if in_application_container() {
            Self {
                address: "::".into(),
                port: 80,
            }
        } else {
            Self {
                address: "127.0.0.1".into(),
                port: 0,
            }
        }
    }
}

impl ServerSettings {
    pub fn load(
        explicit_path: Option<&Path>,
        port_override: Option<&str>,
        address_override: Option<&str>,
    ) -> Result<Self> {
        let path = resolve_config_path(explicit_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                CastermError::Config(format!(
                    "cannot create server configuration directory: {error}"
                ))
            })?;
        }
        let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
        if !path.exists() {
            let settings = Self::default();
            let contents = serde_yaml::to_string(&settings).map_err(|error| {
                CastermError::Config(format!("cannot encode server configuration: {error}"))
            })?;
            write_private(&path, &contents)?;
        }
        let mut merged = serde_yaml::to_value(Self::default()).map_err(|error| {
            CastermError::Config(format!(
                "cannot encode default server configuration: {error}"
            ))
        })?;
        merge_file(&mut merged, &path, true)?;
        merge_dropins(&mut merged, config_dir)?;
        let mut settings: Self = serde_yaml::from_value(merged).map_err(|error| {
            CastermError::Config(format!("invalid effective server configuration: {error}"))
        })?;
        let default_server = ServerSection::default();
        let environment_port = std::env::var("PORT").ok();
        if let Some(port) = port_override.or(environment_port.as_deref()) {
            match parse_port(port) {
                Some(port) => settings.server.port = port,
                None => tracing::warn!(
                    setting = if port_override.is_some() {
                        "--port"
                    } else {
                        "PORT"
                    },
                    "ignoring invalid server port override"
                ),
            }
        }
        let environment_address = std::env::var("LISTEN").ok();
        if let Some(address) = address_override.or(environment_address.as_deref()) {
            match address.parse::<IpAddr>() {
                Ok(_) => settings.server.address = address.to_owned(),
                Err(_) => tracing::warn!(
                    setting = if address_override.is_some() {
                        "--address"
                    } else {
                        "LISTEN"
                    },
                    "ignoring invalid server address override"
                ),
            }
        }
        if settings.server.address.parse::<IpAddr>().is_err() {
            tracing::warn!(
                setting = "server.address",
                "ignoring invalid configured server address"
            );
            settings.server.address = default_server.address;
        }
        if settings.server.port == 0 {
            settings.server.port = select_ephemeral_port(
                settings
                    .server
                    .address
                    .parse()
                    .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
            )?;
            let contents = serde_yaml::to_string(&settings).map_err(|error| {
                CastermError::Config(format!("cannot encode server configuration: {error}"))
            })?;
            write_private_atomic(&path, &contents).map_err(|error| {
                CastermError::Config(format!("cannot save selected server port: {error}"))
            })?;
        }
        let (token, token_valid) = load_or_create_token(config_dir)?;
        settings.token = token;
        settings.token_valid = token_valid;
        Ok(settings)
    }
}

fn default_path() -> PathBuf {
    std::env::var_os("CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(crate::config::Config::config_dir)
        .join("server.yml")
}

fn resolve_config_path(explicit_path: Option<&Path>) -> PathBuf {
    let Some(path) = explicit_path else {
        return default_path();
    };
    if path.is_dir() || path.extension().is_none() {
        path.join("server.yml")
    } else {
        path.to_path_buf()
    }
}

fn parse_port(value: &str) -> Option<u16> {
    value.parse::<u16>().ok().filter(|port| *port > 0)
}

fn merge_dropins(settings: &mut serde_yaml::Value, config_dir: &Path) -> Result<()> {
    let dropin_dir = config_dir.join("server.d");
    let entries = match fs::read_dir(&dropin_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(CastermError::Config(format!(
                "cannot read configuration drop-ins: {error}"
            )))
        }
    };
    let mut files = entries
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "yml" || extension == "yaml")
                && path
                    .file_name()
                    .is_some_and(|name| !name.to_string_lossy().starts_with('.'))
        })
        .collect::<Vec<_>>();
    files.sort();
    for file_path in files {
        merge_file(settings, &file_path, false)?;
    }
    Ok(())
}

fn merge_file(target: &mut serde_yaml::Value, path: &Path, required: bool) -> Result<()> {
    enforce_private_file(path)?;
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if !required => {
            tracing::warn!(file = %path.display(), %error, "ignoring unreadable configuration layer");
            return Ok(());
        }
        Err(error) => {
            return Err(CastermError::Config(format!(
                "cannot read server configuration {}: {error}",
                path.display()
            )))
        }
    };
    let layer: serde_yaml::Value = match serde_yaml::from_str(&content) {
        Ok(layer) => layer,
        Err(error) => {
            tracing::warn!(file = %path.display(), %error, "ignoring invalid configuration layer");
            return Ok(());
        }
    };
    if !layer.is_mapping() {
        tracing::warn!(file = %path.display(), "ignoring configuration layer that is not a YAML mapping");
        return Ok(());
    }
    merge_yaml(target, layer);
    Ok(())
}

fn enforce_private_file(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(path).map_err(|error| {
            CastermError::Config(format!(
                "cannot inspect configuration file {}: {error}",
                path.display()
            ))
        })?;
        if metadata.permissions().mode() & 0o077 == 0 {
            if metadata.permissions().mode() & 0o777 != 0o600 {
                tracing::warn!(file = %path.display(), "private configuration file has a restrictive non-standard mode");
            }
            return Ok(());
        }
        if fs::set_permissions(path, fs::Permissions::from_mode(0o600)).is_ok() {
            return Ok(());
        }
        let current = fs::metadata(path).map_err(|error| {
            CastermError::Config(format!(
                "cannot inspect configuration file {}: {error}",
                path.display()
            ))
        })?;
        if current.permissions().mode() & 0o077 == 0 {
            tracing::warn!(file = %path.display(), "cannot set configuration file mode; using already private file");
            return Ok(());
        }
        Err(CastermError::Config(format!(
            "configuration file {} is not private (expected mode 0600)",
            path.display()
        )))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn merge_yaml(target: &mut serde_yaml::Value, layer: serde_yaml::Value) {
    match (target, layer) {
        (serde_yaml::Value::Mapping(target_map), serde_yaml::Value::Mapping(layer_map)) => {
            for (key, value) in layer_map {
                if value.is_null() || is_empty(&value) {
                    continue;
                }
                if let Some(existing) = target_map.get_mut(&key) {
                    if existing.is_mapping() && value.is_mapping() {
                        merge_yaml(existing, value);
                    } else {
                        existing.clone_from(&value);
                    }
                } else {
                    target_map.insert(key, value);
                }
            }
        }
        (target_value, layer_value) => target_value.clone_from(&layer_value),
    }
}

fn is_empty(value: &serde_yaml::Value) -> bool {
    matches!(value, serde_yaml::Value::String(text) if text.is_empty())
        || matches!(value, serde_yaml::Value::Sequence(items) if items.is_empty())
        || matches!(value, serde_yaml::Value::Mapping(items) if items.is_empty())
}

fn write_private(path: &Path, contents: &str) -> Result<()> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| {
        CastermError::Config(format!("cannot create server configuration: {error}"))
    })?;
    file.write_all(contents.as_bytes()).map_err(|error| {
        CastermError::Config(format!("cannot write server configuration: {error}"))
    })?;
    file.sync_all()
        .map_err(|error| CastermError::Config(format!("cannot sync server configuration: {error}")))
}

fn write_private_atomic(path: &Path, contents: &str) -> Result<()> {
    use std::io::Write;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let temp_path = parent.join(format!("server.yml.{}.tmp", uuid::Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp_path).map_err(|error| {
        CastermError::Config(format!(
            "cannot create temporary server configuration: {error}"
        ))
    })?;
    file.write_all(contents.as_bytes()).map_err(|error| {
        CastermError::Config(format!(
            "cannot write temporary server configuration: {error}"
        ))
    })?;
    file.sync_all().map_err(|error| {
        CastermError::Config(format!(
            "cannot sync temporary server configuration: {error}"
        ))
    })?;
    fs::rename(&temp_path, path).map_err(|error| {
        CastermError::Config(format!("cannot install server configuration: {error}"))
    })
}

fn in_application_container() -> bool {
    std::env::var_os("KUBERNETES_SERVICE_HOST").is_some()
        || Path::new("/.dockerenv").exists()
        || Path::new("/run/.containerenv").exists()
}

fn load_or_create_token(directory: &Path) -> Result<(String, bool)> {
    let path = directory.join("secrets.yml");
    if path.exists() {
        enforce_private_file(&path)?;
    }
    let contents = if path.exists() {
        fs::read_to_string(&path)
            .map_err(|error| CastermError::Config(format!("cannot read secrets file: {error}")))?
    } else {
        String::new()
    };
    let mut values: serde_yaml::Value = if contents.is_empty() {
        serde_yaml::Value::Mapping(serde_yaml::Mapping::new())
    } else {
        serde_yaml::from_str(&contents)
            .map_err(|error| CastermError::Config(format!("invalid secrets file: {error}")))?
    };
    let root = values
        .as_mapping_mut()
        .ok_or_else(|| CastermError::Config("secrets file must contain a YAML mapping".into()))?;
    let server_key = serde_yaml::Value::String("server".into());
    if !root.contains_key(&server_key) {
        root.insert(
            server_key.clone(),
            serde_yaml::Value::Mapping(serde_yaml::Mapping::new()),
        );
    }
    let server = root
        .get_mut(&server_key)
        .and_then(serde_yaml::Value::as_mapping_mut)
        .ok_or_else(|| CastermError::Config("secrets.yml server value must be a mapping".into()))?;
    let token_key = serde_yaml::Value::String("token".into());
    if let Some(token) = server.get(&token_key).and_then(serde_yaml::Value::as_str) {
        let token = token.to_owned();
        return Ok((token.clone(), valid_token(&token)));
    }
    let token = generate_token();
    server.insert(token_key, serde_yaml::Value::String(token.clone()));
    let output = serde_yaml::to_string(&values)
        .map_err(|error| CastermError::Config(format!("cannot encode secrets file: {error}")))?;
    use std::io::Write;
    let temp_path = directory.join(format!("secrets.yml.{}.tmp", uuid::Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp_path)
        .map_err(|error| CastermError::Config(format!("cannot create secrets file: {error}")))?;
    file.write_all(output.as_bytes())
        .map_err(|error| CastermError::Config(format!("cannot write secrets file: {error}")))?;
    file.sync_all()
        .map_err(|error| CastermError::Config(format!("cannot sync secrets file: {error}")))?;
    fs::rename(&temp_path, &path)
        .map_err(|error| CastermError::Config(format!("cannot install secrets file: {error}")))?;
    println!("CASTERM operator token (save it now): {token}");
    Ok((token, true))
}

fn valid_token(token: &str) -> bool {
    token.strip_prefix("adm_").is_some_and(|suffix| {
        suffix.len() == 32 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

fn generate_token() -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).expect("operating system random source must be available");
    let mut token = String::from("adm_");
    for index in 0..32 {
        token.push(ALPHABET[random[index] as usize % ALPHABET.len()] as char);
    }
    token
}

fn select_ephemeral_port(address: IpAddr) -> Result<u16> {
    for port in 64000..=64999 {
        if std::net::TcpListener::bind(SocketAddr::new(address, port)).is_ok() {
            return Ok(port);
        }
    }
    Err(CastermError::Config(
        "no available port in the configured default range".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_maps_merge_recursively_and_scalars_replace() {
        let mut base: serde_yaml::Value = serde_yaml::from_str(
            "server:\n  address: 127.0.0.1\n  port: 64010\nother:\n  enabled: true\n",
        )
        .unwrap();
        let override_layer: serde_yaml::Value =
            serde_yaml::from_str("server:\n  port: 64011\nother: {}\n").unwrap();

        merge_yaml(&mut base, override_layer);

        assert_eq!(base["server"]["address"], "127.0.0.1");
        assert_eq!(base["server"]["port"], 64011);
        assert_eq!(base["other"]["enabled"], true);
    }

    #[test]
    fn empty_values_do_not_replace_lower_values() {
        let mut base: serde_yaml::Value =
            serde_yaml::from_str("server:\n  address: '::'\n").unwrap();
        let override_layer: serde_yaml::Value =
            serde_yaml::from_str("server:\n  address: ''\n").unwrap();

        merge_yaml(&mut base, override_layer);

        assert_eq!(base["server"]["address"], "::");
    }

    #[test]
    fn operator_token_uses_nested_secret_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.yml");
        fs::write(
            &path,
            "server:\n  token: adm_0123456789ABCDEFGHIJKLMNOPQRSTUV\n",
        )
        .unwrap();

        let (token, valid) = load_or_create_token(dir.path()).unwrap();

        assert!(valid);
        assert_eq!(token, "adm_0123456789ABCDEFGHIJKLMNOPQRSTUV");
    }

    #[test]
    fn token_validation_rejects_invalid_shapes() {
        assert!(!valid_token("adm_short"));
        assert!(!valid_token("adm_0123456789ABCDEFGHIJKLMNOPQRSTU!"));
        assert!(!valid_token("0123456789ABCDEFGHIJKLMNOPQRSTUV"));
    }
}
