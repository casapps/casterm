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
        let in_container = in_application_container();
        Self {
            address: default_server_address(in_container).into(),
            port: if in_container { 80 } else { 0 },
        }
    }
}

fn default_server_address(in_container: bool) -> &'static str {
    if in_container {
        "::"
    } else {
        "127.0.0.1"
    }
}

impl ServerSettings {
    pub fn load(
        explicit_path: Option<&Path>,
        port_override: Option<&str>,
        address_override: Option<&str>,
    ) -> Result<Self> {
        let path = resolve_config_path(explicit_path)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                CastermError::Config(format!(
                    "cannot create server configuration directory: {error}"
                ))
            })?;
        }
        let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
        migrate_config_file(&path)?;
        let dropin_dir = migrate_dropin_directory(config_dir);
        let environment_port = std::env::var("PORT").ok();
        let environment_address = std::env::var("LISTEN").ok();
        let port_shadowed = port_override.and_then(parse_port).is_some()
            || environment_port.as_deref().and_then(parse_port).is_some();
        let address_shadowed = address_override.and_then(parse_address).is_some()
            || environment_address
                .as_deref()
                .and_then(parse_address)
                .is_some();
        let created_config = !path.exists();
        if created_config {
            let settings = Self::default();
            let contents = serde_yaml::to_string(&settings).map_err(|error| {
                CastermError::Config(format!("cannot encode server configuration: {error}"))
            })?;
            let contents = format!(
                "# Base configuration. Files in server.d/ override it, credentials are in secrets.yml; see docs/configuration.md.\n{contents}"
            );
            write_private(&path, &contents)?;
        }
        let mut merged = serde_yaml::to_value(Self::default()).map_err(|error| {
            CastermError::Config(format!(
                "cannot encode default server configuration: {error}"
            ))
        })?;
        merge_file(&mut merged, &path, true, port_shadowed, address_shadowed)?;
        merge_dropins_from(&mut merged, &dropin_dir, port_shadowed, address_shadowed)?;
        let mut settings: Self = serde_yaml::from_value(merged).map_err(|error| {
            CastermError::Config(format!("invalid effective server configuration: {error}"))
        })?;
        let default_server = ServerSection::default();
        if parse_address(&settings.server.address).is_none() {
            tracing::warn!(
                setting = "server.address",
                "ignoring invalid configured server address"
            );
            settings.server.address = default_server.address.clone();
        } else if let Some(address) = parse_address(&settings.server.address) {
            settings.server.address = address.to_string();
        }
        if settings.server.port == 0 {
            settings.server.port = select_ephemeral_port(
                parse_address(&settings.server.address)
                    .unwrap_or(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)),
            )?;
            if created_config {
                let contents = serde_yaml::to_string(&settings).map_err(|error| {
                    CastermError::Config(format!("cannot encode server configuration: {error}"))
                })?;
                let contents = format!(
                    "# Base configuration. Files in server.d/ override it, credentials are in secrets.yml; see docs/configuration.md.\n{contents}"
                );
                write_private_atomic(&path, &contents).map_err(|error| {
                    CastermError::Config(format!("cannot save selected server port: {error}"))
                })?;
            }
        }
        if let Some(port) = port_override {
            match parse_port(port) {
                Some(port) => settings.server.port = port,
                None => tracing::warn!(setting = "--port", "ignoring invalid server port override"),
            }
        }
        if port_override.and_then(parse_port).is_none() {
            if let Some(port) = environment_port.as_deref() {
                match parse_port(port) {
                    Some(port) => settings.server.port = port,
                    None => {
                        tracing::warn!(setting = "PORT", "ignoring invalid server port override")
                    }
                }
            }
        }
        if let Some(address) = address_override {
            match parse_address(address) {
                Some(_) => settings.server.address = address.to_owned(),
                None => tracing::warn!(
                    setting = "--address",
                    "ignoring invalid server address override"
                ),
            }
        }
        if address_override.and_then(parse_address).is_none() {
            if let Some(address) = environment_address.as_deref() {
                match parse_address(address) {
                    Some(_) => settings.server.address = address.to_owned(),
                    None => tracing::warn!(
                        setting = "LISTEN",
                        "ignoring invalid server address override"
                    ),
                }
            }
        }
        settings.server.address = parse_address(&settings.server.address)
            .unwrap_or(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED))
            .to_string();
        let (token, token_valid) = load_or_create_token(config_dir)?;
        settings.token = token;
        settings.token_valid = token_valid;
        Ok(settings)
    }
}

fn default_path() -> Result<PathBuf> {
    let directory = match std::env::var("CONFIG_DIR") {
        Ok(value) if !value.is_empty() => validate_config_path(Path::new(&value))?,
        _ => crate::config::Config::config_dir(),
    };
    Ok(directory.join("server.yml"))
}

fn resolve_config_path(explicit_path: Option<&Path>) -> Result<PathBuf> {
    let Some(path) = explicit_path else {
        return default_path();
    };
    let path = validate_config_path(path)?;
    if path.is_dir() || path.extension().is_none() {
        Ok(path.join("server.yml"))
    } else {
        Ok(path)
    }
}

fn validate_config_path(path: &Path) -> Result<PathBuf> {
    let value = path
        .to_str()
        .ok_or_else(|| CastermError::Config("configuration path must be valid UTF-8".into()))?;
    crate::config::path::safe_dir_path(value)
        .map_err(|error| CastermError::Config(format!("invalid configuration path: {error}")))
}

fn migrate_config_file(path: &Path) -> Result<()> {
    if path.file_name().is_some_and(|name| name == "server.yml") && !path.exists() {
        let legacy_path = path.with_file_name("server.yaml");
        if legacy_path.exists() {
            fs::rename(&legacy_path, path).map_err(|error| {
                CastermError::Config(format!(
                    "cannot migrate {} to {}: {error}",
                    legacy_path.display(),
                    path.display()
                ))
            })?;
            tracing::info!(from = %legacy_path.display(), to = %path.display(), "migrated server configuration filename");
        }
    }
    Ok(())
}

fn migrate_dropin_directory(config_dir: &Path) -> PathBuf {
    let current = config_dir.join("server.d");
    let legacy = config_dir.join("yaml.d");
    if current.exists() {
        if legacy.exists() {
            tracing::warn!(path = %legacy.display(), "ignoring legacy yaml.d because server.d exists");
        }
        return current;
    }
    if !legacy.exists() {
        return current;
    }
    match fs::rename(&legacy, &current) {
        Ok(()) => {
            tracing::info!(from = %legacy.display(), to = %current.display(), "migrated configuration drop-in directory");
            current
        }
        Err(error) => {
            tracing::warn!(path = %legacy.display(), %error, "cannot rename legacy yaml.d; reading it as server.d");
            legacy
        }
    }
}

fn parse_port(value: &str) -> Option<u16> {
    value.parse::<u16>().ok().filter(|port| *port > 0)
}

fn parse_address(value: &str) -> Option<IpAddr> {
    value
        .strip_prefix('[')
        .and_then(|address| address.strip_suffix(']'))
        .unwrap_or(value)
        .parse()
        .ok()
}

fn merge_dropins_from(
    settings: &mut serde_yaml::Value,
    dropin_dir: &Path,
    port_shadowed: bool,
    address_shadowed: bool,
) -> Result<()> {
    if dropin_dir.exists() {
        enforce_private_directory(dropin_dir)?;
    }
    let entries = match fs::read_dir(dropin_dir) {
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
        merge_file(settings, &file_path, false, port_shadowed, address_shadowed)?;
    }
    Ok(())
}

fn merge_file(
    target: &mut serde_yaml::Value,
    path: &Path,
    required: bool,
    port_shadowed: bool,
    address_shadowed: bool,
) -> Result<()> {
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
    let layer = validate_server_layer(layer, path, port_shadowed, address_shadowed);
    merge_yaml(target, layer);
    Ok(())
}

fn validate_server_layer(
    mut layer: serde_yaml::Value,
    path: &Path,
    port_shadowed: bool,
    address_shadowed: bool,
) -> serde_yaml::Value {
    let Some(root) = layer.as_mapping_mut() else {
        return layer;
    };
    let server_key = serde_yaml::Value::String("server".into());
    if root
        .get(&server_key)
        .is_some_and(|server| !server.is_mapping())
    {
        tracing::warn!(file = %path.display(), key = "server", "ignoring invalid configuration value");
        root.remove(&server_key);
        return layer;
    }
    let Some(server) = root
        .get_mut(&server_key)
        .and_then(serde_yaml::Value::as_mapping_mut)
    else {
        return layer;
    };
    let address_key = serde_yaml::Value::String("address".into());
    if let Some(address) = server.get(&address_key) {
        let valid = address
            .as_str()
            .is_some_and(|value| parse_address(value).is_some());
        if !valid {
            if !address_shadowed {
                tracing::warn!(file = %path.display(), key = "server.address", "ignoring invalid configuration value");
            }
            server.remove(&address_key);
        }
    }
    let port_key = serde_yaml::Value::String("port".into());
    if let Some(port) = server.get(&port_key) {
        let valid = port.as_u64().is_some_and(|value| value <= u16::MAX as u64);
        if !valid {
            if !port_shadowed {
                tracing::warn!(file = %path.display(), key = "server.port", "ignoring invalid configuration value");
            }
            server.remove(&port_key);
        } else if port.as_u64() == Some(0) && !port_shadowed {
            tracing::warn!(file = %path.display(), key = "server.port", "port zero selects a random port in the default range");
        }
    }
    layer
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

fn enforce_private_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(path).map_err(|error| {
            CastermError::Config(format!(
                "cannot inspect configuration directory {}: {error}",
                path.display()
            ))
        })?;
        if !metadata.is_dir() {
            return Err(CastermError::Config(format!(
                "configuration drop-in path {} is not a directory",
                path.display()
            )));
        }
        if metadata.permissions().mode() & 0o077 == 0 {
            return Ok(());
        }
        if fs::set_permissions(path, fs::Permissions::from_mode(0o700)).is_ok() {
            return Ok(());
        }
        Err(CastermError::Config(format!(
            "configuration directory {} is not private (expected mode 0700)",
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
    if let Some(value) = server.get(&token_key) {
        let Some(token) = value.as_str() else {
            tracing::warn!(file = %path.display(), key = "server.token", "invalid operator token value; authentication is disabled");
            return Ok((String::new(), false));
        };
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
    fn default_server_address_is_loopback_outside_containers() {
        assert_eq!(default_server_address(false), "127.0.0.1");
    }

    #[test]
    fn default_server_address_is_dual_stack_inside_containers() {
        assert_eq!(default_server_address(true), "::");
    }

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
    fn invalid_server_values_leave_the_lower_layer_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("20-invalid.yml");
        let mut base: serde_yaml::Value =
            serde_yaml::from_str("server:\n  address: 127.0.0.1\n  port: 64001\n").unwrap();
        let layer: serde_yaml::Value =
            serde_yaml::from_str("server:\n  address: 42\n  port: 70000\n").unwrap();

        merge_yaml(&mut base, validate_server_layer(layer, &path, false, false));

        assert_eq!(base["server"]["address"], "127.0.0.1");
        assert_eq!(base["server"]["port"], 64001);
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
    fn invalid_typed_operator_token_fails_closed_without_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.yml");
        let original = "server:\n  token: 42\n";
        fs::write(&path, original).unwrap();

        let (token, valid) = load_or_create_token(dir.path()).unwrap();

        assert!(token.is_empty());
        assert!(!valid);
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn token_validation_rejects_invalid_shapes() {
        assert!(!valid_token("adm_short"));
        assert!(!valid_token("adm_0123456789ABCDEFGHIJKLMNOPQRSTU!"));
        assert!(!valid_token("0123456789ABCDEFGHIJKLMNOPQRSTUV"));
    }

    #[test]
    fn parses_bracketed_ipv6_listen_addresses() {
        assert_eq!(
            parse_address("[::]"),
            Some(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED))
        );
    }

    #[test]
    fn validates_config_paths_without_rewriting_absolute_paths() {
        let path = validate_config_path(Path::new("/var/lib/casterm/server.yml")).unwrap();
        assert_eq!(path, PathBuf::from("/var/lib/casterm/server.yml"));
        assert!(validate_config_path(Path::new("../outside/server.yml")).is_err());
    }

    #[test]
    fn migrates_legacy_server_yaml_filename_once() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("server.yaml");
        let current = dir.path().join("server.yml");
        fs::write(&legacy, "server:\n  port: 64011\n").unwrap();

        migrate_config_file(&current).unwrap();

        assert!(!legacy.exists());
        assert!(current.exists());
        assert_eq!(
            fs::read_to_string(current).unwrap(),
            "server:\n  port: 64011\n"
        );
    }

    #[test]
    fn migrates_legacy_dropin_directory() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("yaml.d");
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join("branding.yml"), "title: CASTERM\n").unwrap();

        let current = migrate_dropin_directory(dir.path());

        assert_eq!(current, dir.path().join("server.d"));
        assert!(current.join("branding.yml").exists());
        assert!(!legacy.exists());
    }
}
