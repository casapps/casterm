//! JSON-RPC 2.0 client for per-user instance and registry sockets.

use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::support::error::{CastermError, Result};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_DATA_BYTES: usize = 48 * 1024;

#[derive(Debug, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SocketRegistration {
    pub name: String,
    pub surface: crate::app::instance_service::InstanceSurface,
    pub pid: u32,
    pub title: String,
    pub version: String,
    pub protocol: u32,
}

/// Owns a durable registry entry and retries registration after broker loss.
#[cfg(unix)]
pub struct RegistryLease {
    commands: std::sync::mpsc::Sender<RegistryCommand>,
    worker: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
enum RegistryCommand {
    Title(String),
    Stop,
}

#[cfg(unix)]
impl RegistryLease {
    pub fn start(registration: SocketRegistration) -> Result<Self> {
        if !validate_name(&registration.name)
            || registration.title.len() > 256
            || registration.title.chars().any(char::is_control)
            || registration.protocol != PROTOCOL_VERSION
        {
            return Err(socket_error("invalid registry registration"));
        }
        unix::registry_register(&registration)?;
        let (commands, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut registration = registration;
            let mut registered = true;
            let mut retry = Duration::from_secs(1);
            loop {
                if registered {
                    match unix::registry_heartbeat(&registration.name, &registration.title) {
                        Ok(()) => match receiver.recv_timeout(Duration::from_secs(5)) {
                            Ok(RegistryCommand::Stop)
                            | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                            Ok(RegistryCommand::Title(title)) => registration.title = title,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        },
                        Err(error) => {
                            tracing::warn!(error = %error, name = %registration.name, "instance registry heartbeat failed");
                            registered = false;
                            retry = Duration::from_secs(1);
                        }
                    }
                } else {
                    match unix::registry_register(&registration) {
                        Ok(()) => {
                            registered = true;
                            retry = Duration::from_secs(1);
                        }
                        Err(error) => {
                            tracing::warn!(error = %error, name = %registration.name, "instance registry registration failed");
                            match receiver.recv_timeout(retry) {
                                Ok(RegistryCommand::Stop)
                                | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                                Ok(RegistryCommand::Title(title)) => registration.title = title,
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            }
                            retry = (retry * 2).min(Duration::from_secs(30));
                        }
                    }
                }
            }
            if registered && let Err(error) = unix::registry_deregister(&registration.name) {
                tracing::warn!(error = %error, name = %registration.name, "instance registry deregistration failed");
            }
        });
        Ok(Self {
            commands,
            worker: Some(worker),
        })
    }

    pub fn update_title(&self, title: String) -> Result<()> {
        if title.len() > 256 || title.chars().any(char::is_control) {
            return Err(socket_error("invalid instance title"));
        }
        self.commands
            .send(RegistryCommand::Title(title))
            .map_err(|_| socket_error("registry worker stopped"))
    }
}

#[cfg(unix)]
impl Drop for RegistryLease {
    fn drop(&mut self) {
        let _ = self.commands.send(RegistryCommand::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn socket_error(message: impl Into<String>) -> CastermError {
    CastermError::Session(format!("instance socket: {}", message.into()))
}

pub fn validate_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = *chunk.get(1).unwrap_or(&0);
        let c = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(a >> 2) as usize] as char);
        out.push(TABLE[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b & 15) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(c & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn decode_base64(value: &str) -> Result<Vec<u8>> {
    if value.len() % 4 != 0 {
        return Err(socket_error("invalid base64 length"));
    }
    let chunks = value.as_bytes().as_chunks::<4>().0;
    let count = chunks.len();
    let mut out = Vec::with_capacity(count * 3);
    for (index, chunk) in chunks.iter().enumerate() {
        let final_chunk = index + 1 == count;
        let a = base64_digit(chunk[0])?;
        let b = base64_digit(chunk[1])?;
        let c = if chunk[2] == b'=' {
            0
        } else {
            base64_digit(chunk[2])?
        };
        let d = if chunk[3] == b'=' {
            0
        } else {
            base64_digit(chunk[3])?
        };
        if (chunk[2] == b'=' && (chunk[3] != b'=' || !final_chunk || b & 15 != 0))
            || (chunk[3] == b'=' && (!final_chunk || c & 3 != 0))
        {
            return Err(socket_error("non-canonical base64 padding"));
        }
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            out.push((b << 4) | (c >> 2));
        }
        if chunk[3] != b'=' {
            out.push((c << 6) | d);
        }
        if out.len() > MAX_DATA_BYTES {
            return Err(socket_error("decoded data exceeds 48 KiB"));
        }
    }
    Ok(out)
}

fn base64_digit(byte: u8) -> Result<u8> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(socket_error("invalid base64 character")),
    }
}

fn read_frame(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    let mut frame = Vec::new();
    read_frame_into(reader, &mut frame)
}

fn read_frame_into(reader: &mut impl BufRead, frame: &mut Vec<u8>) -> Result<Option<Vec<u8>>> {
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return if frame.is_empty() {
                Ok(None)
            } else {
                Err(socket_error("truncated JSON-RPC frame"))
            };
        }
        let count = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |at| at + 1);
        if frame.len().saturating_add(count) > MAX_FRAME_BYTES {
            return Err(socket_error("JSON-RPC frame exceeds 1 MiB"));
        }
        let complete = bytes[count - 1] == b'\n';
        frame.extend_from_slice(&bytes[..count]);
        reader.consume(count);
        if complete {
            frame.pop();
            if frame.last() == Some(&b'\r') {
                frame.pop();
            }
            if frame.is_empty() {
                return Err(socket_error("empty JSON-RPC frame"));
            }
            return Ok(Some(std::mem::take(frame)));
        }
    }
}

fn write_frame(writer: &mut impl Write, value: &Value) -> Result<()> {
    let mut frame = serde_json::to_vec(value)?;
    if frame.len() + 1 > MAX_FRAME_BYTES {
        return Err(socket_error("JSON-RPC frame exceeds 1 MiB"));
    }
    frame.push(b'\n');
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

/// A terminal output item produced by an attached host stream.
#[derive(Debug)]
pub enum HostOutput {
    Data(Vec<u8>),
    Eof(Option<i32>),
    Done,
}

/// The live attachment operations implemented by the native UI loop.
pub trait InstanceHostStream: Send + Sync {
    fn input(&self, bytes: &[u8]) -> Result<()>;
    fn resize(&self, cols: u16, rows: u16) -> Result<(u16, u16)>;
    fn recv_timeout(&self, timeout: Duration) -> Result<Option<HostOutput>>;
    fn detach(&self) -> Result<()>;
}

/// The process-owned operations exposed through one `{name}.sock`.
pub trait InstanceSocketHost: Send + Sync + 'static {
    fn attach(
        &self,
        rows: u16,
        cols: u16,
    ) -> Result<(u16, u16, std::sync::Arc<dyn InstanceHostStream>)>;
    fn close(&self) -> Result<()>;
    fn is_closed(&self) -> bool {
        false
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::io::ErrorKind;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    static REQUEST_ID: AtomicU64 = AtomicU64::new(1);

    fn uid() -> u32 {
        unsafe { libc::getuid() }
    }

    fn peer_uid(stream: &UnixStream) -> Result<u32> {
        #[cfg(target_os = "linux")]
        {
            let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            let rc = unsafe {
                libc::getsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    &mut cred as *mut _ as *mut libc::c_void,
                    &mut len,
                )
            };
            if rc == 0 && len as usize == std::mem::size_of::<libc::ucred>() {
                Ok(cred.uid)
            } else {
                Err(socket_error("peer credential lookup failed"))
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
            let mut peer_uid: libc::uid_t = 0;
            let mut peer_gid: libc::gid_t = 0;
            let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut peer_uid, &mut peer_gid) };
            if rc == 0 {
                Ok(peer_uid)
            } else {
                Err(socket_error("peer credential lookup failed"))
            }
        }
        #[cfg(not(any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        )))]
        {
            let _ = stream;
            Err(socket_error(
                "peer credential checks are unavailable on this platform",
            ))
        }
    }

    fn require_peer(stream: &UnixStream, expected: u32) -> Result<()> {
        if peer_uid(stream)? != expected {
            return Err(socket_error(
                "socket peer credential does not match its owner",
            ));
        }
        Ok(())
    }

    fn ensure_private_dir(path: &Path) -> Result<()> {
        std::fs::create_dir_all(path)?;
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_dir() || metadata.uid() != uid() {
            return Err(socket_error(
                "socket directory is not owned by the current user",
            ));
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    pub fn socket_dir() -> PathBuf {
        crate::config::Config::data_dir()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("sockets")
    }

    pub fn instance_path(name: &str) -> Result<PathBuf> {
        if !validate_name(name) {
            return Err(socket_error("invalid instance name"));
        }
        Ok(socket_dir().join("client").join(format!("{name}.sock")))
    }

    fn connect_instance(name: &str) -> Result<UnixStream> {
        let stream = UnixStream::connect(instance_path(name)?)?;
        require_peer(&stream, uid())?;
        Ok(stream)
    }

    fn connect_registry() -> Result<UnixStream> {
        let system_path = PathBuf::from("/var/run/casapps/casterm/casterm_server.sock");
        if let Ok(stream) = UnixStream::connect(system_path) {
            let path = PathBuf::from("/var/run/casapps/casterm/casterm_server.sock");
            let socket_owner = std::fs::symlink_metadata(path)?.uid();
            let peer = peer_uid(&stream)?;
            if peer != 0 && peer != socket_owner {
                return Err(socket_error(
                    "system registry peer is neither root nor its service user",
                ));
            }
            return Ok(stream);
        }
        let path = socket_dir().join("casterm_server.sock");
        let stream = UnixStream::connect(&path)?;
        require_peer(&stream, uid())?;
        Ok(stream)
    }

    fn request(stream: &mut UnixStream, method: &str, params: Value) -> Result<Value> {
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(Duration::from_secs(30)))?;
        let id = REQUEST_ID.fetch_add(1, Ordering::Relaxed).to_string();
        write_frame(
            stream,
            &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
        )?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let frame = read_frame(&mut reader)?
            .ok_or_else(|| socket_error("socket closed before response"))?;
        let response: Value = serde_json::from_slice(&frame)?;
        if response.get("id").and_then(Value::as_str) != Some(id.as_str()) {
            return Err(socket_error("unexpected JSON-RPC response id"));
        }
        if let Some(error) = response.get("error") {
            return Err(socket_error(format!("remote error: {error}")));
        }
        response
            .get("result")
            .cloned()
            .ok_or_else(|| socket_error("response has no result"))
    }

    pub fn registry_list() -> Result<Vec<crate::app::instance_service::InstanceRecord>> {
        let result = request(&mut connect_registry()?, "socket.list", json!({}))?;
        serde_json::from_value(
            result
                .get("sockets")
                .cloned()
                .ok_or_else(|| socket_error("socket.list has no sockets field"))?,
        )
        .map_err(Into::into)
    }

    pub fn registry_status() -> Result<Value> {
        request(&mut connect_registry()?, "server.status", json!({}))
    }

    pub fn registry_token_request(method: &str, params: Value) -> Result<Value> {
        if !matches!(method, "token.set" | "token.revoke" | "token.list") || !params.is_object() {
            return Err(socket_error("invalid token registry request"));
        }
        request(&mut connect_registry()?, method, params)
    }

    pub fn registry_register(registration: &super::SocketRegistration) -> Result<()> {
        if !validate_name(&registration.name)
            || registration.title.len() > 256
            || registration.title.chars().any(char::is_control)
            || registration.protocol != PROTOCOL_VERSION
        {
            return Err(socket_error("invalid registration fields"));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RegistrationResult {
            registered: bool,
            socket: crate::app::instance_service::InstanceRecord,
        }
        let result = request(
            &mut connect_registry()?,
            "socket.register",
            serde_json::to_value(registration)?,
        )?;
        let response: RegistrationResult = serde_json::from_value(result)?;
        if !response.registered || response.socket.name != registration.name {
            return Err(socket_error(
                "registry returned an invalid registration result",
            ));
        }
        Ok(())
    }

    pub fn registry_heartbeat(name: &str, title: &str) -> Result<()> {
        if !validate_name(name) || title.len() > 256 || title.chars().any(char::is_control) {
            return Err(socket_error("invalid heartbeat fields"));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct HeartbeatResult {
            accepted: bool,
            socket: crate::app::instance_service::InstanceRecord,
        }
        let result = request(
            &mut connect_registry()?,
            "socket.heartbeat",
            json!({"name":name,"title":title}),
        )?;
        let response: HeartbeatResult = serde_json::from_value(result)?;
        if !response.accepted || response.socket.name != name {
            return Err(socket_error(
                "registry returned an invalid heartbeat result",
            ));
        }
        Ok(())
    }

    pub fn registry_deregister(name: &str) -> Result<bool> {
        if !validate_name(name) {
            return Err(socket_error("invalid instance name"));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct DeregisterResult {
            removed: bool,
        }
        let result = request(
            &mut connect_registry()?,
            "socket.deregister",
            json!({"name":name}),
        )?;
        let response: DeregisterResult = serde_json::from_value(result)?;
        Ok(response.removed)
    }

    pub struct RegistrySocketClient;

    impl RegistrySocketClient {
        pub fn list() -> Result<Vec<crate::app::instance_service::InstanceRecord>> {
            registry_list()
        }
        pub fn register(registration: &SocketRegistration) -> Result<()> {
            registry_register(registration)
        }
        pub fn heartbeat(name: &str, title: &str) -> Result<()> {
            registry_heartbeat(name, title)
        }
        pub fn deregister(name: &str) -> Result<bool> {
            registry_deregister(name)
        }
    }

    pub struct LocalInstanceSocket {
        name: String,
        writer: UnixStream,
        reader: BufReader<UnixStream>,
        stream_id: String,
        pending: std::collections::VecDeque<Value>,
        partial_frame: Vec<u8>,
        sequence: u64,
        eof: bool,
    }

    impl LocalInstanceSocket {
        pub fn attach(name: &str, cols: u16, rows: u16) -> Result<Self> {
            if !validate_name(name) || !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
                return Err(socket_error("invalid attach dimensions or name"));
            }
            let mut writer = connect_instance(name)?;
            let reader = BufReader::new(writer.try_clone()?);
            let id = REQUEST_ID.fetch_add(1, Ordering::Relaxed).to_string();
            write_frame(
                &mut writer,
                &json!({"jsonrpc":"2.0","id":id,"method":"instance.attach","params":{"name":name,"rows":rows,"cols":cols}}),
            )?;
            let mut reader = reader;
            let frame = read_frame(&mut reader)?
                .ok_or_else(|| socket_error("instance closed during attach"))?;
            let response: Value = serde_json::from_slice(&frame)?;
            if response.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                return Err(socket_error("unexpected attach response id"));
            }
            if let Some(error) = response.get("error") {
                return Err(socket_error(format!("attach failed: {error}")));
            }
            let result = response
                .get("result")
                .ok_or_else(|| socket_error("attach result is missing"))?;
            let stream_id = result
                .get("stream_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| socket_error("attach stream_id is invalid"))?
                .to_string();
            let effective_rows = result.get("rows").and_then(Value::as_u64).unwrap_or(0);
            let effective_cols = result.get("cols").and_then(Value::as_u64).unwrap_or(0);
            if !(1..=1000).contains(&effective_rows) || !(1..=1000).contains(&effective_cols) {
                return Err(socket_error("attach effective dimensions are invalid"));
            }
            Ok(Self {
                name: name.to_string(),
                writer,
                reader,
                stream_id,
                pending: std::collections::VecDeque::new(),
                partial_frame: Vec::new(),
                sequence: 1,
                eof: false,
            })
        }

        fn call(&mut self, method: &str, params: Value) -> Result<Value> {
            let id = REQUEST_ID.fetch_add(1, Ordering::Relaxed).to_string();
            write_frame(
                &mut self.writer,
                &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            )?;
            loop {
                let frame = read_frame(&mut self.reader)?
                    .ok_or_else(|| socket_error("instance socket closed"))?;
                let message: Value = serde_json::from_slice(&frame)?;
                if message.get("method").and_then(Value::as_str) == Some("instance.output") {
                    self.pending.push_back(message);
                    continue;
                }
                if message.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                    return Err(socket_error("unexpected JSON-RPC response id"));
                }
                if let Some(error) = message.get("error") {
                    return Err(socket_error(format!("instance error: {error}")));
                }
                return message
                    .get("result")
                    .cloned()
                    .ok_or_else(|| socket_error("response has no result"));
            }
        }

        fn receive_output(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
            let message = if let Some(message) = self.pending.pop_front() {
                message
            } else {
                self.reader.get_ref().set_read_timeout(Some(timeout))?;
                let frame = match read_frame_into(&mut self.reader, &mut self.partial_frame) {
                    Ok(Some(frame)) => frame,
                    Ok(None) => {
                        self.eof = true;
                        return Ok(None);
                    }
                    Err(CastermError::Io(error))
                        if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
                    {
                        return Ok(None);
                    }
                    Err(error) => return Err(error),
                };
                serde_json::from_slice(&frame)?
            };
            if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                || message.get("method").and_then(Value::as_str) != Some("instance.output")
                || message.get("id").is_some()
            {
                return Err(socket_error("invalid output notification"));
            }
            let params = message
                .get("params")
                .and_then(Value::as_object)
                .ok_or_else(|| socket_error("output params must be an object"))?;
            const FIELDS: &[&str] = &["name", "stream_id", "sequence", "data", "eof", "exit_code"];
            if params.keys().any(|field| !FIELDS.contains(&field.as_str()))
                || params.get("name").and_then(Value::as_str) != Some(self.name.as_str())
                || params.get("stream_id").and_then(Value::as_str) != Some(self.stream_id.as_str())
                || params.get("sequence").and_then(Value::as_u64) != Some(self.sequence)
            {
                return Err(socket_error(
                    "output name, stream, sequence, or fields are invalid",
                ));
            }
            self.sequence += 1;
            let data = params
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| socket_error("output data is missing"))?;
            let decoded = decode_base64(data)?;
            let eof = params
                .get("eof")
                .and_then(Value::as_bool)
                .ok_or_else(|| socket_error("output eof is invalid"))?;
            if eof {
                if !decoded.is_empty() {
                    return Err(socket_error("eof notification must have empty data"));
                }
                self.eof = true;
                return Ok(None);
            }
            Ok(Some(decoded))
        }
    }

    impl crate::app::instance_service::InstanceStream for LocalInstanceSocket {
        fn input(&mut self, bytes: &[u8]) -> Result<()> {
            if bytes.len() > MAX_DATA_BYTES {
                return Err(socket_error("input exceeds 48 KiB"));
            }
            self.call(
                "instance.input",
                json!({"name":self.name,"stream_id":self.stream_id,"data":encode_base64(bytes)}),
            )?;
            Ok(())
        }

        fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
            if !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
                return Err(socket_error("resize dimensions must be 1 through 1000"));
            }
            self.call(
                "instance.resize",
                json!({"name":self.name,"stream_id":self.stream_id,"rows":rows,"cols":cols}),
            )?;
            Ok(())
        }

        fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
            if self.eof {
                return Ok(None);
            }
            self.receive_output(timeout)
        }

        fn detach(&mut self) -> Result<()> {
            self.call(
                "instance.detach",
                json!({"name":self.name,"stream_id":self.stream_id}),
            )?;
            self.eof = true;
            Ok(())
        }

        fn is_closed(&self) -> bool {
            self.eof
        }
    }

    pub fn close_instance(name: &str) -> Result<()> {
        let mut stream = connect_instance(name)?;
        request(&mut stream, "instance.close", json!({"name":name}))?;
        Ok(())
    }

    pub fn bind_instance_socket(name: &str) -> Result<UnixListener> {
        let path = instance_path(name)?;
        let dir = path
            .parent()
            .ok_or_else(|| socket_error("socket path has no parent"))?;
        let root = socket_dir();
        ensure_private_dir(&root)?;
        ensure_private_dir(dir)?;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let Some(file) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some(existing) = file.strip_suffix(".sock") else {
                continue;
            };
            if existing.eq_ignore_ascii_case(name) && existing != name {
                return Err(socket_error(
                    "instance name already exists with different case",
                ));
            }
        }
        if let Ok(metadata) = std::fs::symlink_metadata(&path) {
            if !metadata.file_type().is_socket() || metadata.uid() != uid() {
                return Err(socket_error("existing socket is not an owned socket"));
            }
            if UnixStream::connect(&path).is_ok() {
                return Err(socket_error("instance name is already live"));
            }
            std::fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    pub fn verify_instance_peer(stream: &UnixStream, owner_uid: u32) -> Result<()> {
        require_peer(stream, owner_uid)
    }

    fn rpc_error(id: Value, code: i32, message: &str) -> Value {
        json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
    }

    fn send_output(
        writer: Arc<Mutex<UnixStream>>,
        name: String,
        stream_id: String,
        source: Arc<dyn InstanceHostStream>,
    ) {
        thread::spawn(move || {
            let mut sequence = 1u64;
            loop {
                match source.recv_timeout(Duration::from_millis(100)) {
                    Ok(Some(HostOutput::Data(data))) => {
                        for chunk in data.chunks(MAX_DATA_BYTES) {
                            let message = json!({"jsonrpc":"2.0","method":"instance.output","params":{"name":name,"stream_id":stream_id,"sequence":sequence,"data":encode_base64(chunk),"eof":false}});
                            sequence += 1;
                            let Ok(mut socket) = writer.lock() else {
                                return;
                            };
                            if write_frame(&mut *socket, &message).is_err() {
                                return;
                            }
                        }
                    }
                    Ok(Some(HostOutput::Eof(exit_code))) => {
                        let mut params = json!({"name":name,"stream_id":stream_id,"sequence":sequence,"data":"","eof":true});
                        if let Some(code) = exit_code {
                            params["exit_code"] = json!(code);
                        }
                        let Ok(mut socket) = writer.lock() else {
                            return;
                        };
                        let _ = write_frame(
                            &mut *socket,
                            &json!({"jsonrpc":"2.0","method":"instance.output","params":params}),
                        );
                        return;
                    }
                    Ok(Some(HostOutput::Done)) => return,
                    Ok(None) => continue,
                    Err(_) => return,
                }
            }
        });
    }

    fn handle_connection(
        stream: UnixStream,
        name: String,
        host: Arc<dyn InstanceSocketHost>,
    ) -> Result<()> {
        require_peer(&stream, uid())?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let writer = Arc::new(Mutex::new(stream));
        let mut streams: std::collections::HashMap<String, Arc<dyn InstanceHostStream>> =
            std::collections::HashMap::new();
        while let Some(frame) = read_frame(&mut reader)? {
            let parsed: Result<(String, String, Value)> = (|| {
                let request: Value = serde_json::from_slice(&frame)?;
                let object = request
                    .as_object()
                    .ok_or_else(|| socket_error("request must be an object"))?;
                const FIELDS: &[&str] = &["jsonrpc", "id", "method", "params"];
                if object.keys().any(|field| !FIELDS.contains(&field.as_str()))
                    || object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                {
                    return Err(socket_error("invalid JSON-RPC envelope"));
                }
                let id = object
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| socket_error("request id must be a non-empty string"))?
                    .to_string();
                let method = object
                    .get("method")
                    .and_then(Value::as_str)
                    .ok_or_else(|| socket_error("method must be a string"))?
                    .to_string();
                let params = object
                    .get("params")
                    .cloned()
                    .filter(Value::is_object)
                    .ok_or_else(|| socket_error("params must be an object"))?;
                Ok((id, method, params))
            })();
            let (id, method, params) = match parsed {
                Ok(request) => request,
                Err(error) => {
                    write_rpc_error(&writer, Value::Null, -32600, &error.to_string())?;
                    continue;
                }
            };
            let mut output_stream: Option<(String, Arc<dyn InstanceHostStream>)> = None;
            let result: Result<Value> = (|| match method.as_str() {
                "instance.attach" => {
                    #[derive(Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Params {
                        name: String,
                        rows: u16,
                        cols: u16,
                    }
                    let params: Params = serde_json::from_value(params)
                        .map_err(|error| socket_error(format!("invalid params: {error}")))?;
                    if params.name != name
                        || !validate_name(&params.name)
                        || !(1..=1000).contains(&params.rows)
                        || !(1..=1000).contains(&params.cols)
                    {
                        Err(socket_error("invalid params for instance.attach"))
                    } else {
                        let (rows, cols, source) = host.attach(params.rows, params.cols)?;
                        let stream_id = uuid::Uuid::now_v7().to_string();
                        streams.insert(stream_id.clone(), Arc::clone(&source));
                        output_stream = Some((stream_id.clone(), source));
                        Ok(json!({"stream_id":stream_id,"rows":rows,"cols":cols}))
                    }
                }
                "instance.input" => {
                    #[derive(Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Params {
                        name: String,
                        stream_id: String,
                        data: String,
                    }
                    let params: Params = serde_json::from_value(params)
                        .map_err(|error| socket_error(format!("invalid params: {error}")))?;
                    if params.name != name {
                        Err(socket_error("invalid params for instance.input"))
                    } else if let Some(source) = streams.get(&params.stream_id) {
                        let bytes = decode_base64(&params.data)
                            .map_err(|error| socket_error(format!("invalid params: {error}")))?;
                        source.input(&bytes)?;
                        Ok(json!({"accepted_bytes":bytes.len()}))
                    } else {
                        Err(socket_error("unknown or detached stream"))
                    }
                }
                "instance.resize" => {
                    #[derive(Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Params {
                        name: String,
                        stream_id: String,
                        rows: u16,
                        cols: u16,
                    }
                    let params: Params = serde_json::from_value(params)
                        .map_err(|error| socket_error(format!("invalid params: {error}")))?;
                    if params.name != name
                        || !(1..=1000).contains(&params.rows)
                        || !(1..=1000).contains(&params.cols)
                    {
                        Err(socket_error("invalid params for instance.resize"))
                    } else if let Some(source) = streams.get(&params.stream_id) {
                        let (rows, cols) = source.resize(params.cols, params.rows)?;
                        Ok(json!({"rows":rows,"cols":cols}))
                    } else {
                        Err(socket_error("unknown or detached stream"))
                    }
                }
                "instance.detach" => {
                    #[derive(Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Params {
                        name: String,
                        stream_id: String,
                    }
                    let params: Params = serde_json::from_value(params)
                        .map_err(|error| socket_error(format!("invalid params: {error}")))?;
                    if params.name != name {
                        Err(socket_error("invalid params for instance.detach"))
                    } else if let Some(source) = streams.remove(&params.stream_id) {
                        source.detach()?;
                        Ok(json!({"detached":true}))
                    } else {
                        Err(socket_error("unknown or detached stream"))
                    }
                }
                "instance.close" => {
                    #[derive(Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Params {
                        name: String,
                    }
                    let params: Params = serde_json::from_value(params)
                        .map_err(|error| socket_error(format!("invalid params: {error}")))?;
                    if params.name != name {
                        Err(socket_error("invalid params for instance.close"))
                    } else {
                        host.close()?;
                        Ok(json!({"closed":true}))
                    }
                }
                _ => Err(socket_error("method not found")),
            })();
            let response = match result {
                Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
                Err(error) => {
                    let message = error.to_string();
                    let code = if message.contains("invalid params") {
                        -32602
                    } else if message.contains("unknown or detached stream") {
                        -32002
                    } else if message.contains("method not found") {
                        -32601
                    } else {
                        -32001
                    };
                    rpc_error(json!(id), code, &message)
                }
            };
            let mut socket = writer
                .lock()
                .map_err(|_| socket_error("writer lock poisoned"))?;
            write_frame(&mut *socket, &response)?;
            drop(socket);
            if let Some((stream_id, source)) = output_stream {
                send_output(Arc::clone(&writer), name.clone(), stream_id, source);
            }
        }
        for (_, source) in streams {
            let _ = source.detach();
        }
        Ok(())
    }

    fn write_rpc_error(
        writer: &Arc<Mutex<UnixStream>>,
        id: Value,
        code: i32,
        message: &str,
    ) -> Result<()> {
        let mut socket = writer
            .lock()
            .map_err(|_| socket_error("writer lock poisoned"))?;
        write_frame(&mut *socket, &rpc_error(id, code, message))
    }

    /// Bind and serve the private `{name}.sock` endpoint for one live instance.
    pub fn serve_instance_socket(name: &str, host: Arc<dyn InstanceSocketHost>) -> Result<()> {
        let listener = bind_instance_socket(name)?;
        serve_bound_instance_socket(name, host, listener)
    }

    /// Serve an endpoint that was bound before its registry record was published.
    pub fn serve_bound_instance_socket(
        name: &str,
        host: Arc<dyn InstanceSocketHost>,
        listener: UnixListener,
    ) -> Result<()> {
        listener.set_nonblocking(true)?;
        let socket_path = instance_path(name)?;
        let name = name.to_string();
        let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        loop {
            if host.is_closed() {
                break;
            }
            let incoming = match listener.accept() {
                Ok((stream, _)) => Ok(stream),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(error) => Err(error),
            };
            {
                let stream = incoming?;
                let active = connections.load(Ordering::Relaxed);
                if active >= 4 {
                    continue;
                }
                if connections
                    .compare_exchange(active, active + 1, Ordering::AcqRel, Ordering::Relaxed)
                    .is_err()
                {
                    continue;
                }
                let name = name.clone();
                let host = Arc::clone(&host);
                let connections = Arc::clone(&connections);
                thread::spawn(move || {
                    let _ = handle_connection(stream, name, host);
                    connections.fetch_sub(1, Ordering::AcqRel);
                });
            }
        }
        drop(listener);
        std::fs::remove_file(socket_path)?;
        Ok(())
    }

    #[cfg(test)]
    mod protocol_tests {
        use super::*;
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        #[derive(Default)]
        struct TestHost {
            closed: AtomicBool,
            attachments: AtomicUsize,
            detaches: Arc<AtomicUsize>,
        }

        impl InstanceSocketHost for TestHost {
            fn attach(
                &self,
                rows: u16,
                cols: u16,
            ) -> Result<(u16, u16, Arc<dyn InstanceHostStream>)> {
                self.attachments.fetch_add(1, Ordering::Relaxed);
                Ok((
                    rows,
                    cols,
                    Arc::new(TestStream {
                        detaches: Arc::clone(&self.detaches),
                    }),
                ))
            }

            fn close(&self) -> Result<()> {
                self.closed.store(true, Ordering::Release);
                Ok(())
            }

            fn is_closed(&self) -> bool {
                self.closed.load(Ordering::Acquire)
            }
        }

        struct TestStream {
            detaches: Arc<AtomicUsize>,
        }

        impl InstanceHostStream for TestStream {
            fn input(&self, _bytes: &[u8]) -> Result<()> {
                Ok(())
            }

            fn resize(&self, cols: u16, rows: u16) -> Result<(u16, u16)> {
                Ok((rows, cols))
            }

            fn recv_timeout(&self, _timeout: Duration) -> Result<Option<HostOutput>> {
                Ok(Some(HostOutput::Done))
            }

            fn detach(&self) -> Result<()> {
                self.detaches.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
        }

        fn request(stream: &mut UnixStream, method: &str, params: Value) -> Value {
            let id = uuid::Uuid::now_v7().to_string();
            write_frame(
                stream,
                &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            )
            .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let frame = read_frame(&mut reader).unwrap().unwrap();
            let response: Value = serde_json::from_slice(&frame).unwrap();
            assert_eq!(
                response.get("id").and_then(Value::as_str),
                Some(id.as_str())
            );
            response
        }

        #[test]
        fn token_registry_client_rejects_methods_outside_its_closed_set() {
            assert!(registry_token_request("socket.register", json!({})).is_err());
            assert!(registry_token_request("token.list", Value::Null).is_err());
        }

        #[test]
        fn instance_socket_handles_attach_input_resize_detach_close_and_errors() {
            let (server, mut client) = UnixStream::pair().unwrap();
            let host = Arc::new(TestHost::default());
            let worker_host = Arc::clone(&host);
            let worker = thread::spawn(move || {
                handle_connection(server, "Build".into(), worker_host).unwrap();
            });

            let attach = request(
                &mut client,
                "instance.attach",
                json!({"name":"Build","rows":24,"cols":80}),
            );
            assert_eq!(attach["result"]["rows"], 24);
            assert_eq!(attach["result"]["cols"], 80);
            let stream_id = attach["result"]["stream_id"].as_str().unwrap().to_owned();
            assert_eq!(host.attachments.load(Ordering::Relaxed), 1);

            let input = request(
                &mut client,
                "instance.input",
                json!({"name":"Build","stream_id":stream_id,"data":"aGVsbG8="}),
            );
            assert_eq!(input["result"]["accepted_bytes"], 5);
            let resized = request(
                &mut client,
                "instance.resize",
                json!({"name":"Build","stream_id":stream_id,"rows":40,"cols":120}),
            );
            assert_eq!(resized["result"]["rows"], 40);
            assert_eq!(resized["result"]["cols"], 120);

            let invalid = request(
                &mut client,
                "instance.attach",
                json!({"name":"Other","rows":24,"cols":80}),
            );
            assert_eq!(invalid["error"]["code"], -32602);
            let unknown = request(
                &mut client,
                "instance.detach",
                json!({"name":"Build","stream_id":"missing"}),
            );
            assert_eq!(unknown["error"]["code"], -32002);
            let unsupported = request(&mut client, "file.read", json!({}));
            assert_eq!(unsupported["error"]["code"], -32601);

            let detached = request(
                &mut client,
                "instance.detach",
                json!({"name":"Build","stream_id":stream_id}),
            );
            assert_eq!(detached["result"]["detached"], true);
            assert_eq!(host.detaches.load(Ordering::Relaxed), 1);
            let closed = request(&mut client, "instance.close", json!({"name":"Build"}));
            assert_eq!(closed["result"]["closed"], true);
            assert!(host.closed.load(Ordering::Acquire));
            drop(client);
            worker.join().unwrap();
        }
    }
}

#[cfg(unix)]
pub use unix::{
    LocalInstanceSocket, RegistrySocketClient, bind_instance_socket, close_instance, instance_path,
    registry_deregister, registry_heartbeat, registry_list, registry_register, registry_status,
    registry_token_request, serve_bound_instance_socket, serve_instance_socket, socket_dir,
    verify_instance_peer,
};

#[cfg(windows)]
mod windows {
    use super::*;
    use std::collections::{HashMap, VecDeque};
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::{Error, ErrorKind, Read};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Instant;

    const TOKEN_QUERY: u32 = 0x0008;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const TOKEN_USER_CLASS: u32 = 1;
    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const PIPE_TYPE_BYTE: u32 = 0;
    const PIPE_READMODE_BYTE: u32 = 0;
    const PIPE_NOWAIT: u32 = 0x0000_0001;
    const PIPE_WAIT: u32 = 0;
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;
    const GENERIC_READ_WRITE: u32 = 0xC000_0000;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct TokenUser {
        user: SidAndAttributes,
    }

    #[link(name = "Advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            value: *const u16,
            revision: u32,
            descriptor: *mut *mut c_void,
            size: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, output: *mut *mut u16) -> i32;
        fn ConvertStringSidToSidW(value: *const u16, sid: *mut *mut c_void) -> i32;
        fn GetTokenInformation(
            token: *mut c_void,
            class: u32,
            info: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn OpenThreadToken(
            thread: *mut c_void,
            access: u32,
            open_as_self: i32,
            token: *mut *mut c_void,
        ) -> i32;
        fn ImpersonateNamedPipeClient(pipe: *mut c_void) -> i32;
        fn RevertToSelf() -> i32;
        fn CheckTokenMembership(token: *mut c_void, sid: *mut c_void, member: *mut i32) -> i32;
        fn GetUserNameW(name: *mut u16, length: *mut u32) -> i32;
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_buffer_size: u32,
            in_buffer_size: u32,
            default_timeout: u32,
            attributes: *mut SecurityAttributes,
        ) -> *mut c_void;
        fn ConnectNamedPipe(pipe: *mut c_void, overlapped: *mut c_void) -> i32;
        fn SetNamedPipeHandleState(
            pipe: *mut c_void,
            mode: *mut u32,
            max_collection_count: *mut u32,
            collect_data_timeout: *mut u32,
        ) -> i32;
        fn DisconnectNamedPipe(pipe: *mut c_void) -> i32;
    }

    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetCurrentThread() -> *mut c_void;
        fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> *mut c_void;
        fn GetNamedPipeServerProcessId(pipe: *mut c_void, process_id: *mut u32) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            attributes: *mut SecurityAttributes,
            creation: u32,
            flags: u32,
            template: *mut c_void,
        ) -> *mut c_void;
        fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
        fn PeekNamedPipe(
            pipe: *mut c_void,
            buffer: *mut c_void,
            buffer_size: u32,
            read: *mut u32,
            available: *mut u32,
            left: *mut u32,
        ) -> i32;
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(Some(0)).collect()
    }

    fn username() -> Result<String> {
        let mut buffer = vec![0u16; 256];
        let mut length = buffer.len() as u32;
        if unsafe { GetUserNameW(buffer.as_mut_ptr(), &mut length) } == 0 {
            return Err(Error::last_os_error().into());
        }
        let value = String::from_utf16_lossy(&buffer[..length.saturating_sub(1) as usize]);
        if value.is_empty()
            || value.chars().any(char::is_control)
            || value
                .bytes()
                .any(|byte| matches!(byte, b'\\' | b'/' | b':'))
        {
            return Err(socket_error("current Windows username is invalid"));
        }
        Ok(value)
    }

    fn instance_path(name: &str) -> Result<String> {
        if !validate_name(name) {
            return Err(socket_error("invalid instance name"));
        }
        Ok(format!(r"\\.\pipe\casterm-{}-client-{name}", username()?))
    }

    fn registry_path(system: bool) -> Result<String> {
        if system {
            Ok("\\\\.\\pipe\\casterm-server".to_owned())
        } else {
            Ok(format!("\\\\.\\pipe\\casterm-{}-server", username()?))
        }
    }

    fn token_sid(token: *mut c_void) -> Result<String> {
        let mut size = 0u32;
        unsafe {
            let _ =
                GetTokenInformation(token, TOKEN_USER_CLASS, std::ptr::null_mut(), 0, &mut size);
        }
        if size == 0 || size > 64 * 1024 {
            return Err(socket_error("pipe peer identity lookup failed"));
        }
        let mut storage = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token,
                TOKEN_USER_CLASS,
                storage.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        } == 0
        {
            return Err(Error::last_os_error().into());
        }
        let token_user = unsafe { &*(storage.as_ptr().cast::<TokenUser>()) };
        let mut string_sid = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(token_user.user.sid, &mut string_sid) } == 0 {
            return Err(Error::last_os_error().into());
        }
        let mut length = 0usize;
        while unsafe { *string_sid.add(length) } != 0 {
            length += 1;
        }
        let value =
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(string_sid, length) });
        unsafe {
            let _ = LocalFree(string_sid.cast());
        }
        Ok(value)
    }

    fn process_token(process: *mut c_void) -> Result<*mut c_void> {
        let mut token = std::ptr::null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(Error::last_os_error().into());
        }
        Ok(token)
    }

    fn current_sid() -> Result<String> {
        let token = process_token(unsafe { GetCurrentProcess() })?;
        let sid = token_sid(token);
        unsafe {
            let _ = CloseHandle(token);
        }
        sid
    }

    fn current_user_owns_pipe(pipe: RawHandle) -> Result<bool> {
        let raw = pipe as *mut c_void;
        if unsafe { ImpersonateNamedPipeClient(raw) } == 0 {
            return Err(Error::last_os_error().into());
        }
        let peer = (|| {
            let mut token = std::ptr::null_mut();
            if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } == 0 {
                return Err(Error::last_os_error().into());
            }
            let sid = token_sid(token);
            unsafe {
                let _ = CloseHandle(token);
            }
            sid
        })();
        if unsafe { RevertToSelf() } == 0 {
            return Err(Error::last_os_error().into());
        }
        Ok(peer? == current_sid()?)
    }

    fn pipe_server_is_current_user(pipe: RawHandle) -> Result<bool> {
        let mut process_id = 0u32;
        if unsafe { GetNamedPipeServerProcessId(pipe as *mut c_void, &mut process_id) } == 0 {
            return Err(Error::last_os_error().into());
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
        if process.is_null() {
            return Err(Error::last_os_error().into());
        }
        let result = (|| {
            let token = process_token(process)?;
            let sid = token_sid(token);
            unsafe {
                let _ = CloseHandle(token);
            }
            Ok(sid? == current_sid()?)
        })();
        unsafe {
            let _ = CloseHandle(process);
        }
        result
    }

    fn pipe_server_is_system_or_admin(pipe: RawHandle) -> Result<bool> {
        let mut process_id = 0u32;
        if unsafe { GetNamedPipeServerProcessId(pipe as *mut c_void, &mut process_id) } == 0 {
            return Err(Error::last_os_error().into());
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
        if process.is_null() {
            return Err(Error::last_os_error().into());
        }
        let result = (|| {
            let token = process_token(process)?;
            if token_sid(token)? == "S-1-5-18" {
                unsafe {
                    let _ = CloseHandle(token);
                }
                return Ok(true);
            }
            let admin_sid_text = wide("S-1-5-32-544");
            let mut admin_sid = std::ptr::null_mut();
            if unsafe { ConvertStringSidToSidW(admin_sid_text.as_ptr(), &mut admin_sid) } == 0 {
                unsafe {
                    let _ = CloseHandle(token);
                }
                return Err(Error::last_os_error().into());
            }
            let mut member = 0i32;
            let checked = unsafe { CheckTokenMembership(token, admin_sid, &mut member) } != 0;
            unsafe {
                let _ = LocalFree(admin_sid);
                let _ = CloseHandle(token);
            }
            if !checked {
                return Err(Error::last_os_error().into());
            }
            Ok(member != 0)
        })();
        unsafe {
            let _ = CloseHandle(process);
        }
        result
    }

    fn open_pipe(path: &str) -> Result<File> {
        let path_wide = wide(path);
        let invalid = -1isize as *mut c_void;
        let mut handle = unsafe {
            CreateFileW(
                path_wide.as_ptr(),
                GENERIC_READ_WRITE,
                0,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle == invalid {
            let error = Error::last_os_error();
            if error.raw_os_error() == Some(231) {
                if unsafe { WaitNamedPipeW(path_wide.as_ptr(), 5_000) } == 0 {
                    return Err(Error::last_os_error().into());
                }
                handle = unsafe {
                    CreateFileW(
                        path_wide.as_ptr(),
                        GENERIC_READ_WRITE,
                        0,
                        std::ptr::null_mut(),
                        OPEN_EXISTING,
                        FILE_ATTRIBUTE_NORMAL,
                        std::ptr::null_mut(),
                    )
                };
            }
        }
        if handle == invalid {
            return Err(Error::last_os_error().into());
        }
        let client = unsafe { File::from_raw_handle(handle as RawHandle) };
        if !pipe_server_is_current_user(client.as_raw_handle())? {
            return Err(socket_error(
                "named instance peer is not owned by this user",
            ));
        }
        Ok(client)
    }

    fn open_registry_pipe() -> Result<File> {
        if let Ok(client) = open_pipe_allow_system(&registry_path(true)?) {
            if !pipe_server_is_system_or_admin(client.as_raw_handle())? {
                return Err(socket_error(
                    "system registry peer is not SYSTEM or Administrator",
                ));
            }
            return Ok(client);
        }
        let client = open_pipe(&registry_path(false)?)?;
        if !pipe_server_is_current_user(client.as_raw_handle())? {
            return Err(socket_error("user registry peer is not owned by this user"));
        }
        Ok(client)
    }

    fn open_pipe_allow_system(path: &str) -> Result<File> {
        let path_wide = wide(path);
        let handle = unsafe {
            CreateFileW(
                path_wide.as_ptr(),
                GENERIC_READ_WRITE,
                0,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle == -1isize as *mut c_void {
            return Err(Error::last_os_error().into());
        }
        Ok(unsafe { File::from_raw_handle(handle as RawHandle) })
    }

    fn write_frame(writer: &mut impl Write, value: &Value) -> Result<()> {
        let mut frame = serde_json::to_vec(value)?;
        if frame.len() + 1 > MAX_FRAME_BYTES {
            return Err(socket_error("JSON-RPC frame exceeds 1 MiB"));
        }
        frame.push(b'\n');
        writer.write_all(&frame)?;
        writer.flush()?;
        Ok(())
    }

    fn request(pipe: &mut File, method: &str, params: Value) -> Result<Value> {
        static REQUEST_ID: AtomicU64 = AtomicU64::new(1);
        let id = REQUEST_ID.fetch_add(1, Ordering::Relaxed).to_string();
        write_frame(
            pipe,
            &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
        )?;
        let frame = read_frame(pipe, &mut Vec::new(), Duration::from_secs(30))?
            .ok_or_else(|| socket_error("pipe closed before response"))?;
        let response: Value = serde_json::from_slice(&frame)?;
        if response.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || response.get("id").and_then(Value::as_str) != Some(id.as_str())
        {
            return Err(socket_error("unexpected pipe response id"));
        }
        if response.get("error").is_some() {
            return Err(socket_error("remote pipe request failed"));
        }
        response
            .get("result")
            .cloned()
            .ok_or_else(|| socket_error("pipe response has no result"))
    }

    fn read_frame(
        reader: &mut File,
        partial: &mut Vec<u8>,
        timeout: Duration,
    ) -> Result<Option<Vec<u8>>> {
        let started = Instant::now();
        loop {
            if let Some(newline) = partial.iter().position(|byte| *byte == b'\n') {
                if newline + 1 > MAX_FRAME_BYTES {
                    return Err(socket_error("JSON-RPC frame exceeds 1 MiB"));
                }
                let mut frame = partial.split_off(newline + 1);
                std::mem::swap(partial, &mut frame);
                frame.truncate(newline);
                return Ok(Some(frame));
            }
            if partial.len() > MAX_FRAME_BYTES {
                return Err(socket_error("JSON-RPC frame exceeds 1 MiB"));
            }
            let mut available = 0u32;
            let ok = unsafe {
                PeekNamedPipe(
                    reader.as_raw_handle() as *mut c_void,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut available,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let error = Error::last_os_error();
                if error.kind() == ErrorKind::BrokenPipe {
                    return Ok(None);
                }
                return Err(error.into());
            }
            if available > 0 {
                let mut bytes = vec![0u8; (available as usize).min(8192)];
                let count = reader.read(&mut bytes)?;
                if count == 0 {
                    return Ok(None);
                }
                partial.extend_from_slice(&bytes[..count]);
                continue;
            }
            if timeout != Duration::MAX && started.elapsed() >= timeout {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    pub struct LocalInstanceSocket {
        name: String,
        writer: File,
        reader: File,
        stream_id: String,
        pending: VecDeque<Value>,
        partial: Vec<u8>,
        sequence: u64,
        eof: bool,
    }

    impl LocalInstanceSocket {
        pub fn attach(name: &str, cols: u16, rows: u16) -> Result<Self> {
            if !validate_name(name) || !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
                return Err(socket_error("invalid attach dimensions or name"));
            }
            let mut writer = open_pipe(&instance_path(name)?)?;
            let mut reader = writer.try_clone()?;
            let mut partial = Vec::new();
            static REQUEST_ID: AtomicU64 = AtomicU64::new(1);
            let id = REQUEST_ID.fetch_add(1, Ordering::Relaxed).to_string();
            write_frame(
                &mut writer,
                &json!({"jsonrpc":"2.0","id":id,"method":"instance.attach","params":{"name":name,"rows":rows,"cols":cols}}),
            )?;
            let response: Value = serde_json::from_slice(
                &read_frame(&mut reader, &mut partial, Duration::from_secs(30))?
                    .ok_or_else(|| socket_error("instance closed during attach"))?,
            )?;
            if response.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                return Err(socket_error("unexpected attach response id"));
            }
            if response.get("error").is_some() {
                return Err(socket_error("instance attach failed"));
            }
            let result = response
                .get("result")
                .ok_or_else(|| socket_error("attach result is missing"))?;
            let stream_id = result
                .get("stream_id")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| socket_error("attach stream id is invalid"))?
                .to_owned();
            Ok(Self {
                name: name.to_owned(),
                writer,
                reader,
                stream_id,
                pending: VecDeque::new(),
                partial,
                sequence: 1,
                eof: false,
            })
        }

        fn call(&mut self, method: &str, params: Value) -> Result<Value> {
            static REQUEST_ID: AtomicU64 = AtomicU64::new(1000);
            let id = REQUEST_ID.fetch_add(1, Ordering::Relaxed).to_string();
            write_frame(
                &mut self.writer,
                &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            )?;
            loop {
                let frame =
                    read_frame(&mut self.reader, &mut self.partial, Duration::from_secs(30))?
                        .ok_or_else(|| socket_error("instance pipe closed"))?;
                let message: Value = serde_json::from_slice(&frame)?;
                if message.get("method").and_then(Value::as_str) == Some("instance.output") {
                    self.pending.push_back(message);
                    continue;
                }
                if message.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                    return Err(socket_error("unexpected instance response id"));
                }
                if message.get("error").is_some() {
                    return Err(socket_error("instance request failed"));
                }
                return message
                    .get("result")
                    .cloned()
                    .ok_or_else(|| socket_error("instance response has no result"));
            }
        }
    }

    impl crate::app::instance_service::InstanceStream for LocalInstanceSocket {
        fn input(&mut self, bytes: &[u8]) -> Result<()> {
            if bytes.len() > MAX_DATA_BYTES {
                return Err(socket_error("input exceeds 48 KiB"));
            }
            self.call(
                "instance.input",
                json!({"name":self.name,"stream_id":self.stream_id,"data":encode_base64(bytes)}),
            )?;
            Ok(())
        }
        fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
            if !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
                return Err(socket_error("invalid resize dimensions"));
            }
            self.call(
                "instance.resize",
                json!({"name":self.name,"stream_id":self.stream_id,"rows":rows,"cols":cols}),
            )?;
            Ok(())
        }
        fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
            if self.eof {
                return Ok(None);
            }
            loop {
                let message = if let Some(message) = self.pending.pop_front() {
                    message
                } else {
                    let Some(frame) = read_frame(&mut self.reader, &mut self.partial, timeout)?
                    else {
                        return Ok(None);
                    };
                    serde_json::from_slice(&frame)?
                };
                if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                    || message.get("method").and_then(Value::as_str) != Some("instance.output")
                    || message.get("id").is_some()
                {
                    return Err(socket_error("invalid output notification"));
                }
                let params = message
                    .get("params")
                    .and_then(Value::as_object)
                    .ok_or_else(|| socket_error("invalid output params"))?;
                if params.get("name").and_then(Value::as_str) != Some(self.name.as_str())
                    || params.get("stream_id").and_then(Value::as_str)
                        != Some(self.stream_id.as_str())
                    || params.get("sequence").and_then(Value::as_u64) != Some(self.sequence)
                {
                    return Err(socket_error("invalid output stream or sequence"));
                }
                self.sequence += 1;
                let bytes = decode_base64(
                    params
                        .get("data")
                        .and_then(Value::as_str)
                        .ok_or_else(|| socket_error("output data is missing"))?,
                )?;
                if params.get("eof").and_then(Value::as_bool) == Some(true) {
                    self.eof = true;
                    return Ok(None);
                }
                return Ok(Some(bytes));
            }
        }
        fn detach(&mut self) -> Result<()> {
            self.call(
                "instance.detach",
                json!({"name":self.name,"stream_id":self.stream_id}),
            )?;
            self.eof = true;
            Ok(())
        }
        fn is_closed(&self) -> bool {
            self.eof
        }
    }

    pub fn close_instance(name: &str) -> Result<()> {
        let mut pipe = open_pipe(&instance_path(name)?)?;
        request(&mut pipe, "instance.close", json!({"name":name}))?;
        Ok(())
    }

    pub fn registry_list() -> Result<Vec<crate::app::instance_service::InstanceRecord>> {
        let result = request(&mut open_registry_pipe()?, "socket.list", json!({}))?;
        serde_json::from_value(
            result
                .get("sockets")
                .cloned()
                .ok_or_else(|| socket_error("registry response has no sockets"))?,
        )
        .map_err(Into::into)
    }

    pub fn registry_status() -> Result<Value> {
        request(&mut open_registry_pipe()?, "server.status", json!({}))
    }

    pub fn registry_token_request(method: &str, params: Value) -> Result<Value> {
        if !matches!(method, "token.set" | "token.revoke" | "token.list") || !params.is_object() {
            return Err(socket_error("invalid token registry request"));
        }
        request(&mut open_registry_pipe()?, method, params)
    }

    pub fn registry_register(registration: &SocketRegistration) -> Result<()> {
        let result = request(
            &mut open_registry_pipe()?,
            "socket.register",
            serde_json::to_value(registration)?,
        )?;
        if result.get("registered").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(socket_error("registry rejected registration"))
        }
    }

    pub fn registry_heartbeat(name: &str, title: &str) -> Result<()> {
        let result = request(
            &mut open_registry_pipe()?,
            "socket.heartbeat",
            json!({"name":name,"title":title}),
        )?;
        if result.get("accepted").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(socket_error("registry rejected heartbeat"))
        }
    }

    pub fn registry_deregister(name: &str) -> Result<bool> {
        let result = request(
            &mut open_registry_pipe()?,
            "socket.deregister",
            json!({"name":name}),
        )?;
        result
            .get("removed")
            .and_then(Value::as_bool)
            .ok_or_else(|| socket_error("registry returned an invalid deregister result"))
    }

    pub fn serve_instance_socket(name: &str, host: Arc<dyn InstanceSocketHost>) -> Result<()> {
        let path = wide(&instance_path(name)?);
        let sddl = wide("D:P(A;;GA;;;OW)(A;;GA;;;SY)");
        let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        while !host.is_closed() {
            let mut descriptor = std::ptr::null_mut();
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                return Err(Error::last_os_error().into());
            }
            let mut attributes = SecurityAttributes {
                length: std::mem::size_of::<SecurityAttributes>() as u32,
                descriptor,
                inherit: 0,
            };
            let raw = unsafe {
                CreateNamedPipeW(
                    path.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT,
                    PIPE_UNLIMITED_INSTANCES,
                    64 * 1024,
                    64 * 1024,
                    0,
                    &mut attributes,
                )
            };
            unsafe {
                let _ = LocalFree(descriptor);
            }
            if raw == -1isize as *mut c_void {
                return Err(Error::last_os_error().into());
            }
            let server = unsafe { File::from_raw_handle(raw as RawHandle) };
            let mut connected = false;
            while !host.is_closed() {
                if unsafe { ConnectNamedPipe(raw, std::ptr::null_mut()) } != 0 {
                    connected = true;
                    break;
                }
                match Error::last_os_error().raw_os_error() {
                    Some(535) => {
                        connected = true;
                        break;
                    }
                    Some(536) | Some(232) => thread::sleep(Duration::from_millis(20)),
                    _ => return Err(Error::last_os_error().into()),
                }
            }
            if !connected {
                break;
            }
            let mut mode = PIPE_WAIT;
            if unsafe {
                SetNamedPipeHandleState(raw, &mut mode, std::ptr::null_mut(), std::ptr::null_mut())
            } == 0
            {
                return Err(Error::last_os_error().into());
            }
            if !current_user_owns_pipe(server.as_raw_handle())? {
                unsafe {
                    let _ = DisconnectNamedPipe(raw);
                }
                continue;
            }
            let count = connections.fetch_add(1, Ordering::AcqRel);
            if count >= 4 {
                connections.fetch_sub(1, Ordering::AcqRel);
                unsafe {
                    let _ = DisconnectNamedPipe(raw);
                }
                continue;
            }
            let host = Arc::clone(&host);
            let connections = Arc::clone(&connections);
            let connection_name = name.to_owned();
            thread::spawn(move || {
                let raw = server.as_raw_handle() as *mut c_void;
                let _ = handle_connection(server, connection_name, host);
                unsafe {
                    let _ = DisconnectNamedPipe(raw);
                }
                connections.fetch_sub(1, Ordering::AcqRel);
            });
        }
        Ok(())
    }

    fn handle_connection(
        mut stream: File,
        name: String,
        host: Arc<dyn InstanceSocketHost>,
    ) -> Result<()> {
        let mut reader = stream.try_clone()?;
        let writer = Arc::new(Mutex::new(stream.try_clone()?));
        let mut partial = Vec::new();
        let mut streams: HashMap<String, Arc<dyn InstanceHostStream>> = HashMap::new();
        while let Some(frame) = read_frame(&mut reader, &mut partial, Duration::MAX)? {
            let value: Value = serde_json::from_slice(&frame)?;
            let object = value
                .as_object()
                .ok_or_else(|| socket_error("request must be an object"))?;
            const FIELDS: &[&str] = &["jsonrpc", "id", "method", "params"];
            let id = object.get("id").cloned().unwrap_or(Value::Null);
            let method = object.get("method").and_then(Value::as_str).unwrap_or("");
            let params = object
                .get("params")
                .cloned()
                .filter(Value::is_object)
                .unwrap_or(json!({}));
            let mut output = None;
            let result: Result<Value> = (|| {
                if object.keys().any(|key| !FIELDS.contains(&key.as_str()))
                    || object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                    || object
                        .get("id")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                {
                    return Err(socket_error("invalid JSON-RPC request"));
                }
                match method {
                    "instance.attach" => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct P {
                            name: String,
                            rows: u16,
                            cols: u16,
                        }
                        let p: P = serde_json::from_value(params)
                            .map_err(|_| socket_error("invalid attach params"))?;
                        if p.name != name
                            || !(1..=1000).contains(&p.rows)
                            || !(1..=1000).contains(&p.cols)
                        {
                            return Err(socket_error("invalid attach params"));
                        }
                        let (rows, cols, source) = host.attach(p.rows, p.cols)?;
                        let stream_id = uuid::Uuid::now_v7().to_string();
                        streams.insert(stream_id.clone(), Arc::clone(&source));
                        output = Some((stream_id.clone(), source));
                        Ok(json!({"stream_id":stream_id,"rows":rows,"cols":cols}))
                    }
                    "instance.input" => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct P {
                            name: String,
                            stream_id: String,
                            data: String,
                        }
                        let p: P = serde_json::from_value(params)
                            .map_err(|_| socket_error("invalid input params"))?;
                        if p.name != name {
                            return Err(socket_error("invalid input params"));
                        }
                        let source = streams
                            .get(&p.stream_id)
                            .ok_or_else(|| socket_error("unknown or detached stream"))?;
                        let bytes = decode_base64(&p.data)?;
                        source.input(&bytes)?;
                        Ok(json!({"accepted_bytes":bytes.len()}))
                    }
                    "instance.resize" => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct P {
                            name: String,
                            stream_id: String,
                            rows: u16,
                            cols: u16,
                        }
                        let p: P = serde_json::from_value(params)
                            .map_err(|_| socket_error("invalid resize params"))?;
                        if p.name != name
                            || !(1..=1000).contains(&p.rows)
                            || !(1..=1000).contains(&p.cols)
                        {
                            return Err(socket_error("invalid resize params"));
                        }
                        let source = streams
                            .get(&p.stream_id)
                            .ok_or_else(|| socket_error("unknown or detached stream"))?;
                        let (rows, cols) = source.resize(p.cols, p.rows)?;
                        Ok(json!({"rows":rows,"cols":cols}))
                    }
                    "instance.detach" => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct P {
                            name: String,
                            stream_id: String,
                        }
                        let p: P = serde_json::from_value(params)
                            .map_err(|_| socket_error("invalid detach params"))?;
                        if p.name != name {
                            return Err(socket_error("invalid detach params"));
                        }
                        let source = streams
                            .remove(&p.stream_id)
                            .ok_or_else(|| socket_error("unknown or detached stream"))?;
                        source.detach()?;
                        Ok(json!({"detached":true}))
                    }
                    "instance.close" => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct P {
                            name: String,
                        }
                        let p: P = serde_json::from_value(params)
                            .map_err(|_| socket_error("invalid close params"))?;
                        if p.name != name {
                            return Err(socket_error("invalid close params"));
                        }
                        host.close()?;
                        Ok(json!({"closed":true}))
                    }
                    _ => Err(socket_error("method not found")),
                }
            })();
            let response = match result {
                Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
                Err(error) => {
                    let message = error.to_string();
                    let code = if message.contains("unknown or detached") {
                        -32002
                    } else if message.contains("method not found") {
                        -32601
                    } else if message.contains("invalid") {
                        -32602
                    } else {
                        -32001
                    };
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
                }
            };
            if let Ok(mut writer) = writer.lock() {
                write_frame(&mut *writer, &response)?;
            }
            if let Some((stream_id, source)) = output {
                send_output(Arc::clone(&writer), name.clone(), stream_id, source);
            }
        }
        for (_, source) in streams {
            let _ = source.detach();
        }
        let _ = &mut stream;
        Ok(())
    }

    fn send_output(
        writer: Arc<Mutex<File>>,
        name: String,
        stream_id: String,
        source: Arc<dyn InstanceHostStream>,
    ) {
        thread::spawn(move || {
            let mut sequence = 1u64;
            loop {
                match source.recv_timeout(Duration::from_millis(100)) {
                    Ok(Some(HostOutput::Data(data))) => {
                        for chunk in data.chunks(MAX_DATA_BYTES) {
                            let message = json!({"jsonrpc":"2.0","method":"instance.output","params":{"name":name,"stream_id":stream_id,"sequence":sequence,"data":encode_base64(chunk),"eof":false}});
                            sequence += 1;
                            if let Ok(mut writer) = writer.lock() {
                                if write_frame(&mut *writer, &message).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    Ok(Some(HostOutput::Eof(exit_code))) => {
                        let mut params = json!({"name":name,"stream_id":stream_id,"sequence":sequence,"data":"","eof":true});
                        if let Some(code) = exit_code {
                            params["exit_code"] = json!(code);
                        }
                        if let Ok(mut writer) = writer.lock() {
                            let _ = write_frame(
                                &mut *writer,
                                &json!({"jsonrpc":"2.0","method":"instance.output","params":params}),
                            );
                        }
                        return;
                    }
                    Ok(Some(HostOutput::Done)) => return,
                    Ok(None) => continue,
                    Err(_) => return,
                }
            }
        });
    }
}

#[cfg(windows)]
pub use windows::{
    LocalInstanceSocket, close_instance, registry_deregister, registry_heartbeat, registry_list,
    registry_register, registry_status, registry_token_request, serve_instance_socket,
};

#[cfg(not(any(unix, windows)))]
pub struct LocalInstanceSocket;

#[cfg(not(any(unix, windows)))]
impl LocalInstanceSocket {
    pub fn attach(_name: &str, _cols: u16, _rows: u16) -> Result<Self> {
        Err(socket_error(
            "named socket transport is unavailable on this platform",
        ))
    }
}

#[cfg(not(any(unix, windows)))]
impl crate::app::instance_service::InstanceStream for LocalInstanceSocket {
    fn input(&mut self, _bytes: &[u8]) -> Result<()> {
        Err(socket_error(
            "named socket transport is unavailable on this platform",
        ))
    }
    fn resize(&mut self, _cols: u16, _rows: u16) -> Result<()> {
        Err(socket_error(
            "named socket transport is unavailable on this platform",
        ))
    }
    fn recv_timeout(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>> {
        Err(socket_error(
            "named socket transport is unavailable on this platform",
        ))
    }
    fn detach(&mut self) -> Result<()> {
        Err(socket_error(
            "named socket transport is unavailable on this platform",
        ))
    }
    fn is_closed(&self) -> bool {
        true
    }
}

#[cfg(not(any(unix, windows)))]
pub fn registry_list() -> Result<Vec<crate::app::instance_service::InstanceRecord>> {
    Err(socket_error(
        "named socket transport is unavailable on this platform",
    ))
}

#[cfg(not(any(unix, windows)))]
pub fn registry_status() -> Result<Value> {
    Err(socket_error(
        "named socket transport is unavailable on this platform",
    ))
}

#[cfg(not(any(unix, windows)))]
pub fn close_instance(_name: &str) -> Result<()> {
    Err(socket_error(
        "named socket transport is unavailable on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    #[test]
    fn instance_names_accept_only_bounded_ascii_socket_names() {
        assert!(validate_name("main"));
        assert!(validate_name(&"a".repeat(64)));
        for invalid in ["", "../main", "a/b", "has space", "é", &"a".repeat(65)] {
            assert!(!validate_name(invalid), "unexpectedly accepted {invalid:?}");
        }
    }

    #[test]
    fn base64_round_trips_all_final_chunk_lengths() {
        for bytes in [b"".as_slice(), b"f", b"fo", b"foo", &[0, 255, 17, 64]] {
            let encoded = encode_base64(bytes);
            assert_eq!(decode_base64(&encoded).unwrap(), bytes);
        }
    }

    #[test]
    fn base64_rejects_invalid_and_noncanonical_input() {
        for invalid in ["A", "!!!!", "Zh==", "Zm9="] {
            assert!(decode_base64(invalid).is_err(), "accepted {invalid:?}");
        }
        let oversized = encode_base64(&vec![0; MAX_DATA_BYTES + 1]);
        assert!(decode_base64(&oversized).is_err());
    }

    #[test]
    fn framed_json_reads_lf_crlf_eof_and_truncation() {
        let mut lf = BufReader::new(Cursor::new(b"{\"ok\":true}\n"));
        assert_eq!(
            read_frame(&mut lf).unwrap(),
            Some(b"{\"ok\":true}".to_vec())
        );

        let mut crlf = BufReader::new(Cursor::new(b"frame\r\n"));
        assert_eq!(read_frame(&mut crlf).unwrap(), Some(b"frame".to_vec()));

        let mut empty = BufReader::new(Cursor::new(b""));
        assert_eq!(read_frame(&mut empty).unwrap(), None);

        let mut truncated = BufReader::new(Cursor::new(b"partial"));
        assert!(read_frame(&mut truncated).is_err());

        let mut blank = BufReader::new(Cursor::new(b"\n"));
        assert!(read_frame(&mut blank).is_err());
    }

    #[test]
    fn framed_json_enforces_size_and_writes_one_line() {
        let mut oversized = BufReader::new(Cursor::new(vec![b'x'; MAX_FRAME_BYTES + 1]));
        assert!(read_frame(&mut oversized).is_err());

        let value = json!({"data": "ready"});
        let mut output = Vec::new();
        write_frame(&mut output, &value).unwrap();
        assert_eq!(output.last(), Some(&b'\n'));
        assert_eq!(
            serde_json::from_slice::<Value>(&output[..output.len() - 1]).unwrap(),
            value
        );

        let too_large = json!({"data": "x".repeat(MAX_FRAME_BYTES)});
        assert!(write_frame(&mut Vec::new(), &too_large).is_err());
    }
}
