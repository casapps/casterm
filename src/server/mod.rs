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
mod websocket;

pub use loki::LokiTracingLayer;

use axum::{
    Json, Router,
    extract::{Extension, Form, Path, Query, State, WebSocketUpgrade},
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    net::SocketAddr,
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

#[derive(Clone)]
struct ServerAuthState {
    token_valid: Arc<AtomicBool>,
    users: Arc<dyn SystemUserAccess>,
    sessions: Arc<Mutex<HashMap<String, BrowserSession>>>,
    login_challenges: Arc<Mutex<HashMap<String, u64>>>,
    maintenance: Arc<Mutex<Option<MaintenanceStatus>>>,
    root_health_enabled: bool,
    metrics_config: settings::MetricsSection,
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
    persona: ServerPersona,
    config_path: Option<&std::path::Path>,
    port_override: Option<&str>,
    address_override: Option<&str>,
    cancel: tokio_util::sync::CancellationToken,
    ready: Option<tokio::sync::oneshot::Sender<SocketAddr>>,
) -> Result<()> {
    let settings = settings::ServerSettings::load(config_path, port_override, address_override)?;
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
        database,
        Arc::clone(&token_valid),
        Arc::clone(&maintenance),
        #[cfg(unix)]
        Arc::clone(&relays),
    )
    .await?;
    let auth_state = ServerAuthState {
        token_valid,
        users,
        sessions: Arc::default(),
        login_challenges: Arc::default(),
        maintenance,
        root_health_enabled: settings.healthz.root.enabled,
        metrics_config: settings.metrics.clone(),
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
        )
        .await;
    }

    let app = server_router(auth_state);
    tracing::info!(
        persona = ?persona,
        listen = %listener.local_addr().unwrap_or(address),
        "CASTERM server started"
    );
    axum::serve(listener, app)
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
) -> Result<()> {
    let settings = settings::ServerSettings::load(config_path, port_override, address_override)?;
    let metrics = Arc::new(metrics::MetricsRuntime::new(&settings.metrics)?);
    metrics.install_global();
    let users = identity::BrokerSystemUserAccess::new(broker);
    let maintenance = Arc::new(Mutex::new(None));
    let token_valid = Arc::new(AtomicBool::new(settings.token_valid));
    let loki = create_loki_sink(&settings).await;
    spawn_config_watcher(
        settings.config_path.clone(),
        Arc::clone(&token_valid),
        restart_settings_key(&settings),
    );
    let auth_state = ServerAuthState {
        token_valid,
        users,
        sessions: Arc::default(),
        login_challenges: Arc::default(),
        maintenance,
        root_health_enabled: settings.healthz.root.enabled,
        metrics_config: settings.metrics.clone(),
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
    axum::serve(listener, server_router(auth_state))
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
            match settings::ServerSettings::load(Some(&config_path), None, None) {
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

fn server_router(auth_state: ServerAuthState) -> Router {
    let root_health_enabled = auth_state.root_health_enabled;
    let metrics_enabled = auth_state.metrics_config.enabled;
    let metrics_root_enabled = auth_state.metrics_config.root.enabled;
    let router = Router::new()
        .route("/", get(pages::index))
        .route("/server", get(server_home))
        .route("/server/about", get(pages::about_page))
        .route("/server/help", get(pages::help_page))
        .route("/server/help/mcp", get(pages::mcp_help_page))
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
        )
        .fallback(pages::not_found);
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
    router
        .layer(
            tower::ServiceBuilder::new()
                .layer(middleware::from_fn_with_state(
                    auth_state.clone(),
                    metrics_middleware,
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
        .with_state(auth_state)
}

async fn metrics_middleware(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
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
    (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{code} {reason}</title></head><body><main><h1>{code} {reason}</h1><p><a href=\"/\">Home</a></p></main></body></html>",
            code = status.as_u16(),
            reason = status.canonical_reason().unwrap_or("Internal Server Error")
        ),
    )
        .into_response()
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

fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    ["http://", "https://"].into_iter().any(|scheme| {
        origin
            .strip_prefix(scheme)
            .and_then(|authority| authority.split('/').next())
            .is_some_and(|authority| authority.eq_ignore_ascii_case(host))
    })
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
    if !same_origin(&headers) {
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

    const PROJECT_IDEA: &str = include_str!("../../IDEA.md");

    fn test_router() -> Router {
        test_router_with_users(Arc::new(identity::UnavailableSystemUserAccess))
    }

    fn test_router_with_users(users: Arc<dyn identity::SystemUserAccess>) -> Router {
        server_router(ServerAuthState {
            token_valid: Arc::new(AtomicBool::new(true)),
            users,
            sessions: Arc::default(),
            login_challenges: Arc::default(),
            maintenance: Arc::new(Mutex::new(None)),
            root_health_enabled: false,
            metrics_config: settings::MetricsSection::default(),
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
            token_valid: Arc::new(AtomicBool::new(false)),
            users: Arc::new(identity::UnavailableSystemUserAccess),
            sessions: Arc::default(),
            login_challenges: Arc::default(),
            maintenance: Arc::new(Mutex::new(None)),
            root_health_enabled: false,
            metrics_config: settings::MetricsSection::default(),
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
        assert!(String::from_utf8_lossy(&body).contains("<main>"));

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
