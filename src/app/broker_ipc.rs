//! Private inherited JSON-RPC channel used by a system web child.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(windows)]
use std::{fs::File, os::windows::io::AsRawHandle, time::Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::support::error::{CastermError, Result};

const MAX_CONTROL_MESSAGE_BYTES: usize = 4 * 1024;
const MAX_RELAY_MESSAGE_BYTES: usize = 66 * 1024;

/// Broker-owned identity resolved from a one-way token hash lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerIdentity {
    pub username: String,
    pub uid: String,
    pub token_generation: u64,
    pub relay_id: String,
}

/// One instance notification associated with a broker-issued relay handle.
#[derive(Debug, Clone, PartialEq)]
pub struct BrokerNotification {
    pub relay_id: String,
    pub method: String,
    pub params: Value,
}

struct Channel {
    writer: Box<dyn Write + Send>,
    reader: BufReader<BrokerReader>,
    partial: Vec<u8>,
    notifications: VecDeque<BrokerNotification>,
    next_id: u64,
}

impl Channel {
    fn read_frame(&mut self, limit: usize) -> Result<Option<Vec<u8>>> {
        let Self {
            reader, partial, ..
        } = self;
        read_frame(reader, partial, limit)
    }
}

enum BrokerReader {
    #[cfg(unix)]
    Unix(UnixStream),
    #[cfg(windows)]
    Windows {
        file: File,
        timeout: Option<Duration>,
    },
}

impl BrokerReader {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_read_timeout(timeout),
            #[cfg(windows)]
            Self::Windows {
                timeout: current, ..
            } => {
                current.clone_from(&timeout);
                Ok(())
            }
        }
    }
}

impl Read for BrokerReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.read(buffer),
            #[cfg(windows)]
            Self::Windows { file, timeout } => {
                let started = Instant::now();
                loop {
                    let mut available = 0u32;
                    let checked = unsafe {
                        PeekNamedPipe(
                            file.as_raw_handle(),
                            std::ptr::null_mut(),
                            0,
                            std::ptr::null_mut(),
                            &mut available,
                            std::ptr::null_mut(),
                        )
                    };
                    if checked == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if available > 0 {
                        let length = buffer.len().min(available as usize);
                        return file.read(&mut buffer[..length]);
                    }
                    if timeout.is_some_and(|timeout| started.elapsed() >= timeout) {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "broker pipe read timed out",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
}

#[cfg(windows)]
#[link(name = "Kernel32")]
unsafe extern "system" {
    fn PeekNamedPipe(
        pipe: std::os::windows::io::RawHandle,
        buffer: *mut std::ffi::c_void,
        buffer_size: u32,
        read: *mut u32,
        available: *mut u32,
        left: *mut u32,
    ) -> i32;
}

/// Multiplexes request responses and relay notifications on one inherited pipe.
#[derive(Clone)]
pub struct BrokerClient {
    channel: Arc<Mutex<Channel>>,
}

impl BrokerClient {
    /// Takes ownership of the duplex socket descriptor inherited from the broker.
    ///
    /// The descriptor is supplied only by the trusted system launcher; it is not
    /// opened from a path or accepted from a browser request.
    #[cfg(unix)]
    pub fn from_inherited_fd(fd: std::os::fd::RawFd) -> Result<Self> {
        if fd < 0 {
            return Err(channel_error("invalid inherited broker descriptor"));
        }
        use std::os::fd::FromRawFd;
        let writer = unsafe { UnixStream::from_raw_fd(fd) };
        let reader = writer.try_clone()?;
        Ok(Self {
            channel: Arc::new(Mutex::new(Channel {
                writer: Box::new(writer),
                reader: BufReader::new(BrokerReader::Unix(reader)),
                partial: Vec::new(),
                notifications: VecDeque::new(),
                next_id: 1,
            })),
        })
    }

    /// Takes ownership of the restricted duplex handle inherited on Windows.
    #[cfg(windows)]
    pub fn from_inherited_handle(handle: std::os::windows::io::RawHandle) -> Result<Self> {
        use std::os::windows::io::FromRawHandle;
        if handle.is_null() {
            return Err(channel_error("invalid inherited broker handle"));
        }
        let writer = unsafe { File::from_raw_handle(handle) };
        let reader = writer.try_clone()?;
        Ok(Self {
            channel: Arc::new(Mutex::new(Channel {
                writer: Box::new(writer),
                reader: BufReader::new(BrokerReader::Windows {
                    file: reader,
                    timeout: None,
                }),
                partial: Vec::new(),
                notifications: VecDeque::new(),
                next_id: 1,
            })),
        })
    }

    /// Resolves only a lowercase SHA-256 token hash; raw tokens never cross IPC.
    pub fn resolve_token_hash(&self, token_hash: &str) -> Result<Option<BrokerIdentity>> {
        if token_hash.len() != 64
            || !token_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(channel_error("invalid token hash"));
        }
        let result = self.request("broker.auth.resolve", json!({"token_hash":token_hash}))?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct AuthResult {
            authenticated: bool,
            #[serde(default)]
            username: Option<String>,
            #[serde(default)]
            uid: Option<String>,
            #[serde(default)]
            token_generation: Option<u64>,
            #[serde(default)]
            relay_id: Option<String>,
        }
        let auth: AuthResult = serde_json::from_value(result)?;
        if !auth.authenticated {
            if auth.username.is_some()
                || auth.uid.is_some()
                || auth.token_generation.is_some()
                || auth.relay_id.is_some()
            {
                return Err(channel_error("invalid broker auth response"));
            }
            return Ok(None);
        }
        let identity = BrokerIdentity {
            username: auth
                .username
                .ok_or_else(|| channel_error("invalid broker auth response"))?,
            uid: auth
                .uid
                .ok_or_else(|| channel_error("invalid broker auth response"))?,
            token_generation: auth
                .token_generation
                .ok_or_else(|| channel_error("invalid broker auth response"))?,
            relay_id: auth
                .relay_id
                .ok_or_else(|| channel_error("invalid broker auth response"))?,
        };
        if identity.username.is_empty() || identity.uid.is_empty() || identity.relay_id.is_empty() {
            return Err(channel_error("invalid broker auth response"));
        }
        Ok(Some(identity))
    }

    /// Forwards one closed instance/project method under the broker-issued handle.
    pub fn relay_request(&self, relay_id: &str, method: &str, params: Value) -> Result<Value> {
        if relay_id.is_empty() || method.is_empty() || !params.is_object() {
            return Err(channel_error("invalid relay request"));
        }
        self.request(
            "broker.relay.request",
            json!({"relay_id":relay_id,"method":method,"params":params}),
        )
    }

    /// Closes only the relay handle issued by `broker.auth.resolve`.
    pub fn relay_close(&self, relay_id: &str) -> Result<()> {
        if relay_id.is_empty() {
            return Err(channel_error("invalid relay handle"));
        }
        let result = self.request("broker.relay.close", json!({"relay_id":relay_id}))?;
        if result.get("closed").and_then(Value::as_bool) != Some(true) {
            return Err(channel_error("invalid broker relay close response"));
        }
        Ok(())
    }

    /// Receives an asynchronous notification for a relay handle.
    pub fn recv_notification(&self, timeout: Duration) -> Result<Option<BrokerNotification>> {
        let mut channel = self
            .channel
            .lock()
            .map_err(|_| channel_error("broker channel lock is poisoned"))?;
        if let Some(notification) = channel.notifications.pop_front() {
            return Ok(Some(notification));
        }
        channel.reader.get_mut().set_read_timeout(Some(timeout))?;
        let frame = match channel.read_frame(MAX_RELAY_MESSAGE_BYTES) {
            Ok(Some(frame)) => frame,
            Ok(None) => return Ok(None),
            Err(CastermError::Io(error))
                if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let value: Value = serde_json::from_slice(&frame)?;
        if let Some(notification) = parse_notification(value)? {
            return Ok(Some(notification));
        }
        Err(channel_error(
            "unexpected broker response while awaiting notification",
        ))
    }

    fn request(&self, method: &str, params: Value) -> Result<Value> {
        let mut channel = self
            .channel
            .lock()
            .map_err(|_| channel_error("broker channel lock is poisoned"))?;
        let id = channel.next_id.to_string();
        channel.next_id = channel.next_id.wrapping_add(1).max(1);
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        let message_limit = message_limit(method);
        write_frame(&mut channel.writer, &request, message_limit)?;
        channel
            .reader
            .get_mut()
            .set_read_timeout(Some(Duration::from_secs(30)))?;
        loop {
            let frame = channel
                .read_frame(MAX_RELAY_MESSAGE_BYTES)?
                .ok_or_else(|| channel_error("broker channel closed before response"))?;
            let value: Value = serde_json::from_slice(&frame)?;
            if let Some(notification) = parse_notification(value.clone())? {
                channel.notifications.push_back(notification);
                continue;
            }
            if frame.len() + 1 > message_limit {
                return Err(channel_error("broker response exceeds allowed size"));
            }
            if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                || value.get("id").and_then(Value::as_str) != Some(id.as_str())
            {
                return Err(channel_error("unexpected broker response"));
            }
            if value.get("error").is_some() {
                return Err(channel_error("broker request failed"));
            }
            return value
                .get("result")
                .cloned()
                .ok_or_else(|| channel_error("broker response has no result"));
        }
    }
}

fn parse_notification(value: Value) -> Result<Option<BrokerNotification>> {
    if value.get("method").and_then(Value::as_str) != Some("broker.relay.notification") {
        return Ok(None);
    }
    if value.as_object().is_none_or(|object| object.len() != 3)
        || value.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || value.get("id").is_some()
    {
        return Err(channel_error("invalid broker notification"));
    }
    let params = value
        .get("params")
        .and_then(Value::as_object)
        .ok_or_else(|| channel_error("invalid broker notification"))?;
    if params.len() != 2 {
        return Err(channel_error("invalid broker notification"));
    }
    let relay_id = params
        .get("relay_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| channel_error("invalid broker notification"))?;
    let notification = params
        .get("notification")
        .and_then(Value::as_object)
        .ok_or_else(|| channel_error("invalid broker notification"))?;
    if notification.len() != 2 {
        return Err(channel_error("invalid broker notification"));
    }
    let method = notification
        .get("method")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| channel_error("invalid broker notification"))?;
    let inner_params = notification
        .get("params")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| channel_error("invalid broker notification"))?;
    Ok(Some(BrokerNotification {
        relay_id: relay_id.to_owned(),
        method: method.to_owned(),
        params: inner_params,
    }))
}

fn message_limit(method: &str) -> usize {
    if method == "broker.relay.request" {
        MAX_RELAY_MESSAGE_BYTES
    } else {
        MAX_CONTROL_MESSAGE_BYTES
    }
}

fn write_frame(writer: &mut impl Write, value: &Value, limit: usize) -> Result<()> {
    let mut frame = serde_json::to_vec(value)?;
    if frame.len() + 1 > limit {
        return Err(channel_error("broker message exceeds allowed size"));
    }
    frame.push(b'\n');
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

fn read_frame(
    reader: &mut impl BufRead,
    partial: &mut Vec<u8>,
    limit: usize,
) -> Result<Option<Vec<u8>>> {
    loop {
        let bytes = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                return Err(error.into());
            }
            Err(error) => return Err(error.into()),
        };
        if bytes.is_empty() {
            return if partial.is_empty() {
                Ok(None)
            } else {
                Err(channel_error("truncated broker message"))
            };
        }
        let count = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |index| index + 1);
        if partial.len().saturating_add(count) > limit {
            return Err(channel_error("broker message exceeds allowed size"));
        }
        let complete = bytes[count - 1] == b'\n';
        partial.extend_from_slice(&bytes[..count]);
        reader.consume(count);
        if complete {
            partial.pop();
            return Ok(Some(std::mem::take(partial)));
        }
    }
}

fn channel_error(message: &str) -> CastermError {
    CastermError::Session(format!("broker IPC: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn broker_method_limits_keep_control_small_and_allow_terminal_relay_payloads() {
        assert_eq!(
            message_limit("broker.auth.resolve"),
            MAX_CONTROL_MESSAGE_BYTES
        );
        assert_eq!(
            message_limit("broker.relay.close"),
            MAX_CONTROL_MESSAGE_BYTES
        );
        assert_eq!(
            message_limit("broker.token.mirror.next"),
            MAX_CONTROL_MESSAGE_BYTES
        );
        assert_eq!(
            message_limit("broker.relay.request"),
            MAX_RELAY_MESSAGE_BYTES
        );

        let control = json!({"data":"x".repeat(MAX_CONTROL_MESSAGE_BYTES)});
        let mut frame = Vec::new();
        assert!(write_frame(&mut frame, &control, message_limit("broker.auth.resolve")).is_err());

        let relay = json!({"data":"x".repeat(MAX_RELAY_MESSAGE_BYTES - 32)});
        write_frame(&mut frame, &relay, message_limit("broker.relay.request")).unwrap();
        assert!(frame.len() <= MAX_RELAY_MESSAGE_BYTES);
    }

    #[test]
    fn frame_reader_handles_multiple_lines_eof_truncation_and_limits() {
        let mut reader = Cursor::new(b"first\nsecond\n".to_vec());
        let mut partial = Vec::new();
        assert_eq!(
            read_frame(&mut reader, &mut partial, MAX_CONTROL_MESSAGE_BYTES).unwrap(),
            Some(b"first".to_vec())
        );
        assert_eq!(
            read_frame(&mut reader, &mut partial, MAX_CONTROL_MESSAGE_BYTES).unwrap(),
            Some(b"second".to_vec())
        );
        assert_eq!(
            read_frame(&mut reader, &mut partial, MAX_CONTROL_MESSAGE_BYTES).unwrap(),
            None
        );

        let mut truncated = Cursor::new(b"partial".to_vec());
        assert!(read_frame(&mut truncated, &mut Vec::new(), MAX_CONTROL_MESSAGE_BYTES).is_err());

        let mut oversized = Cursor::new(vec![b'x'; MAX_CONTROL_MESSAGE_BYTES + 1]);
        assert!(read_frame(&mut oversized, &mut Vec::new(), MAX_CONTROL_MESSAGE_BYTES).is_err());
    }

    #[test]
    fn notification_parser_requires_the_closed_relay_shape() {
        let valid = json!({
            "jsonrpc":"2.0",
            "method":"broker.relay.notification",
            "params":{
                "relay_id":"relay-a",
                "notification":{"method":"instance.output","params":{"data":"aGk="}}
            }
        });
        let notification = parse_notification(valid).unwrap().unwrap();
        assert_eq!(notification.relay_id, "relay-a");
        assert_eq!(notification.method, "instance.output");
        assert_eq!(notification.params["data"], "aGk=");
        assert!(
            parse_notification(json!({"method":"other"}))
                .unwrap()
                .is_none()
        );
        assert!(parse_notification(json!({
            "jsonrpc":"2.0",
            "method":"broker.relay.notification",
            "params":{"relay_id":"relay-a","notification":{"method":"instance.output","params":{}},"extra":true}
        }))
        .is_err());
        assert!(
            parse_notification(json!({
                "jsonrpc":"2.0",
                "method":"broker.relay.notification",
                "params":{
                    "relay_id":"relay-a",
                    "notification":{"method":"instance.output","params":{},"extra":true}
                }
            }))
            .is_err()
        );
        assert!(parse_notification(json!({
            "jsonrpc":"2.0",
            "method":"broker.relay.notification",
            "params":{"relay_id":"relay-a","notification":{"method":"instance.output","params":{}}},
            "extra":true
        }))
        .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn broker_client_multiplexes_notifications_before_a_relay_response() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::net::UnixStream;

        let (client_stream, mut broker_stream) = UnixStream::pair().unwrap();
        let reader = client_stream.try_clone().unwrap();
        let client = BrokerClient {
            channel: Arc::new(Mutex::new(Channel {
                writer: Box::new(client_stream),
                reader: BufReader::new(BrokerReader::Unix(reader)),
                partial: Vec::new(),
                notifications: VecDeque::new(),
                next_id: 1,
            })),
        };
        let broker = std::thread::spawn(move || {
            let mut request = String::new();
            BufReader::new(broker_stream.try_clone().unwrap())
                .read_line(&mut request)
                .unwrap();
            let request: Value = serde_json::from_str(request.trim_end()).unwrap();
            assert_eq!(request["method"], "broker.relay.request");
            assert_eq!(request["params"]["method"], "socket.list");
            for value in [
                json!({
                    "jsonrpc":"2.0",
                    "method":"broker.relay.notification",
                    "params":{
                        "relay_id":"relay-a",
                        "notification":{"method":"instance.output","params":{"name":"main","data":"aGk="}}
                    }
                }),
                json!({"jsonrpc":"2.0","id":request["id"],"result":{"sockets":[]}}),
            ] {
                let mut frame = serde_json::to_vec(&value).unwrap();
                frame.push(b'\n');
                broker_stream.write_all(&frame).unwrap();
            }
        });

        let result = client
            .relay_request("relay-a", "socket.list", json!({}))
            .unwrap();
        assert_eq!(result["sockets"], json!([]));
        let notification = client
            .recv_notification(Duration::from_millis(1))
            .unwrap()
            .unwrap();
        assert_eq!(notification.relay_id, "relay-a");
        assert_eq!(notification.params["name"], "main");
        broker.join().unwrap();
    }
}
