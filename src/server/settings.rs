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
    pub web: WebSection,
    pub seo: SeoSection,
    pub contact: ContactSection,
    pub proxy: ProxySection,
    pub url_detection: UrlDetectionSection,
    #[serde(skip)]
    pub debug_enabled: bool,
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
pub struct ProxySection {
    pub trusted: Vec<String>,
    pub ip_header: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct UrlDetectionSection {
    pub learning: bool,
    pub min_samples: u32,
    pub sample_window: String,
    pub log_changes: bool,
    pub live_reload: bool,
}

impl Default for UrlDetectionSection {
    fn default() -> Self {
        Self {
            learning: true,
            min_samples: 3,
            sample_window: "5m".into(),
            log_changes: true,
            live_reload: true,
        }
    }
}

impl Default for ProxySection {
    fn default() -> Self {
        Self {
            trusted: Vec::new(),
            ip_header: "auto".into(),
        }
    }
}

impl ProxySection {
    pub fn valid_trusted_entries(&self) -> Vec<String> {
        self.trusted
            .iter()
            .filter(|value| valid_ip_network(value))
            .cloned()
            .collect()
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct WebSection {
    pub security: WebSecuritySection,
    pub llms: WebLlmsSection,
    pub robots: WebRobotsSection,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SeoSection {
    pub sitemap: SitemapSection,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct SitemapSection {
    pub max_urls: usize,
    pub include_images: bool,
}

impl Default for SitemapSection {
    fn default() -> Self {
        Self {
            max_urls: 50_000,
            include_images: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct WebRobotsSection {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

impl Default for WebRobotsSection {
    fn default() -> Self {
        Self {
            allow: vec!["/".into(), "/api".into()],
            deny: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct WebLlmsSection {
    pub include_endpoints: bool,
    pub include_schemas: bool,
    pub custom_sections: Vec<WebLlmsCustomSection>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct WebLlmsCustomSection {
    pub title: String,
    pub content: String,
}

impl Default for WebLlmsSection {
    fn default() -> Self {
        Self {
            include_endpoints: true,
            include_schemas: false,
            custom_sections: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct WebSecuritySection {
    pub report_url: String,
    pub keyservers: Vec<String>,
    pub expires: String,
    pub policy: String,
}

impl Default for WebSecuritySection {
    fn default() -> Self {
        Self {
            report_url: "https://github.com/{project_org}/{project_name}/security/advisories/new"
                .into(),
            keyservers: vec!["keys.openpgp.org".into()],
            expires: "{1year}".into(),
            policy: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ContactSection {
    pub security: ContactSecuritySection,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ContactSecuritySection {
    pub email: String,
}

impl Default for ContactSecuritySection {
    fn default() -> Self {
        Self {
            email: "security@{fqdn}".into(),
        }
    }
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
    pub baseurl: String,
    pub pid: bool,
}

impl Default for ServerSection {
    fn default() -> Self {
        let in_container = in_application_container();
        Self {
            address: default_server_address(in_container).into(),
            port: if in_container { 80 } else { 0 },
            baseurl: "/".into(),
            pid: true,
        }
    }
}

fn default_server_address(in_container: bool) -> &'static str {
    if in_container { "::" } else { "127.0.0.1" }
}

fn normalize_baseurl(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value == "/" {
        return Some("/".into());
    }
    let path = value.trim_matches('/');
    if path.is_empty()
        || path.split('/').any(|segment| {
            segment.is_empty()
                || !segment.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte)
                })
        })
    {
        return None;
    }
    Some(format!("/{path}"))
}

fn valid_llms_custom_section(section: &WebLlmsCustomSection) -> bool {
    let title_length = section.title.chars().count();
    if !(1..=80).contains(&title_length)
        || section.title.contains(['\n', '\r', '<', '>'])
        || section.content.chars().count() > 4096
    {
        return false;
    }
    let mut remaining = section.content.as_str();
    while let Some((_, rest)) = remaining.split_once("](") {
        let Some((url, tail)) = rest.split_once(')') else {
            return false;
        };
        let url = url.trim();
        if url.is_empty()
            || url.starts_with("//")
            || (url.contains(':') && !url.starts_with("https://"))
        {
            return false;
        }
        remaining = tail;
    }
    true
}

fn valid_robots_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains("..")
        && !path.contains(['?', '#', '\\'])
        && path.bytes().all(|byte| byte.is_ascii_graphic())
}

fn normalized_sitemap_limit(limit: usize) -> usize {
    if (1..=50_000).contains(&limit) {
        limit
    } else {
        tracing::warn!(
            setting = "seo.sitemap.max_urls",
            "invalid sitemap URL limit; using the default"
        );
        SitemapSection::default().max_urls
    }
}

impl ServerSettings {
    pub fn load(
        explicit_path: Option<&Path>,
        port_override: Option<&str>,
        address_override: Option<&str>,
        baseurl_override: Option<&str>,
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
        if !valid_absolute_https_url(&settings.web.security.report_url) {
            tracing::warn!(
                setting = "web.security.report_url",
                "ignoring invalid security report URL"
            );
            settings.web.security.report_url = WebSecuritySection::default().report_url;
        }
        if settings.web.security.expires != "{1year}"
            && !valid_rfc3339_timestamp(&settings.web.security.expires)
        {
            tracing::warn!(
                setting = "web.security.expires",
                "ignoring invalid security expiration"
            );
            settings.web.security.expires = "{1year}".into();
        }
        settings.web.security.keyservers.retain(|host| {
            if valid_bare_hostname(host) {
                true
            } else {
                tracing::warn!(
                    setting = "web.security.keyservers",
                    "ignoring invalid keyserver host"
                );
                false
            }
        });
        if !valid_security_email(&settings.contact.security.email) {
            tracing::warn!(
                setting = "contact.security.email",
                "ignoring invalid public security contact"
            );
            settings.contact.security.email = String::new();
        }
        if settings.web.llms.custom_sections.len() > 10 {
            tracing::warn!(
                setting = "web.llms.custom_sections",
                "ignoring excess custom sections"
            );
            settings.web.llms.custom_sections.truncate(10);
        }
        settings.web.llms.custom_sections.retain(|section| {
            if valid_llms_custom_section(section) {
                true
            } else {
                tracing::warn!(
                    setting = "web.llms.custom_sections",
                    "ignoring invalid custom section"
                );
                false
            }
        });
        settings.web.robots.allow.retain(|path| {
            if valid_robots_path(path) {
                true
            } else {
                tracing::warn!(setting = "web.robots.allow", "ignoring invalid robots path");
                false
            }
        });
        settings.web.robots.deny.retain(|path| {
            if valid_robots_path(path) {
                true
            } else {
                tracing::warn!(setting = "web.robots.deny", "ignoring invalid robots path");
                false
            }
        });
        settings.seo.sitemap.max_urls = normalized_sitemap_limit(settings.seo.sitemap.max_urls);
        settings.proxy.trusted.retain(|network| {
            if valid_ip_network(network) {
                true
            } else {
                tracing::warn!(
                    setting = "proxy.trusted",
                    "ignoring invalid trusted proxy network"
                );
                false
            }
        });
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
        if let Some(baseurl) = baseurl_override {
            settings.server.baseurl = baseurl.to_owned();
        }
        settings.server.baseurl =
            normalize_baseurl(&settings.server.baseurl).unwrap_or_else(|| {
                tracing::warn!(
                    setting = "server.baseurl",
                    "ignoring invalid URL path prefix"
                );
                "/".into()
            });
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

fn valid_absolute_https_url(value: &str) -> bool {
    value.bytes().all(|byte| byte.is_ascii_graphic())
        && !value.contains(['<', '>', '"', '\\'])
        && url::Url::parse(value).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str().is_some_and(|host| !host.is_empty())
                && url.username().is_empty()
                && url.password().is_none()
        })
}

fn valid_rfc3339_timestamp(value: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(value).is_ok()
}

fn valid_security_email(value: &str) -> bool {
    if value == "security@{fqdn}" {
        return true;
    }
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'.' | b'!'
                        | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'/'
                        | b'='
                        | b'?'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'{'
                        | b'|'
                        | b'}'
                        | b'~'
                )
        })
        && valid_bare_hostname(domain)
}

pub(super) fn valid_bare_hostname(value: &str) -> bool {
    !value.is_empty()
        && value.contains('.')
        && !value.starts_with('.')
        && !value.ends_with('.')
        && !value.parse::<IpAddr>().is_ok()
        && value.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && label.as_bytes()[0].is_ascii_alphanumeric()
                && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
        })
}

fn valid_ip_network(value: &str) -> bool {
    let (address, prefix) = match value.split_once('/') {
        Some((address, prefix)) if !prefix.is_empty() => (address, Some(prefix)),
        Some(_) => return false,
        None => (value, None),
    };
    let Ok(address) = address.parse::<IpAddr>() else {
        return false;
    };
    let max = if address.is_ipv4() { 32 } else { 128 };
    prefix.is_none_or(|prefix| prefix.parse::<u8>().is_ok_and(|prefix| prefix <= max))
}

fn valid_proxy_header_name(value: &str) -> bool {
    value == "auto"
        || (!value.is_empty()
            && value.len() <= 64
            && value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(
                        byte,
                        b'!' | b'#'
                            | b'$'
                            | b'%'
                            | b'&'
                            | b'\''
                            | b'*'
                            | b'+'
                            | b'-'
                            | b'.'
                            | b'^'
                            | b'_'
                            | b'`'
                            | b'|'
                            | b'~'
                    )
            }))
}

fn valid_sample_window(value: &str) -> bool {
    let (number, multiplier) = if let Some(number) = value.strip_suffix('m') {
        (number, 60u64)
    } else if let Some(number) = value.strip_suffix('h') {
        (number, 3_600u64)
    } else {
        return false;
    };
    number
        .parse::<u64>()
        .ok()
        .and_then(|number| number.checked_mul(multiplier))
        .is_some_and(|seconds| (60..=86_400).contains(&seconds))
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

pub fn early_pid_enabled(explicit_path: Option<&Path>) -> Result<bool> {
    let path = resolve_config_path(explicit_path)?;
    let mut enabled = true;
    let base_path = if path.exists() {
        Some(path.clone())
    } else {
        let legacy = path.with_file_name("server.yaml");
        legacy.exists().then_some(legacy)
    };
    if let Some(base_path) = base_path {
        enabled = read_early_pid_setting(&base_path, enabled)?;
    }
    let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let current_dropins = config_dir.join("server.d");
    let legacy_dropins = config_dir.join("yaml.d");
    let dropin_dir = if current_dropins.exists() {
        current_dropins
    } else {
        legacy_dropins
    };
    if !dropin_dir.exists() {
        return Ok(enabled);
    }
    let entries = match fs::read_dir(&dropin_dir) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(directory = %dropin_dir.display(), %error, "ignoring unreadable early PID drop-in directory");
            return Ok(enabled);
        }
    };
    let mut files = entries
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|candidate| {
            candidate.is_file()
                && candidate
                    .extension()
                    .is_some_and(|extension| extension == "yml" || extension == "yaml")
                && candidate
                    .file_name()
                    .is_some_and(|name| !name.to_string_lossy().starts_with('.'))
        })
        .collect::<Vec<_>>();
    files.sort();
    for file in files {
        enabled = read_early_pid_setting(&file, enabled)?;
    }
    Ok(enabled)
}

fn read_early_pid_setting(path: &Path, current: bool) -> Result<bool> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) => {
            tracing::warn!(file = %path.display(), %error, "ignoring unreadable early PID configuration layer");
            return Ok(current);
        }
    };
    let value: serde_yaml::Value = match serde_yaml::from_str(&content) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(file = %path.display(), %error, "ignoring invalid early PID configuration layer");
            return Ok(current);
        }
    };
    let Some(value) = value.get("server").and_then(|server| server.get("pid")) else {
        return Ok(current);
    };
    let parsed = match value {
        serde_yaml::Value::Bool(value) => Some(*value),
        serde_yaml::Value::String(value) => crate::config::parse_bool(value, current).ok(),
        _ => None,
    };
    Ok(parsed.unwrap_or(current))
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
    let proxy_key = serde_yaml::Value::String("proxy".into());
    if root
        .get(&proxy_key)
        .is_some_and(|proxy| !proxy.is_mapping())
    {
        tracing::warn!(file = %path.display(), key = "proxy", "ignoring invalid configuration value");
        root.remove(&proxy_key);
    }
    if let Some(proxy) = root
        .get_mut(&proxy_key)
        .and_then(serde_yaml::Value::as_mapping_mut)
    {
        let trusted_key = serde_yaml::Value::String("trusted".into());
        if let Some(trusted) = proxy.get_mut(&trusted_key) {
            if let Some(entries) = trusted.as_sequence_mut() {
                entries.retain(|entry| {
                    let valid = entry.as_str().is_some_and(valid_ip_network);
                    if !valid {
                        tracing::warn!(file = %path.display(), key = "proxy.trusted", "ignoring invalid trusted proxy entry");
                    }
                    valid
                });
            } else {
                tracing::warn!(file = %path.display(), key = "proxy.trusted", "ignoring invalid configuration value");
                proxy.remove(&trusted_key);
            }
        }
        let header_key = serde_yaml::Value::String("ip_header".into());
        if proxy
            .get(&header_key)
            .is_some_and(|value| !value.as_str().is_some_and(valid_proxy_header_name))
        {
            tracing::warn!(file = %path.display(), key = "proxy.ip_header", "ignoring invalid configuration value");
            proxy.remove(&header_key);
        }
    }
    let detection_key = serde_yaml::Value::String("url_detection".into());
    if root
        .get(&detection_key)
        .is_some_and(|detection| !detection.is_mapping())
    {
        tracing::warn!(file = %path.display(), key = "url_detection", "ignoring invalid configuration value");
        root.remove(&detection_key);
    }
    if let Some(detection) = root
        .get_mut(&detection_key)
        .and_then(serde_yaml::Value::as_mapping_mut)
    {
        for key_name in ["learning", "log_changes", "live_reload"] {
            let key = serde_yaml::Value::String(key_name.into());
            if detection.get(&key).is_some_and(|value| !value.is_bool()) {
                tracing::warn!(file = %path.display(), key = %format!("url_detection.{key_name}"), "ignoring invalid configuration value");
                detection.remove(&key);
            }
        }
        let samples_key = serde_yaml::Value::String("min_samples".into());
        if detection.get(&samples_key).is_some_and(|value| {
            !value
                .as_u64()
                .is_some_and(|number| (1..=1_000).contains(&number))
        }) {
            tracing::warn!(file = %path.display(), key = "url_detection.min_samples", "ignoring invalid configuration value");
            detection.remove(&samples_key);
        }
        let window_key = serde_yaml::Value::String("sample_window".into());
        if detection
            .get(&window_key)
            .is_some_and(|value| !value.as_str().is_some_and(valid_sample_window))
        {
            tracing::warn!(file = %path.display(), key = "url_detection.sample_window", "ignoring invalid configuration value");
            detection.remove(&window_key);
        }
    }
    let web_key = serde_yaml::Value::String("web".into());
    if root.get(&web_key).is_some_and(|value| !value.is_mapping()) {
        tracing::warn!(file = %path.display(), key = "web", "ignoring invalid configuration value");
        root.remove(&web_key);
    }
    if let Some(web) = root
        .get_mut(&web_key)
        .and_then(serde_yaml::Value::as_mapping_mut)
    {
        let security_key = serde_yaml::Value::String("security".into());
        if web
            .get(&security_key)
            .is_some_and(|value| !value.is_mapping())
        {
            tracing::warn!(file = %path.display(), key = "web.security", "ignoring invalid configuration value");
            web.remove(&security_key);
        }
        if let Some(security) = web
            .get_mut(&security_key)
            .and_then(serde_yaml::Value::as_mapping_mut)
        {
            for (key_name, predicate) in [
                ("report_url", valid_absolute_https_url as fn(&str) -> bool),
                ("expires", |value| {
                    value == "{1year}" || valid_rfc3339_timestamp(value)
                }),
                ("policy", |_| true),
            ] {
                let key = serde_yaml::Value::String(key_name.into());
                if security
                    .get(&key)
                    .is_some_and(|value| !value.as_str().is_some_and(predicate))
                {
                    tracing::warn!(file = %path.display(), key = %format!("web.security.{key_name}"), "ignoring invalid configuration value");
                    security.remove(&key);
                }
            }
            let keyservers_key = serde_yaml::Value::String("keyservers".into());
            if let Some(keyservers) = security.get_mut(&keyservers_key) {
                if let Some(entries) = keyservers.as_sequence_mut() {
                    entries.retain(|entry| {
                        let valid = entry.as_str().is_some_and(valid_bare_hostname);
                        if !valid {
                            tracing::warn!(file = %path.display(), key = "web.security.keyservers", "ignoring invalid keyserver entry");
                        }
                        valid
                    });
                } else {
                    tracing::warn!(file = %path.display(), key = "web.security.keyservers", "ignoring invalid configuration value");
                    security.remove(&keyservers_key);
                }
            }
        }
    }
    let contact_key = serde_yaml::Value::String("contact".into());
    if root
        .get(&contact_key)
        .is_some_and(|value| !value.is_mapping())
    {
        tracing::warn!(file = %path.display(), key = "contact", "ignoring invalid configuration value");
        root.remove(&contact_key);
    }
    if let Some(contact) = root
        .get_mut(&contact_key)
        .and_then(serde_yaml::Value::as_mapping_mut)
    {
        let security_key = serde_yaml::Value::String("security".into());
        if contact
            .get(&security_key)
            .is_some_and(|value| !value.is_mapping())
        {
            tracing::warn!(file = %path.display(), key = "contact.security", "ignoring invalid configuration value");
            contact.remove(&security_key);
        }
        if let Some(security) = contact
            .get_mut(&security_key)
            .and_then(serde_yaml::Value::as_mapping_mut)
        {
            let email_key = serde_yaml::Value::String("email".into());
            if security
                .get(&email_key)
                .is_some_and(|value| !value.as_str().is_some_and(valid_security_email))
            {
                tracing::warn!(file = %path.display(), key = "contact.security.email", "ignoring invalid configuration value");
                security.remove(&email_key);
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

pub fn valid_operator_token(token: &str) -> bool {
    valid_token(token)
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
    fn server_pid_file_is_enabled_by_default() {
        assert!(ServerSettings::default().server.pid);
    }

    #[test]
    fn early_pid_peek_uses_ordered_drop_in_overrides_without_full_load() {
        let directory = tempfile::tempdir().expect("temporary directory");
        fs::write(
            directory.path().join("server.yml"),
            "server:\n  pid: false\n",
        )
        .expect("base configuration");
        let dropins = directory.path().join("server.d");
        fs::create_dir_all(&dropins).expect("drop-in directory");
        fs::write(dropins.join("10-invalid.yml"), "server: [unclosed\n")
            .expect("invalid layer fixture");
        fs::write(dropins.join("20-enable.yml"), "server:\n  pid: true\n").expect("PID drop-in");
        assert!(early_pid_enabled(Some(directory.path())).expect("early PID peek"));
    }

    #[test]
    fn security_contact_defaults_and_validation_are_safe() {
        let defaults = ServerSettings::default();
        assert_eq!(
            defaults.web.security.report_url,
            "https://github.com/{project_org}/{project_name}/security/advisories/new"
        );
        assert_eq!(defaults.web.security.expires, "{1year}");
        assert_eq!(defaults.web.security.keyservers, ["keys.openpgp.org"]);
        assert!(defaults.web.security.policy.is_empty());
        assert_eq!(defaults.contact.security.email, "security@{fqdn}");
        assert!(valid_absolute_https_url("https://security.example/report"));
        assert!(!valid_absolute_https_url("http://security.example/report"));
        assert!(!valid_absolute_https_url(
            "https://evil.example/\r\nContact: mailto:bad"
        ));
        assert!(valid_security_email("security@example.com"));
        assert!(!valid_security_email(
            "security@example.com\r\nPolicy: https://evil"
        ));
        assert!(valid_bare_hostname("keys.openpgp.org"));
        assert!(!valid_bare_hostname("https://keys.openpgp.org/key"));
        assert!(!valid_bare_hostname("127.0.0.1"));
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
            ServerSettings::load(Some(&config_path), Some("64030"), Some("127.0.0.2"), None)
                .unwrap();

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

    #[test]
    fn baseurl_normalizes_slashes_and_rejects_unsafe_segments() {
        assert_eq!(normalize_baseurl("/"), Some("/".into()));
        assert_eq!(
            normalize_baseurl(" /myproject/ "),
            Some("/myproject".into())
        );
        assert_eq!(normalize_baseurl("/api/v2"), Some("/api/v2".into()));
        assert_eq!(normalize_baseurl("/../admin"), None);
        assert_eq!(normalize_baseurl("/bad.name"), None);
    }

    #[test]
    fn llms_custom_sections_reject_bad_links_and_limits() {
        let valid = WebLlmsCustomSection {
            title: "Deployment".into(),
            content: "See [the guide](https://example.com/guide).".into(),
        };
        let invalid_link = WebLlmsCustomSection {
            title: "Bad link".into(),
            content: "[unsafe](javascript:alert(1))".into(),
        };
        assert!(valid_llms_custom_section(&valid));
        assert!(!valid_llms_custom_section(&invalid_link));
        assert!(!valid_llms_custom_section(&WebLlmsCustomSection {
            title: String::new(),
            content: String::new(),
        }));
    }

    #[test]
    fn robots_paths_reject_traversal_and_query_components() {
        assert!(valid_robots_path("/api/v1"));
        assert!(valid_robots_path("/"));
        assert!(!valid_robots_path("/../private"));
        assert!(!valid_robots_path("/private?token=x"));
        assert!(!valid_robots_path("/private\\secret"));
    }

    #[test]
    fn sitemap_limit_accepts_only_protocol_bounds() {
        assert_eq!(normalized_sitemap_limit(0), 50_000);
        assert_eq!(normalized_sitemap_limit(1), 1);
        assert_eq!(normalized_sitemap_limit(50_000), 50_000);
        assert_eq!(normalized_sitemap_limit(50_001), 50_000);
    }
}
