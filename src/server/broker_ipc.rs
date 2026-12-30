//! Privileged broker requests carried over the inherited web-child channel.

use std::{
    collections::HashMap,
    ffi::CString,
    io::{self, BufRead, BufReader, Write},
    os::fd::AsRawFd,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt, net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

use crate::{
    app::broker_ipc::BrokerNotification,
    server::registry::BrokerTokenStore,
    support::error::{CastermError, Result},
};

const MAX_PRIVATE_FRAME: usize = 4 * 1024;
const RELAY_FRAME: usize = 4 * 1024;
const RELAY_IPC_FD: i32 = 3;

fn initialize_groups(username: &CString, gid: libc::gid_t) -> io::Result<()> {
    #[cfg(target_vendor = "apple")]
    let platform_gid = libc::c_int::try_from(gid).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "primary group ID is out of range for initgroups",
        )
    })?;

    #[cfg(not(target_vendor = "apple"))]
    let platform_gid = gid;

    if unsafe { libc::initgroups(username.as_ptr(), platform_gid) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

type TokenStore = Arc<AsyncMutex<BrokerTokenStore>>;

struct RelayRecord {
    connection_id: String,
    username: String,
    uid: String,
    generation: u64,
    token_hash: String,
    sender: mpsc::Sender<RelayCommand>,
}

struct RelayCommand {
    method: String,
    params: Value,
    result: mpsc::SyncSender<std::result::Result<Value, String>>,
}

/// Tracks relays opened by this broker and binds every handle to one web child.
pub struct BrokerRelayManager {
    tokens: Mutex<Option<TokenStore>>,
    runtime: tokio::runtime::Handle,
    relays: Mutex<HashMap<String, RelayRecord>>,
}

impl BrokerRelayManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            tokens: Mutex::new(None),
            runtime: tokio::runtime::Handle::current(),
            relays: Mutex::new(HashMap::new()),
        })
    }

    pub fn set_token_store(&self, tokens: Arc<AsyncMutex<BrokerTokenStore>>) -> Result<()> {
        *self
            .tokens
            .lock()
            .map_err(|_| CastermError::Config("broker token store lock is poisoned".into()))? =
            Some(tokens);
        Ok(())
    }

    pub fn serve_web_child(self: &Arc<Self>, stream: UnixStream) {
        let manager = Arc::clone(self);
        thread::spawn(move || manager.serve_channel(stream));
    }

    pub fn invalidate_user(&self, username: &str, generation: u64) {
        let removed = if let Ok(mut relays) = self.relays.lock() {
            let ids = relays
                .iter()
                .filter(|(_, relay)| relay.username == username && relay.generation != generation)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| relays.remove(&id))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        for relay in removed {
            stop_relay(relay);
        }
    }

    fn serve_channel(self: Arc<Self>, stream: UnixStream) {
        let connection_id = uuid::Uuid::now_v7().to_string();
        let writer = match stream.try_clone() {
            Ok(writer) => Arc::new(Mutex::new(writer)),
            Err(error) => {
                tracing::warn!(error = %error, "cannot clone private broker channel");
                return;
            }
        };
        let (notification_tx, notification_rx) = mpsc::channel::<BrokerNotification>();
        let notification_writer = Arc::clone(&writer);
        let notification_task = thread::spawn(move || {
            while let Ok(notification) = notification_rx.recv() {
                let frame = json!({
                    "jsonrpc":"2.0",
                    "method":"broker.relay.notification",
                    "params":{
                        "relay_id":notification.relay_id,
                        "notification":{
                            "jsonrpc":"2.0",
                            "method":notification.method,
                            "params":notification.params
                        }
                    }
                });
                if write_frame(&notification_writer, &frame, MAX_PRIVATE_FRAME).is_err() {
                    break;
                }
            }
        });
        let mut reader = BufReader::new(stream);
        let mut partial = Vec::new();
        loop {
            let frame = match read_frame(&mut reader, &mut partial, MAX_PRIVATE_FRAME) {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(error) => {
                    let _ = write_error(&writer, Value::Null, -32600, "Invalid request");
                    tracing::warn!(error = %error, "private broker request rejected");
                    break;
                }
            };
            let request = match parse_request(&frame) {
                Ok(request) => request,
                Err((id, message)) => {
                    let _ = write_error(&writer, id, -32600, message);
                    continue;
                }
            };
            let response = self.dispatch(
                &connection_id,
                &request.method,
                request.params,
                &notification_tx,
            );
            let result = match response {
                Ok(result) => json!({"jsonrpc":"2.0","id":request.id,"result":result}),
                Err((code, message)) => {
                    json!({"jsonrpc":"2.0","id":request.id,"error":{"code":code,"message":message}})
                }
            };
            if write_frame(&writer, &result, MAX_PRIVATE_FRAME).is_err() {
                break;
            }
        }
        self.close_connection(&connection_id);
        drop(notification_tx);
        let _ = notification_task.join();
    }

    fn dispatch(
        &self,
        connection_id: &str,
        method: &str,
        params: Value,
        notifications: &mpsc::Sender<BrokerNotification>,
    ) -> std::result::Result<Value, (i32, &'static str)> {
        match method {
            "broker.auth.resolve" => {
                let params: AuthResolveParams = decode_params(params)?;
                if !crate::server::registry::valid_hash(&params.token_hash) {
                    return Err((-32602, "Invalid params"));
                }
                let tokens = self
                    .token_store()
                    .map_err(|_| (-32001, "Persistence unavailable"))?;
                let token = self
                    .runtime
                    .block_on(async { tokens.lock().await.resolve_web_hash(&params.token_hash) });
                let Some((username, uid, generation)) = token else {
                    return Ok(json!({"authenticated":false}));
                };
                let relay_id = uuid::Uuid::now_v7().to_string();
                let sender = start_relay(
                    &username,
                    &uid,
                    connection_id,
                    &relay_id,
                    generation,
                    &params.token_hash,
                    notifications.clone(),
                )
                .map_err(|_| (-32001, "Persistence unavailable"))?;
                self.relays
                    .lock()
                    .map_err(|_| (-32001, "Persistence unavailable"))?
                    .insert(
                        relay_id.clone(),
                        RelayRecord {
                            connection_id: connection_id.to_owned(),
                            username: username.clone(),
                            uid: uid.clone(),
                            generation,
                            token_hash: params.token_hash,
                            sender,
                        },
                    );
                let current = self.runtime.block_on(async {
                    tokens.lock().await.resolve_web_hash(
                        self.relays
                            .lock()
                            .ok()
                            .and_then(|relays| {
                                relays.get(&relay_id).map(|relay| relay.token_hash.clone())
                            })
                            .as_deref()
                            .unwrap_or_default(),
                    )
                });
                if current
                    .as_ref()
                    .is_none_or(|(active_user, active_uid, active_generation)| {
                        active_user != &username
                            || active_uid != &uid
                            || *active_generation != generation
                    })
                {
                    self.remove_relay(&relay_id);
                    return Ok(json!({"authenticated":false}));
                }
                Ok(json!({
                    "authenticated":true,
                    "username":username,
                    "uid":uid,
                    "token_generation":generation,
                    "relay_id":relay_id
                }))
            }
            "broker.relay.request" => {
                let params: RelayRequestParams = decode_params(params)?;
                if !relay_method_allowed(&params.method) {
                    return Err((-32601, "Method not found"));
                }
                let relay = self.current_relay(connection_id, &params.relay_id)?;
                let (result_tx, result_rx) = mpsc::sync_channel(1);
                relay
                    .sender
                    .send(RelayCommand {
                        method: params.method,
                        params: params.params,
                        result: result_tx,
                    })
                    .map_err(|_| (-32001, "Persistence unavailable"))?;
                result_rx
                    .recv_timeout(Duration::from_secs(30))
                    .map_err(|_| (-32001, "Persistence unavailable"))?
                    .map_err(|_| (-32001, "Persistence unavailable"))
            }
            "broker.relay.close" => {
                let params: RelayCloseParams = decode_params(params)?;
                let relay = {
                    let mut relays = self
                        .relays
                        .lock()
                        .map_err(|_| (-32001, "Persistence unavailable"))?;
                    let relay = relays
                        .get(&params.relay_id)
                        .ok_or((-32004, "Relay not found"))?;
                    if relay.connection_id != connection_id {
                        return Err((-32004, "Relay not found"));
                    }
                    relays.remove(&params.relay_id)
                };
                if let Some(relay) = relay {
                    stop_relay(relay);
                }
                Ok(json!({"closed":true}))
            }
            _ => Err((-32601, "Method not found")),
        }
    }

    fn current_relay(
        &self,
        connection_id: &str,
        relay_id: &str,
    ) -> std::result::Result<RelayRecord, (i32, &'static str)> {
        let relay = self
            .relays
            .lock()
            .map_err(|_| (-32001, "Persistence unavailable"))?
            .get(relay_id)
            .filter(|relay| relay.connection_id == connection_id)
            .map(|relay| {
                (
                    relay.username.clone(),
                    relay.uid.clone(),
                    relay.generation,
                    relay.token_hash.clone(),
                    relay.sender.clone(),
                )
            })
            .ok_or((-32004, "Relay not found"))?;
        let tokens = self
            .token_store()
            .map_err(|_| (-32001, "Persistence unavailable"))?;
        let current = self
            .runtime
            .block_on(async { tokens.lock().await.resolve_web_hash(&relay.3) });
        if current.as_ref().is_none_or(|(username, uid, generation)| {
            username != &relay.0 || uid != &relay.1 || generation != &relay.2
        }) {
            self.remove_relay(relay_id);
            return Err((-32004, "Relay not found"));
        }
        Ok(RelayRecord {
            connection_id: connection_id.to_owned(),
            username: relay.0,
            uid: relay.1,
            generation: relay.2,
            token_hash: relay.3,
            sender: relay.4,
        })
    }

    fn remove_relay(&self, relay_id: &str) {
        if let Ok(mut relays) = self.relays.lock()
            && let Some(relay) = relays.remove(relay_id)
        {
            stop_relay(relay);
        }
    }

    fn close_connection(&self, connection_id: &str) {
        let removed = if let Ok(mut relays) = self.relays.lock() {
            let ids = relays
                .iter()
                .filter(|(_, relay)| relay.connection_id == connection_id)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| relays.remove(&id))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        for relay in removed {
            stop_relay(relay);
        }
    }

    fn token_store(&self) -> Result<TokenStore> {
        self.tokens
            .lock()
            .map_err(|_| CastermError::Config("broker token store lock is poisoned".into()))?
            .clone()
            .ok_or_else(|| CastermError::Config("broker token store is unavailable".into()))
    }
}

fn stop_relay(relay: RelayRecord) {
    let (result, _) = mpsc::sync_channel(1);
    let _ = relay.sender.send(RelayCommand {
        method: String::new(),
        params: Value::Null,
        result,
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthResolveParams {
    token_hash: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayRequestParams {
    relay_id: String,
    method: String,
    params: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayCloseParams {
    relay_id: String,
}

struct PrivateRequest {
    id: Value,
    method: String,
    params: Value,
}

fn decode_params<T: for<'de> Deserialize<'de>>(
    value: Value,
) -> std::result::Result<T, (i32, &'static str)> {
    serde_json::from_value(value).map_err(|_| (-32602, "Invalid params"))
}

fn parse_request(frame: &[u8]) -> std::result::Result<PrivateRequest, (Value, &'static str)> {
    let request: Value =
        serde_json::from_slice(frame).map_err(|_| (Value::Null, "Invalid request"))?;
    let object = request
        .as_object()
        .ok_or((Value::Null, "Invalid request"))?;
    if object.len() != 4
        || object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || object
            .get("params")
            .is_none_or(|params| !params.is_object())
    {
        return Err((Value::Null, "Invalid request"));
    }
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(|id| Value::String(id.to_owned()))
        .ok_or((Value::Null, "Invalid request"))?;
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .ok_or((id.clone(), "Invalid request"))?
        .to_owned();
    Ok(PrivateRequest {
        id,
        method,
        params: object
            .get("params")
            .cloned()
            .ok_or((Value::Null, "Invalid request"))?,
    })
}

fn relay_method_allowed(method: &str) -> bool {
    matches!(
        method,
        "socket.list"
            | "instance.create"
            | "instance.attach"
            | "instance.input"
            | "instance.resize"
            | "instance.detach"
            | "instance.close"
            | "token.set"
            | "token.revoke"
            | "token.list"
    )
}

fn write_error(
    writer: &Arc<Mutex<UnixStream>>,
    id: Value,
    code: i32,
    message: &'static str,
) -> io::Result<()> {
    write_frame(
        writer,
        &json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
        MAX_PRIVATE_FRAME,
    )
}

fn write_frame(writer: &Arc<Mutex<UnixStream>>, value: &Value, limit: usize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if bytes.len().saturating_add(1) > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    bytes.push(b'\n');
    let mut stream = writer
        .lock()
        .map_err(|_| io::Error::other("private broker writer is poisoned"))?;
    stream.write_all(&bytes)?;
    stream.flush()
}

fn read_frame(
    reader: &mut impl BufRead,
    partial: &mut Vec<u8>,
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return if partial.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated message",
                ))
            };
        }
        let count = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |index| index + 1);
        if partial.len().saturating_add(count) > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "message too large",
            ));
        }
        let complete = bytes[count - 1] == b'\n';
        partial.extend_from_slice(&bytes[..count]);
        reader.consume(count);
        if complete {
            partial.pop();
            if partial.last() == Some(&b'\r') {
                partial.pop();
            }
            return Ok(Some(std::mem::take(partial)));
        }
    }
}

fn start_relay(
    username: &str,
    uid: &str,
    _connection_id: &str,
    relay_id: &str,
    _generation: u64,
    _token_hash: &str,
    notifications: mpsc::Sender<BrokerNotification>,
) -> Result<mpsc::Sender<RelayCommand>> {
    let account = lookup_user(username, uid)?;
    let (broker_stream, relay_stream) = UnixStream::pair()?;
    broker_stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    let relay_fd = relay_stream.as_raw_fd();
    let relay_id = relay_id.to_owned();
    let (commands_tx, commands_rx) = mpsc::channel::<RelayCommand>();
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg(crate::app::relay::RELAY_IPC_ARG)
        .arg(RELAY_IPC_FD.to_string())
        .env_clear()
        .env("HOME", &account.home)
        .env("USER", username)
        .env("LOGNAME", username)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&account.home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let username_c = CString::new(username)
        .map_err(|_| CastermError::Config("invalid system username".into()))?;
    let home_c = CString::new(account.home.as_os_str().as_encoded_bytes())
        .map_err(|_| CastermError::Config("invalid system-user home directory".into()))?;
    let target_uid = account.uid;
    let target_gid = account.gid;
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(relay_fd, RELAY_IPC_FD) < 0 {
                return Err(io::Error::last_os_error());
            }
            initialize_groups(&username_c, target_gid)?;
            if libc::setgid(target_gid) != 0 || libc::setuid(target_uid) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getuid() != target_uid || libc::geteuid() != target_uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "privilege drop verification failed",
                ));
            }
            if libc::chdir(home_c.as_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command
        .spawn()
        .map_err(|error| CastermError::Config(format!("cannot start user relay: {error}")))?;
    drop(relay_stream);
    thread::spawn(move || relay_worker(broker_stream, child, relay_id, commands_rx, notifications));
    Ok(commands_tx)
}

struct UserAccount {
    uid: libc::uid_t,
    gid: libc::gid_t,
    home: PathBuf,
}

fn lookup_user(username: &str, expected_uid: &str) -> Result<UserAccount> {
    let username_c = CString::new(username)
        .map_err(|_| CastermError::Config("invalid system username".into()))?;
    let expected_uid = expected_uid
        .parse::<libc::uid_t>()
        .map_err(|_| CastermError::Config("system user UID is unavailable".into()))?;
    let mut record = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut buffer = vec![0u8; 16 * 1024];
    let mut result = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwnam_r(
            username_c.as_ptr(),
            record.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if status != 0 || result.is_null() {
        return Err(CastermError::Config(
            "system user account is unavailable".into(),
        ));
    }
    let record = unsafe { record.assume_init() };
    if record.pw_uid != expected_uid || record.pw_dir.is_null() {
        return Err(CastermError::Config("system user identity changed".into()));
    }
    let home = unsafe { std::ffi::CStr::from_ptr(record.pw_dir) }
        .to_string_lossy()
        .into_owned();
    Ok(UserAccount {
        uid: record.pw_uid,
        gid: record.pw_gid,
        home: PathBuf::from(home),
    })
}

fn relay_worker(
    mut stream: UnixStream,
    mut child: Child,
    relay_id: String,
    commands: mpsc::Receiver<RelayCommand>,
    notifications: mpsc::Sender<BrokerNotification>,
) {
    let reader_stream = match stream.try_clone() {
        Ok(reader) => reader,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
    };
    let _ = reader_stream.set_read_timeout(Some(Duration::from_millis(50)));
    let mut reader = BufReader::new(reader_stream);
    let mut partial = Vec::new();
    let mut next_id = 1u64;
    loop {
        match commands.recv_timeout(Duration::from_millis(10)) {
            Ok(command) if command.method.is_empty() => break,
            Ok(command) => {
                let id = next_id.to_string();
                next_id = next_id.wrapping_add(1).max(1);
                let request = json!({
                    "jsonrpc":"2.0",
                    "id":id,
                    "method":command.method,
                    "params":command.params
                });
                if write_relay_frame(&mut stream, &request).is_err() {
                    let _ = command.result.send(Err("relay unavailable".into()));
                    break;
                }
                let mut response = None;
                while response.is_none() {
                    match read_frame(&mut reader, &mut partial, RELAY_FRAME) {
                        Ok(Some(frame)) => {
                            let Ok(value) = serde_json::from_slice::<Value>(&frame) else {
                                break;
                            };
                            if value.get("method").and_then(Value::as_str)
                                == Some("instance.output")
                            {
                                let params = value.get("params").cloned().unwrap_or(Value::Null);
                                let _ = notifications.send(BrokerNotification {
                                    relay_id: relay_id.clone(),
                                    method: "instance.output".into(),
                                    params,
                                });
                            } else if value.get("id").and_then(Value::as_str) == Some(id.as_str()) {
                                response = Some(if let Some(result) = value.get("result") {
                                    Ok(result.clone())
                                } else {
                                    Err("relay request failed".into())
                                });
                            }
                        }
                        Ok(None) => break,
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                            ) => {}
                        Err(_) => break,
                    }
                }
                match response {
                    Some(result) => {
                        let _ = command.result.send(result);
                    }
                    None => {
                        let _ = command.result.send(Err("relay unavailable".into()));
                        break;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                match read_frame(&mut reader, &mut partial, RELAY_FRAME) {
                    Ok(Some(frame)) => {
                        if let Ok(value) = serde_json::from_slice::<Value>(&frame)
                            && value.get("method").and_then(Value::as_str)
                                == Some("instance.output")
                            && let Some(params) =
                                value.get("params").filter(|value| value.is_object())
                        {
                            let _ = notifications.send(BrokerNotification {
                                relay_id: relay_id.clone(),
                                method: "instance.output".into(),
                                params: params.clone(),
                            });
                        }
                    }
                    Ok(None) => break,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                        ) => {}
                    Err(_) => break,
                }
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn write_relay_frame(stream: &mut UnixStream, value: &Value) -> io::Result<()> {
    let mut frame = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if frame.len().saturating_add(1) > RELAY_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "relay message too large",
        ));
    }
    frame.push(b'\n');
    stream.write_all(&frame)?;
    stream.flush()
}

pub async fn spawn_web_child(
    listener: std::net::TcpListener,
    relays: Arc<BrokerRelayManager>,
    config_path: Option<&std::path::Path>,
    port_override: Option<&str>,
    address_override: Option<&str>,
    baseurl_override: Option<&str>,
    debug_enabled: bool,
) -> Result<()> {
    let service_user = crate::server::registry_socket::internal_name().to_ascii_lowercase();
    let service_home = std::env::var_os("DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            crate::config::Config::data_dir()
                .parent()
                .map(Path::to_path_buf)
        })
        .ok_or_else(|| CastermError::Config("service data directory is unavailable".into()))?;
    let account = ensure_service_account(&service_user, &service_home)?;
    prepare_service_directory(&account.home, account.uid, account.gid)?;
    if let Some(config_dir) = config_path.and_then(Path::parent) {
        prepare_service_directory(config_dir, account.uid, account.gid)?;
    }
    let (broker_stream, child_stream) = UnixStream::pair()?;
    let child_fd = child_stream.as_raw_fd();
    use std::os::fd::AsRawFd as _;
    let listener_fd = listener.as_raw_fd();
    let username_c = CString::new(service_user.as_str())
        .map_err(|_| CastermError::Config("invalid service account".into()))?;
    let home_c = CString::new(account.home.as_os_str().as_encoded_bytes())
        .map_err(|_| CastermError::Config("invalid service home directory".into()))?;
    let target_uid = account.uid;
    let target_gid = account.gid;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--web-child-ipc-fd")
        .arg("3")
        .arg("--web-child-listener-fd")
        .arg("4")
        .env_clear()
        .env("HOME", &account.home)
        .env("USER", &service_user)
        .env("LOGNAME", &service_user)
        .env("DEBUG", debug_enabled.to_string())
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&account.home)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    for key in [
        "CONFIG_DIR",
        "DATA_DIR",
        "DATABASE_DIR",
        "CACHE_DIR",
        "LOG_DIR",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    if let Some(path) = config_path {
        command.arg("--config").arg(path);
    }
    if let Some(port) = port_override {
        command.arg("--port").arg(port);
    }
    if let Some(address) = address_override {
        command.arg("--address").arg(address);
    }
    if let Some(baseurl) = baseurl_override {
        command.arg("--baseurl").arg(baseurl);
    }
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(child_fd, 3) < 0 || libc::dup2(listener_fd, 4) < 0 {
                return Err(io::Error::last_os_error());
            }
            initialize_groups(&username_c, target_gid)?;
            if libc::setgid(target_gid) != 0 || libc::setuid(target_uid) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getuid() != target_uid || libc::geteuid() != target_uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "privilege drop verification failed",
                ));
            }
            if libc::chdir(home_c.as_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn().map_err(|error| {
        CastermError::Config(format!("cannot start restricted web child: {error}"))
    })?;
    drop(child_stream);
    relays.serve_web_child(broker_stream);
    let status = tokio::task::spawn_blocking(move || {
        let mut child = child;
        child.wait()
    })
    .await
    .map_err(|_| CastermError::Config("restricted web child wait task failed".into()))?
    .map_err(|error| CastermError::Config(format!("restricted web child wait failed: {error}")))?;
    if !status.success() {
        return Err(CastermError::Config(
            "restricted web child exited unsuccessfully".into(),
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn ensure_service_account(username: &str, home: &Path) -> Result<UserAccount> {
    if let Ok(account) = lookup_service_user(username) {
        return Ok(account);
    }
    if unsafe { libc::geteuid() } != 0 {
        return Err(CastermError::Config(
            "system server startup requires root to create its service account".into(),
        ));
    }
    if username.is_empty()
        || !username
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte))
    {
        return Err(CastermError::Config("invalid service account name".into()));
    }
    let alpine = Path::new("/etc/alpine-release").is_file();
    let group_command = if alpine { "addgroup" } else { "groupadd" };
    let group_args = if alpine {
        vec!["-S", username]
    } else {
        vec!["--system", username]
    };
    let group_status = Command::new(group_command)
        .args(group_args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| CastermError::Config("cannot create service group".into()))?;
    if !group_status.success() && !service_group_exists(username)? {
        return Err(CastermError::Config("cannot create service group".into()));
    }
    let home = home.to_string_lossy();
    let (user_command, user_args) = if alpine {
        (
            "adduser",
            vec![
                "-S",
                "-D",
                "-H",
                "-h",
                home.as_ref(),
                "-s",
                "/sbin/nologin",
                "-G",
                username,
                username,
            ],
        )
    } else {
        (
            "useradd",
            vec![
                "--system",
                "--no-create-home",
                "--home-dir",
                home.as_ref(),
                "--shell",
                "/usr/sbin/nologin",
                "--gid",
                username,
                username,
            ],
        )
    };
    let user_status = Command::new(user_command)
        .args(user_args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| CastermError::Config("cannot create service account".into()))?;
    if !user_status.success() {
        return lookup_service_user(username)
            .map_err(|_| CastermError::Config("cannot create service account".into()));
    }
    lookup_service_user(username)
}

#[cfg(not(target_os = "linux"))]
fn ensure_service_account(username: &str, _home: &Path) -> Result<UserAccount> {
    lookup_service_user(username)
}

#[cfg(target_os = "linux")]
fn service_group_exists(group: &str) -> Result<bool> {
    let group =
        CString::new(group).map_err(|_| CastermError::Config("invalid service group".into()))?;
    let mut record = std::mem::MaybeUninit::<libc::group>::zeroed();
    let mut buffer = vec![0u8; 16 * 1024];
    let mut result = std::ptr::null_mut();
    let status = unsafe {
        libc::getgrnam_r(
            group.as_ptr(),
            record.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if status != 0 {
        return Err(CastermError::Config("cannot inspect service group".into()));
    }
    Ok(!result.is_null())
}

fn prepare_service_directory(path: &Path, uid: libc::uid_t, gid: libc::gid_t) -> Result<()> {
    std::fs::create_dir_all(path)
        .map_err(|_| CastermError::Config("cannot create a service directory".into()))?;
    chown_service_tree(path, uid, gid)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o750))
        .map_err(|_| CastermError::Config("cannot set service directory permissions".into()))
}

fn chown_service_tree(path: &Path, uid: libc::uid_t, gid: libc::gid_t) -> Result<()> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|_| CastermError::Config("cannot inspect a service path".into()))?;
    if metadata.is_dir() {
        for entry in std::fs::read_dir(path)
            .map_err(|_| CastermError::Config("cannot inspect a service directory".into()))?
        {
            let entry = entry
                .map_err(|_| CastermError::Config("cannot inspect a service directory".into()))?;
            chown_service_tree(&entry.path(), uid, gid)?;
        }
    }
    let path_c = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| CastermError::Config("invalid service path".into()))?;
    if unsafe { libc::lchown(path_c.as_ptr(), uid, gid) } != 0 {
        return Err(CastermError::Config(
            "cannot set service path ownership".into(),
        ));
    }
    Ok(())
}

fn lookup_service_user(username: &str) -> Result<UserAccount> {
    let username_c = CString::new(username)
        .map_err(|_| CastermError::Config("invalid service account".into()))?;
    let mut record = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut buffer = vec![0u8; 16 * 1024];
    let mut result = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwnam_r(
            username_c.as_ptr(),
            record.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        )
    };
    if status != 0 || result.is_null() {
        return Err(CastermError::Config(
            "required service account is unavailable".into(),
        ));
    }
    let record = unsafe { record.assume_init() };
    if record.pw_dir.is_null() {
        return Err(CastermError::Config(
            "service account home is unavailable".into(),
        ));
    }
    let home = unsafe { std::ffi::CStr::from_ptr(record.pw_dir) }
        .to_string_lossy()
        .into_owned();
    Ok(UserAccount {
        uid: record.pw_uid,
        gid: record.pw_gid,
        home: PathBuf::from(home),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_PRIVATE_FRAME, parse_request, prepare_service_directory, read_frame,
        relay_method_allowed, write_error, write_frame,
    };
    use serde_json::{Value, json};
    use std::{
        io::{BufReader, Cursor},
        os::unix::fs::{MetadataExt, PermissionsExt},
        os::unix::net::UnixStream,
        sync::{Arc, Mutex},
    };

    #[test]
    fn service_directory_is_private_and_owned_recursively() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("service");
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let file = nested.join("state.db");
        std::fs::write(&file, b"state").unwrap();

        let uid = unsafe { libc::getuid() };
        let gid = unsafe { libc::getgid() };
        prepare_service_directory(&root, uid, gid).unwrap();

        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o750
        );
        for path in [&root, &nested, &file] {
            let metadata = std::fs::symlink_metadata(path).unwrap();
            assert_eq!(metadata.uid(), uid);
            assert_eq!(metadata.gid(), gid);
        }
    }

    #[test]
    fn broker_forwards_only_the_closed_relay_method_set() {
        for method in [
            "socket.list",
            "instance.create",
            "instance.attach",
            "instance.input",
            "instance.resize",
            "instance.detach",
            "instance.close",
            "token.set",
            "token.revoke",
            "token.list",
        ] {
            assert!(relay_method_allowed(method), "{method}");
        }
        for method in ["socket.register", "instance.exec", "unknown"] {
            assert!(!relay_method_allowed(method), "{method}");
        }
    }

    #[test]
    fn private_requests_require_a_closed_json_rpc_envelope() {
        let request =
            parse_request(br#"{"jsonrpc":"2.0","id":"1","method":"socket.list","params":{}}"#)
                .unwrap();
        assert_eq!(request.id, Value::String("1".into()));
        assert_eq!(request.method, "socket.list");
        assert_eq!(request.params, json!({}));
        for invalid in [
            br#"[]"#.as_slice(),
            br#"{"jsonrpc":"1.0","id":"1","method":"socket.list","params":{}}"#,
            br#"{"jsonrpc":"2.0","id":"1","method":"socket.list","params":{},"extra":true}"#,
            br#"{"jsonrpc":"2.0","id":"","method":"socket.list","params":{}}"#,
            br#"{"jsonrpc":"2.0","id":"1","method":4,"params":{}}"#,
            b"not json",
        ] {
            assert!(parse_request(invalid).is_err(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn private_frames_round_trip_and_enforce_size_and_truncation() {
        let (reader, writer) = UnixStream::pair().unwrap();
        let writer = Arc::new(Mutex::new(writer));
        let message = json!({"jsonrpc":"2.0","id":"1","result":{"ok":true}});
        write_frame(&writer, &message, MAX_PRIVATE_FRAME).unwrap();
        let mut reader = BufReader::new(reader);
        let frame = read_frame(&mut reader, &mut Vec::new(), MAX_PRIVATE_FRAME)
            .unwrap()
            .unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&frame).unwrap(), message);

        let mut crlf = BufReader::new(Cursor::new(b"frame\r\n"));
        assert_eq!(
            read_frame(&mut crlf, &mut Vec::new(), MAX_PRIVATE_FRAME).unwrap(),
            Some(b"frame".to_vec())
        );
        let mut truncated = BufReader::new(Cursor::new(b"partial"));
        assert!(read_frame(&mut truncated, &mut Vec::new(), MAX_PRIVATE_FRAME).is_err());
        let mut oversized = BufReader::new(Cursor::new(vec![b'x'; MAX_PRIVATE_FRAME + 1]));
        assert!(read_frame(&mut oversized, &mut Vec::new(), MAX_PRIVATE_FRAME).is_err());

        let (mut error_reader, error_writer) = UnixStream::pair().unwrap();
        write_error(
            &Arc::new(Mutex::new(error_writer)),
            json!("2"),
            -32601,
            "Not found",
        )
        .unwrap();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut error_reader, &mut bytes).unwrap();
        assert!(bytes.ends_with(b"\n"));
    }
}
