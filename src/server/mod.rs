//! Server persona for the shared CASTERM binary.

#[cfg(unix)]
mod broker_ipc;
mod database;
mod i18n;
mod identity;
mod loki;
mod metrics;
mod pages;
pub mod registry;
#[cfg(unix)]
mod registry_socket;
#[cfg(windows)]
mod registry_socket;
#[cfg(not(any(unix, windows)))]
mod registry_socket {
    use std::sync::{Arc, atomic::AtomicBool};
    use tokio::sync::Mutex;

    pub async fn start(
        _persona: super::ServerPersona,
        _database: Arc<Mutex<Option<Arc<super::database::SqliteStore>>>>,
        _token_valid: Arc<AtomicBool>,
        _maintenance: Arc<Mutex<Option<super::MaintenanceStatus>>>,
    ) -> crate::support::error::Result<()> {
        Err(crate::support::error::CastermError::Config(
            "registry named-pipe listener is unavailable on this platform".into(),
        ))
    }
}
mod settings;
mod url;
mod websocket;

pub use loki::LokiTracingLayer;

use axum::{
    Json, Router,
    extract::{ConnectInfo, Extension, Form, Path, Query, State, WebSocketUpgrade},
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::Mutex};

#[cfg(any(unix, windows))]
use crate::app::broker_ipc::BrokerClient;
use crate::app::instance_service::InstanceService;
use crate::server::identity::{SystemUserAccess, SystemUserIdentity};
use crate::support::error::{CastermError, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServerPersona {
    User,
    System,
}

pub struct ServerLaunchOptions<'a> {
    pub persona: ServerPersona,
    pub config_path: Option<&'a std::path::Path>,
    pub port: Option<&'a str>,
    pub address: Option<&'a str>,
    pub baseurl: Option<&'a str>,
    pub pid_file: Option<&'a std::path::Path>,
    pub debug_enabled: bool,
}

struct PidFileGuard {
    path: Option<std::path::PathBuf>,
}

impl PidFileGuard {
    fn start(
        persona: ServerPersona,
        enabled: bool,
        override_path: Option<&std::path::Path>,
    ) -> Result<Self> {
        #[cfg(windows)]
        {
            let _ = (persona, enabled, override_path);
            return Ok(Self { path: None });
        }
        #[cfg(unix)]
        {
            if !enabled || is_application_container() {
                return Ok(Self { path: None });
            }
            let path = if let Some(path) = override_path {
                path.to_path_buf()
            } else if let Some(path) = std::env::var_os("PID_FILE").filter(|path| !path.is_empty())
            {
                std::path::PathBuf::from(path)
            } else if persona == ServerPersona::System {
                std::path::PathBuf::from("/var/run/casapps/casterm/casterm.pid")
            } else {
                dirs::data_local_dir()
                    .or_else(dirs::data_dir)
                    .or_else(|| dirs::home_dir().map(|home| home.join(".local/share")))
                    .unwrap_or_else(|| std::path::PathBuf::from(".local/share"))
                    .join("casapps/casterm/server/casterm.pid")
            };
            write_pid_file(&path)?;
            Ok(Self { path: Some(path) })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (persona, enabled, override_path);
            Ok(Self { path: None })
        }
    }
}

impl Drop for PidFileGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(path) = &self.path
            && fs::read_to_string(path)
                .is_ok_and(|contents| contents.trim() == std::process::id().to_string())
        {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(unix)]
fn is_application_container() -> bool {
    let pid1 = fs::read_to_string("/proc/1/comm")
        .map(|comm| comm.trim().to_owned())
        .unwrap_or_default();
    let parent_name = parent_process_name();
    if std::env::var_os("INVOCATION_ID").is_some()
        || std::env::var_os("RC_SVCNAME").is_some()
        || std::env::var_os("SVDIR").is_some()
        || std::env::var_os("S6_LOGGING").is_some()
        || pid1 == "systemd"
        || pid1 == "openrc-init"
        || (pid1 == "init" && std::path::Path::new("/run/openrc").exists())
        || (unsafe { libc::getppid() } == 1
            && (std::path::Path::new("/run/systemd/system").exists()
                || std::path::Path::new("/run/openrc").exists()))
    {
        return false;
    }
    let own_name = std::env::current_exe().ok().and_then(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    });
    matches!(
        parent_name.as_deref(),
        Some("tini" | "dumb-init" | "s6-svscan" | "runsv" | "runsvdir" | "catatonit")
    ) || own_name
        .as_deref()
        .is_some_and(|name| parent_name.as_deref() == Some(name))
        || std::path::Path::new("/.dockerenv").exists()
        || std::path::Path::new("/run/.containerenv").exists()
        || std::path::Path::new("/dev/lxc").exists()
        || std::env::var_os("container").is_some()
        || std::env::var_os("KUBERNETES_SERVICE_HOST").is_some()
        || fs::read_to_string("/proc/1/cgroup").is_ok_and(|data| {
            data.contains("docker") || data.contains("kubepods") || data.contains("lxc")
        })
}

#[cfg(unix)]
fn parent_process_name() -> Option<String> {
    let parent = unsafe { libc::getppid() };
    #[cfg(target_os = "linux")]
    {
        fs::read_to_string(format!("/proc/{parent}/comm"))
            .ok()
            .map(|name| name.trim().to_owned())
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::process::Command::new("ps")
            .args(["-p", &parent.to_string(), "-o", "comm="])
            .output()
            .ok()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
}

#[cfg(unix)]
fn write_pid_file(path: &std::path::Path) -> Result<()> {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            CastermError::Config(format!("cannot create PID directory: {error}"))
        })?;
    }
    if let Ok(contents) = fs::read_to_string(path)
        && let Ok(pid) = contents.trim().parse::<u32>()
        && process_is_our_server(pid)
    {
        return Err(CastermError::Config(format!(
            "server is already running (PID {pid})"
        )));
    }
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(CastermError::Config(format!(
                "cannot remove stale PID file: {error}"
            )));
        }
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| {
        CastermError::Config(format!(
            "cannot create PID file {}: {error}",
            path.display()
        ))
    })?;
    writeln!(file, "{}", std::process::id()).map_err(|error| {
        let _ = fs::remove_file(path);
        CastermError::Config(format!("cannot write PID file: {error}"))
    })?;
    file.sync_all().map_err(|error| {
        let _ = fs::remove_file(path);
        CastermError::Config(format!("cannot sync PID file: {error}"))
    })?;
    Ok(())
}

#[cfg(unix)]
fn process_is_our_server(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return pid == std::process::id();
    }
    let running = unsafe {
        libc::kill(pid as libc::pid_t, 0) == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    };
    if !running {
        return false;
    }
    let own_name = std::env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(|name| name.to_owned()));
    #[cfg(target_os = "linux")]
    let process_name = fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|path| path.file_name().map(|name| name.to_owned()));
    #[cfg(not(target_os = "linux"))]
    let process_name = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output()
        .ok()
        .and_then(|output| {
            std::path::Path::new(String::from_utf8_lossy(&output.stdout).trim())
                .file_name()
                .map(|name| name.to_owned())
        });
    own_name.is_some() && own_name == process_name
}

#[derive(Clone)]
struct ServerAuthState {
    debug_enabled: bool,
    operator_token: String,
    debug_settings: settings::ServerSettings,
    token_valid: Arc<AtomicBool>,
    users: Arc<dyn SystemUserAccess>,
    sessions: Arc<Mutex<HashMap<String, BrowserSession>>>,
    login_challenges: Arc<Mutex<HashMap<String, u64>>>,
    maintenance: Arc<Mutex<Option<MaintenanceStatus>>>,
    root_health_enabled: bool,
    metrics_config: settings::MetricsSection,
    security_report_url: String,
    security_email: String,
    security_expires: String,
    security_policy: String,
    llms: settings::WebLlmsSection,
    robots: settings::WebRobotsSection,
    sitemap: settings::SitemapSection,
    url_resolver: url::UrlResolver,
    database: Arc<Mutex<Option<Arc<database::SqliteStore>>>>,
    metrics_tokens: settings::MetricsTokens,
    metrics: Arc<metrics::MetricsRuntime>,
    loki: Option<loki::LokiSink>,
}

#[derive(Clone)]
struct MaintenanceStatus {
    since: u64,
    attempts: u32,
    last_attempt: Option<u64>,
}

#[derive(Clone)]
struct BrowserSession {
    identity: SystemUserIdentity,
    csrf_token: String,
    created_at: u64,
}

struct ServerRunSignals {
    cancel: tokio_util::sync::CancellationToken,
    ready: Option<tokio::sync::oneshot::Sender<SocketAddr>>,
}

pub async fn run(
    options: ServerLaunchOptions<'_>,
    cancel: tokio_util::sync::CancellationToken,
    ready: Option<tokio::sync::oneshot::Sender<SocketAddr>>,
) -> Result<()> {
    let ServerLaunchOptions {
        persona,
        config_path,
        port: port_override,
        address: address_override,
        baseurl: baseurl_override,
        pid_file: pid_override,
        debug_enabled,
    } = options;
    let pid_enabled = settings::early_pid_enabled(config_path)?;
    let _pid_file = PidFileGuard::start(persona, pid_enabled, pid_override)?;
    let mut settings = settings::ServerSettings::load(
        config_path,
        port_override,
        address_override,
        baseurl_override,
    )?;
    settings.debug_enabled = debug_enabled;
    if persona == ServerPersona::System {
        return run_system_broker(settings).await;
    }
    let metrics = Arc::new(metrics::MetricsRuntime::new(&settings.metrics)?);
    metrics.install_global();
    let users = Arc::new(identity::SwitchableSystemUserAccess::new());
    let maintenance = Arc::new(Mutex::new(None));
    let broker_database = Arc::new(Mutex::new(None));
    let database = open_database(&settings).await;
    let initial_error = match database {
        Ok(database) => {
            let database = Arc::new(database);
            match database.ensure_schema().await {
                Ok(()) => {
                    if let Ok(count) = database.active_system_user_tokens().await {
                        metrics.set_active_api_tokens(count);
                    }
                    *broker_database.lock().await = Some(Arc::clone(&database));
                    if persona == ServerPersona::User {
                        users.replace(Arc::new(identity::SqliteSystemUserAccess::new(Arc::clone(
                            &database,
                        ))));
                    }
                    None
                }
                Err(_) => Some(()),
            }
        }
        Err(_) => Some(()),
    };
    if initial_error.is_some() {
        tracing::error!("server database unavailable; entering read-only maintenance mode");
        *maintenance.lock().await = Some(MaintenanceStatus {
            since: unix_now(),
            attempts: 0,
            last_attempt: None,
        });
        let driver = settings.db.driver.clone();
        let url = settings.db.url.clone();
        let token = settings.database_token.clone();
        let path = settings.database_path.clone();
        let recovery_users = Arc::clone(&users);
        let recovery_status = Arc::clone(&maintenance);
        let recovery_database = Arc::clone(&broker_database);
        let recovery_metrics = Arc::clone(&metrics);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                if let Ok(mut status) = recovery_status.try_lock() {
                    if let Some(status) = status.as_mut() {
                        status.attempts = status.attempts.saturating_add(1);
                        status.last_attempt = Some(unix_now());
                    } else {
                        break;
                    }
                }
                let database =
                    match open_database_parts(&driver, &url, &token, path.as_deref()).await {
                        Ok(database) if database.ensure_schema().await.is_ok() => database,
                        _ => continue,
                    };
                let database = Arc::new(database);
                if let Ok(count) = database.active_system_user_tokens().await {
                    recovery_metrics.set_active_api_tokens(count);
                }
                *recovery_database.lock().await = Some(Arc::clone(&database));
                if persona == ServerPersona::User {
                    recovery_users.replace(Arc::new(identity::SqliteSystemUserAccess::new(
                        Arc::clone(&database),
                    )));
                }
                *recovery_status.lock().await = None;
                tracing::info!("server database recovered; leaving maintenance mode");
                break;
            }
        });
    }
    run_with_settings(
        persona,
        settings,
        users,
        maintenance,
        broker_database,
        metrics,
        ServerRunSignals { cancel, ready },
    )
    .await
}

async fn open_database(settings: &settings::ServerSettings) -> Result<database::SqliteStore> {
    open_database_parts(
        &settings.db.driver,
        &settings.db.url,
        &settings.database_token,
        settings.database_path.as_deref(),
    )
    .await
}

async fn open_database_parts(
    driver: &str,
    url: &str,
    token: &str,
    path: Option<&std::path::Path>,
) -> Result<database::SqliteStore> {
    match driver {
        "sqlite" => {
            database::SqliteStore::open(path.ok_or_else(|| {
                CastermError::Config("SQLite database path is unavailable".into())
            })?)
            .await
        }
        "libsql" | "turso" => database::SqliteStore::open_remote(url, token).await,
        _ => Err(CastermError::Config("unsupported database driver".into())),
    }
}

async fn run_system_broker(settings: settings::ServerSettings) -> Result<()> {
    #[cfg(unix)]
    {
        let relays = broker_ipc::BrokerRelayManager::new();
        let database = Arc::new(Mutex::new(None));
        let token_valid = Arc::new(AtomicBool::new(settings.token_valid));
        let maintenance = Arc::new(Mutex::new(None));
        registry_socket::start(
            ServerPersona::System,
            database,
            token_valid,
            maintenance,
            Arc::clone(&relays),
        )
        .await?;
        let address: SocketAddr = SocketAddr::new(
            settings.server.address.parse().map_err(|error| {
                CastermError::Config(format!("invalid server listen address: {error}"))
            })?,
            settings.server.port,
        );
        let listener = TcpListener::bind(address).await.map_err(|error| {
            CastermError::Config(format!("could not listen on configured address: {error}"))
        })?;
        let listener = listener.into_std().map_err(|error| {
            CastermError::Config(format!("cannot hand server listener to web child: {error}"))
        })?;
        let port = settings.server.port.to_string();
        let address = settings.server.address.clone();
        broker_ipc::spawn_web_child(
            listener,
            relays,
            Some(&settings.config_path),
            Some(&port),
            Some(&address),
            Some(&settings.server.baseurl),
            settings.debug_enabled,
        )
        .await
    }
    #[cfg(windows)]
    {
        let _ = settings;
        Err(CastermError::Config(
            "restricted Windows system web-child transport is unavailable".into(),
        ))
    }
}

async fn create_loki_sink(settings: &settings::ServerSettings) -> Option<loki::LokiSink> {
    let redactions = [
        settings.token.as_str(),
        settings.database_token.as_str(),
        settings.metrics_tokens.prometheus.as_str(),
        settings.metrics_tokens.grafana.as_str(),
        settings.metrics_tokens.loki_pull.as_str(),
        settings.metrics_tokens.loki_push.as_str(),
        settings.metrics.loki.username.as_str(),
    ];
    match loki::LokiSink::start(
        &settings.metrics.loki,
        &settings.metrics_tokens.loki_push,
        settings.metrics.loki.debug,
        &redactions,
    )
    .await
    {
        Ok(sink) => sink,
        Err(_) => {
            tracing::error!("Loki delivery could not start; check metrics.loki settings");
            None
        }
    }
}

async fn run_with_settings(
    persona: ServerPersona,
    settings: settings::ServerSettings,
    users: Arc<dyn SystemUserAccess>,
    maintenance: Arc<Mutex<Option<MaintenanceStatus>>>,
    database: Arc<Mutex<Option<Arc<database::SqliteStore>>>>,
    metrics: Arc<metrics::MetricsRuntime>,
    signals: ServerRunSignals,
) -> Result<()> {
    if persona == ServerPersona::System {
        return Err(CastermError::Config(
            "system persona must use broker-only startup".into(),
        ));
    }
    #[cfg(windows)]
    if persona == ServerPersona::System {
        return Err(CastermError::Config(
            "restricted Windows system web-child transport is unavailable".into(),
        ));
    }
    #[cfg(unix)]
    let relays = broker_ipc::BrokerRelayManager::new();
    let loki = create_loki_sink(&settings).await;
    let token_valid = Arc::new(AtomicBool::new(settings.token_valid));
    let restart_settings = restart_settings_key(&settings);
    spawn_config_watcher(
        settings.config_path.clone(),
        Arc::clone(&token_valid),
        restart_settings,
    );
    registry_socket::start(
        persona,
        Arc::clone(&database),
        Arc::clone(&token_valid),
        Arc::clone(&maintenance),
        #[cfg(unix)]
        Arc::clone(&relays),
    )
    .await?;
    if persona == ServerPersona::User {
        let token = crate::app::system_token::load_or_create(&crate::config::Config::config_dir())?;
        crate::app::system_token::schedule_enrollment(token);
    }
    let url_resolver = load_url_resolver(&settings, &database).await;
    if let Some(url) = url_resolver.build_startup_url("/") {
        tracing::info!(%url, "server public URL");
    }
    let auth_state = ServerAuthState {
        debug_enabled: settings.debug_enabled,
        operator_token: settings.token.clone(),
        debug_settings: settings.clone(),
        token_valid,
        users,
        sessions: Arc::default(),
        login_challenges: Arc::default(),
        maintenance,
        root_health_enabled: settings.healthz.root.enabled,
        metrics_config: settings.metrics.clone(),
        security_report_url: settings.web.security.report_url.clone(),
        security_email: settings.contact.security.email.clone(),
        security_expires: settings.web.security.expires.clone(),
        security_policy: settings.web.security.policy.clone(),
        llms: settings.web.llms.clone(),
        robots: settings.web.robots.clone(),
        sitemap: settings.seo.sitemap.clone(),
        url_resolver,
        database: Arc::clone(&database),
        metrics_tokens: settings.metrics_tokens.clone(),
        metrics,
        loki,
    };
    let address: SocketAddr = SocketAddr::new(
        settings.server.address.parse().map_err(|error| {
            CastermError::Config(format!("invalid server listen address: {error}"))
        })?,
        settings.server.port,
    );
    let listener = TcpListener::bind(address).await.map_err(|error| {
        CastermError::Config(format!("could not listen on configured address: {error}"))
    })?;
    let listen_address = listener.local_addr().map_err(|error| {
        CastermError::Config(format!("could not inspect server listener: {error}"))
    })?;
    if let Some(ready) = signals.ready {
        let _ = ready.send(listen_address);
    }

    #[cfg(unix)]
    if persona == ServerPersona::System {
        let listener = listener.into_std().map_err(|error| {
            CastermError::Config(format!("cannot hand server listener to web child: {error}"))
        })?;
        let port = settings.server.port.to_string();
        let address = settings.server.address.clone();
        return broker_ipc::spawn_web_child(
            listener,
            Arc::clone(&relays),
            Some(&settings.config_path),
            Some(&port),
            Some(&address),
            Some(&settings.server.baseurl),
            settings.debug_enabled,
        )
        .await;
    }

    let app = server_router(auth_state);
    tracing::info!(
        persona = ?persona,
        listen = %listener.local_addr().unwrap_or(address),
        "CASTERM server started"
    );
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(signals.cancel.cancelled_owned())
    .await
    .map_err(|error| CastermError::Config(format!("server stopped: {error}")))
}

#[cfg(unix)]
pub async fn run_web_child(
    broker: BrokerClient,
    listener: std::net::TcpListener,
    config_path: Option<&std::path::Path>,
    port_override: Option<&str>,
    address_override: Option<&str>,
    baseurl_override: Option<&str>,
    debug_enabled: bool,
) -> Result<()> {
    let mut settings = settings::ServerSettings::load(
        config_path,
        port_override,
        address_override,
        baseurl_override,
    )?;
    settings.debug_enabled = debug_enabled;
    let metrics = Arc::new(metrics::MetricsRuntime::new(&settings.metrics)?);
    metrics.install_global();
    let users = identity::BrokerSystemUserAccess::new(broker);
    let maintenance = Arc::new(Mutex::new(None));
    let token_valid = Arc::new(AtomicBool::new(settings.token_valid));
    let database = Arc::new(Mutex::new(
        open_database(&settings).await.ok().map(Arc::new),
    ));
    if let Some(database) = database.lock().await.as_ref()
        && database.ensure_schema().await.is_err()
    {
        tracing::warn!(
            "learned-origin database unavailable; continuing without persisted URL learning"
        );
    }
    let url_resolver = load_url_resolver(&settings, &database).await;
    if let Some(url) = url_resolver.build_startup_url("/") {
        tracing::info!(%url, "server public URL");
    }
    let loki = create_loki_sink(&settings).await;
    spawn_config_watcher(
        settings.config_path.clone(),
        Arc::clone(&token_valid),
        restart_settings_key(&settings),
    );
    let auth_state = ServerAuthState {
        debug_enabled: settings.debug_enabled,
        operator_token: settings.token.clone(),
        debug_settings: settings.clone(),
        token_valid,
        users,
        sessions: Arc::default(),
        login_challenges: Arc::default(),
        maintenance,
        root_health_enabled: settings.healthz.root.enabled,
        metrics_config: settings.metrics.clone(),
        security_report_url: settings.web.security.report_url.clone(),
        security_email: settings.contact.security.email.clone(),
        security_expires: settings.web.security.expires.clone(),
        security_policy: settings.web.security.policy.clone(),
        llms: settings.web.llms.clone(),
        robots: settings.web.robots.clone(),
        sitemap: settings.seo.sitemap.clone(),
        url_resolver,
        database: Arc::clone(&database),
        metrics_tokens: settings.metrics_tokens.clone(),
        metrics,
        loki,
    };
    listener.set_nonblocking(true).map_err(|error| {
        CastermError::Config(format!("cannot prepare inherited web listener: {error}"))
    })?;
    let listener = TcpListener::from_std(listener).map_err(|error| {
        CastermError::Config(format!("cannot adopt inherited web listener: {error}"))
    })?;
    let address = listener.local_addr().map_err(|error| {
        CastermError::Config(format!("cannot inspect inherited web listener: {error}"))
    })?;
    tracing::info!(persona = ?ServerPersona::System, listen = %address, "CASTERM web child started");
    axum::serve(
        listener,
        server_router(auth_state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|error| CastermError::Config(format!("web child stopped: {error}")))
}

#[cfg(windows)]
pub async fn run_web_child(
    _broker: BrokerClient,
    _listener: std::net::TcpListener,
    _config_path: Option<&std::path::Path>,
    _port_override: Option<&str>,
    _address_override: Option<&str>,
    _baseurl_override: Option<&str>,
    _debug_enabled: bool,
) -> Result<()> {
    Err(CastermError::Config(
        "restricted Windows web-child broker transport is unavailable".into(),
    ))
}

fn spawn_config_watcher(
    config_path: std::path::PathBuf,
    token_valid: Arc<AtomicBool>,
    restart_settings: String,
) {
    tokio::spawn(async move {
        let mut signature = config_signature(&config_path);
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let next_signature = config_signature(&config_path);
            if next_signature == signature {
                continue;
            }
            signature = next_signature;
            match settings::ServerSettings::load(Some(&config_path), None, None, None) {
                Ok(settings) => {
                    if restart_settings_key(&settings) != restart_settings {
                        tracing::info!(
                            "database and listener configuration changed; restart is required to apply it"
                        );
                    }
                    token_valid.store(settings.token_valid, Ordering::Relaxed);
                }
                Err(_) => tracing::warn!(
                    "configuration reload rejected; retaining the last active configuration"
                ),
            }
        }
    });
}

fn restart_settings_key(settings: &settings::ServerSettings) -> String {
    format!(
        "{}:{}:{}:{}",
        settings.server.address, settings.server.port, settings.db.driver, settings.db.url
    )
}

fn config_signature(config_path: &std::path::Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut paths = vec![
        config_path.to_path_buf(),
        config_path.with_file_name("secrets.yml"),
        config_path.with_file_name("server.d"),
    ];
    let dropin_dir = config_path.with_file_name("server.d");
    if let Ok(entries) = std::fs::read_dir(&dropin_dir) {
        paths.extend(
            entries
                .filter_map(std::result::Result::ok)
                .map(|entry| entry.path()),
        );
    }
    paths.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for path in paths {
        path.hash(&mut hasher);
        if let Ok(metadata) = std::fs::metadata(&path) {
            metadata.len().hash(&mut hasher);
            metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .hash(&mut hasher);
            metadata.permissions().readonly().hash(&mut hasher);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode().hash(&mut hasher);
            }
        }
        if path.is_file()
            && let Ok(contents) = std::fs::read(&path)
        {
            contents.hash(&mut hasher);
        }
    }
    hasher.finish()
}

async fn load_url_resolver(
    settings: &settings::ServerSettings,
    database: &Arc<Mutex<Option<Arc<database::SqliteStore>>>>,
) -> url::UrlResolver {
    let resolver = url::UrlResolver::new(
        SocketAddr::new(
            settings
                .server
                .address
                .parse()
                .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            settings.server.port,
        ),
        settings.proxy.valid_trusted_entries(),
        &settings.url_detection,
        settings.server.baseurl.clone(),
    );
    if let Some(database) = database.lock().await.clone()
        && let Ok(origins) = database.learned_origins().await
    {
        for (host, scheme, _) in origins {
            resolver.seed_learned(host, scheme);
        }
    }
    resolver
}

fn server_router(auth_state: ServerAuthState) -> Router {
    let baseurl = auth_state.url_resolver.baseurl().to_owned();
    let debug_enabled = auth_state.debug_enabled;
    let root_health_enabled = auth_state.root_health_enabled;
    let metrics_enabled = auth_state.metrics_config.enabled;
    let metrics_root_enabled = auth_state.metrics_config.root.enabled;
    let router = Router::new()
        .route("/", get(pages::index))
        .route("/server", get(server_home))
        .route("/server/about", get(pages::about_page))
        .route("/server/help", get(pages::help_page))
        .route("/server/help/mcp", get(pages::mcp_help_page))
        .route("/server/security", get(security_overview_page))
        .route("/server/security/policy", get(security_policy_page))
        .route("/server/privacy", get(pages::privacy_page))
        .route("/server/terms", get(pages::terms_page))
        .route("/server/dpo", get(pages::dpo_page))
        .route("/server/healthz", get(health_page))
        .route("/server/auth/login", get(login_page).post(login))
        .route("/server/auth/logout", axum::routing::post(logout))
        .route("/instances", get(instances_page).post(create_instance_page))
        .route(
            "/instances/{name}/close",
            axum::routing::post(close_instance_page),
        )
        .route("/terminal/{name}", get(terminal_page))
        .route("/ws", get(websocket_upgrade))
        .route(
            "/api/v1/instances",
            get(instances_api).post(create_instance_api),
        )
        .route(
            "/api/v1/instances/{name}",
            axum::routing::delete(close_instance_api),
        )
        .route("/api/v1/server/about", get(pages::about_api))
        .route("/api/v1/server/help", get(pages::help_api))
        .route("/api/v1/server/help/mcp", get(pages::mcp_help_api))
        .route("/api/v1/server/security", get(security_overview_api))
        .route("/api/v1/server/security/policy", get(security_policy_api))
        .route("/api/v1/server/privacy", get(pages::privacy_api))
        .route("/api/v1/server/terms", get(pages::terms_api))
        .route("/api/v1/server/dpo", get(pages::dpo_api))
        .route("/api/v1/server/healthz", get(health_api))
        .route("/api/v1/server/healthz.txt", get(health_text_api))
        .route("/api/v1", get(pages::api_discovery))
        .route("/api/v1/", get(api_root_slash))
        .route("/api/autodiscover", get(pages::api_discovery))
        .route("/api/healthz", get(health_api))
        .route(
            "/static/css/common.css",
            get(|| async { pages::static_asset("css/common.css", "text/css; charset=utf-8") }),
        )
        .route(
            "/static/css/components.css",
            get(|| async { pages::static_asset("css/components.css", "text/css; charset=utf-8") }),
        )
        .route(
            "/static/css/public.css",
            get(|| async { pages::static_asset("css/public.css", "text/css; charset=utf-8") }),
        )
        .route(
            "/static/js/app.js",
            get(|| async { pages::static_asset("js/app.js", "text/javascript; charset=utf-8") }),
        )
        .route(
            "/manifest.webmanifest",
            get(|| async {
                pages::static_asset("manifest.webmanifest", "application/manifest+json")
            }),
        )
        .route(
            "/service-worker.js",
            get(|| async {
                pages::static_asset("service-worker.js", "text/javascript; charset=utf-8")
            }),
        );
    let router = if debug_enabled {
        router
            .route("/debug/vars", get(debug_vars))
            .route("/debug/config", get(debug_config))
            .route("/debug/routes", get(debug_routes))
            .route("/debug/cache", get(debug_cache))
            .route("/debug/db", get(debug_database))
            .route("/debug/scheduler", get(debug_scheduler))
            .route("/debug/error500", get(debug_error500))
            .route("/debug/memory", get(debug_memory))
            .route("/debug/tasks", get(debug_tasks))
    } else {
        router
    };
    let router = router.fallback(sitemap_route_fallback);
    let router = if root_health_enabled {
        router.route("/healthz", get(health_page))
    } else {
        router
    };
    let router = if metrics_enabled {
        router
            .route("/server/metrics", get(metrics_prometheus))
            .route("/server/metrics/prometheus", get(metrics_prometheus))
            .route("/server/metrics/grafana", get(metrics_grafana))
            .route("/server/metrics/loki", get(metrics_loki))
            .route("/server/metrics/{service}", get(metrics_service))
            .route("/api/v1/server/metrics", get(metrics_prometheus))
            .route("/api/v1/server/metrics/{service}", get(metrics_service))
            .route("/api/metrics", get(metrics_prometheus))
            .route("/api/metrics/{service}", get(metrics_service))
    } else {
        router
    };
    let router = if metrics_enabled && metrics_root_enabled {
        router
            .route("/metrics", get(metrics_prometheus))
            .route("/metrics/{service}", get(metrics_service))
    } else {
        router
    };
    let protocol_router = Router::new()
        .route(
            "/.well-known/security.txt",
            get(security_txt).head(security_txt_head),
        )
        .route("/.well-known/llms.txt", get(llms_txt).head(llms_txt_head))
        .route("/llms.txt", get(llms_txt).head(llms_txt_head))
        .route("/robots.txt", get(robots_txt).head(robots_txt_head))
        .route("/sitemap.xml", get(sitemap_xml).head(sitemap_xml_head))
        .layer(
            tower::ServiceBuilder::new()
                .layer(middleware::from_fn_with_state(
                    auth_state.clone(),
                    metrics_middleware,
                ))
                .layer(middleware::from_fn(recover_panic))
                .layer(middleware::from_fn(request_id))
                .layer(middleware::from_fn(path_security))
                .layer(middleware::from_fn(security_headers))
                .layer(middleware::from_fn_with_state(
                    auth_state.clone(),
                    authenticate,
                )),
        )
        .with_state(auth_state.clone());
    let router = router
        .layer(
            tower::ServiceBuilder::new()
                .layer(middleware::from_fn_with_state(
                    auth_state.clone(),
                    metrics_middleware,
                ))
                .layer(middleware::from_fn_with_state(
                    auth_state.clone(),
                    baseurl_middleware,
                ))
                .layer(middleware::from_fn(i18n::language_middleware))
                .layer(middleware::from_fn(recover_panic))
                .layer(middleware::from_fn(request_id))
                .layer(middleware::from_fn(path_security))
                .layer(middleware::from_fn(security_headers))
                .layer(middleware::from_fn_with_state(
                    auth_state.clone(),
                    authenticate,
                )),
        )
        .with_state(auth_state);
    if baseurl == "/" {
        protocol_router.merge(router)
    } else {
        let redirect_target = baseurl.clone();
        let redirect = move || {
            let location = redirect_target.clone();
            async move { Redirect::permanent(&location) }
        };
        Router::new()
            .merge(protocol_router)
            .nest(&baseurl, router)
            .route(&format!("{baseurl}/"), get(redirect))
    }
}

async fn debug_error500(headers: HeaderMap) -> Response {
    let wants_json = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(accepts_explicit_json);
    fallback_error(StatusCode::INTERNAL_SERVER_ERROR, wants_json)
}

async fn debug_vars(State(state): State<ServerAuthState>) -> Json<serde_json::Value> {
    let binary = std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| env!("CARGO_PKG_NAME").to_owned());
    Json(json!({
        "name": env!("CARGO_PKG_NAME"),
        "binary": binary,
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "debug_enabled": state.debug_enabled,
        "active_sessions": state.sessions.lock().await.len(),
        "active_login_challenges": state.login_challenges.lock().await.len(),
        "maintenance": state.maintenance.lock().await.is_some(),
    }))
}

async fn debug_config(State(state): State<ServerAuthState>) -> Json<serde_json::Value> {
    let mut config = serde_json::to_value(state.debug_settings).unwrap_or_else(|_| json!({}));
    redact_debug_config(&mut config);
    Json(config)
}

fn redact_debug_config(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            let keys = object.keys().cloned().collect::<Vec<_>>();
            for key in keys {
                let normalized = key.to_ascii_lowercase();
                let sensitive_name = [
                    "token",
                    "password",
                    "secret",
                    "credential",
                    "private_key",
                    "privatekey",
                    "api_key",
                    "access_key",
                    "client_key",
                    "encryption_key",
                    "signing_key",
                ]
                .iter()
                .any(|sensitive| normalized.contains(sensitive))
                    || normalized == "key";
                if sensitive_name {
                    object.insert(key, json!("[REDACTED]"));
                } else if let Some(nested) = object.get_mut(&key) {
                    redact_debug_config(nested);
                }
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                redact_debug_config(value);
            }
        }
        _ => {}
    }
}

async fn debug_routes(State(state): State<ServerAuthState>) -> Json<serde_json::Value> {
    let routes = [
        ("GET", "/"),
        ("GET", "/server"),
        ("GET", "/server/about"),
        ("GET", "/server/help"),
        ("GET", "/server/help/mcp"),
        ("GET", "/server/security"),
        ("GET", "/server/security/policy"),
        ("GET", "/server/privacy"),
        ("GET", "/server/terms"),
        ("GET", "/server/dpo"),
        ("GET", "/server/healthz"),
        ("GET,POST", "/server/auth/login"),
        ("POST", "/server/auth/logout"),
        ("GET,POST", "/instances"),
        ("POST", "/instances/{name}/close"),
        ("GET", "/terminal/{name}"),
        ("GET", "/ws"),
        ("GET,POST", "/api/v1/instances"),
        ("DELETE", "/api/v1/instances/{name}"),
        ("GET", "/api/v1/server/about"),
        ("GET", "/api/v1/server/help"),
        ("GET", "/api/v1/server/help/mcp"),
        ("GET", "/api/v1/server/security"),
        ("GET", "/api/v1/server/security/policy"),
        ("GET", "/api/v1/server/privacy"),
        ("GET", "/api/v1/server/terms"),
        ("GET", "/api/v1/server/dpo"),
        ("GET", "/api/v1/server/healthz"),
        ("GET", "/api/v1/server/healthz.txt"),
        ("GET", "/api/v1"),
        ("GET", "/api/v1/"),
        ("GET", "/api/autodiscover"),
        ("GET", "/api/healthz"),
        ("GET", "/static/css/common.css"),
        ("GET", "/static/css/components.css"),
        ("GET", "/static/css/public.css"),
        ("GET", "/static/js/app.js"),
        ("GET", "/manifest.webmanifest"),
        ("GET", "/service-worker.js"),
        ("GET", "/.well-known/security.txt"),
        ("HEAD", "/.well-known/security.txt"),
        ("GET", "/.well-known/llms.txt"),
        ("HEAD", "/.well-known/llms.txt"),
        ("GET", "/llms.txt"),
        ("HEAD", "/llms.txt"),
        ("GET", "/robots.txt"),
        ("HEAD", "/robots.txt"),
        ("GET", "/sitemap.xml"),
        ("HEAD", "/sitemap.xml"),
        ("GET,HEAD", "/sitemap-{number}.xml"),
    ];
    let mut registered = routes
        .into_iter()
        .map(|(method, path)| json!({"method": method, "path": path}))
        .collect::<Vec<_>>();
    if state.debug_enabled {
        registered.extend(
            [
                ("GET", "/debug/vars"),
                ("GET", "/debug/config"),
                ("GET", "/debug/routes"),
                ("GET", "/debug/cache"),
                ("GET", "/debug/db"),
                ("GET", "/debug/scheduler"),
                ("GET", "/debug/error500"),
                ("GET", "/debug/memory"),
                ("GET", "/debug/tasks"),
            ]
            .into_iter()
            .map(|(method, path)| json!({"method": method, "path": path})),
        );
    }
    if state.root_health_enabled {
        registered.push(json!({"method":"GET", "path":"/healthz"}));
    }
    if state.metrics_config.enabled {
        registered.extend(
            [
                ("GET", "/server/metrics"),
                ("GET", "/server/metrics/prometheus"),
                ("GET", "/server/metrics/grafana"),
                ("GET", "/server/metrics/loki"),
                ("GET", "/server/metrics/{service}"),
                ("GET", "/api/v1/server/metrics"),
                ("GET", "/api/v1/server/metrics/{service}"),
                ("GET", "/api/metrics"),
                ("GET", "/api/metrics/{service}"),
            ]
            .into_iter()
            .map(|(method, path)| json!({"method": method, "path": path})),
        );
        if state.metrics_config.root.enabled {
            registered.extend([
                json!({"method":"GET", "path":"/metrics"}),
                json!({"method":"GET", "path":"/metrics/{service}"}),
            ]);
        }
    }
    Json(json!({"routes": registered}))
}

async fn debug_cache() -> Json<serde_json::Value> {
    Json(json!({"configured": false, "entries": null, "bytes": null}))
}

async fn debug_scheduler() -> Json<serde_json::Value> {
    Json(json!({"configured": false, "tasks": []}))
}

async fn debug_database(State(state): State<ServerAuthState>) -> Json<serde_json::Value> {
    let database = state.database.lock().await.clone();
    let Some(database) = database else {
        return Json(json!({"available": false, "driver": state.debug_settings.db.driver}));
    };
    let active_tokens = database.active_system_user_tokens().await.ok();
    let learned_origins = database
        .learned_origins()
        .await
        .ok()
        .map(|origins| origins.len());
    Json(json!({
        "available": true,
        "driver": state.debug_settings.db.driver,
        "active_system_user_tokens": active_tokens,
        "learned_origins": learned_origins
    }))
}

#[cfg(not(target_os = "freebsd"))]
async fn debug_memory() -> Json<serde_json::Value> {
    let Ok(mut system) = sysinfo::System::new() else {
        return Json(json!({
            "total_bytes": null,
            "used_bytes": null,
            "available_bytes": null,
            "process_rss_bytes": process_memory_bytes()
        }));
    };
    system.refresh_memory();
    Json(json!({
        "total_bytes": system.total_memory(),
        "used_bytes": system.used_memory(),
        "available_bytes": system.available_memory(),
        "process_rss_bytes": process_memory_bytes()
    }))
}

#[cfg(target_os = "freebsd")]
async fn debug_memory() -> Json<serde_json::Value> {
    let page_size = unsafe { libc::getpagesize() }.max(0) as u64;
    let total = metrics::freebsd_sysctl::<libc::c_ulong>(c"vm.stats.vm.v_page_count")
        .ok()
        .map(|pages| (pages as u64).saturating_mul(page_size));
    let free = metrics::freebsd_sysctl::<libc::c_ulong>(c"vm.stats.vm.v_free_count")
        .ok()
        .map(|pages| (pages as u64).saturating_mul(page_size));
    let used = total
        .zip(free)
        .map(|(total, free)| total.saturating_sub(free));
    Json(json!({
        "total_bytes": total,
        "used_bytes": used,
        "available_bytes": free,
        "process_rss_bytes": process_memory_bytes()
    }))
}

#[cfg(target_os = "linux")]
fn process_memory_bytes() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let kib = status.lines().find_map(|line| {
        line.strip_prefix("VmRSS:")?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
    })?;
    Some(kib.saturating_mul(1024))
}

#[cfg(all(not(target_os = "linux"), not(target_os = "freebsd")))]
fn process_memory_bytes() -> Option<u64> {
    None
}

#[cfg(target_os = "freebsd")]
fn process_memory_bytes() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return None;
    }
    let usage = unsafe { usage.assume_init() };
    Some((usage.ru_maxrss.max(0) as u64).saturating_mul(1024))
}

async fn debug_tasks() -> Json<serde_json::Value> {
    let metrics = tokio::runtime::Handle::current().metrics();
    Json(json!({"alive": metrics.num_alive_tasks(), "scheduled": metrics.global_queue_depth()}))
}

async fn baseurl_middleware(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let prefix = state.url_resolver.request_baseurl(request.headers(), peer);
    let response = next.run(request).await;
    if prefix == "/"
        || !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|content_type| content_type.starts_with("text/html"))
    {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(body) = axum::body::to_bytes(body, 4 * 1024 * 1024).await else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "RESPONSE_TOO_LARGE",
            "HTML response could not be prefixed",
        );
    };
    let Ok(html) = String::from_utf8(body.to_vec()) else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INVALID_RESPONSE",
            "HTML response was not valid UTF-8",
        );
    };
    let prefix = prefix.trim_end_matches('/');
    let mut html = html
        .replace("href=\"/", &format!("href=\"{prefix}/"))
        .replace("src=\"/", &format!("src=\"{prefix}/"))
        .replace("action=\"/", &format!("action=\"{prefix}/"));
    if let Some(head) = html.find("<head>") {
        html.insert_str(head + "<head>".len(), &format!("<base href=\"{prefix}/\">"));
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::from(html))
}

async fn security_txt(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let headers = request.headers().clone();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let database = state.database.lock().await.clone();
    if let Some(database) = &database
        && let Ok(origins) = database.learned_origins().await
    {
        for (host, scheme, _) in origins {
            state.url_resolver.seed_learned(host, scheme);
        }
    }
    let origin = state.url_resolver.build_absolute_url(&headers, peer, "");
    let email = if state.security_email == "security@{fqdn}" {
        state
            .url_resolver
            .resolved_fqdn(&headers, peer)
            .map(|fqdn| format!("security@{fqdn}"))
            .unwrap_or_default()
    } else {
        state.security_email
    };
    let report_url = state
        .security_report_url
        .replace("{project_org}", "casapps")
        .replace("{project_name}", "casterm");
    let policy_url = origin.map(|origin| format!("{origin}/server/security/policy"));
    pages::security_txt(
        &report_url,
        &email,
        &state.security_expires,
        policy_url.as_deref(),
    )
}

async fn security_policy_page(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let headers = request.headers().clone();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let fqdn = state.url_resolver.resolved_fqdn(&headers, peer);
    pages::security_policy_page(headers, &state.security_policy, fqdn.as_deref())
}

async fn security_overview_page(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let headers = request.headers().clone();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let details = security_details(&state, &headers, peer);
    pages::security_overview_page(&headers, &details)
}

async fn security_overview_api(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let headers = request.headers().clone();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let details = security_details(&state, &headers, peer);
    Json(json!({"ok": true, "data": details})).into_response()
}

async fn security_policy_api(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let headers = request.headers().clone();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let fqdn = state.url_resolver.resolved_fqdn(&headers, peer);
    Json(json!({
        "ok": true,
        "data": {
            "title": "Security disclosure policy",
            "content": pages::security_policy_content(&state.security_policy, fqdn.as_deref()),
            "format": "markdown"
        }
    }))
    .into_response()
}

fn security_details(
    state: &ServerAuthState,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> serde_json::Value {
    let origin = state.url_resolver.build_absolute_url(headers, peer, "");
    let policy_url = origin.as_ref().map(|_| {
        state
            .url_resolver
            .build_url(headers, peer, "/server/security/policy")
    });
    let security_txt_url = origin.as_ref().map(|_| {
        state
            .url_resolver
            .build_url(headers, peer, "/.well-known/security.txt")
    });
    let email = if state.security_email == "security@{fqdn}" {
        state
            .url_resolver
            .resolved_fqdn(headers, peer)
            .map(|fqdn| format!("security@{fqdn}"))
    } else if state.security_email.is_empty() {
        None
    } else {
        Some(state.security_email.clone())
    };
    json!({
        "report_url": state.security_report_url
            .replace("{project_org}", "casapps")
            .replace("{project_name}", "casterm"),
        "email": email,
        "expires": if state.security_expires == "{1year}" { pages::security_expiration() } else { state.security_expires.clone() },
        "policy_url": policy_url,
        "security_txt_url": security_txt_url
    })
}

async fn security_txt_head(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let response = security_txt(State(state), request).await;
    let (parts, _) = response.into_parts();
    Response::from_parts(parts, axum::body::Body::empty())
}

async fn llms_txt(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let headers = request.headers();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let origin = state.url_resolver.build_absolute_url(headers, peer, "");
    let app_url = origin
        .map(|origin| origin.trim_end_matches('/').to_owned())
        .unwrap_or_else(|| {
            let baseurl = state.url_resolver.request_baseurl(headers, peer);
            if baseurl == "/" {
                String::new()
            } else {
                baseurl.trim_end_matches('/').to_owned()
            }
        });
    let security_email = if state.security_email == "security@{fqdn}" {
        state
            .url_resolver
            .resolved_fqdn(headers, peer)
            .map(|fqdn| format!("security@{fqdn}"))
            .unwrap_or_default()
    } else {
        state.security_email.clone()
    };
    pages::llms_txt(
        &app_url,
        state.llms.include_endpoints,
        "",
        &security_email,
        &state.llms.custom_sections,
    )
}

async fn llms_txt_head(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let response = llms_txt(State(state), request).await;
    let (parts, _) = response.into_parts();
    Response::from_parts(parts, axum::body::Body::empty())
}

async fn robots_txt(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let sitemap_url =
        state
            .url_resolver
            .build_protocol_url(request.headers(), peer, "/sitemap.xml");
    pages::robots_txt(
        &state.robots.allow,
        &state.robots.deny,
        sitemap_url.as_deref(),
    )
}

async fn robots_txt_head(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let response = robots_txt(State(state), request).await;
    let (parts, _) = response.into_parts();
    Response::from_parts(parts, axum::body::Body::empty())
}

async fn sitemap_xml(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let entries = sitemap_page_urls(&state, request.headers(), peer);
    if entries.len() <= state.sitemap.max_urls {
        return pages::sitemap_xml(&entries, state.sitemap.include_images);
    }
    let sitemap_count = entries.len().div_ceil(state.sitemap.max_urls);
    let sitemap_urls = (1..=sitemap_count)
        .filter_map(|number| {
            state.url_resolver.build_protocol_url(
                request.headers(),
                peer,
                &format!("/sitemap-{number}.xml"),
            )
        })
        .collect::<Vec<_>>();
    pages::sitemap_index(&sitemap_urls)
}

async fn sitemap_xml_head(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let response = sitemap_xml(State(state), request).await;
    let (parts, _) = response.into_parts();
    Response::from_parts(parts, axum::body::Body::empty())
}

async fn sitemap_child_xml(
    State(state): State<ServerAuthState>,
    Path(number): Path<String>,
    request: Request<axum::body::Body>,
) -> Response {
    let Some(number) = number.parse::<usize>().ok().filter(|number| *number > 0) else {
        return pages::not_found().await;
    };
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    let entries = sitemap_page_urls(&state, request.headers(), peer);
    let count = entries.len().div_ceil(state.sitemap.max_urls);
    if count <= 1 || number > count {
        return pages::not_found().await;
    }
    let start = (number - 1) * state.sitemap.max_urls;
    let end = (start + state.sitemap.max_urls).min(entries.len());
    pages::sitemap_xml(&entries[start..end], state.sitemap.include_images)
}

async fn sitemap_child_xml_head(
    State(state): State<ServerAuthState>,
    Path(number): Path<String>,
    request: Request<axum::body::Body>,
) -> Response {
    let response = sitemap_child_xml(State(state), Path(number), request).await;
    let (parts, _) = response.into_parts();
    Response::from_parts(parts, axum::body::Body::empty())
}

async fn sitemap_route_fallback(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
) -> Response {
    let Some(number) = request
        .uri()
        .path()
        .strip_prefix("/sitemap-")
        .and_then(|path| path.strip_suffix(".xml"))
        .map(str::to_owned)
    else {
        return pages::not_found().await;
    };
    if request.method() == Method::HEAD {
        sitemap_child_xml_head(State(state), Path(number), request).await
    } else if request.method() == Method::GET {
        sitemap_child_xml(State(state), Path(number), request).await
    } else {
        let mut response = pages::not_found().await;
        *response.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        response
    }
}

fn sitemap_page_urls(
    state: &ServerAuthState,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> Vec<pages::SitemapEntry> {
    [
        "/",
        "/server/about",
        "/server/help",
        "/server/help/mcp",
        "/server/privacy",
        "/server/terms",
        "/server/dpo",
        "/server/healthz",
        "/server/security",
        "/server/security/policy",
    ]
    .into_iter()
    .filter(|path| robots_path_allowed(path, &state.robots))
    .filter_map(|path| {
        let location = state.url_resolver.build_absolute_url(headers, peer, path)?;
        (location.starts_with("http://") || location.starts_with("https://")).then(|| {
            pages::SitemapEntry {
                location,
                lastmod: sitemap_build_date(),
                changefreq: if path == "/" { "daily" } else { "weekly" },
                priority: if path == "/" { "1.0" } else { "0.8" },
                image_urls: Vec::new(),
            }
        })
    })
    .collect()
}

fn sitemap_build_date() -> Option<String> {
    let timestamp = crate::build_info::BUILD_EPOCH
        .parse::<i64>()
        .ok()
        .filter(|timestamp| *timestamp > 0)?;
    let build_time = chrono::DateTime::<chrono::Utc>::from_timestamp(timestamp, 0)?;
    Some(build_time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

fn robots_path_allowed(path: &str, settings: &settings::WebRobotsSection) -> bool {
    let rules = settings
        .allow
        .iter()
        .map(|rule| (rule.as_str(), true))
        .chain(settings.deny.iter().map(|rule| (rule.as_str(), false)));
    rules
        .filter(|(rule, _)| path.starts_with(rule.trim_end_matches('*')))
        .max_by_key(|(rule, _)| rule.len())
        .map(|(_, allowed)| allowed)
        .unwrap_or(true)
}

async fn metrics_middleware(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| *peer);
    if let Some((host, scheme)) = state
        .url_resolver
        .observe_trusted_proxy(request.headers(), peer)
        && let Some(database) = state.database.lock().await.clone()
        && database
            .record_learned_origin(&host, scheme.as_deref())
            .await
            .is_err()
    {
        tracing::warn!("could not persist trusted proxy URL observation");
    }
    let method = metrics::metric_method(request.method().as_str()).to_owned();
    let path = metrics::normalize_path(request.uri().path());
    let request_bytes = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(|value| value as f64);
    let started = std::time::Instant::now();
    state.metrics.request_started();
    let response = next.run(request).await;
    let response_bytes = response
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(|value| value as f64);
    state.metrics.request_finished(
        &method,
        &path,
        response.status().as_u16(),
        started.elapsed().as_secs_f64(),
        request_bytes,
        response_bytes,
    );
    if let Some(loki) = &state.loki {
        let _ = loki.enqueue(
            "access",
            "info",
            &format!("method={method} status={}", response.status().as_u16()),
        );
    }
    response
}

async fn metrics_prometheus(State(state): State<ServerAuthState>, headers: HeaderMap) -> Response {
    metrics_response(&state, &headers, "prometheus")
}

async fn metrics_service(
    State(state): State<ServerAuthState>,
    Path(service): Path<String>,
    headers: HeaderMap,
) -> Response {
    metrics_response(&state, &headers, &service)
}

async fn metrics_grafana(State(state): State<ServerAuthState>, headers: HeaderMap) -> Response {
    if !metrics_authorized(&state, &headers, "grafana") {
        return metrics_unauthorized();
    }
    let dashboard = metrics_dashboard();
    (
        [(header::CONTENT_TYPE, "application/json")],
        dashboard.to_string(),
    )
        .into_response()
}

async fn metrics_loki(State(state): State<ServerAuthState>, headers: HeaderMap) -> Response {
    if !metrics_authorized(&state, &headers, "loki") {
        return metrics_unauthorized();
    }
    loki_status(&state)
}

fn metrics_response(state: &ServerAuthState, headers: &HeaderMap, service: &str) -> Response {
    match service {
        "prometheus" => {
            if !metrics_authorized(state, headers, "prometheus") {
                return metrics_unauthorized();
            }
            match state.metrics.prometheus_text() {
                Ok(body) => {
                    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response()
                }
                Err(_) => api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "SERVER_ERROR",
                    "Metrics are unavailable",
                ),
            }
        }
        "grafana" => {
            if !metrics_authorized(state, headers, "grafana") {
                return metrics_unauthorized();
            }
            (
                [(header::CONTENT_TYPE, "application/json")],
                metrics_dashboard().to_string(),
            )
                .into_response()
        }
        "loki" => {
            if !metrics_authorized(state, headers, "loki") {
                return metrics_unauthorized();
            }
            loki_status(state)
        }
        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Metrics service not found",
        ),
    }
}

fn loki_status(state: &ServerAuthState) -> Response {
    let status = if let Some(loki) = &state.loki {
        loki.status()
    } else if state.metrics_config.loki.enabled {
        json!({
            "enabled": true,
            "state": "error",
            "queue_depth": 0,
            "last_success_at": null,
            "last_failure_code": "sink_unavailable"
        })
    } else {
        json!({
            "enabled": false,
            "state": "disabled",
            "queue_depth": 0,
            "last_success_at": null,
            "last_failure_code": null
        })
    };
    ([(header::CONTENT_TYPE, "application/json")], Json(status)).into_response()
}

fn metrics_authorized(state: &ServerAuthState, headers: &HeaderMap, service: &str) -> bool {
    if state.metrics_config.allow_unauthenticated {
        return true;
    }
    let expected = match service {
        "prometheus" => &state.metrics_tokens.prometheus,
        "grafana" => &state.metrics_tokens.grafana,
        "loki" => &state.metrics_tokens.loki_pull,
        _ => return false,
    };
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let authenticated = presented.is_some_and(|presented| {
        settings::valid_metrics_token(expected)
            && presented.len() == expected.len()
            && constant_time_eq(presented.as_bytes(), expected.as_bytes())
    });
    state
        .metrics
        .record_auth_attempt("metrics_token", authenticated);
    authenticated
}

fn metrics_unauthorized() -> Response {
    api_error(
        StatusCode::UNAUTHORIZED,
        "UNAUTHORIZED",
        "A valid metrics bearer token is required",
    )
}

fn metrics_dashboard() -> serde_json::Value {
    json!({
        "id": null,
        "uid": "casterm-metrics",
        "title": "CASTERM Metrics",
        "tags": ["casterm", "metrics"],
        "timezone": "browser",
        "schemaVersion": 42,
        "version": 1,
        "refresh": "30s",
        "time": {"from": "now-1h", "to": "now"},
        "templating": {"list": [{"name": "datasource", "type": "datasource", "query": "prometheus", "current": {"text": "Prometheus", "value": "${DS_PROMETHEUS}"}}]},
        "panels": [
            {"id": 1, "type": "timeseries", "title": "HTTP requests and errors", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "sum by (status) (rate(casterm_http_requests_total[5m]))", "refId": "A"}, {"expr": "sum(rate(casterm_http_requests_total{status=~\"5..\"}[5m]))", "refId": "B"}]},
            {"id": 2, "type": "timeseries", "title": "HTTP request duration", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "histogram_quantile(0.50, sum(rate(casterm_http_request_duration_seconds_bucket[5m])) by (le))", "refId": "A", "legendFormat": "p50"}, {"expr": "histogram_quantile(0.95, sum(rate(casterm_http_request_duration_seconds_bucket[5m])) by (le))", "refId": "B", "legendFormat": "p95"}, {"expr": "histogram_quantile(0.99, sum(rate(casterm_http_request_duration_seconds_bucket[5m])) by (le))", "refId": "C", "legendFormat": "p99"}]},
            {"id": 3, "type": "stat", "title": "Active HTTP requests", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "casterm_http_active_requests", "refId": "A"}]},
            {"id": 4, "type": "timeseries", "title": "HTTP request and response sizes", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "histogram_quantile(0.95, sum(rate(casterm_http_request_size_bytes_bucket[5m])) by (le))", "refId": "A", "legendFormat": "request p95"}, {"expr": "histogram_quantile(0.95, sum(rate(casterm_http_response_size_bytes_bucket[5m])) by (le))", "refId": "B", "legendFormat": "response p95"}]},
            {"id": 5, "type": "timeseries", "title": "Database query rate and latency", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "sum by (operation, table) (rate(casterm_db_queries_total[5m]))", "refId": "A"}, {"expr": "histogram_quantile(0.95, sum(rate(casterm_db_query_duration_seconds_bucket[5m])) by (le))", "refId": "B", "legendFormat": "p95 latency"}]},
            {"id": 6, "type": "timeseries", "title": "Database connections and errors", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "casterm_db_connections_open", "refId": "A", "legendFormat": "open"}, {"expr": "casterm_db_connections_in_use", "refId": "B", "legendFormat": "in use"}, {"expr": "sum by (error_type) (rate(casterm_db_errors_total[5m]))", "refId": "C", "legendFormat": "{{error_type}} errors"}]},
            {"id": 7, "type": "timeseries", "title": "Database write contention", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "rate(casterm_db_busy_total[5m])", "refId": "A", "legendFormat": "busy retries"}, {"expr": "histogram_quantile(0.95, sum(rate(casterm_db_write_wait_seconds_bucket[5m])) by (le))", "refId": "B", "legendFormat": "p95 wait"}]},
            {"id": 8, "type": "gauge", "title": "System CPU usage", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "casterm_system_cpu_usage_percent", "refId": "A"}]},
            {"id": 9, "type": "timeseries", "title": "System memory", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "casterm_system_memory_used_bytes", "refId": "A", "legendFormat": "used"}, {"expr": "casterm_system_memory_total_bytes", "refId": "B", "legendFormat": "total"}, {"expr": "casterm_system_memory_usage_percent", "refId": "C", "legendFormat": "usage percent"}]},
            {"id": 10, "type": "timeseries", "title": "Data disk usage", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "casterm_system_disk_used_bytes", "refId": "A", "legendFormat": "used"}, {"expr": "casterm_system_disk_total_bytes", "refId": "B", "legendFormat": "total"}, {"expr": "casterm_system_disk_usage_percent", "refId": "C", "legendFormat": "usage percent"}]},
            {"id": 11, "type": "timeseries", "title": "Authentication attempts", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "sum by (method, status) (rate(casterm_auth_attempts_total[5m]))", "refId": "A"}]},
            {"id": 12, "type": "stat", "title": "Active API tokens", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "casterm_api_tokens_active", "refId": "A"}]},
            {"id": 13, "type": "timeseries", "title": "Runtime and Loki queue", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "casterm_rust_async_tasks", "refId": "A", "legendFormat": "async tasks"}, {"expr": "rate(casterm_loki_dropped_events_total[5m])", "refId": "B", "legendFormat": "Loki dropped events/s"}]},
            {"id": 14, "type": "stat", "title": "Application uptime", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "casterm_app_uptime_seconds", "refId": "A"}]},
            {"id": 15, "type": "timeseries", "title": "Terminal instance activity", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "rate(casterm_instances_created_total[5m])", "refId": "A", "legendFormat": "created/s"}, {"expr": "rate(casterm_instances_closed_total[5m])", "refId": "B", "legendFormat": "closed/s"}]},
            {"id": 16, "type": "timeseries", "title": "Rate limit decisions", "datasource": {"type": "prometheus", "uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "sum by (limit, status) (rate(casterm_ratelimit_requests_total[5m]))", "refId": "A"}, {"expr": "sum by (limit) (rate(casterm_ratelimit_blocked_total[5m]))", "refId": "B", "legendFormat": "{{limit}} blocked/s"}]}
        ]
    })
}

async fn api_root_slash() -> Redirect {
    Redirect::permanent("/api/v1")
}

async fn recover_panic(request: Request<axum::body::Body>, next: Next) -> Response {
    let wants_json = request
        .headers()
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(accepts_explicit_json);
    match tokio::spawn(next.run(request)).await {
        Ok(response) => response,
        Err(_) => {
            tracing::error!("request task panic recovered");
            fallback_error(StatusCode::INTERNAL_SERVER_ERROR, wants_json)
        }
    }
}

fn accepts_explicit_json(accept: &str) -> bool {
    accept.split(',').any(|media_type| {
        let media_type = media_type.split(';').next().unwrap_or("").trim();
        media_type.eq_ignore_ascii_case("application/json")
    })
}

fn fallback_error(status: StatusCode, wants_json: bool) -> Response {
    if wants_json {
        return (
            status,
            [(header::CONTENT_TYPE, "application/json")],
            format!(
                "{{\"ok\":false,\"error\":\"SERVER_ERROR\",\"message\":\"{}\"}}",
                status.canonical_reason().unwrap_or("Internal Server Error")
            ),
        )
            .into_response();
    }
    pages::error_page(
        status,
        &status.as_u16().to_string(),
        status.canonical_reason().unwrap_or("Internal Server Error"),
    )
}

async fn server_home() -> Redirect {
    Redirect::permanent("/server/about")
}

async fn health_page(
    State(state): State<ServerAuthState>,
    Extension(locale): Extension<i18n::Locale>,
    headers: HeaderMap,
) -> Response {
    let maintenance = state.maintenance.lock().await.clone();
    pages::health_page(
        headers,
        state.token_valid.load(Ordering::Relaxed),
        maintenance.map(maintenance_view),
        locale,
    )
    .await
}

async fn health_api(
    State(state): State<ServerAuthState>,
    Extension(locale): Extension<i18n::Locale>,
) -> Response {
    let maintenance = state.maintenance.lock().await.clone();
    pages::health_api(
        state.token_valid.load(Ordering::Relaxed),
        maintenance.map(maintenance_view),
        locale,
    )
    .await
}

async fn health_text_api(
    State(state): State<ServerAuthState>,
    Extension(locale): Extension<i18n::Locale>,
) -> Response {
    let maintenance = state.maintenance.lock().await.clone();
    let maintenance = maintenance.map(maintenance_view);
    let mut response = pages::health_text(
        state.token_valid.load(Ordering::Relaxed),
        maintenance.clone(),
        locale,
    );
    if maintenance.is_some() {
        set_health_maintenance_headers(&mut response);
    }
    response
}

fn set_health_maintenance_headers(response: &mut Response) {
    *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    response
        .headers_mut()
        .insert("x-maintenance-mode", HeaderValue::from_static("true"));
    response.headers_mut().insert(
        "x-maintenance-reason",
        HeaderValue::from_static("database_connection"),
    );
}

fn maintenance_view(status: MaintenanceStatus) -> pages::HealthMaintenance {
    pages::HealthMaintenance {
        since: format_utc(status.since),
        attempts: status.attempts,
        last_attempt: status.last_attempt.map(format_utc),
        next_attempt: status.last_attempt.map(|attempt| format_utc(attempt + 30)),
    }
}

fn format_utc(timestamp: u64) -> String {
    let days = timestamp / 86_400;
    let seconds = timestamp % 86_400;
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3_600,
        seconds % 3_600 / 60,
        seconds % 60
    )
}

async fn login_page(State(state): State<ServerAuthState>) -> Response {
    let issued_at = unix_now();
    state
        .login_challenges
        .lock()
        .await
        .retain(|_, created_at| issued_at.saturating_sub(*created_at) <= 300);
    let challenge = match random_hex(32) {
        Ok(value) => value,
        Err(_) => return pages::login_error("Unable to start a sign-in session").into_response(),
    };
    state
        .login_challenges
        .lock()
        .await
        .insert(challenge.clone(), issued_at);
    let mut response = pages::login_page(&challenge);
    let cookie = format!(
        "casterm_login_csrf={challenge}; Path=/server/auth/login; HttpOnly; SameSite=Strict; Max-Age=300"
    );
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

#[derive(Deserialize)]
struct LoginForm {
    token: String,
    csrf_token: String,
}

async fn login(
    State(state): State<ServerAuthState>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    if state.maintenance.lock().await.is_some() {
        return maintenance_error(&headers, false);
    }
    let challenge_cookie = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| cookie_value(value, "casterm_login_csrf"));
    let challenge = state.login_challenges.lock().await.remove(&form.csrf_token);
    let challenge_valid = challenge_cookie
        .is_some_and(|cookie| constant_time_eq(cookie.as_bytes(), form.csrf_token.as_bytes()))
        && challenge.is_some_and(|issued| unix_now().saturating_sub(issued) <= 300);
    if !challenge_valid {
        return (
            StatusCode::UNAUTHORIZED,
            pages::login_error("Sign-in failed. Check the token and try again."),
        )
            .into_response();
    }
    let authentication = state.users.authenticate_token(&form.token).await;
    state
        .metrics
        .record_auth_attempt("system_user_token", matches!(&authentication, Ok(Some(_))));
    let identity = match authentication {
        Ok(Some(identity)) => identity,
        _ => {
            return (
                StatusCode::UNAUTHORIZED,
                pages::login_error("Sign-in failed. Check the token and try again."),
            )
                .into_response();
        }
    };
    let session_id = match random_hex(32) {
        Ok(value) => value,
        Err(_) => return pages::login_error("Unable to create a sign-in session").into_response(),
    };
    let csrf_token = match random_hex(32) {
        Ok(value) => value,
        Err(_) => return pages::login_error("Unable to create a sign-in session").into_response(),
    };
    let mut sessions = state.sessions.lock().await;
    sessions.retain(|_, session| session_is_fresh(session));
    sessions.insert(
        session_id.clone(),
        BrowserSession {
            identity,
            csrf_token,
            created_at: unix_now(),
        },
    );
    drop(sessions);
    let cookie =
        format!("casterm_session={session_id}; Path=/; HttpOnly; SameSite=Strict; Max-Age=43200");
    let mut response = Redirect::to("/instances").into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_static(
            "casterm_login_csrf=; Path=/server/auth/login; HttpOnly; SameSite=Strict; Max-Age=0",
        ),
    );
    response
}

#[derive(Deserialize)]
struct CsrfForm {
    csrf_token: String,
}

async fn logout(
    State(state): State<ServerAuthState>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let Some(session_id) = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| cookie_value(value, "casterm_session"))
    else {
        return Redirect::to("/server/auth/login").into_response();
    };
    let mut sessions = state.sessions.lock().await;
    let valid = sessions.get(session_id).is_some_and(|session| {
        session_is_fresh(session)
            && constant_time_eq(session.csrf_token.as_bytes(), form.csrf_token.as_bytes())
    });
    if !valid {
        return request_error(
            &headers,
            false,
            StatusCode::FORBIDDEN,
            "CSRF_FAILED",
            "The request could not be verified",
        );
    }
    let session = sessions.remove(session_id);
    drop(sessions);
    if let Some(session) = session {
        let users = Arc::clone(&state.users);
        let result =
            tokio::task::spawn_blocking(move || users.close_relay(&session.identity)).await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::warn!("failed to close the user's relay during logout");
        }
    }
    let mut response = Redirect::to("/server/auth/login").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("casterm_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"),
    );
    response
}

async fn instances_page(State(state): State<ServerAuthState>, headers: HeaderMap) -> Response {
    let Some(identity) = request_identity(&state, &headers, true).await else {
        return Redirect::to("/server/auth/login").into_response();
    };
    let csrf = session_csrf(&state, &headers).await;
    match instance_service(&state, &identity) {
        Ok(service) => match tokio::task::spawn_blocking(move || service.list()).await {
            Ok(Ok(records)) => pages::instances_page(records, csrf, headers.clone()).await,
            _ => request_error(
                &headers,
                false,
                StatusCode::SERVICE_UNAVAILABLE,
                "INSTANCE_REGISTRY_UNAVAILABLE",
                "Instance registry is unavailable",
            ),
        },
        Err(_) => request_error(
            &headers,
            false,
            StatusCode::SERVICE_UNAVAILABLE,
            "INSTANCE_REGISTRY_UNAVAILABLE",
            "Instance registry is unavailable",
        ),
    }
}

async fn instances_api(State(state): State<ServerAuthState>, headers: HeaderMap) -> Response {
    let Some(identity) = request_identity(&state, &headers, false).await else {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "AUTH_REQUIRED",
            "Authentication required",
        );
    };
    let service = match instance_service(&state, &identity) {
        Ok(service) => service,
        Err(_) => {
            return api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "INSTANCE_REGISTRY_UNAVAILABLE",
                "Instance registry is unavailable",
            );
        }
    };
    match tokio::task::spawn_blocking(move || service.list()).await {
        Ok(Ok(instances)) => {
            Json(json!({"ok": true, "data": {"instances": instances}})).into_response()
        }
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "INSTANCE_REGISTRY_UNAVAILABLE",
            "Instance registry is unavailable",
        ),
    }
}

async fn request_identity(
    state: &ServerAuthState,
    headers: &HeaderMap,
    allow_session_cookie: bool,
) -> Option<SystemUserIdentity> {
    if let Some(token) = bearer_token(headers) {
        let identity = state.users.authenticate_token(token).await.ok().flatten();
        state
            .metrics
            .record_auth_attempt("api_token", identity.is_some());
        return identity;
    }
    if !allow_session_cookie {
        return None;
    }
    let session_id = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| cookie_value(value, "casterm_session"))?;
    state
        .sessions
        .lock()
        .await
        .get(session_id)
        .filter(|session| session_is_fresh(session))
        .map(|session| session.identity.clone())
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let authorization = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = authorization.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("Bearer")
        && !token.is_empty()
        && !token.bytes().any(|byte| byte.is_ascii_whitespace()))
    .then_some(token)
}

fn instance_service(
    state: &ServerAuthState,
    identity: &SystemUserIdentity,
) -> std::result::Result<Arc<dyn InstanceService>, ()> {
    state.users.instance_service(identity).map_err(|_| ())
}

async fn valid_csrf(state: &ServerAuthState, headers: &HeaderMap, supplied: &str) -> bool {
    session_csrf(state, headers)
        .await
        .is_some_and(|expected| constant_time_eq(expected.as_bytes(), supplied.as_bytes()))
}

fn valid_instance_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn same_origin(headers: &HeaderMap, resolver: &url::UrlResolver) -> bool {
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    resolver.is_own_origin(origin)
}

#[derive(Deserialize)]
struct InstanceNameForm {
    name: Option<String>,
    csrf_token: String,
}

#[derive(Deserialize)]
struct InstanceNameRequest {
    name: Option<String>,
}

async fn create_instance_page(
    State(state): State<ServerAuthState>,
    headers: HeaderMap,
    Form(form): Form<InstanceNameForm>,
) -> Response {
    let Some(identity) = request_identity(&state, &headers, true).await else {
        return Redirect::to("/server/auth/login").into_response();
    };
    if !valid_csrf(&state, &headers, &form.csrf_token).await {
        return request_error(
            &headers,
            false,
            StatusCode::FORBIDDEN,
            "CSRF_FAILED",
            "The request could not be verified",
        );
    }
    if form
        .name
        .as_deref()
        .is_some_and(|name| !valid_instance_name(name))
    {
        return request_error(
            &headers,
            false,
            StatusCode::UNPROCESSABLE_ENTITY,
            "VALIDATION_FAILED",
            "Instance name is invalid",
        );
    }
    let service = match instance_service(&state, &identity) {
        Ok(service) => service,
        Err(_) => {
            return request_error(
                &headers,
                false,
                StatusCode::SERVICE_UNAVAILABLE,
                "INSTANCE_REGISTRY_UNAVAILABLE",
                "Instance registry is unavailable",
            );
        }
    };
    let name = form.name;
    match tokio::task::spawn_blocking(move || service.create(name.as_deref())).await {
        Ok(Ok(instance)) => {
            metrics::MetricsRuntime::global_instance_created();
            Redirect::to(&format!("/terminal/{}", instance.name)).into_response()
        }
        _ => request_error(
            &headers,
            false,
            StatusCode::SERVICE_UNAVAILABLE,
            "INSTANCE_CREATE_FAILED",
            "The instance could not be started",
        ),
    }
}

async fn create_instance_api(
    State(state): State<ServerAuthState>,
    headers: HeaderMap,
    Json(form): Json<InstanceNameRequest>,
) -> Response {
    let Some(identity) = request_identity(&state, &headers, false).await else {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "AUTH_REQUIRED",
            "Authentication required",
        );
    };
    if form
        .name
        .as_deref()
        .is_some_and(|name| !valid_instance_name(name))
    {
        return api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "VALIDATION_FAILED",
            "Instance name is invalid",
        );
    }
    let service = match instance_service(&state, &identity) {
        Ok(service) => service,
        Err(_) => {
            return api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "INSTANCE_REGISTRY_UNAVAILABLE",
                "Instance registry is unavailable",
            );
        }
    };
    let name = form.name;
    match tokio::task::spawn_blocking(move || service.create(name.as_deref())).await {
        Ok(Ok(instance)) => {
            metrics::MetricsRuntime::global_instance_created();
            (
                StatusCode::CREATED,
                Json(json!({"ok": true, "data": {"instance": instance}})),
            )
                .into_response()
        }
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "INSTANCE_CREATE_FAILED",
            "The instance could not be started",
        ),
    }
}

async fn close_instance_page(
    State(state): State<ServerAuthState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let Some(identity) = request_identity(&state, &headers, true).await else {
        return Redirect::to("/server/auth/login").into_response();
    };
    if !valid_csrf(&state, &headers, &form.csrf_token).await {
        return request_error(
            &headers,
            false,
            StatusCode::FORBIDDEN,
            "CSRF_FAILED",
            "The request could not be verified",
        );
    }
    if !valid_instance_name(&name) {
        return request_error(
            &headers,
            false,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Instance not found",
        );
    }
    let service = match instance_service(&state, &identity) {
        Ok(service) => service,
        Err(_) => {
            return request_error(
                &headers,
                false,
                StatusCode::SERVICE_UNAVAILABLE,
                "INSTANCE_REGISTRY_UNAVAILABLE",
                "Instance registry is unavailable",
            );
        }
    };
    match tokio::task::spawn_blocking(move || service.close(&name)).await {
        Ok(Ok(())) => {
            metrics::MetricsRuntime::global_instance_closed();
            Redirect::to("/instances").into_response()
        }
        _ => request_error(
            &headers,
            false,
            StatusCode::SERVICE_UNAVAILABLE,
            "INSTANCE_CLOSE_FAILED",
            "The instance could not be closed",
        ),
    }
}

async fn close_instance_api(
    State(state): State<ServerAuthState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(identity) = request_identity(&state, &headers, false).await else {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "AUTH_REQUIRED",
            "Authentication required",
        );
    };
    if !valid_instance_name(&name) {
        return api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Instance not found");
    }
    let service = match instance_service(&state, &identity) {
        Ok(service) => service,
        Err(_) => {
            return api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "INSTANCE_REGISTRY_UNAVAILABLE",
                "Instance registry is unavailable",
            );
        }
    };
    match tokio::task::spawn_blocking(move || service.close(&name)).await {
        Ok(Ok(())) => {
            metrics::MetricsRuntime::global_instance_closed();
            Json(json!({"ok": true, "data": {"closed": true}})).into_response()
        }
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "INSTANCE_CLOSE_FAILED",
            "The instance could not be closed",
        ),
    }
}

async fn terminal_page(Path(name): Path<String>, headers: HeaderMap) -> Response {
    if !valid_instance_name(&name) {
        return request_error(
            &headers,
            false,
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Instance not found",
        );
    }
    pages::terminal_page(&name, &headers)
}

#[derive(Deserialize)]
struct WebSocketQuery {
    instance: Option<String>,
}

async fn websocket_upgrade(
    State(state): State<ServerAuthState>,
    headers: HeaderMap,
    Query(query): Query<WebSocketQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers, &state.url_resolver) {
        return api_error(
            StatusCode::FORBIDDEN,
            "ORIGIN_REJECTED",
            "WebSocket origin is not allowed",
        );
    }
    let Some(identity) = request_identity(&state, &headers, true).await else {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "AUTH_REQUIRED",
            "Authentication required",
        );
    };
    let Some(instance) = query.instance else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_INSTANCE",
            "An instance name is required",
        );
    };
    if !valid_instance_name(&instance) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_INSTANCE",
            "Instance name is invalid",
        );
    }
    let service = match instance_service(&state, &identity) {
        Ok(service) => service,
        Err(_) => {
            return api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "INSTANCE_REGISTRY_UNAVAILABLE",
                "Instance registry is unavailable",
            );
        }
    };
    upgrade
        .on_upgrade(move |socket| websocket::serve(socket, service, instance))
        .into_response()
}

async fn request_id(request: Request<axum::body::Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    if let Ok(value) =
        HeaderValue::from_str(&random_hex(16).unwrap_or_else(|_| "unavailable".into()))
    {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}

async fn security_headers(request: Request<axum::body::Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'; object-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'"),
    );
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

async fn authenticate(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if path.starts_with("/debug/") {
        if !state.debug_enabled {
            return api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Not found");
        }
        if !operator_token_authorized(&state, request.headers()) {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "AUTH_REQUIRED",
                "Operator authentication required",
            );
        }
        return next.run(request).await;
    }
    if !is_registered_path(path) {
        return next.run(request).await;
    }
    if is_public_path(path) {
        return next.run(request).await;
    }
    if state.maintenance.lock().await.is_some() {
        return maintenance_error(request.headers(), path.starts_with("/api/"));
    }
    let bearer_token = bearer_token(request.headers());
    let bearer = if let Some(token) = bearer_token {
        token.starts_with("sys_")
            && state
                .users
                .authenticate_token(token)
                .await
                .ok()
                .flatten()
                .is_some()
    } else {
        false
    };
    let cookie_session = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| cookie_value(value, "casterm_session"));
    let session = if let Some(session_id) = cookie_session {
        let mut sessions = state.sessions.lock().await;
        sessions.retain(|_, session| session_is_fresh(session));
        sessions.contains_key(session_id)
    } else {
        false
    };
    if bearer || session {
        next.run(request).await
    } else if path.starts_with("/api/") || request.method() != Method::GET {
        request_error(
            request.headers(),
            path.starts_with("/api/"),
            StatusCode::UNAUTHORIZED,
            "AUTH_REQUIRED",
            "Authentication required",
        )
    } else {
        Redirect::to("/server/auth/login").into_response()
    }
}

fn operator_token_authorized(state: &ServerAuthState, headers: &HeaderMap) -> bool {
    if !state.token_valid.load(Ordering::Relaxed)
        || !settings::valid_operator_token(&state.operator_token)
    {
        return false;
    }
    bearer_token(headers).is_some_and(|presented| {
        presented.len() == state.operator_token.len()
            && constant_time_eq(presented.as_bytes(), state.operator_token.as_bytes())
    })
}

fn is_registered_path(path: &str) -> bool {
    matches!(
        path,
        "/" | "/server"
            | "/server/about"
            | "/server/help"
            | "/server/help/mcp"
            | "/server/privacy"
            | "/server/terms"
            | "/server/dpo"
            | "/server/healthz"
            | "/healthz"
            | "/server/auth/login"
            | "/server/auth/logout"
            | "/instances"
            | "/ws"
            | "/api/v1/instances"
            | "/api/v1/server/about"
            | "/api/v1/server/help"
            | "/api/v1/server/help/mcp"
            | "/api/v1/server/privacy"
            | "/api/v1/server/terms"
            | "/api/v1/server/dpo"
            | "/api/v1/server/healthz"
            | "/api/v1/server/healthz.txt"
            | "/api/v1"
            | "/api/v1/"
            | "/api/autodiscover"
            | "/api/healthz"
            | "/static/css/common.css"
            | "/static/css/components.css"
            | "/static/css/public.css"
            | "/static/js/app.js"
            | "/manifest.webmanifest"
            | "/service-worker.js"
    ) || path
        .strip_prefix("/instances/")
        .is_some_and(|name| name.strip_suffix("/close").is_some_and(valid_instance_name))
        || path
            .strip_prefix("/terminal/")
            .is_some_and(valid_instance_name)
        || path
            .strip_prefix("/api/v1/instances/")
            .is_some_and(valid_instance_name)
        || [
            "/server/metrics",
            "/api/v1/server/metrics",
            "/api/metrics",
            "/metrics",
        ]
        .iter()
        .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
}

fn is_public_path(path: &str) -> bool {
    matches!(
        path,
        "/" | "/server"
            | "/server/about"
            | "/server/help"
            | "/server/help/mcp"
            | "/server/privacy"
            | "/server/terms"
            | "/server/dpo"
            | "/server/healthz"
            | "/healthz"
            | "/server/auth/login"
            | "/manifest.webmanifest"
            | "/service-worker.js"
            | "/static/css/common.css"
            | "/static/css/components.css"
            | "/static/css/public.css"
            | "/static/js/app.js"
            | "/api/v1/server/about"
            | "/api/v1/server/help"
            | "/api/v1/server/help/mcp"
            | "/api/v1/server/privacy"
            | "/api/v1/server/terms"
            | "/api/v1/server/dpo"
            | "/api/v1/server/healthz"
            | "/api/v1/server/healthz.txt"
            | "/api/v1"
            | "/api/autodiscover"
            | "/api/healthz"
    ) || [
        "/server/metrics",
        "/api/v1/server/metrics",
        "/api/metrics",
        "/metrics",
    ]
    .iter()
    .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
}

async fn path_security(mut request: Request<axum::body::Body>, next: Next) -> Response {
    let original = request.uri().path();
    if original.len() > 2048
        || original.contains("..")
        || original.contains('\\')
        || original.to_ascii_lowercase().contains("%2e")
        || original.to_ascii_lowercase().contains("%2f")
    {
        return request_error(
            request.headers(),
            original.starts_with("/api/"),
            StatusCode::BAD_REQUEST,
            "INVALID_PATH",
            "Invalid request path",
        );
    }
    let mut normalized = String::from("/");
    for segment in original.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if normalized.len() > 1 {
            normalized.push('/');
        }
        normalized.push_str(segment);
    }
    if original != "/" && original.ends_with('/') && !normalized.ends_with('/') {
        let status = if request.method() == Method::GET || request.method() == Method::HEAD {
            StatusCode::MOVED_PERMANENTLY
        } else {
            StatusCode::PERMANENT_REDIRECT
        };
        let location = match request.uri().query() {
            Some(query) => format!("{normalized}?{query}"),
            None => normalized,
        };
        return (status, [(header::LOCATION, location)]).into_response();
    }
    let normalized = request
        .uri()
        .query()
        .map_or(normalized.clone(), |query| format!("{normalized}?{query}"));
    let parsed_uri = match normalized.parse() {
        Ok(uri) => uri,
        Err(_) => {
            return request_error(
                request.headers(),
                normalized.starts_with("/api/"),
                StatusCode::BAD_REQUEST,
                "INVALID_PATH",
                "Invalid request path",
            );
        }
    };
    *request.uri_mut() = parsed_uri;
    next.run(request).await
}

fn api_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "ok": false,
            "error": code,
            "message": message
        })),
    )
        .into_response()
}

fn request_error(
    headers: &HeaderMap,
    api_route: bool,
    status: StatusCode,
    code: &str,
    message: &str,
) -> Response {
    let wants_json = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(accepts_explicit_json);
    if api_route || wants_json {
        api_error(status, code, message)
    } else {
        pages::error_page_localized(status, code, message, i18n::resolve(headers, None).0)
    }
}

fn maintenance_error(headers: &HeaderMap, api_route: bool) -> Response {
    let mut response = request_error(
        headers,
        api_route,
        StatusCode::SERVICE_UNAVAILABLE,
        "MAINTENANCE",
        "Service unavailable",
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    response
        .headers_mut()
        .insert("x-maintenance-mode", HeaderValue::from_static("true"));
    response.headers_mut().insert(
        "x-maintenance-reason",
        HeaderValue::from_static("database_connection"),
    );
    response
}

async fn session_csrf(state: &ServerAuthState, headers: &HeaderMap) -> Option<String> {
    let session_id = headers
        .get(header::COOKIE)?
        .to_str()
        .ok()
        .and_then(|value| cookie_value(value, "casterm_session"))?;
    let sessions = state.sessions.lock().await;
    sessions
        .get(session_id)
        .filter(|session| session_is_fresh(session))
        .map(|session| session.csrf_token.clone())
}

fn cookie_value<'a>(cookies: &'a str, name: &str) -> Option<&'a str> {
    cookies.split(';').find_map(|entry| {
        let (key, value) = entry.trim().split_once('=')?;
        (key == name).then_some(value)
    })
}

fn session_is_fresh(session: &BrowserSession) -> bool {
    unix_now().saturating_sub(session.created_at) < Duration::from_secs(12 * 60 * 60).as_secs()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn random_hex(size: usize) -> std::io::Result<String> {
    let mut bytes = vec![0; size];
    getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(size * 2);
    for byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(encoded)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use std::{future::Future, pin::Pin, sync::Mutex as StdMutex};
    use tower::ServiceExt;

    #[cfg(unix)]
    #[test]
    fn pid_guard_creates_private_file_and_removes_it_on_drop() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("server.pid");
        write_pid_file(&path).expect("PID file should be created");
        let guard = PidFileGuard {
            path: Some(path.clone()),
        };
        assert_eq!(
            fs::read_to_string(&path)
                .expect("PID file should be readable")
                .trim(),
            std::process::id().to_string()
        );
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path)
                .expect("PID metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        drop(guard);
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn pid_guard_rejects_an_existing_server_process() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("server.pid");
        fs::write(&path, std::process::id().to_string()).expect("PID fixture");
        assert!(write_pid_file(&path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn pid_writer_replaces_a_stale_pid() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("server.pid");
        fs::write(&path, "4294967295\n").expect("stale PID fixture");
        write_pid_file(&path).expect("stale PID should be replaced");
        assert_eq!(
            fs::read_to_string(path).expect("replacement PID").trim(),
            std::process::id().to_string()
        );
    }

    const PROJECT_IDEA: &str = include_str!("../../IDEA.md");

    fn test_router() -> Router {
        test_router_with_users(Arc::new(identity::UnavailableSystemUserAccess))
    }

    fn test_router_with_users(users: Arc<dyn identity::SystemUserAccess>) -> Router {
        test_router_with_users_and_baseurl(users, "/")
    }

    fn test_router_with_users_and_baseurl(
        users: Arc<dyn identity::SystemUserAccess>,
        baseurl: &str,
    ) -> Router {
        test_router_with_sitemap_limit(users, baseurl, 50_000, false)
    }

    fn test_router_with_sitemap_limit(
        users: Arc<dyn identity::SystemUserAccess>,
        baseurl: &str,
        max_urls: usize,
        debug_enabled: bool,
    ) -> Router {
        let url_resolver = url::UrlResolver::new(
            SocketAddr::from(([127, 0, 0, 1], 80)),
            Vec::new(),
            &settings::UrlDetectionSection::default(),
            baseurl.into(),
        );
        url_resolver.seed_learned("example.com".into(), None);
        server_router(ServerAuthState {
            debug_enabled,
            operator_token: "adm_0123456789ABCDEFGHIJKLMNOPQRSTUV".into(),
            debug_settings: settings::ServerSettings::default(),
            token_valid: Arc::new(AtomicBool::new(true)),
            users,
            sessions: Arc::default(),
            login_challenges: Arc::default(),
            maintenance: Arc::new(Mutex::new(None)),
            root_health_enabled: false,
            metrics_config: settings::MetricsSection::default(),
            security_report_url: settings::WebSecuritySection::default().report_url,
            security_email: settings::ContactSecuritySection::default().email,
            security_expires: settings::WebSecuritySection::default().expires,
            security_policy: settings::WebSecuritySection::default().policy,
            llms: settings::WebLlmsSection::default(),
            robots: settings::WebRobotsSection::default(),
            sitemap: settings::SitemapSection {
                max_urls,
                ..settings::SitemapSection::default()
            },
            url_resolver,
            database: Arc::new(Mutex::new(None)),
            metrics_tokens: settings::MetricsTokens {
                prometheus: "mtr_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                grafana: "mtr_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                loki_pull: "mtr_cccccccccccccccccccccccccccccccc".into(),
                loki_push: String::new(),
            },
            metrics: Arc::new(
                metrics::MetricsRuntime::new(&settings::MetricsSection::default())
                    .expect("test metrics registry"),
            ),
            loki: None,
        })
    }

    #[tokio::test]
    async fn debug_error_page_requires_debug_mode_and_operator_token() {
        let disabled = test_router()
            .oneshot(
                Request::builder()
                    .uri("/debug/error500")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(disabled.status(), StatusCode::NOT_FOUND);

        let router = test_router_with_sitemap_limit(
            Arc::new(identity::UnavailableSystemUserAccess),
            "/",
            50_000,
            true,
        );
        let missing_token = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/debug/error500")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing_token.status(), StatusCode::UNAUTHORIZED);

        let wrong_token = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/debug/error500")
                    .header(header::AUTHORIZATION, "Bearer adm_not-the-configured-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong_token.status(), StatusCode::UNAUTHORIZED);

        let response = router
            .oneshot(
                Request::builder()
                    .uri("/debug/error500")
                    .header(
                        header::AUTHORIZATION,
                        "Bearer adm_0123456789ABCDEFGHIJKLMNOPQRSTUV",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn fallback_error_uses_the_public_theme_and_json_envelope() {
        let response = fallback_error(StatusCode::INTERNAL_SERVER_ERROR, false);
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        let html = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = String::from_utf8(html.to_vec()).unwrap();
        assert!(html.contains("/static/css/common.css"));
        assert!(html.contains("<h2>500</h2>"));
        assert!(html.contains("href=\"/\""));
        assert!(!html.contains("stack backtrace"));

        let response = fallback_error(StatusCode::INTERNAL_SERVER_ERROR, true);
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["ok"], false);
        assert_eq!(body["error"], "SERVER_ERROR");
        assert!(body.get("status").is_none());
    }

    #[tokio::test]
    async fn debug_diagnostics_require_operator_token_and_redact_configuration() {
        let router = test_router_with_sitemap_limit(
            Arc::new(identity::UnavailableSystemUserAccess),
            "/",
            50_000,
            true,
        );
        for path in [
            "/debug/vars",
            "/debug/config",
            "/debug/routes",
            "/debug/cache",
            "/debug/db",
            "/debug/scheduler",
            "/debug/memory",
            "/debug/tasks",
        ] {
            let response = router
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
        }

        let response = router
            .oneshot(
                Request::builder()
                    .uri("/debug/config")
                    .header(
                        header::AUTHORIZATION,
                        "Bearer adm_0123456789ABCDEFGHIJKLMNOPQRSTUV",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let config: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(config.get("token").is_none());
        assert!(config.get("database_token").is_none());

        let router = test_router_with_sitemap_limit(
            Arc::new(identity::UnavailableSystemUserAccess),
            "/",
            50_000,
            true,
        );
        for path in [
            "/debug/vars",
            "/debug/config",
            "/debug/routes",
            "/debug/cache",
            "/debug/db",
            "/debug/scheduler",
            "/debug/memory",
            "/debug/tasks",
        ] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header(
                            header::AUTHORIZATION,
                            "Bearer adm_0123456789ABCDEFGHIJKLMNOPQRSTUV",
                        )
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }

        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/debug/vars")
                    .header(
                        header::AUTHORIZATION,
                        "Bearer adm_0123456789ABCDEFGHIJKLMNOPQRSTUV",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let vars: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(vars["binary"].as_str().is_some_and(|name| !name.is_empty()));
        assert!(
            !vars
                .to_string()
                .contains("adm_0123456789ABCDEFGHIJKLMNOPQRSTUV")
        );

        let response = router
            .oneshot(
                Request::builder()
                    .uri("/debug/routes")
                    .header(
                        header::AUTHORIZATION,
                        "Bearer adm_0123456789ABCDEFGHIJKLMNOPQRSTUV",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let routes: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(routes["routes"].as_array().unwrap().len() >= 50);
        assert!(routes["routes"].to_string().contains("/api/v1/instances"));
        assert!(
            routes["routes"]
                .to_string()
                .contains("/sitemap-{number}.xml")
        );
    }

    #[test]
    fn debug_config_redaction_covers_nested_secret_names() {
        let mut config = json!({
            "server": {"token": "private-value"},
            "database": {"password": "other-private-value"},
            "integration": {"api_key": "api-private-value", "encryption_key": "cipher-private-value"},
            "visible": "kept"
        });
        redact_debug_config(&mut config);
        assert_eq!(config["server"]["token"], "[REDACTED]");
        assert_eq!(config["database"]["password"], "[REDACTED]");
        assert_eq!(config["integration"]["api_key"], "[REDACTED]");
        assert_eq!(config["integration"]["encryption_key"], "[REDACTED]");
        assert_eq!(config["visible"], "kept");
    }

    #[tokio::test]
    async fn security_txt_is_public_and_supports_get_and_head_only() {
        let response = test_router()
            .oneshot(
                Request::builder()
                    .uri("/.well-known/security.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );

        let response = test_router()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri("/.well-known/security.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .len(),
            0
        );
    }

    #[tokio::test]
    async fn llms_well_known_resource_is_public_at_both_paths_and_supports_head() {
        for path in ["/.well-known/llms.txt", "/llms.txt"] {
            let response = test_router()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "text/plain; charset=utf-8"
            );
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let text = std::str::from_utf8(&body).unwrap();
            assert!(text.starts_with("# CASTERM\n> Modern terminal emulator"));
            assert!(text.contains("GET /api/v1/server/healthz"));
        }

        let response = test_router()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri("/.well-known/llms.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .len(),
            0
        );
    }

    #[tokio::test]
    async fn sitemap_splits_pages_and_rejects_nonexistent_children() {
        let router = test_router_with_sitemap_limit(
            Arc::new(identity::UnavailableSystemUserAccess),
            "/",
            3,
            false,
        );
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sitemap.xml")
                    .header(header::HOST, "example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let index = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let index = std::str::from_utf8(&index).unwrap();
        assert!(index.contains("<sitemapindex"), "{index}");
        assert_eq!(index.matches("<sitemap><loc>").count(), 4);

        let image_sitemap = pages::sitemap_xml(
            &[pages::SitemapEntry {
                location: "https://example.com/page".into(),
                lastmod: Some("2026-12-29T00:00:00Z".into()),
                changefreq: "weekly",
                priority: "0.8",
                image_urls: vec![
                    "https://example.com/image.png".into(),
                    "http://example.com/insecure.png".into(),
                ],
            }],
            true,
        );
        let image_sitemap = axum::body::to_bytes(image_sitemap.into_body(), usize::MAX)
            .await
            .unwrap();
        let image_sitemap = std::str::from_utf8(&image_sitemap).unwrap();
        assert!(
            image_sitemap
                .contains("xmlns:image=\"http://www.google.com/schemas/sitemap-image/1.1\"")
        );
        assert!(image_sitemap.contains("<image:loc>https://example.com/image.png</image:loc>"));
        assert!(!image_sitemap.contains("http://example.com/insecure.png"));

        for (number, expected_urls) in [("1", 3), ("2", 3), ("3", 3), ("4", 1)] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/sitemap-{number}.xml"))
                        .header(header::HOST, "example.com")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let document = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let document = std::str::from_utf8(&document).unwrap();
            assert!(document.contains("<urlset"));
            assert_eq!(document.matches("<url>").count(), expected_urls);
        }

        for path in ["/sitemap-0.xml", "/sitemap-5.xml", "/sitemap-abc.xml"] {
            let response = router
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }

        for path in ["/sitemap.xml", "/sitemap-1.xml"] {
            let get = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header(header::HOST, "example.com")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let head = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::HEAD)
                        .uri(path)
                        .header(header::HOST, "example.com")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(head.status(), get.status());
            assert_eq!(
                head.headers()[header::CONTENT_TYPE],
                get.headers()[header::CONTENT_TYPE]
            );
            assert!(
                axum::body::to_bytes(head.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[tokio::test]
    async fn robots_and_sitemap_are_public_and_use_fixed_formats() {
        let response = test_router()
            .oneshot(
                Request::builder()
                    .uri("/robots.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let robots = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let robots = std::str::from_utf8(&robots).unwrap();
        assert!(robots.starts_with("User-agent: *\nAllow: /\nAllow: /api\n"));

        let response = test_router()
            .oneshot(
                Request::builder()
                    .uri("/sitemap.xml")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/xml; charset=utf-8"
        );
        let sitemap = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let sitemap = std::str::from_utf8(&sitemap).unwrap();
        assert!(sitemap.starts_with("<?xml version=\"1.0\""));
        assert!(sitemap.contains("<urlset"));
        assert!(!sitemap.contains("/api/v1/"));

        let response = test_router()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri("/sitemap.xml")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .len(),
            0
        );
    }

    #[derive(Default)]
    struct TestInstanceService(StdMutex<Vec<crate::app::instance_service::InstanceRecord>>);

    impl crate::app::instance_service::InstanceService for TestInstanceService {
        fn list(&self) -> Result<Vec<crate::app::instance_service::InstanceRecord>> {
            self.0
                .lock()
                .map(|records| records.clone())
                .map_err(|_| CastermError::Session("test instance lock is poisoned".into()))
        }

        fn create(
            &self,
            name: Option<&str>,
        ) -> Result<crate::app::instance_service::InstanceRecord> {
            let name = name.unwrap_or("generated").to_owned();
            let record = test_instance_record(name);
            self.0
                .lock()
                .map_err(|_| CastermError::Session("test instance lock is poisoned".into()))?
                .push(record.clone());
            Ok(record)
        }

        fn close(&self, name: &str) -> Result<()> {
            let mut records = self
                .0
                .lock()
                .map_err(|_| CastermError::Session("test instance lock is poisoned".into()))?;
            records.retain(|record| record.name != name);
            Ok(())
        }

        fn attach(
            &self,
            _name: &str,
            _cols: u16,
            _rows: u16,
        ) -> Result<Box<dyn crate::app::instance_service::InstanceStream>> {
            Err(CastermError::Session("test stream is unavailable".into()))
        }
    }

    fn test_instance_record(name: String) -> crate::app::instance_service::InstanceRecord {
        crate::app::instance_service::InstanceRecord {
            name,
            surface: crate::app::instance_service::InstanceSurface::Headless,
            title: "Test instance".into(),
            pid: 42,
            started_at: "2026-12-27T00:00:00Z".into(),
            boot_id: "test-boot".into(),
            version: "1.0.0".into(),
            protocol: 1,
            state: crate::app::instance_service::InstanceState::Live,
        }
    }

    struct TestSystemUserAccess(Arc<TestInstanceService>);

    impl identity::SystemUserAccess for TestSystemUserAccess {
        fn authenticate_token<'a>(
            &'a self,
            token: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<Option<identity::SystemUserIdentity>>> + Send + 'a>>
        {
            let identity = (token == "sys_test").then(|| identity::SystemUserIdentity {
                username: "test-user".into(),
                uid: "1000".into(),
                token_generation: 1,
                relay_id: "test-relay".into(),
            });
            Box::pin(async move { Ok(identity) })
        }

        fn instance_service(
            &self,
            _identity: &identity::SystemUserIdentity,
        ) -> Result<Arc<dyn crate::app::instance_service::InstanceService>> {
            Ok(self.0.clone())
        }
    }

    fn inventory_routes(heading: &str) -> Vec<(String, String)> {
        let section = PROJECT_IDEA
            .split_once(heading)
            .expect("IDEA.md contains the route inventory heading")
            .1
            .split("\n### ")
            .next()
            .expect("route inventory section ends at the next heading");
        section
            .lines()
            .filter_map(|line| {
                let cells = line
                    .strip_prefix('|')?
                    .strip_suffix('|')?
                    .split('|')
                    .map(str::trim)
                    .collect::<Vec<_>>();
                let path = cells.first()?.trim_matches('`');
                let method = *cells.get(1)?;
                if !path.starts_with('/')
                    || !matches!(method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE")
                {
                    return None;
                }
                Some((method.to_owned(), path.replace("{name}", "route-test")))
            })
            .collect()
    }

    #[tokio::test]
    async fn project_route_inventories_match_mounted_methods() {
        for heading in ["### API routes", "### Page routes"] {
            let routes = inventory_routes(heading);
            assert!(!routes.is_empty(), "{heading} inventory must not be empty");
            for (method, path) in routes {
                let response = test_router()
                    .oneshot(
                        Request::builder()
                            .method(method.as_str())
                            .uri(path.as_str())
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_ne!(
                    response.status(),
                    StatusCode::NOT_FOUND,
                    "unmounted inventory route: {method} {path}"
                );
                assert_ne!(
                    response.status(),
                    StatusCode::METHOD_NOT_ALLOWED,
                    "unmounted inventory method: {method} {path}"
                );
            }
        }
    }

    #[tokio::test]
    async fn authenticated_instance_api_lists_creates_and_closes_user_instances() {
        let service = Arc::new(TestInstanceService::default());
        let router = test_router_with_users(Arc::new(TestSystemUserAccess(Arc::clone(&service))));
        let list = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/instances")
                    .header(header::AUTHORIZATION, "Bearer sys_test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list.status(), StatusCode::OK);
        assert!(
            String::from_utf8_lossy(
                &axum::body::to_bytes(list.into_body(), usize::MAX)
                    .await
                    .unwrap()
            )
            .contains("\"instances\":[]")
        );

        let create = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/instances")
                    .header(header::AUTHORIZATION, "Bearer sys_test")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"Build"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create.status(), StatusCode::CREATED);
        assert!(
            String::from_utf8_lossy(
                &axum::body::to_bytes(create.into_body(), usize::MAX)
                    .await
                    .unwrap()
            )
            .contains("\"name\":\"Build\"")
        );

        let close = router
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/api/v1/instances/Build")
                    .header(header::AUTHORIZATION, "Bearer sys_test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(close.status(), StatusCode::OK);
        assert!(service.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn blocks_traversal_before_authentication() {
        let response = test_router()
            .oneshot(
                Request::builder()
                    .uri("/static/../private")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn public_home_is_available_without_authentication() {
        let response = test_router()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn unknown_routes_return_404_before_authentication() {
        let response = test_router()
            .oneshot(
                Request::builder()
                    .uri("/route-that-does-not-exist")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn api_root_and_autodiscovery_share_the_discovery_envelope() {
        let router = test_router();
        let root = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let discovery = router
            .oneshot(
                Request::builder()
                    .uri("/api/autodiscover")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(root.status(), StatusCode::OK);
        assert_eq!(discovery.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(root.into_body(), usize::MAX)
                .await
                .unwrap(),
            axum::body::to_bytes(discovery.into_body(), usize::MAX)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn health_text_route_is_flat_and_root_alias_is_disabled_by_default() {
        let router = test_router();
        let text = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/server/healthz.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let root_alias = router
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(text.status(), StatusCode::OK);
        assert_eq!(
            text.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        let body = axum::body::to_bytes(text.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.lines().any(|line| line == "status: healthy"));
        assert!(
            body.lines()
                .any(|line| line.starts_with("checks.database: "))
        );
        assert_eq!(root_alias.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn metrics_aliases_use_service_specific_bearer_tokens() {
        let router = test_router();
        let missing = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/server/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);

        let prometheus = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/metrics")
                    .header(
                        header::AUTHORIZATION,
                        "Bearer mtr_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(prometheus.status(), StatusCode::OK);
        assert_eq!(
            prometheus.headers()[header::CONTENT_TYPE],
            "text/plain; version=0.0.4"
        );

        let wrong_service = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/server/metrics/grafana")
                    .header(
                        header::AUTHORIZATION,
                        "Bearer mtr_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong_service.status(), StatusCode::UNAUTHORIZED);

        let grafana = router
            .oneshot(
                Request::builder()
                    .uri("/server/metrics/grafana")
                    .header(
                        header::AUTHORIZATION,
                        "Bearer mtr_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(grafana.status(), StatusCode::OK);
        assert_eq!(grafana.headers()[header::CONTENT_TYPE], "application/json");
    }

    #[tokio::test]
    async fn health_is_public_and_reports_invalid_operator_token() {
        let response = server_router(ServerAuthState {
            debug_enabled: false,
            operator_token: "adm_0123456789ABCDEFGHIJKLMNOPQRSTUV".into(),
            debug_settings: settings::ServerSettings::default(),
            token_valid: Arc::new(AtomicBool::new(false)),
            users: Arc::new(identity::UnavailableSystemUserAccess),
            sessions: Arc::default(),
            login_challenges: Arc::default(),
            maintenance: Arc::new(Mutex::new(None)),
            root_health_enabled: false,
            metrics_config: settings::MetricsSection::default(),
            security_report_url: settings::WebSecuritySection::default().report_url,
            security_email: settings::ContactSecuritySection::default().email,
            security_expires: settings::WebSecuritySection::default().expires,
            security_policy: settings::WebSecuritySection::default().policy,
            llms: settings::WebLlmsSection::default(),
            robots: settings::WebRobotsSection::default(),
            sitemap: settings::SitemapSection::default(),
            url_resolver: url::UrlResolver::new(
                SocketAddr::from(([127, 0, 0, 1], 80)),
                Vec::new(),
                &settings::UrlDetectionSection::default(),
                "/".into(),
            ),
            database: Arc::new(Mutex::new(None)),
            metrics_tokens: settings::MetricsTokens::default(),
            metrics: Arc::new(
                metrics::MetricsRuntime::new(&settings::MetricsSection::default())
                    .expect("test metrics registry"),
            ),
            loki: None,
        })
        .oneshot(
            Request::builder()
                .uri("/server/healthz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn configured_baseurl_mounts_server_routes() {
        let response = test_router_with_users_and_baseurl(
            Arc::new(identity::UnavailableSystemUserAccess),
            "/myproject",
        )
        .oneshot(
            Request::builder()
                .uri("/myproject/server/healthz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn configured_baseurl_rewrites_public_html_navigation_and_assets() {
        let router = test_router_with_users_and_baseurl(
            Arc::new(identity::UnavailableSystemUserAccess),
            "/myproject",
        );
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/myproject/")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(response.headers()[header::LOCATION], "/myproject");
        let protocol_response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/.well-known/llms.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(protocol_response.status(), StatusCode::OK);
        let nested_protocol_response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/myproject/.well-known/llms.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(nested_protocol_response.status(), StatusCode::NOT_FOUND);
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/myproject")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("<base href=\"/myproject/\">"));
        assert!(html.contains("href=\"/myproject/server/about\""));
        assert!(html.contains("src=\"/myproject/static/js/app.js\""));
    }

    #[tokio::test]
    async fn request_panics_return_a_negotiated_fallback_response() {
        async fn panic_handler() -> StatusCode {
            panic!("intentional test panic");
        }

        let app = Router::new()
            .route("/panic", get(panic_handler))
            .layer(middleware::from_fn(recover_panic));
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/panic")
                    .header(header::ACCEPT, "text/html")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("<body class=\"page-error\">"));
        assert!(html.contains("/static/css/common.css"));
        assert!(html.contains("<h2>500</h2>"));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/panic")
                    .header(header::ACCEPT, "application/json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    }

    #[tokio::test]
    async fn browser_login_uses_one_time_csrf_and_logout_requires_session_csrf() {
        fn hidden_csrf(body: &str) -> String {
            body.split_once("name=\"csrf_token\" value=\"")
                .and_then(|(_, value)| value.split_once('"'))
                .map(|(value, _)| value.to_owned())
                .expect("page has a hidden CSRF field")
        }

        let service = Arc::new(TestInstanceService::default());
        let router = test_router_with_users(Arc::new(TestSystemUserAccess(service)));
        let page = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/server/auth/login")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        let challenge_cookie = page.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let page_body = axum::body::to_bytes(page.into_body(), usize::MAX)
            .await
            .unwrap();
        let challenge = hidden_csrf(&String::from_utf8_lossy(&page_body));

        let login = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/server/auth/login")
                    .header(header::COOKIE, &challenge_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf_token={challenge}&token=sys_test")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::SEE_OTHER);
        let session_cookie = login
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .find_map(|value| {
                let value = value.to_str().ok()?;
                value
                    .starts_with("casterm_session=")
                    .then(|| value.split(';').next().unwrap_or_default().to_owned())
            })
            .unwrap();

        let instances = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/instances")
                    .header(header::COOKIE, &session_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(instances.status(), StatusCode::OK);
        let instances_body = axum::body::to_bytes(instances.into_body(), usize::MAX)
            .await
            .unwrap();
        let csrf = hidden_csrf(&String::from_utf8_lossy(&instances_body));

        let rejected = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/server/auth/logout")
                    .header(header::COOKIE, &session_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from("csrf_token=invalid"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);

        let logout = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/server/auth/logout")
                    .header(header::COOKIE, &session_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf_token={csrf}")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(logout.status(), StatusCode::SEE_OTHER);
        assert!(
            logout.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );

        let reused = router
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/server/auth/login")
                    .header(header::COOKIE, challenge_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf_token={challenge}&token=sys_test")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reused.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn api_instance_listing_rejects_browser_cookies_and_query_tokens() {
        let router = test_router();
        for uri in ["/api/v1/instances?token=sys_test", "/api/v1/instances"] {
            let mut request = Request::builder().uri(uri);
            if uri == "/api/v1/instances" {
                request = request.header(header::COOKIE, "casterm_session=browser-session");
            }
            let response = router
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
    }

    #[test]
    fn auth_and_route_helpers_enforce_closed_shapes() {
        let mut headers = HeaderMap::new();
        assert_eq!(bearer_token(&headers), None);
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer"));
        assert_eq!(bearer_token(&headers), None);
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer sys_test"),
        );
        assert_eq!(bearer_token(&headers), Some("sys_test"));

        assert!(valid_instance_name("workspace_1.dev-2"));
        assert!(!valid_instance_name(""));
        assert!(!valid_instance_name(".."));
        assert!(!valid_instance_name(&"a".repeat(65)));
        assert!(!valid_instance_name("bad/name"));

        assert!(is_registered_path("/api/v1/instances"));
        assert!(is_registered_path("/terminal/workspace_1"));
        assert!(!is_registered_path("/api/v1/unlisted"));
        assert!(is_public_path("/api/v1/server/healthz"));
        assert!(!is_public_path("/api/v1/instances"));

        assert_eq!(
            cookie_value("a=1; casterm_session=abc", "casterm_session"),
            Some("abc")
        );
        assert_eq!(cookie_value("a=1", "casterm_session"), None);
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"diff"));
        assert!(!constant_time_eq(b"same", b"same-length-diff"));
        let encoded = random_hex(32).unwrap();
        assert_eq!(encoded.len(), 64);
        assert!(
            encoded
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
    }
}
