#[cfg(unix)]
use crate::server::broker_ipc::BrokerRelayManager;
use crate::{
    server::{
        ServerPersona,
        database::SqliteStore,
        registry::{
            BrokerTokenStore, RegistryRecord, RegistryState, RegistryStore, clean_title,
            current_boot_id, rfc3339_utc_now, valid_hash, valid_name,
        },
    },
    support::error::{CastermError, Result},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::{
    collections::{HashMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};
#[cfg(unix)]
use std::{
    ffi::CStr,
    os::fd::AsRawFd,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    os::unix::net::UnixStream as StdUnixStream,
};
#[cfg(windows)]
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
    time::timeout,
};

const MAX_REQUEST_BYTES: usize = 4096;
const CURRENT_PROTOCOL: u32 = 1;
const PREVIOUS_PROTOCOL: u32 = 0;

#[derive(Clone)]
struct Peer {
    uid: String,
    username: String,
    uid_text: String,
}

struct RateState {
    requests: HashMap<String, VecDeque<Instant>>,
    connections: HashMap<String, usize>,
}

#[cfg(unix)]
pub async fn start(
    persona: ServerPersona,
    database: Arc<Mutex<Option<Arc<SqliteStore>>>>,
    token_valid: Arc<AtomicBool>,
    maintenance: Arc<Mutex<Option<super::MaintenanceStatus>>>,
    relays: Arc<BrokerRelayManager>,
) -> Result<()> {
    let paths = paths(persona);
    prepare_socket_path(&paths.socket, persona)?;
    let listener = UnixListener::bind(&paths.socket).map_err(io_error)?;
    let mode = if persona == ServerPersona::System {
        0o666
    } else {
        0o600
    };
    fs::set_permissions(&paths.socket, fs::Permissions::from_mode(mode)).map_err(io_error)?;
    let registry = Arc::new(Mutex::new(RegistryStore::open(
        &paths.registry,
        current_boot_id(),
    )?));
    let tokens = if persona == ServerPersona::System {
        Some(Arc::new(Mutex::new(BrokerTokenStore::open(&paths.tokens)?)))
    } else {
        None
    };
    if let Some(tokens) = &tokens {
        relays.set_token_store(Arc::clone(tokens))?;
        mirror_all(Arc::clone(tokens), Arc::clone(&database)).await;
        let tokens = Arc::clone(tokens);
        let database = Arc::clone(&database);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                mirror_all(Arc::clone(&tokens), Arc::clone(&database)).await;
            }
        });
    }
    let rate = Arc::new(StdMutex::new(RateState {
        requests: HashMap::new(),
        connections: HashMap::new(),
    }));
    tracing::info!(path = %paths.socket.display(), "registry socket listening");
    tokio::spawn(accept_loop(
        listener,
        registry,
        tokens,
        database,
        rate,
        token_valid,
        maintenance,
        relays,
    ));
    Ok(())
}

async fn mirror_all(
    tokens: Arc<Mutex<BrokerTokenStore>>,
    database: Arc<Mutex<Option<Arc<SqliteStore>>>>,
) {
    let Some(database) = database.lock().await.clone() else {
        return;
    };
    let records = tokens.lock().await.records();
    for (username, uid, hash, status, generation) in records {
        if database
            .mirror_system_user_token(&username, &uid, hash.as_deref(), &status, generation)
            .await
            .is_err()
        {
            tracing::warn!(user = %username, generation, "broker token mirror remains pending");
        }
    }
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn accept_loop(
    listener: UnixListener,
    registry: Arc<Mutex<RegistryStore>>,
    tokens: Option<Arc<Mutex<BrokerTokenStore>>>,
    database: Arc<Mutex<Option<Arc<SqliteStore>>>>,
    rate: Arc<StdMutex<RateState>>,
    token_valid: Arc<AtomicBool>,
    maintenance: Arc<Mutex<Option<super::MaintenanceStatus>>>,
    relays: Arc<BrokerRelayManager>,
) {
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::error!(error = %error, "registry socket accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let peer = match peer_identity(&stream) {
            Ok(peer) => peer,
            Err(error) => {
                tracing::warn!(error = %error, "registry peer credential lookup failed");
                continue;
            }
        };
        if !acquire_connection(&rate, &peer.uid) {
            continue;
        }
        let registry = Arc::clone(&registry);
        let tokens = tokens.clone();
        let database = Arc::clone(&database);
        let rate = Arc::clone(&rate);
        let token_valid = Arc::clone(&token_valid);
        let maintenance = Arc::clone(&maintenance);
        let relays = Arc::clone(&relays);
        tokio::spawn(async move {
            let _ = serve_one(
                stream,
                peer.clone(),
                registry,
                tokens,
                database,
                Arc::clone(&rate),
                token_valid,
                maintenance,
                relays,
            )
            .await;
            release_connection(&rate, &peer.uid);
        });
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve_one<S>(
    mut stream: S,
    peer: Peer,
    registry: Arc<Mutex<RegistryStore>>,
    tokens: Option<Arc<Mutex<BrokerTokenStore>>>,
    database: Arc<Mutex<Option<Arc<SqliteStore>>>>,
    rate: Arc<StdMutex<RateState>>,
    token_valid: Arc<AtomicBool>,
    maintenance: Arc<Mutex<Option<super::MaintenanceStatus>>>,
    #[cfg(unix)] relays: Arc<BrokerRelayManager>,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    let mut line = Vec::new();
    let read_result = timeout(Duration::from_secs(30), async {
        loop {
            let mut byte = [0u8; 1];
            let count = stream.read(&mut byte).await?;
            if count == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "request ended",
                ));
            }
            line.push(byte[0]);
            if byte[0] == b'\n' {
                return Ok(());
            }
            if line.len() > MAX_REQUEST_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "request too large",
                ));
            }
        }
    })
    .await;
    if !matches!(read_result, Ok(Ok(()))) {
        write_error(&mut stream, Value::Null, -32600, "Invalid request").await?;
        return Ok(());
    }
    if line.len() > MAX_REQUEST_BYTES {
        write_error(&mut stream, Value::Null, -32600, "Invalid request").await?;
        return Ok(());
    }
    line.pop();
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    let request: Value = match serde_json::from_slice(&line) {
        Ok(request) => request,
        Err(_) => {
            write_error(&mut stream, Value::Null, -32600, "Invalid request").await?;
            return Ok(());
        }
    };
    let Some(object) = request.as_object() else {
        write_error(&mut stream, Value::Null, -32600, "Invalid request").await?;
        return Ok(());
    };
    if object.len() != 4
        || object.get("jsonrpc") != Some(&Value::String("2.0".into()))
        || object
            .get("params")
            .is_none_or(|params| !params.is_object())
    {
        write_error(&mut stream, Value::Null, -32600, "Invalid request").await?;
        return Ok(());
    }
    let id = match object.get("id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => Value::String(id.to_owned()),
        _ => {
            write_error(&mut stream, Value::Null, -32600, "Invalid request").await?;
            return Ok(());
        }
    };
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        write_error(&mut stream, id, -32600, "Invalid request").await?;
        return Ok(());
    };
    if !admit_request(&rate, &peer.uid) {
        write_error(&mut stream, id, -32600, "Invalid request").await?;
        return Ok(());
    }
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    match dispatch(
        method,
        params,
        &peer,
        &registry,
        tokens.as_deref(),
        database,
        token_valid,
        maintenance,
        #[cfg(unix)]
        &relays,
    )
    .await
    {
        Ok(result) => write_result(&mut stream, id, result).await,
        Err((code, message)) => {
            if code == -32601 {
                tracing::warn!(method, "unknown registry socket method");
            }
            write_error(&mut stream, id, code, message).await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch(
    method: &str,
    params: Value,
    peer: &Peer,
    registry: &Arc<Mutex<RegistryStore>>,
    tokens: Option<&Mutex<BrokerTokenStore>>,
    database: Arc<Mutex<Option<Arc<SqliteStore>>>>,
    token_valid: Arc<AtomicBool>,
    maintenance: Arc<Mutex<Option<super::MaintenanceStatus>>>,
    #[cfg(unix)] relays: &Arc<BrokerRelayManager>,
) -> std::result::Result<Value, (i32, &'static str)> {
    match method {
        "socket.register" => {
            let params: RegisterParams = match decode(params) {
                Ok(params) => params,
                Err(error) => {
                    tracing::warn!("rejected malformed instance registration");
                    return Err(error);
                }
            };
            if !valid_name(&params.name)
                || params.pid == 0
                || params.title.len() > 256
                || params.version.is_empty()
                || !matches!(params.surface.as_str(), "gui" | "tui" | "cli" | "headless")
            {
                tracing::warn!(
                    valid_name = valid_name(&params.name),
                    valid_pid = params.pid != 0,
                    valid_title = params.title.len() <= 256,
                    valid_version = !params.version.is_empty(),
                    valid_surface =
                        matches!(params.surface.as_str(), "gui" | "tui" | "cli" | "headless"),
                    "rejected invalid instance registration fields"
                );
                return Err((-32602, "Invalid params"));
            }
            if params.protocol != CURRENT_PROTOCOL && params.protocol != PREVIOUS_PROTOCOL {
                return Err((-32003, "Unsupported protocol version"));
            }
            let mut store = registry.lock().await;
            if store
                .record_for(&peer.username, &peer.uid_text, &params.name)
                .is_some_and(|record| record.state == RegistryState::Live)
            {
                tracing::warn!("rejected duplicate live instance registration");
                return Err((-32602, "Invalid params"));
            }
            let record = RegistryRecord {
                username: peer.username.clone(),
                uid: peer.uid_text.clone(),
                name: params.name,
                surface: params.surface,
                title: clean_title(&params.title),
                pid: params.pid,
                version: params.version,
                protocol: params.protocol,
                boot_id: String::new(),
                started_at: rfc3339_utc_now(),
                state: RegistryState::Live,
            };
            store.register(record.clone()).map_err(|error| {
                if error
                    .to_string()
                    .contains("per-user socket registry limit reached")
                {
                    (-32002, "Per-user limit reached")
                } else {
                    (-32001, "Persistence unavailable")
                }
            })?;
            let socket = store
                .record_for(&peer.username, &peer.uid_text, &record.name)
                .ok_or((-32001, "Persistence unavailable"))?;
            Ok(json!({"registered":true,"socket":public_record(&socket)}))
        }
        "socket.heartbeat" => {
            let params: HeartbeatParams = decode(params)?;
            if !valid_name(&params.name) || params.title.len() > 256 {
                return Err((-32602, "Invalid params"));
            }
            let mut store = registry.lock().await;
            if !store
                .heartbeat(&peer.username, &peer.uid_text, &params.name, &params.title)
                .map_err(|_| (-32001, "Persistence unavailable"))?
            {
                return Err((-32004, "Record not found"));
            }
            let socket = store
                .record_for(&peer.username, &peer.uid_text, &params.name)
                .ok_or((-32004, "Record not found"))?;
            Ok(json!({"accepted":true,"socket":public_record(&socket)}))
        }
        "socket.deregister" => {
            let params: NameParams = decode(params)?;
            if !valid_name(&params.name) {
                return Err((-32602, "Invalid params"));
            }
            let removed = registry
                .lock()
                .await
                .deregister(&peer.username, &peer.uid_text, &params.name)
                .map_err(|_| (-32001, "Persistence unavailable"))?;
            Ok(json!({"removed":removed}))
        }
        "socket.list" => {
            let _: EmptyParams = decode(params)?;
            let sockets = registry
                .lock()
                .await
                .records_for(&peer.username, &peer.uid_text);
            Ok(json!({"sockets":sockets.iter().map(public_record).collect::<Vec<_>>()}))
        }
        "token.set" => {
            let params: TokenSetParams = decode(params)?;
            let scope = params.scope.as_deref().unwrap_or("web");
            if scope != "web" || params.name.is_some() || !valid_hash(&params.hash) {
                return Err((-32602, "Invalid params"));
            }
            if let Some(tokens) = tokens
                && tokens
                    .lock()
                    .await
                    .hash_is_owned_by_another_user(&peer.username, &params.hash)
            {
                return Err((-32602, "Invalid params"));
            }
            let current_database = shared_database(&database).await;
            if let Some(database) = &current_database
                && database
                    .find_system_user(&params.hash)
                    .await
                    .map_err(|_| (-32001, "Persistence unavailable"))?
                    .is_some_and(|(username, _, _)| username != peer.username)
            {
                return Err((-32602, "Invalid params"));
            }
            let generation = if let Some(tokens) = tokens {
                let generation = tokens
                    .lock()
                    .await
                    .set_web(&peer.username, &peer.uid_text, &params.hash)
                    .map_err(|_| (-32001, "Persistence unavailable"))?;
                #[cfg(unix)]
                relays.invalidate_user(&peer.username, generation);
                let database = shared_database(&database)
                    .await
                    .ok_or((-32001, "Persistence unavailable"))?;
                database
                    .mirror_system_user_token(
                        &peer.username,
                        &peer.uid_text,
                        Some(&params.hash),
                        "active",
                        generation,
                    )
                    .await
                    .map_err(|_| (-32001, "Persistence unavailable"))?;
                generation
            } else {
                let database = current_database.ok_or((-32001, "Persistence unavailable"))?;
                let state = database
                    .system_user_token_state(&peer.username)
                    .await
                    .map_err(|_| (-32001, "Persistence unavailable"))?;
                if let Some((stored_uid, Some(stored_hash), status, generation)) = &state
                    && stored_uid == &peer.uid_text
                    && status == "active"
                    && stored_hash == &params.hash
                {
                    return Ok(json!({"stored":true,"scope":"web","generation":generation}));
                }
                let generation =
                    state.map_or(1, |(_, _, _, generation)| generation.saturating_add(1));
                database
                    .mirror_system_user_token(
                        &peer.username,
                        &peer.uid_text,
                        Some(&params.hash),
                        "active",
                        generation,
                    )
                    .await
                    .map_err(|_| (-32001, "Persistence unavailable"))?;
                generation
            };
            Ok(json!({"stored":true,"scope":"web","generation":generation}))
        }
        "token.revoke" => {
            let params: TokenRevokeParams = decode(params)?;
            if params.scope != "web" || params.name.is_some() {
                return Err((-32602, "Invalid params"));
            }
            if let Some(tokens) = tokens {
                let (revoked, generation) = tokens
                    .lock()
                    .await
                    .revoke_web(&peer.username, &peer.uid_text)
                    .map_err(|_| (-32001, "Persistence unavailable"))?;
                #[cfg(unix)]
                if revoked {
                    relays.invalidate_user(&peer.username, generation);
                }
                let database = shared_database(&database)
                    .await
                    .ok_or((-32001, "Persistence unavailable"))?;
                database
                    .mirror_system_user_token(
                        &peer.username,
                        &peer.uid_text,
                        None,
                        "disabled",
                        generation,
                    )
                    .await
                    .map_err(|_| (-32001, "Persistence unavailable"))?;
                return Ok(json!({"revoked":revoked,"scope":"web","generation":generation}));
            }
            let database = shared_database(&database)
                .await
                .ok_or((-32001, "Persistence unavailable"))?;
            let state = database
                .system_user_token_state(&peer.username)
                .await
                .map_err(|_| (-32001, "Persistence unavailable"))?;
            let Some((uid, hash, status, current_generation)) = state else {
                return Ok(json!({"revoked":false,"scope":"web","generation":0}));
            };
            if uid != peer.uid_text {
                return Err((-32005, "Token record not found"));
            }
            let revoked = status == "active" && hash.is_some();
            let generation = if revoked {
                current_generation.saturating_add(1)
            } else {
                current_generation
            };
            if revoked {
                database
                    .mirror_system_user_token(
                        &peer.username,
                        &peer.uid_text,
                        None,
                        "disabled",
                        generation,
                    )
                    .await
                    .map_err(|_| (-32001, "Persistence unavailable"))?;
            }
            Ok(json!({"revoked":revoked,"scope":"web","generation":generation}))
        }
        "token.list" => {
            let _: EmptyParams = decode(params)?;
            Ok(json!({"tokens":[]}))
        }
        "server.status" => {
            let _: EmptyParams = decode(params)?;
            let status = maintenance.lock().await.clone();
            Ok(crate::server::pages::health_data(
                token_valid.load(Ordering::Relaxed),
                status.map(super::maintenance_view),
                crate::server::i18n::Locale::ENGLISH,
            ))
        }
        _ => Err((-32601, "METHOD_NOT_FOUND")),
    }
}

async fn shared_database(
    database: &Arc<Mutex<Option<Arc<SqliteStore>>>>,
) -> Option<Arc<SqliteStore>> {
    database.lock().await.clone()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterParams {
    name: String,
    surface: String,
    pid: u32,
    title: String,
    version: String,
    protocol: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HeartbeatParams {
    name: String,
    title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameParams {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenSetParams {
    hash: String,
    scope: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenRevokeParams {
    scope: String,
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyParams {}

fn decode<T: for<'de> Deserialize<'de>>(
    value: Value,
) -> std::result::Result<T, (i32, &'static str)> {
    serde_json::from_value(value).map_err(|_| (-32602, "Invalid params"))
}

fn public_record(record: &RegistryRecord) -> Value {
    json!({
        "name": record.name,
        "surface": record.surface,
        "pid": record.pid,
        "title": record.title,
        "version": record.version,
        "protocol": record.protocol,
        "boot_id": record.boot_id,
        "started_at": record.started_at,
        "state": record.state,
    })
}

fn acquire_connection(rate: &Arc<StdMutex<RateState>>, uid: &str) -> bool {
    let Ok(mut state) = rate.lock() else {
        return false;
    };
    let count = state.connections.get(uid).copied().unwrap_or(0);
    if count >= 4 {
        return false;
    }
    state.connections.insert(uid.to_owned(), count + 1);
    true
}

fn release_connection(rate: &Arc<StdMutex<RateState>>, uid: &str) {
    if let Ok(mut state) = rate.lock() {
        let count = state.connections.get(uid).copied().unwrap_or(0);
        if count <= 1 {
            state.connections.remove(uid);
        } else {
            state.connections.insert(uid.to_owned(), count - 1);
        }
    }
}

fn admit_request(rate: &Arc<StdMutex<RateState>>, uid: &str) -> bool {
    let Ok(mut state) = rate.lock() else {
        return false;
    };
    let now = Instant::now();
    let requests = state.requests.entry(uid.to_owned()).or_default();
    while requests
        .front()
        .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(1))
    {
        requests.pop_front();
    }
    if requests.len() >= 10 {
        crate::server::metrics::MetricsRuntime::global_rate_limit("per_user", false);
        return false;
    }
    requests.push_back(now);
    crate::server::metrics::MetricsRuntime::global_rate_limit("per_user", true);
    true
}

async fn write_result<S>(stream: &mut S, id: Value, result: Value) -> Result<()>
where
    S: tokio::io::AsyncWrite + Unpin + Send,
{
    write_json(stream, &json!({"jsonrpc":"2.0","id":id,"result":result})).await
}

async fn write_error<S>(stream: &mut S, id: Value, code: i32, message: &'static str) -> Result<()>
where
    S: tokio::io::AsyncWrite + Unpin + Send,
{
    write_json(
        stream,
        &json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
    )
    .await
}

async fn write_json<S>(stream: &mut S, value: &Value) -> Result<()>
where
    S: tokio::io::AsyncWrite + Unpin + Send,
{
    let mut bytes = serde_json::to_vec(value)
        .map_err(|_| CastermError::Config("cannot encode registry response".into()))?;
    bytes.push(b'\n');
    stream.write_all(&bytes).await.map_err(io_error)
}

#[cfg(unix)]
fn peer_identity(stream: &UnixStream) -> Result<Peer> {
    let uid = peer_uid(stream)?;
    let username = username_for_uid(uid)?;
    Ok(Peer {
        uid: uid.to_string(),
        username,
        uid_text: uid.to_string(),
    })
}

#[cfg(unix)]
fn peer_uid(stream: &UnixStream) -> Result<u32> {
    #[cfg(target_os = "linux")]
    {
        let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
        let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let result = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut credentials as *mut _ as *mut libc::c_void,
                &mut length,
            )
        };
        if result == 0 && length as usize == std::mem::size_of::<libc::ucred>() {
            return Ok(credentials.uid);
        }
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        let mut uid: libc::uid_t = 0;
        let mut gid: libc::gid_t = 0;
        if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } == 0 {
            return Ok(uid);
        }
    }
    Err(CastermError::Config("peer credential lookup failed".into()))
}

#[cfg(unix)]
fn username_for_uid(uid: u32) -> Result<String> {
    let mut buffer = vec![0u8; 16384];
    let mut entry = std::ptr::null_mut();
    let mut passwd: libc::passwd = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::getpwuid_r(
            uid,
            &mut passwd,
            buffer.as_mut_ptr() as *mut libc::c_char,
            buffer.len(),
            &mut entry,
        )
    };
    if result != 0 || entry.is_null() || passwd.pw_name.is_null() {
        return Err(CastermError::Config("peer user lookup failed".into()));
    }
    let username = unsafe { CStr::from_ptr(passwd.pw_name) }
        .to_str()
        .map_err(|_| CastermError::Config("peer user lookup failed".into()))?
        .to_owned();
    if username.is_empty() || username.chars().any(char::is_control) {
        return Err(CastermError::Config("peer user lookup failed".into()));
    }
    Ok(username)
}

struct Paths {
    socket: PathBuf,
    registry: PathBuf,
    tokens: PathBuf,
}

#[cfg(unix)]
fn paths(persona: ServerPersona) -> Paths {
    let org = project_variable("internal_org", "casapps");
    let name = project_variable("internal_name", env!("CARGO_PKG_NAME"));
    if persona == ServerPersona::User {
        let socket_dir = crate::app::instance_socket::socket_dir();
        return Paths {
            socket: socket_dir.join(format!("{name}_server.sock")),
            registry: socket_dir.join("registry.json"),
            tokens: socket_dir.join("tokens.json"),
        };
    }
    #[cfg(target_os = "macos")]
    let data_dir = PathBuf::from("/Library/Application Support")
        .join(&org)
        .join(&name)
        .join("data");
    #[cfg(any(target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
    let data_dir = PathBuf::from("/var/db").join(&org).join(&name);
    #[cfg(not(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    let data_dir = PathBuf::from("/var/lib").join(&org).join(&name);
    let runtime_dir = PathBuf::from("/var/run").join(&org).join(&name);
    Paths {
        socket: runtime_dir.join(format!("{name}_server.sock")),
        registry: data_dir.join("sockets.json"),
        tokens: data_dir.join("tokens.json"),
    }
}

fn project_variable(key: &str, fallback: &str) -> String {
    include_str!("../../IDEA.md")
        .lines()
        .find_map(|line| {
            let (field, value) = line.split_once(':')?;
            (field.trim() == key).then(|| value.trim().trim_matches('"').to_owned())
        })
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

pub(crate) fn internal_name() -> String {
    project_variable("internal_name", env!("CARGO_PKG_NAME"))
}

#[cfg(unix)]
fn prepare_socket_path(path: &Path, persona: ServerPersona) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        CastermError::Config("registry socket path must have a parent directory".into())
    })?;
    fs::create_dir_all(parent).map_err(io_error)?;
    let mode = if persona == ServerPersona::System {
        0o755
    } else {
        0o700
    };
    fs::set_permissions(parent, fs::Permissions::from_mode(mode)).map_err(io_error)?;
    let metadata = fs::metadata(parent).map_err(io_error)?;
    if persona == ServerPersona::System && metadata.uid() != 0 {
        return Err(CastermError::Config(
            "system registry directory is not root-owned".into(),
        ));
    }
    if persona == ServerPersona::User && metadata.uid() != unsafe { libc::geteuid() } {
        return Err(CastermError::Config(
            "user registry directory is not owned by the current user".into(),
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_socket() {
                return Err(CastermError::Config(
                    "registry socket path is not a socket".into(),
                ));
            }
            if StdUnixStream::connect(path).is_ok() {
                return Err(CastermError::Config(
                    "registry socket is already active".into(),
                ));
            }
            fs::remove_file(path).map_err(io_error)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(error)),
    }
    Ok(())
}

fn io_error(error: io::Error) -> CastermError {
    CastermError::Config(format!("registry socket operation failed: {error}"))
}

#[cfg(windows)]
pub async fn start(
    persona: ServerPersona,
    database: Arc<Mutex<Option<Arc<SqliteStore>>>>,
    token_valid: Arc<AtomicBool>,
    maintenance: Arc<Mutex<Option<super::MaintenanceStatus>>>,
) -> Result<()> {
    let (username, sid) = windows_current_identity()?;
    let paths = windows_paths(persona, &username);
    if persona == ServerPersona::System {
        let private_acl = "D:P(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)";
        let parent = paths
            .registry
            .parent()
            .ok_or_else(|| CastermError::Config("system token store path is invalid".into()))?;
        fs::create_dir_all(parent).map_err(io_error)?;
        secure_windows_path(parent, private_acl)?;
        secure_windows_path(&paths.registry, private_acl)?;
        secure_windows_path(&paths.tokens, private_acl)?;
    }
    let pipe_name = if persona == ServerPersona::System {
        format!(
            r"\\.\pipe\{}-server",
            project_variable("internal_name", env!("CARGO_PKG_NAME"))
        )
    } else {
        format!(
            r"\\.\pipe\{}-{}-server",
            project_variable("internal_name", env!("CARGO_PKG_NAME")),
            username
        )
    };
    let sddl = if persona == ServerPersona::System {
        "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;AU)".to_owned()
    } else {
        format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})")
    };
    let registry = Arc::new(Mutex::new(RegistryStore::open(
        &paths.registry,
        current_boot_id(),
    )?));
    let tokens = if persona == ServerPersona::System {
        Some(Arc::new(Mutex::new(BrokerTokenStore::open(&paths.tokens)?)))
    } else {
        None
    };
    if let Some(tokens) = &tokens {
        mirror_all(Arc::clone(tokens), Arc::clone(&database)).await;
        let tokens = Arc::clone(tokens);
        let database = Arc::clone(&database);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                mirror_all(Arc::clone(&tokens), Arc::clone(&database)).await;
            }
        });
    }
    let rate = Arc::new(StdMutex::new(RateState {
        requests: HashMap::new(),
        connections: HashMap::new(),
    }));
    tracing::info!(pipe = %pipe_name, "registry named pipe listening");
    tokio::spawn(accept_loop_windows(
        pipe_name,
        sddl,
        registry,
        tokens,
        database,
        rate,
        token_valid,
        maintenance,
    ));
    Ok(())
}

#[cfg(windows)]
async fn accept_loop_windows(
    pipe_name: String,
    sddl: String,
    registry: Arc<Mutex<RegistryStore>>,
    tokens: Option<Arc<Mutex<BrokerTokenStore>>>,
    database: Arc<Mutex<Option<Arc<SqliteStore>>>>,
    rate: Arc<StdMutex<RateState>>,
    token_valid: Arc<AtomicBool>,
    maintenance: Arc<Mutex<Option<super::MaintenanceStatus>>>,
) {
    let mut first_instance = true;
    loop {
        let server = match create_pipe_server(&pipe_name, &sddl, first_instance) {
            Ok(server) => server,
            Err(error) => {
                tracing::error!(error = %error, "registry named pipe creation failed");
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            }
        };
        first_instance = false;
        if let Err(error) = server.connect().await {
            tracing::warn!(error = %error, "registry named pipe connection failed");
            continue;
        }
        let peer = match windows_peer_identity(&server) {
            Ok(peer) => peer,
            Err(error) => {
                tracing::warn!(error = %error, "registry pipe client token lookup failed");
                continue;
            }
        };
        if !acquire_connection(&rate, &peer.uid) {
            continue;
        }
        let registry = Arc::clone(&registry);
        let tokens = tokens.clone();
        let database = Arc::clone(&database);
        let rate = Arc::clone(&rate);
        let token_valid = Arc::clone(&token_valid);
        let maintenance = Arc::clone(&maintenance);
        tokio::spawn(async move {
            let _ = serve_one(
                server,
                peer.clone(),
                registry,
                tokens,
                database,
                Arc::clone(&rate),
                token_valid,
                maintenance,
            )
            .await;
            release_connection(&rate, &peer.uid);
        });
    }
}

#[cfg(windows)]
fn create_pipe_server(
    pipe_name: &str,
    sddl: &str,
    first_instance: bool,
) -> io::Result<NamedPipeServer> {
    let descriptor = security_descriptor(sddl)?;
    let mut attributes = SecurityAttributes {
        length: std::mem::size_of::<SecurityAttributes>() as u32,
        descriptor,
        inherit_handle: 0,
    };
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first_instance)
        .max_instances(255)
        .reject_remote_clients(true);
    let server = unsafe {
        options.create_with_security_attributes_raw(
            pipe_name,
            &mut attributes as *mut SecurityAttributes as *mut std::ffi::c_void,
        )
    };
    unsafe {
        let _ = LocalFree(descriptor);
    }
    server
}

#[cfg(windows)]
#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut std::ffi::c_void,
    inherit_handle: i32,
}

#[cfg(windows)]
#[repr(C)]
struct SidAndAttributes {
    sid: *mut std::ffi::c_void,
    attributes: u32,
}

#[cfg(windows)]
#[repr(C)]
struct TokenUserInfo {
    user: SidAndAttributes,
}

#[cfg(windows)]
#[link(name = "Advapi32")]
unsafe extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        descriptor: *const u16,
        revision: u32,
        output: *mut *mut std::ffi::c_void,
        size: *mut u32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: *mut std::ffi::c_void, output: *mut *mut u16) -> i32;
    fn LookupAccountSidW(
        system_name: *const u16,
        sid: *mut std::ffi::c_void,
        name: *mut u16,
        name_length: *mut u32,
        domain: *mut u16,
        domain_length: *mut u32,
        use_type: *mut u32,
    ) -> i32;
    fn ImpersonateNamedPipeClient(pipe: *mut std::ffi::c_void) -> i32;
    fn RevertToSelf() -> i32;
    fn OpenThreadToken(
        thread: *mut std::ffi::c_void,
        access: u32,
        open_as_self: i32,
        token: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn OpenProcessToken(
        process: *mut std::ffi::c_void,
        access: u32,
        token: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn GetTokenInformation(
        token: *mut std::ffi::c_void,
        info_class: u32,
        info: *mut std::ffi::c_void,
        info_length: u32,
        return_length: *mut u32,
    ) -> i32;
    fn SetFileSecurityW(
        file_name: *const u16,
        security_information: u32,
        descriptor: *mut std::ffi::c_void,
    ) -> i32;
}

#[cfg(windows)]
#[link(name = "Kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> *mut std::ffi::c_void;
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn LocalFree(memory: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
fn security_descriptor(sddl: &str) -> io::Result<*mut std::ffi::c_void> {
    let encoded = sddl.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let mut descriptor = std::ptr::null_mut();
    let mut size = 0u32;
    let result = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            encoded.as_ptr(),
            1,
            &mut descriptor,
            &mut size,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(descriptor)
    }
}

#[cfg(windows)]
fn secure_windows_path(path: &Path, sddl: &str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(CastermError::Config(
                "private system path must not be a symlink".into(),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(error)),
    }
    let encoded_path = path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let descriptor = security_descriptor(sddl).map_err(io_error)?;
    let result = unsafe { SetFileSecurityW(encoded_path.as_ptr(), 0x8000_0004, descriptor) };
    unsafe {
        let _ = LocalFree(descriptor);
    }
    if result == 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(windows)]
fn windows_current_identity() -> Result<(String, String)> {
    let mut token = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), 0x0008, &mut token) } == 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    let identity = windows_token_identity(token);
    unsafe {
        let _ = CloseHandle(token);
    }
    identity
}

#[cfg(windows)]
fn windows_peer_identity(server: &NamedPipeServer) -> Result<Peer> {
    let pipe = server.as_raw_handle() as *mut std::ffi::c_void;
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    let mut token = std::ptr::null_mut();
    let token_opened = unsafe { OpenThreadToken(GetCurrentThread(), 0x0008, 1, &mut token) } != 0;
    let identity = if token_opened {
        let identity = windows_token_identity(token);
        unsafe {
            let _ = CloseHandle(token);
        }
        identity
    } else {
        Err(io_error(io::Error::last_os_error()))
    };
    let reverted = unsafe { RevertToSelf() } != 0;
    if !reverted {
        return Err(io_error(io::Error::last_os_error()));
    }
    let (username, sid) = identity?;
    Ok(Peer {
        uid: sid.clone(),
        username,
        uid_text: sid,
    })
}

#[cfg(windows)]
fn windows_token_identity(token: *mut std::ffi::c_void) -> Result<(String, String)> {
    let mut required = 0u32;
    unsafe {
        let _ = GetTokenInformation(token, 1, std::ptr::null_mut(), 0, &mut required);
    }
    if required == 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    let word_count = (required as usize).div_ceil(std::mem::size_of::<usize>());
    let mut storage = vec![0usize; word_count];
    let result = unsafe {
        GetTokenInformation(
            token,
            1,
            storage.as_mut_ptr() as *mut std::ffi::c_void,
            required,
            &mut required,
        )
    };
    if result == 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    let token_user = unsafe { &*(storage.as_ptr() as *const TokenUserInfo) };
    let mut sid_pointer = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(token_user.user.sid, &mut sid_pointer) } == 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    let sid = unsafe { wide_string(sid_pointer) };
    unsafe {
        let _ = LocalFree(sid_pointer as *mut std::ffi::c_void);
    }
    let mut name_length = 0u32;
    let mut domain_length = 0u32;
    let mut use_type = 0u32;
    unsafe {
        let _ = LookupAccountSidW(
            std::ptr::null(),
            token_user.user.sid,
            std::ptr::null_mut(),
            &mut name_length,
            std::ptr::null_mut(),
            &mut domain_length,
            &mut use_type,
        );
    }
    if name_length == 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    let mut name = vec![0u16; name_length as usize];
    let mut domain = vec![0u16; domain_length as usize];
    let result = unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            token_user.user.sid,
            name.as_mut_ptr(),
            &mut name_length,
            domain.as_mut_ptr(),
            &mut domain_length,
            &mut use_type,
        )
    };
    if result == 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    let username = String::from_utf16_lossy(&name[..name_length as usize])
        .trim_end_matches('\0')
        .to_owned();
    if username.is_empty() || username.chars().any(char::is_control) {
        return Err(CastermError::Config(
            "pipe client identity lookup failed".into(),
        ));
    }
    Ok((username, sid))
}

#[cfg(windows)]
unsafe fn wide_string(pointer: *const u16) -> String {
    let mut length = 0usize;
    while unsafe { *pointer.add(length) } != 0 {
        length += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(pointer, length) })
}

#[cfg(windows)]
fn windows_paths(persona: ServerPersona, username: &str) -> Paths {
    let org = project_variable("internal_org", "casapps");
    let name = project_variable("internal_name", env!("CARGO_PKG_NAME"));
    if persona == ServerPersona::User {
        let socket_dir = crate::config::Config::data_dir()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("sockets");
        return Paths {
            socket: PathBuf::new(),
            registry: socket_dir.join("registry.json"),
            tokens: socket_dir.join("tokens.json"),
        };
    }
    let data_dir = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join(org)
        .join(name)
        .join("data");
    let _ = username;
    Paths {
        socket: PathBuf::new(),
        registry: data_dir.join("sockets.json"),
        tokens: data_dir.join("tokens.json"),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    struct UserDispatch {
        peer: Peer,
        registry: Arc<Mutex<RegistryStore>>,
        database: Arc<Mutex<Option<Arc<SqliteStore>>>>,
        token_valid: Arc<AtomicBool>,
        maintenance: Arc<Mutex<Option<super::super::MaintenanceStatus>>>,
        relays: Arc<BrokerRelayManager>,
    }

    impl UserDispatch {
        fn new(directory: &Path) -> Self {
            Self {
                peer: Peer {
                    uid: "1000".into(),
                    username: "alice".into(),
                    uid_text: "1000".into(),
                },
                registry: Arc::new(Mutex::new(
                    RegistryStore::open(directory.join("sockets.json"), "boot-test".into())
                        .unwrap(),
                )),
                database: Arc::new(Mutex::new(None)),
                token_valid: Arc::new(AtomicBool::new(true)),
                maintenance: Arc::new(Mutex::new(None)),
                relays: BrokerRelayManager::new(),
            }
        }

        async fn call(
            &self,
            method: &str,
            params: Value,
        ) -> std::result::Result<Value, (i32, &'static str)> {
            dispatch(
                method,
                params,
                &self.peer,
                &self.registry,
                None,
                Arc::clone(&self.database),
                Arc::clone(&self.token_valid),
                Arc::clone(&self.maintenance),
                &self.relays,
            )
            .await
        }
    }

    #[tokio::test]
    async fn system_token_set_survives_database_failure_and_retries_idempotently() {
        let directory = tempfile::tempdir().unwrap();
        let registry = Arc::new(Mutex::new(
            RegistryStore::open(directory.path().join("sockets.json"), "boot-test".into()).unwrap(),
        ));
        let token_store =
            Mutex::new(BrokerTokenStore::open(directory.path().join("tokens.json")).unwrap());
        let peer = Peer {
            uid: "1000".into(),
            username: "alice".into(),
            uid_text: "1000".into(),
        };
        let database = Arc::new(Mutex::new(None));
        let token_valid = Arc::new(AtomicBool::new(true));
        let maintenance = Arc::new(Mutex::new(None));
        let relays = BrokerRelayManager::new();
        let hash = "a".repeat(64);

        let unavailable = dispatch(
            "token.set",
            json!({"hash":hash}),
            &peer,
            &registry,
            Some(&token_store),
            Arc::clone(&database),
            Arc::clone(&token_valid),
            Arc::clone(&maintenance),
            &relays,
        )
        .await
        .unwrap_err();
        assert_eq!(unavailable.0, -32001);
        assert_eq!(
            token_store.lock().await.records(),
            vec![(
                "alice".into(),
                "1000".into(),
                Some(hash.clone()),
                "active".into(),
                1
            )]
        );

        let store = Arc::new(
            SqliteStore::open(&directory.path().join("server.sqlite3"))
                .await
                .unwrap(),
        );
        store.ensure_schema().await.unwrap();
        *database.lock().await = Some(Arc::clone(&store));
        let retried = dispatch(
            "token.set",
            json!({"hash":hash}),
            &peer,
            &registry,
            Some(&token_store),
            Arc::clone(&database),
            Arc::clone(&token_valid),
            Arc::clone(&maintenance),
            &relays,
        )
        .await
        .unwrap();
        assert_eq!(retried, json!({"stored":true,"scope":"web","generation":1}));
        assert_eq!(
            store.find_system_user(&hash).await.unwrap(),
            Some(("alice".into(), "1000".into(), hash.clone()))
        );

        let revoked = dispatch(
            "token.revoke",
            json!({"scope":"web"}),
            &peer,
            &registry,
            Some(&token_store),
            Arc::clone(&database),
            Arc::clone(&token_valid),
            Arc::clone(&maintenance),
            &relays,
        )
        .await
        .unwrap();
        assert_eq!(
            revoked,
            json!({"revoked":true,"scope":"web","generation":2})
        );
        assert_eq!(store.find_system_user(&hash).await.unwrap(), None);
        assert_eq!(
            store.system_user_token_state("alice").await.unwrap(),
            Some(("1000".into(), None, "disabled".into(), 2))
        );
    }

    #[tokio::test]
    async fn user_registry_dispatch_covers_registration_lifecycle_and_errors() {
        let directory = tempfile::tempdir().unwrap();
        let state = UserDispatch::new(directory.path());

        let registered = state
            .call(
                "socket.register",
                json!({"name":"work","surface":"tui","pid":1234,"title":"work\u{0001}space","version":"1.0.0","protocol":CURRENT_PROTOCOL}),
            )
            .await
            .unwrap();
        assert_eq!(registered["registered"], true);
        assert_eq!(registered["socket"]["title"], "workspace");
        assert_eq!(registered["socket"]["state"], "live");

        let duplicate = state
            .call(
                "socket.register",
                json!({"name":"work","surface":"tui","pid":1235,"title":"duplicate","version":"1.0.0","protocol":CURRENT_PROTOCOL}),
            )
            .await
            .unwrap_err();
        assert_eq!(duplicate.0, -32602);
        assert_eq!(
            state
                .call(
                    "socket.register",
                    json!({"name":"bad name","surface":"tui","pid":1235,"title":"bad","version":"1.0.0","protocol":CURRENT_PROTOCOL}),
                )
                .await
                .unwrap_err()
                .0,
            -32602
        );
        assert_eq!(
            state
                .call(
                    "socket.register",
                    json!({"name":"old","surface":"cli","pid":1235,"title":"old","version":"1.0.0","protocol":99}),
                )
                .await
                .unwrap_err()
                .0,
            -32003
        );

        let heartbeat = state
            .call("socket.heartbeat", json!({"name":"work","title":"editor"}))
            .await
            .unwrap();
        assert_eq!(heartbeat["accepted"], true);
        assert_eq!(heartbeat["socket"]["title"], "editor");
        assert_eq!(
            state
                .call("socket.heartbeat", json!({"name":"missing","title":"none"}))
                .await
                .unwrap_err()
                .0,
            -32004
        );
        assert_eq!(
            state
                .call(
                    "socket.heartbeat",
                    json!({"name":"work","title":"x".repeat(257)})
                )
                .await
                .unwrap_err()
                .0,
            -32602
        );

        let list = state.call("socket.list", json!({})).await.unwrap();
        assert_eq!(list["sockets"].as_array().unwrap().len(), 1);
        assert_eq!(
            state
                .call("socket.list", json!({"extra":true}))
                .await
                .unwrap_err()
                .0,
            -32602
        );
        assert_eq!(
            state
                .call("socket.deregister", json!({"name":"work"}))
                .await
                .unwrap(),
            json!({"removed":true})
        );
        assert_eq!(
            state
                .call("socket.deregister", json!({"name":"work"}))
                .await
                .unwrap(),
            json!({"removed":false})
        );
        assert_eq!(
            state.call("socket.list", json!({})).await.unwrap()["sockets"],
            json!([])
        );
        assert_eq!(
            state.call("unknown.method", json!({})).await.unwrap_err().0,
            -32601
        );
        assert_eq!(
            state.call("token.list", json!({})).await.unwrap(),
            json!({"tokens":[]})
        );
        assert_eq!(
            state
                .call("token.set", json!({"hash":"invalid"}))
                .await
                .unwrap_err()
                .0,
            -32602
        );
        assert_eq!(
            state
                .call("token.set", json!({"hash":"a".repeat(64)}))
                .await
                .unwrap_err()
                .0,
            -32001
        );
        assert_eq!(
            state
                .call("token.revoke", json!({"scope":"web"}))
                .await
                .unwrap_err()
                .0,
            -32001
        );
        assert_eq!(
            state.call("server.status", json!({})).await.unwrap()["status"],
            "healthy"
        );
    }

    #[test]
    fn per_user_connection_and_request_limits_release_and_expire() {
        let rate = Arc::new(StdMutex::new(RateState {
            requests: HashMap::new(),
            connections: HashMap::new(),
        }));
        for _ in 0..4 {
            assert!(acquire_connection(&rate, "1000"));
        }
        assert!(!acquire_connection(&rate, "1000"));
        release_connection(&rate, "1000");
        assert!(acquire_connection(&rate, "1000"));
        for _ in 0..5 {
            release_connection(&rate, "1000");
        }
        assert!(rate.lock().unwrap().connections.is_empty());

        for _ in 0..10 {
            assert!(admit_request(&rate, "1000"));
        }
        assert!(!admit_request(&rate, "1000"));
        rate.lock().unwrap().requests.insert(
            "1000".into(),
            VecDeque::from([Instant::now() - Duration::from_secs(2)]),
        );
        assert!(admit_request(&rate, "1000"));
    }
}
