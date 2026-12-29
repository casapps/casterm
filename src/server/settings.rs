use serde::{Deserialize, Serialize};
use std::{
    fs,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
};

use crate::support::error::{CastermError, Result};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ServerSettings {
    pub server: ServerSection,
    pub db: DatabaseSection,
    pub healthz: HealthzSection,
    pub metrics: MetricsSection,
    #[serde(skip)]
    pub token: String,
    #[serde(skip)]
    pub token_valid: bool,
    #[serde(skip)]
    pub database_path: Option<PathBuf>,
    #[serde(skip)]
    pub database_token: String,
    #[serde(skip)]
    pub metrics_tokens: MetricsTokens,
    #[serde(skip)]
    pub config_path: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct MetricsSection {
    pub enabled: bool,
    pub root: MetricsRootSection,
    pub allow_unauthenticated: bool,
    pub include_system: bool,
    pub include_runtime: bool,
    pub duration_buckets: Vec<f64>,
    pub size_buckets: Vec<f64>,
    pub loki: MetricsLokiSection,
}

impl Default for MetricsSection {
    fn default() -> Self {
        Self {
            enabled: true,
            root: MetricsRootSection::default(),
            allow_unauthenticated: false,
            include_system: true,
            include_runtime: true,
            duration_buckets: vec![
                0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
            ],
            size_buckets: vec![
                100.0,
                1_000.0,
                10_000.0,
                100_000.0,
                1_000_000.0,
                10_000_000.0,
            ],
            loki: MetricsLokiSection::default(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct MetricsLokiSection {
    pub enabled: bool,
    pub url: String,
    pub debug: bool,
    pub tenant: String,
    pub environment: String,
    #[serde(skip)]
    pub username: String,
    #[serde(skip)]
    pub password: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct MetricsRootSection {
    pub enabled: bool,
}

impl Default for MetricsRootSection {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MetricsTokens {
    pub prometheus: String,
    pub grafana: String,
    pub loki_pull: String,
    pub loki_push: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct HealthzSection {
    pub root: HealthzRootSection,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
#[derive(Default)]
pub struct HealthzRootSection {
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct DatabaseSection {
    pub driver: String,
    pub url: String,
}

impl Default for DatabaseSection {
    fn default() -> Self {
        Self {
            driver: "sqlite".into(),
            url: String::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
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
    if in_container { "::" } else { "127.0.0.1" }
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
        settings.config_path = path.clone();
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
        if port_override.and_then(parse_port).is_none()
            && let Some(port) = environment_port.as_deref()
        {
            match parse_port(port) {
                Some(port) => settings.server.port = port,
                None => {
                    tracing::warn!(setting = "PORT", "ignoring invalid server port override")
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
        if address_override.and_then(parse_address).is_none()
            && let Some(address) = environment_address.as_deref()
        {
            match parse_address(address) {
                Some(_) => settings.server.address = address.to_owned(),
                None => tracing::warn!(
                    setting = "LISTEN",
                    "ignoring invalid server address override"
                ),
            }
        }
        settings.server.address = parse_address(&settings.server.address)
            .unwrap_or(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED))
            .to_string();
        let (token, token_valid) = load_or_create_token(config_dir)?;
        settings.token = token;
        settings.token_valid = token_valid;
        settings.db.driver = settings.db.driver.to_ascii_lowercase();
        if settings.db.driver == "sqlite"
            && ["libsql://", "https://", "http://"]
                .iter()
                .any(|scheme| settings.db.url.starts_with(scheme))
        {
            settings.db.driver = "libsql".into();
        }
        if settings.db.driver == "sqlite3" {
            settings.db.driver = "sqlite".into();
        }
        settings.database_path = match settings.db.driver.as_str() {
            "sqlite" => Some(resolve_database_path(&settings.db.url)?),
            "libsql" | "turso" => None,
            other => {
                tracing::warn!(driver = other, "unknown database driver; using SQLite");
                settings.db.driver = "sqlite".into();
                Some(resolve_database_path(&settings.db.url)?)
            }
        };
        settings.database_token = load_database_token(config_dir)?;
        settings.metrics_tokens = load_or_create_metrics_tokens(config_dir)?;
        settings.metrics.loki.username =
            load_secret_value(config_dir, &["metrics", "loki", "username"])?;
        settings.metrics.loki.password =
            load_secret_value(config_dir, &["metrics", "loki", "password"])?;
        if matches!(settings.db.driver.as_str(), "libsql" | "turso") && settings.db.url.is_empty() {
            return Err(CastermError::Config(
                "libSQL requires db.url to be set".into(),
            ));
        }
        Ok(settings)
    }
}

fn resolve_database_path(configured: &str) -> Result<PathBuf> {
    let database_dir = match std::env::var("DATABASE_DIR") {
        Ok(value) if !value.is_empty() => {
            let path = Path::new(&value);
            let value = path
                .to_str()
                .ok_or_else(|| CastermError::Config("DATABASE_DIR must be valid UTF-8".into()))?;
            crate::config::path::safe_dir_path(value)
                .map_err(|error| CastermError::Config(format!("invalid DATABASE_DIR: {error}")))?
        }
        _ => crate::config::Config::data_dir().join("db"),
    };
    let default = database_dir.join("server.db");
    let value = if configured.is_empty() {
        default.to_string_lossy().into_owned()
    } else {
        configured.replace(
            "{data_dir}",
            &crate::config::Config::data_dir().to_string_lossy(),
        )
    };
    let value = value
        .strip_prefix("sqlite://")
        .or_else(|| value.strip_prefix("file://"))
        .unwrap_or(&value);
    let path = Path::new(value);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| {
                CastermError::Config(format!("cannot resolve database path: {error}"))
            })?
            .join(path)
    };
    let parent = path
        .parent()
        .ok_or_else(|| CastermError::Config("database path must have a parent directory".into()))?;
    let parent_text = parent
        .to_str()
        .ok_or_else(|| CastermError::Config("database path must be valid UTF-8".into()))?;
    crate::config::path::safe_dir_path(parent_text)
        .map_err(|error| CastermError::Config(format!("invalid database path: {error}")))?;
    Ok(path)
}

fn load_database_token(config_dir: &Path) -> Result<String> {
    let path = config_dir.join("secrets.yml");
    let contents = fs::read_to_string(&path)
        .map_err(|error| CastermError::Config(format!("cannot read secrets file: {error}")))?;
    let values: serde_yaml::Value = serde_yaml::from_str(&contents)
        .map_err(|error| CastermError::Config(format!("invalid secrets file: {error}")))?;
    Ok(values
        .get("db")
        .and_then(|value| value.get("token"))
        .and_then(serde_yaml::Value::as_str)
        .unwrap_or_default()
        .to_owned())
}

fn load_or_create_metrics_tokens(config_dir: &Path) -> Result<MetricsTokens> {
    let path = config_dir.join("secrets.yml");
    enforce_private_file(&path)?;
    let contents = fs::read_to_string(&path)
        .map_err(|error| CastermError::Config(format!("cannot read secrets file: {error}")))?;
    let values: serde_yaml::Value = serde_yaml::from_str(&contents)
        .map_err(|error| CastermError::Config(format!("invalid secrets file: {error}")))?;
    if !values.is_mapping() {
        return Err(CastermError::Config(
            "secrets file must contain a YAML mapping".into(),
        ));
    }

    let mut output = contents;
    let mut tokens = MetricsTokens::default();
    for (service, key, target) in [
        ("prometheus", "token", "prometheus"),
        ("grafana", "token", "grafana"),
        ("loki", "pull", "loki_pull"),
    ] {
        let current = if service == "loki" {
            values
                .get("metrics")
                .and_then(|value| value.get("loki"))
                .and_then(|value| value.get("token"))
                .and_then(|value| value.get("pull"))
        } else {
            values
                .get("metrics")
                .and_then(|value| value.get(service))
                .and_then(|value| value.get(key))
        }
        .and_then(serde_yaml::Value::as_str)
        .unwrap_or_default();
        let token = if current.is_empty() {
            let generated = generate_metrics_token();
            output = set_metrics_secret(&output, service, key, &generated)?;
            generated
        } else {
            current.to_owned()
        };
        match target {
            "prometheus" => tokens.prometheus = token,
            "grafana" => tokens.grafana = token,
            "loki_pull" => tokens.loki_pull = token,
            _ => unreachable!(),
        }
    }
    tokens.loki_push = values
        .get("metrics")
        .and_then(|value| value.get("loki"))
        .and_then(|value| value.get("token"))
        .and_then(|value| value.get("push"))
        .and_then(serde_yaml::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if output
        != fs::read_to_string(&path)
            .map_err(|error| CastermError::Config(format!("cannot read secrets file: {error}")))?
    {
        write_private_atomic(&path, &output)?;
    }
    Ok(tokens)
}

fn load_secret_value(config_dir: &Path, path: &[&str]) -> Result<String> {
    let secrets_path = config_dir.join("secrets.yml");
    let contents = fs::read_to_string(&secrets_path)
        .map_err(|error| CastermError::Config(format!("cannot read secrets file: {error}")))?;
    let values: serde_yaml::Value = serde_yaml::from_str(&contents)
        .map_err(|error| CastermError::Config(format!("invalid secrets file: {error}")))?;
    let mut current = &values;
    for key in path {
        let Some(next) = current.get(*key) else {
            return Ok(String::new());
        };
        current = next;
    }
    Ok(current.as_str().unwrap_or_default().to_owned())
}

fn set_metrics_secret(contents: &str, service: &str, key: &str, token: &str) -> Result<String> {
    let mut lines = contents.lines().map(str::to_owned).collect::<Vec<_>>();
    let metrics_index = lines.iter().position(|line| {
        line.starts_with("metrics:") && !line.starts_with(' ') && !line.starts_with('\t')
    });
    let Some(metrics_index) = metrics_index else {
        if !contents.is_empty() && !contents.ends_with('\n') {
            lines.push(String::new());
        }
        lines.push("metrics:".to_owned());
        lines.extend(metrics_secret_lines(service, key, token, 2));
        return Ok(format!("{}\n", lines.join("\n")));
    };
    let metrics_end = block_end(&lines, metrics_index, 0);
    let service_index = (metrics_index + 1..metrics_end).find(|index| {
        lines[*index].starts_with(&format!("  {service}:")) && !lines[*index].starts_with("   ")
    });
    let Some(service_index) = service_index else {
        lines.splice(
            metrics_end..metrics_end,
            metrics_secret_lines(service, key, token, 2),
        );
        return Ok(format!("{}\n", lines.join("\n")));
    };
    let service_end = block_end(&lines, service_index, 2);
    if service == "loki" {
        let token_index = (service_index + 1..service_end).find(|index| {
            lines[*index].starts_with("    token:") && !lines[*index].starts_with("     ")
        });
        let Some(token_index) = token_index else {
            lines.splice(
                service_end..service_end,
                ["    token:".to_owned(), format!("      pull: \"{token}\"")],
            );
            return Ok(format!("{}\n", lines.join("\n")));
        };
        if lines[token_index]
            .split_once(':')
            .is_some_and(|(_, value)| !value.trim().is_empty() && !value.trim().starts_with('#'))
        {
            let comment = lines[token_index]
                .find('#')
                .map(|position| lines[token_index][position..].to_owned());
            lines[token_index] = format!(
                "    token:{}",
                comment.map_or_else(String::new, |comment| format!(" {comment}"))
            );
        }
        let token_end = block_end(&lines, token_index, 4);
        if let Some(pull_index) =
            (token_index + 1..token_end).find(|index| lines[*index].starts_with("      pull:"))
        {
            let line = &lines[pull_index];
            let comment = line.find('#').map(|position| line[position..].to_owned());
            lines[pull_index] = format!(
                "      pull: \"{token}\"{}",
                comment.map_or_else(String::new, |comment| format!(" {comment}"))
            );
        } else {
            lines.splice(token_end..token_end, [format!("      pull: \"{token}\"")]);
        }
        return Ok(format!("{}\n", lines.join("\n")));
    }
    if let Some(token_index) = (service_index + 1..service_end)
        .find(|index| lines[*index].starts_with(&format!("    {key}:")))
    {
        let line = &lines[token_index];
        let comment = line.find('#').map(|position| line[position..].to_owned());
        lines[token_index] = format!(
            "    {key}: \"{token}\"{}",
            comment.map_or_else(String::new, |comment| format!(" {comment}"))
        );
    } else {
        lines.splice(
            service_end..service_end,
            [format!("    {key}: \"{token}\"")],
        );
    }
    Ok(format!("{}\n", lines.join("\n")))
}

fn metrics_secret_lines(service: &str, key: &str, token: &str, indentation: usize) -> Vec<String> {
    let space = " ".repeat(indentation);
    if service == "loki" {
        vec![
            format!("{space}loki:"),
            format!("{}token:", " ".repeat(indentation + 2)),
            format!("{}pull: \"{token}\"", " ".repeat(indentation + 4)),
        ]
    } else {
        vec![
            format!("{space}{service}:"),
            format!("{}{}: \"{token}\"", " ".repeat(indentation + 2), key),
        ]
    }
}

fn block_end(lines: &[String], start: usize, indentation: usize) -> usize {
    (start + 1..lines.len())
        .find(|index| {
            let line = &lines[*index];
            !line.trim().is_empty()
                && !line.trim_start().starts_with('#')
                && line.len() - line.trim_start().len() <= indentation
        })
        .unwrap_or(lines.len())
}

fn generate_metrics_token() -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).expect("operating system random source must be available");
    let mut token = String::from("mtr_");
    for byte in random {
        token.push(ALPHABET[byte as usize % ALPHABET.len()] as char);
    }
    token
}

pub fn valid_metrics_token(token: &str) -> bool {
    token.strip_prefix("mtr_").is_some_and(|suffix| {
        suffix.len() == 32 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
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
            )));
        }
    };
    let mut files = entries
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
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
            )));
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
    }
    if let Some(server) = root
        .get_mut(&server_key)
        .and_then(serde_yaml::Value::as_mapping_mut)
    {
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
    }
    let db_key = serde_yaml::Value::String("db".into());
    if root.get(&db_key).is_some_and(|db| !db.is_mapping()) {
        tracing::warn!(file = %path.display(), key = "db", "ignoring invalid configuration value");
        root.remove(&db_key);
    }
    if let Some(db) = root
        .get_mut(&db_key)
        .and_then(serde_yaml::Value::as_mapping_mut)
    {
        for key_name in ["driver", "url"] {
            let key = serde_yaml::Value::String(key_name.into());
            if db.get(&key).is_some_and(|value| !value.is_string()) {
                tracing::warn!(file = %path.display(), key = %format!("db.{key_name}"), "ignoring invalid configuration value");
                db.remove(&key);
            }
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
    let values: serde_yaml::Value = if contents.is_empty() {
        serde_yaml::Value::Mapping(serde_yaml::Mapping::new())
    } else {
        serde_yaml::from_str(&contents)
            .map_err(|error| CastermError::Config(format!("invalid secrets file: {error}")))?
    };
    let root = values
        .as_mapping()
        .ok_or_else(|| CastermError::Config("secrets file must contain a YAML mapping".into()))?;
    let server_key = serde_yaml::Value::String("server".into());
    let token_key = serde_yaml::Value::String("token".into());
    let server = root.get(&server_key);
    if let Some(value) = server
        .and_then(serde_yaml::Value::as_mapping)
        .and_then(|server| server.get(&token_key))
    {
        let Some(token) = value.as_str() else {
            tracing::warn!(file = %path.display(), key = "server.token", "invalid operator token value; authentication is disabled");
            return Ok((String::new(), false));
        };
        let token = token.to_owned();
        return Ok((token.clone(), valid_token(&token)));
    }
    if server.is_some_and(|server| !server.is_mapping()) {
        return Err(CastermError::Config(
            "secrets.yml server value must be a mapping".into(),
        ));
    }
    let token = generate_token();
    let output = insert_secret_token(&contents, server.is_some(), &token);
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
    let install_result = (|| -> std::io::Result<()> {
        file.write_all(output.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp_path, &path)?;
        fs::File::open(directory)?.sync_all()?;
        Ok(())
    })();
    if let Err(error) = install_result {
        let _ = fs::remove_file(&temp_path);
        return Err(CastermError::Config(format!(
            "cannot atomically write secrets file: {error}"
        )));
    }
    println!("CASTERM operator token (save it now): {token}");
    Ok((token, true))
}

fn insert_secret_token(contents: &str, has_server: bool, token: &str) -> String {
    let token_line = format!("  token: \"{token}\"");
    if !has_server {
        let mut output = contents.to_owned();
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str("server:\n");
        output.push_str(&token_line);
        output.push('\n');
        return output;
    }
    let mut output = String::new();
    let lines = contents.lines();
    let mut inserted = false;
    for line in lines {
        output.push_str(line);
        output.push('\n');
        if !inserted && line.starts_with("server:") {
            output.push_str(&token_line);
            output.push('\n');
            inserted = true;
        }
    }
    if !inserted {
        output.push_str("server:\n");
        output.push_str(&token_line);
        output.push('\n');
    }
    output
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

    #[cfg(unix)]
    #[test]
    fn load_merges_server_secrets_database_and_command_line_overrides() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let config_path = directory.path().join("server.yml");
        let database_path = directory.path().join("db/server.db");
        fs::write(
            &config_path,
            format!(
                "server:\n  port: 64020\n  address: 127.0.0.1\ndb:\n  driver: sqlite\n  url: sqlite://{}\n",
                database_path.display()
            ),
        )
        .unwrap();
        fs::write(
            directory.path().join("secrets.yml"),
            "server:\n  token: adm_0123456789ABCDEFGHIJKLMNOPQRSTUV\ndb:\n  token: database-test-token\nmetrics:\n  prometheus:\n    token: prometheus-test-token\n  grafana:\n    token: grafana-test-token\n  loki:\n    token:\n      pull: loki-test-token\n",
        )
        .unwrap();

        let settings =
            ServerSettings::load(Some(&config_path), Some("64030"), Some("127.0.0.2")).unwrap();

        assert_eq!(settings.server.port, 64030);
        assert_eq!(settings.server.address, "127.0.0.2");
        assert_eq!(settings.token, "adm_0123456789ABCDEFGHIJKLMNOPQRSTUV");
        assert!(settings.token_valid);
        assert_eq!(settings.database_token, "database-test-token");
        assert_eq!(settings.database_path, Some(database_path));
        assert_eq!(settings.metrics_tokens.prometheus, "prometheus-test-token");
        assert_eq!(settings.metrics_tokens.grafana, "grafana-test-token");
        assert_eq!(settings.metrics_tokens.loki_pull, "loki-test-token");
        assert_eq!(
            fs::metadata(directory.path().join("secrets.yml"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn metrics_secret_insertions_keep_existing_sections_and_use_the_nested_loki_token_path() {
        let base = "server:\n  token: \"adm_example\"\n";
        let inserted = set_metrics_secret(base, "loki", "pull", "mtr_example").unwrap();
        let yaml: serde_yaml::Value = serde_yaml::from_str(&inserted).unwrap();
        assert_eq!(
            yaml["metrics"]["loki"]["token"]["pull"].as_str(),
            Some("mtr_example")
        );
        assert_eq!(yaml["server"]["token"].as_str(), Some("adm_example"));
    }

    #[cfg(unix)]
    #[test]
    fn missing_metrics_tokens_are_generated_and_persisted_in_secrets() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("secrets.yml");
        fs::write(
            &path,
            "server:\n  token: adm_0123456789ABCDEFGHIJKLMNOPQRSTUV\n",
        )
        .unwrap();

        let tokens = load_or_create_metrics_tokens(directory.path()).unwrap();

        assert!(valid_metrics_token(&tokens.prometheus));
        assert!(valid_metrics_token(&tokens.grafana));
        assert!(valid_metrics_token(&tokens.loki_pull));
        assert!(tokens.loki_push.is_empty());
        let persisted: serde_yaml::Value =
            serde_yaml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(
            persisted["metrics"]["prometheus"]["token"].as_str()
                == Some(tokens.prometheus.as_str())
        );
        assert!(persisted["metrics"]["grafana"]["token"].as_str() == Some(tokens.grafana.as_str()));
        assert!(
            persisted["metrics"]["loki"]["token"]["pull"].as_str()
                == Some(tokens.loki_pull.as_str())
        );
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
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
    fn resolves_sqlite_url_forms_and_rejects_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("server.db");
        for configured in [
            format!("sqlite://{}", database.display()),
            format!("file://{}", database.display()),
            database.to_string_lossy().into_owned(),
        ] {
            assert_eq!(resolve_database_path(&configured).unwrap(), database);
        }
        assert!(resolve_database_path("sqlite://../outside/server.db").is_err());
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

    #[test]
    fn dropins_merge_in_name_order_and_ignore_nonconfiguration_entries() {
        let dir = tempfile::tempdir().unwrap();
        let dropins = dir.path().join("server.d");
        fs::create_dir(&dropins).unwrap();
        fs::write(dropins.join("10-first.yml"), "server:\n  port: 64010\n").unwrap();
        fs::write(dropins.join("20-second.yaml"), "server:\n  port: 64020\n").unwrap();
        fs::write(dropins.join(".30-hidden.yml"), "server:\n  port: 64030\n").unwrap();
        fs::write(dropins.join("40-backup.bak"), "server:\n  port: 64040\n").unwrap();
        fs::create_dir(dropins.join("50-directory.yml")).unwrap();
        let mut settings: serde_yaml::Value =
            serde_yaml::from_str("server:\n  address: 127.0.0.1\n  port: 64000\n").unwrap();

        merge_dropins_from(&mut settings, &dropins, false, false).unwrap();

        assert_eq!(settings["server"]["port"], 64020);
        assert_eq!(settings["server"]["address"], "127.0.0.1");
    }

    #[test]
    fn invalid_and_nonmapping_configuration_layers_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let invalid = dir.path().join("invalid.yml");
        let sequence = dir.path().join("sequence.yml");
        fs::write(&invalid, "server: [unterminated\n").unwrap();
        fs::write(&sequence, "- server\n- port\n").unwrap();
        let mut settings: serde_yaml::Value =
            serde_yaml::from_str("server:\n  port: 64000\n").unwrap();

        merge_file(&mut settings, &invalid, true, false, false).unwrap();
        merge_file(&mut settings, &sequence, true, false, false).unwrap();

        assert_eq!(settings["server"]["port"], 64000);
    }

    #[cfg(unix)]
    #[test]
    fn private_path_enforcement_repairs_file_and_directory_modes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let private_dir = dir.path().join("private");
        fs::create_dir(&private_dir).unwrap();
        fs::set_permissions(&private_dir, fs::Permissions::from_mode(0o755)).unwrap();
        enforce_private_directory(&private_dir).unwrap();
        assert_eq!(
            fs::metadata(&private_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let private_file = private_dir.join("settings.yml");
        fs::write(&private_file, "server: {}\n").unwrap();
        fs::set_permissions(&private_file, fs::Permissions::from_mode(0o644)).unwrap();
        enforce_private_file(&private_file).unwrap();
        assert_eq!(
            fs::metadata(private_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn atomic_configuration_write_replaces_contents_with_private_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.yml");
        fs::write(&path, "server:\n  port: 64000\n").unwrap();

        write_private_atomic(&path, "server:\n  port: 64001\n").unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "server:\n  port: 64001\n"
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
