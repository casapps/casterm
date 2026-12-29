use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use sha2::{Digest, Sha256};

#[cfg(unix)]
use serde_json::{Value, json};
#[cfg(unix)]
use std::{
    collections::VecDeque,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

use crate::{
    app::instance_service::{InstanceRecord, InstanceService, InstanceStream},
    server::database::SqliteStore,
    support::error::{CastermError, Result},
};

#[cfg(unix)]
use crate::app::broker_ipc::{BrokerClient, BrokerNotification};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemUserIdentity {
    pub username: String,
    pub uid: String,
    pub token_generation: u64,
    pub relay_id: String,
}

/// Resolves a server credential to one OS user and returns a service already
/// constrained to that user's sockets. Browser input never chooses the user.
pub trait SystemUserAccess: Send + Sync {
    fn authenticate_token<'a>(
        &'a self,
        token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SystemUserIdentity>>> + Send + 'a>>;
    fn instance_service(&self, identity: &SystemUserIdentity) -> Result<Arc<dyn InstanceService>>;
    fn close_relay(&self, _identity: &SystemUserIdentity) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
pub struct UnavailableSystemUserAccess;

#[cfg(test)]
impl SystemUserAccess for UnavailableSystemUserAccess {
    fn authenticate_token<'a>(
        &'a self,
        _token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SystemUserIdentity>>> + Send + 'a>> {
        Box::pin(async { Ok(None) })
    }

    fn instance_service(&self, _identity: &SystemUserIdentity) -> Result<Arc<dyn InstanceService>> {
        Err(crate::support::error::CastermError::Config(
            "system-user socket service is unavailable".to_owned(),
        ))
    }
}

pub struct SqliteSystemUserAccess {
    database: Arc<SqliteStore>,
    last_used_flush: Mutex<HashMap<String, u64>>,
}

#[cfg(unix)]
pub struct BrokerSystemUserAccess {
    broker: BrokerClient,
    notifications: Arc<Mutex<HashMap<String, Vec<Sender<BrokerNotification>>>>>,
}

pub struct SwitchableSystemUserAccess {
    current: Mutex<Option<Arc<dyn SystemUserAccess>>>,
}

impl SwitchableSystemUserAccess {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(None),
        }
    }

    pub fn replace(&self, access: Arc<dyn SystemUserAccess>) {
        if let Ok(mut current) = self.current.lock() {
            (*current).replace(access);
        }
    }

    fn current(&self) -> Option<Arc<dyn SystemUserAccess>> {
        self.current.lock().ok().and_then(|current| current.clone())
    }
}

impl Default for SwitchableSystemUserAccess {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemUserAccess for SwitchableSystemUserAccess {
    fn authenticate_token<'a>(
        &'a self,
        token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SystemUserIdentity>>> + Send + 'a>> {
        let token = token.to_owned();
        let current = self.current();
        Box::pin(async move {
            match current {
                Some(access) => access.authenticate_token(&token).await,
                None => Ok(None),
            }
        })
    }

    fn instance_service(&self, identity: &SystemUserIdentity) -> Result<Arc<dyn InstanceService>> {
        self.current()
            .ok_or_else(|| {
                crate::support::error::CastermError::Config(
                    "system-user database is in maintenance mode".to_owned(),
                )
            })?
            .instance_service(identity)
    }

    fn close_relay(&self, identity: &SystemUserIdentity) -> Result<()> {
        self.current()
            .ok_or_else(|| {
                crate::support::error::CastermError::Config(
                    "system-user database is in maintenance mode".to_owned(),
                )
            })?
            .close_relay(identity)
    }
}

impl SqliteSystemUserAccess {
    pub fn new(database: Arc<SqliteStore>) -> Self {
        Self {
            database,
            last_used_flush: Mutex::new(HashMap::new()),
        }
    }
}

impl SystemUserAccess for SqliteSystemUserAccess {
    fn authenticate_token<'a>(
        &'a self,
        token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SystemUserIdentity>>> + Send + 'a>> {
        Box::pin(async move {
            let token_valid = valid_system_token(token);
            let token_hash = hash_token(token);
            let Some((username, uid, stored_hash)) =
                self.database.find_system_user(&token_hash).await?
            else {
                return Ok(None);
            };
            let hash_matches = constant_time_eq(token_hash.as_bytes(), stored_hash.as_bytes());
            if !token_valid || !hash_matches {
                return Ok(None);
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            let should_flush = self
                .last_used_flush
                .lock()
                .map(|mut last_used| {
                    if now.saturating_sub(*last_used.entry(username.clone()).or_default()) >= 60 {
                        last_used.insert(username.clone(), now);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if should_flush
                && self.database.touch_system_user(&username).await.is_err()
                && let Ok(mut last_used) = self.last_used_flush.lock()
            {
                last_used.remove(&username);
            }
            Ok(Some(SystemUserIdentity {
                username,
                uid,
                token_generation: 0,
                relay_id: String::new(),
            }))
        })
    }

    fn instance_service(&self, _identity: &SystemUserIdentity) -> Result<Arc<dyn InstanceService>> {
        Ok(Arc::new(
            crate::app::instance_service::CurrentUserInstanceService::for_current_user()?,
        ))
    }
}

#[cfg(unix)]
impl BrokerSystemUserAccess {
    pub fn new(broker: BrokerClient) -> Arc<Self> {
        let notifications = Arc::new(Mutex::new(
            HashMap::<String, Vec<Sender<BrokerNotification>>>::new(),
        ));
        let access = Arc::new(Self {
            broker: broker.clone(),
            notifications: Arc::clone(&notifications),
        });
        thread::spawn(move || {
            loop {
                match broker.recv_notification(Duration::from_millis(100)) {
                    Ok(Some(notification)) => {
                        if let Ok(mut subscribers) = notifications.lock()
                            && let Some(relay_subscribers) =
                                subscribers.get_mut(&notification.relay_id)
                        {
                            relay_subscribers
                                .retain(|sender| sender.send(notification.clone()).is_ok());
                        }
                    }
                    Ok(None) => {}
                    Err(_) => thread::sleep(Duration::from_millis(100)),
                }
            }
        });
        access
    }
}

#[cfg(unix)]
impl SystemUserAccess for BrokerSystemUserAccess {
    fn authenticate_token<'a>(
        &'a self,
        token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SystemUserIdentity>>> + Send + 'a>> {
        let broker = self.broker.clone();
        let token = token.to_owned();
        Box::pin(async move {
            if !valid_system_token(&token) {
                return Ok(None);
            }
            let token_hash = hash_token(&token);
            let identity =
                tokio::task::spawn_blocking(move || broker.resolve_token_hash(&token_hash))
                    .await
                    .map_err(|_| {
                        CastermError::Config("broker authentication task failed".into())
                    })??;
            Ok(identity.map(|identity| SystemUserIdentity {
                username: identity.username,
                uid: identity.uid,
                token_generation: identity.token_generation,
                relay_id: identity.relay_id,
            }))
        })
    }

    fn instance_service(&self, identity: &SystemUserIdentity) -> Result<Arc<dyn InstanceService>> {
        if identity.username.is_empty() || identity.uid.is_empty() || identity.relay_id.is_empty() {
            return Err(CastermError::Config(
                "broker relay identity is unavailable".into(),
            ));
        }
        Ok(Arc::new(BrokerInstanceService {
            broker: self.broker.clone(),
            relay_id: identity.relay_id.clone(),
            notifications: Arc::clone(&self.notifications),
        }))
    }

    fn close_relay(&self, identity: &SystemUserIdentity) -> Result<()> {
        self.broker.relay_close(&identity.relay_id)
    }
}

#[cfg(unix)]
struct BrokerInstanceService {
    broker: BrokerClient,
    relay_id: String,
    notifications: Arc<Mutex<HashMap<String, Vec<Sender<BrokerNotification>>>>>,
}

#[cfg(unix)]
impl InstanceService for BrokerInstanceService {
    fn list(&self) -> Result<Vec<InstanceRecord>> {
        let result = self
            .broker
            .relay_request(&self.relay_id, "socket.list", json!({}))?;
        parse_broker_instance_list(result)
    }

    fn create(&self, name: Option<&str>) -> Result<InstanceRecord> {
        if name.is_some_and(|name| !crate::app::instance_socket::validate_name(name)) {
            return Err(CastermError::Config("invalid instance name".into()));
        }
        let result =
            self.broker
                .relay_request(&self.relay_id, "instance.create", json!({"name":name}))?;
        parse_broker_instance_create(result)
    }

    fn close(&self, name: &str) -> Result<()> {
        if !crate::app::instance_socket::validate_name(name) {
            return Err(CastermError::Config("invalid instance name".into()));
        }
        let result =
            self.broker
                .relay_request(&self.relay_id, "instance.close", json!({"name":name}))?;
        if result.get("closed").and_then(Value::as_bool) != Some(true) {
            return Err(CastermError::Config(
                "invalid instance close response".into(),
            ));
        }
        Ok(())
    }

    fn attach(&self, name: &str, cols: u16, rows: u16) -> Result<Box<dyn InstanceStream>> {
        if !crate::app::instance_socket::validate_name(name)
            || !(1..=1000).contains(&cols)
            || !(1..=1000).contains(&rows)
        {
            return Err(CastermError::Config("invalid instance attachment".into()));
        }
        let (sender, receiver) = mpsc::channel();
        {
            let mut notifications = self
                .notifications
                .lock()
                .map_err(|_| CastermError::Config("broker notification lock is poisoned".into()))?;
            notifications
                .entry(self.relay_id.clone())
                .or_default()
                .push(sender);
        }
        let result = self.broker.relay_request(
            &self.relay_id,
            "instance.attach",
            json!({"name":name,"cols":cols,"rows":rows}),
        )?;
        let stream_id = result
            .get("stream_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| CastermError::Config("invalid instance attach response".into()))?
            .to_owned();
        let effective_cols = result
            .get("cols")
            .and_then(Value::as_u64)
            .and_then(|value| u16::try_from(value).ok())
            .ok_or_else(|| CastermError::Config("invalid instance attach response".into()))?;
        let effective_rows = result
            .get("rows")
            .and_then(Value::as_u64)
            .and_then(|value| u16::try_from(value).ok())
            .ok_or_else(|| CastermError::Config("invalid instance attach response".into()))?;
        Ok(Box::new(BrokerInstanceStream {
            broker: self.broker.clone(),
            relay_id: self.relay_id.clone(),
            name: name.to_owned(),
            stream_id,
            rows: effective_rows,
            cols: effective_cols,
            notifications: receiver,
            pending: VecDeque::new(),
            closed: false,
        }))
    }
}

#[cfg(unix)]
fn parse_broker_instance_list(value: Value) -> Result<Vec<InstanceRecord>> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Response {
        sockets: Vec<InstanceRecord>,
    }
    serde_json::from_value::<Response>(value)
        .map(|response| response.sockets)
        .map_err(|_| CastermError::Config("invalid instance list response".into()))
}

#[cfg(unix)]
fn parse_broker_instance_create(value: Value) -> Result<InstanceRecord> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Response {
        socket: InstanceRecord,
    }
    serde_json::from_value::<Response>(value)
        .map(|response| response.socket)
        .map_err(|_| CastermError::Config("invalid instance create response".into()))
}

#[cfg(unix)]
struct BrokerInstanceStream {
    broker: BrokerClient,
    relay_id: String,
    name: String,
    stream_id: String,
    rows: u16,
    cols: u16,
    notifications: Receiver<BrokerNotification>,
    pending: VecDeque<Vec<u8>>,
    closed: bool,
}

#[cfg(unix)]
impl InstanceStream for BrokerInstanceStream {
    fn input(&mut self, bytes: &[u8]) -> Result<()> {
        let result = self.broker.relay_request(
            &self.relay_id,
            "instance.input",
            json!({"name":self.name,"stream_id":self.stream_id,"data":encode_base64(bytes)}),
        )?;
        if result.get("accepted_bytes").and_then(Value::as_u64) != Some(bytes.len() as u64) {
            return Err(CastermError::Config(
                "invalid instance input response".into(),
            ));
        }
        Ok(())
    }

    fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        if !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
            return Err(CastermError::Config("invalid instance size".into()));
        }
        let result = self.broker.relay_request(
            &self.relay_id,
            "instance.resize",
            json!({"name":self.name,"stream_id":self.stream_id,"cols":cols,"rows":rows}),
        )?;
        self.cols = result
            .get("cols")
            .and_then(Value::as_u64)
            .and_then(|value| u16::try_from(value).ok())
            .ok_or_else(|| CastermError::Config("invalid instance resize response".into()))?;
        self.rows = result
            .get("rows")
            .and_then(Value::as_u64)
            .and_then(|value| u16::try_from(value).ok())
            .ok_or_else(|| CastermError::Config("invalid instance resize response".into()))?;
        Ok(())
    }

    fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        if let Some(output) = self.pending.pop_front() {
            return Ok(Some(output));
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            let notification = match self.notifications.recv_timeout(remaining) {
                Ok(notification) => notification,
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(CastermError::Config(
                        "broker notification channel closed".into(),
                    ));
                }
            };
            if notification.relay_id != self.relay_id || notification.method != "instance.output" {
                continue;
            }
            let params = notification.params;
            if params.get("name").and_then(Value::as_str) != Some(self.name.as_str())
                || params.get("stream_id").and_then(Value::as_str) != Some(self.stream_id.as_str())
            {
                continue;
            }
            if params.get("eof").and_then(Value::as_bool) == Some(true) {
                self.closed = true;
            }
            let data = params
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let output = decode_base64(data)?;
            if output.is_empty() {
                if self.closed {
                    return Ok(None);
                }
                continue;
            }
            return Ok(Some(output));
        }
    }

    fn detach(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        let result = self.broker.relay_request(
            &self.relay_id,
            "instance.detach",
            json!({"name":self.name,"stream_id":self.stream_id}),
        )?;
        if result.get("detached").and_then(Value::as_bool) != Some(true) {
            return Err(CastermError::Config(
                "invalid instance detach response".into(),
            ));
        }
        self.closed = true;
        Ok(())
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

#[cfg(unix)]
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk[0];
        let second = *chunk.get(1).unwrap_or(&0);
        let third = *chunk.get(2).unwrap_or(&0);
        output.push(TABLE[(first >> 2) as usize] as char);
        output.push(TABLE[(((first & 3) << 4) | (second >> 4)) as usize] as char);
        output.push(if chunk.len() > 1 {
            TABLE[(((second & 15) << 2) | (third >> 6)) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            TABLE[(third & 63) as usize] as char
        } else {
            '='
        });
    }
    output
}

#[cfg(unix)]
fn decode_base64(input: &str) -> Result<Vec<u8>> {
    if input.len() % 4 != 0 {
        return Err(CastermError::Config(
            "invalid instance output encoding".into(),
        ));
    }
    let mut output = Vec::with_capacity(input.len() / 4 * 3);
    for chunk in input.as_bytes().as_chunks::<4>().0 {
        let a = base64_value(chunk[0])
            .ok_or_else(|| CastermError::Config("invalid instance output encoding".into()))?;
        let b = base64_value(chunk[1])
            .ok_or_else(|| CastermError::Config("invalid instance output encoding".into()))?;
        let c = if chunk[2] == b'=' {
            0
        } else {
            base64_value(chunk[2])
                .ok_or_else(|| CastermError::Config("invalid instance output encoding".into()))?
        };
        let d = if chunk[3] == b'=' {
            0
        } else {
            base64_value(chunk[3])
                .ok_or_else(|| CastermError::Config("invalid instance output encoding".into()))?
        };
        output.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            output.push((b << 4) | (c >> 2));
        }
        if chunk[3] != b'=' {
            output.push((c << 6) | d);
        }
    }
    Ok(output)
}

#[cfg(unix)]
fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut result = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(result, "{byte:02x}");
    }
    result
}

fn valid_system_token(token: &str) -> bool {
    token.strip_prefix("sys_").is_some_and(|suffix| {
        suffix.len() == 32 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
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

    #[test]
    fn system_token_hash_and_format_validation_are_stable() {
        let token = "sys_0123456789abcdef0123456789abcdef";
        let hash = hash_token(token);
        assert_eq!(hash.len(), 64);
        assert!(
            hash.bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_eq!(hash_token(token), hash);
        assert_ne!(hash_token("sys_different"), hash);
        assert!(valid_system_token(token));
        assert!(!valid_system_token("sys_"));
        assert!(!valid_system_token("user_0123456789abcdef0123456789abcdef"));
        assert!(!valid_system_token("sys_0123456789abcdef0123456789abcde!"));
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"diff"));
        assert!(!constant_time_eq(b"same", b"short"));
    }

    #[cfg(unix)]
    #[test]
    fn broker_instance_responses_require_complete_closed_socket_records() {
        let socket = json!({
            "name":"Default",
            "surface":"headless",
            "title":"Default",
            "pid":42,
            "started_at":"2026-12-27T00:00:00Z",
            "boot_id":"boot",
            "version":"1.0.0",
            "protocol":1,
            "state":"live"
        });
        let listed = parse_broker_instance_list(json!({"sockets":[socket.clone()]})).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Default");
        assert_eq!(
            parse_broker_instance_create(json!({"socket":socket}))
                .unwrap()
                .pid,
            42
        );
        assert!(parse_broker_instance_list(json!({"sockets":[],"extra":true})).is_err());
        assert!(parse_broker_instance_create(json!({"socket":{"name":"Default"}})).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn base64_codec_round_trips_padding_and_rejects_bad_encoding() {
        for (plain, encoded) in [
            (b"".as_slice(), ""),
            (b"f".as_slice(), "Zg=="),
            (b"fo".as_slice(), "Zm8="),
            (b"foo".as_slice(), "Zm9v"),
            (b"hello world".as_slice(), "aGVsbG8gd29ybGQ="),
        ] {
            assert_eq!(encode_base64(plain), encoded);
            assert_eq!(decode_base64(encoded).unwrap(), plain);
        }
        assert!(decode_base64("x").is_err());
        assert!(decode_base64("!!!!").is_err());
    }

    #[tokio::test]
    async fn switchable_system_user_access_handles_maintenance_and_replacement() {
        let access = SwitchableSystemUserAccess::new();
        assert!(
            access
                .authenticate_token("sys_0123456789abcdef0123456789abcdef")
                .await
                .unwrap()
                .is_none()
        );
        let identity = SystemUserIdentity {
            username: "alice".into(),
            uid: "1000".into(),
            token_generation: 1,
            relay_id: "relay".into(),
        };
        assert!(access.instance_service(&identity).is_err());
        assert!(access.close_relay(&identity).is_err());

        access.replace(Arc::new(UnavailableSystemUserAccess));
        assert!(
            access
                .authenticate_token("sys_0123456789abcdef0123456789abcdef")
                .await
                .unwrap()
                .is_none()
        );
        assert!(access.instance_service(&identity).is_err());
        assert!(access.close_relay(&identity).is_ok());
    }

    #[tokio::test]
    async fn sqlite_system_user_authentication_checks_token_hash_and_active_state() {
        let directory = tempfile::tempdir().unwrap();
        let database = Arc::new(
            SqliteStore::open(&directory.path().join("server.sqlite3"))
                .await
                .unwrap(),
        );
        database.ensure_schema().await.unwrap();
        let token = "sys_0123456789abcdef0123456789abcdef";
        database
            .enroll_system_user("alice", "1000", &hash_token(token))
            .await
            .unwrap();
        let access = SqliteSystemUserAccess::new(Arc::clone(&database));
        let identity = access.authenticate_token(token).await.unwrap().unwrap();
        assert_eq!(identity.username, "alice");
        assert_eq!(identity.uid, "1000");
        assert!(
            access
                .authenticate_token("sys_0123456789abcdef0123456789abcdeg")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            access
                .authenticate_token("not-a-system-token")
                .await
                .unwrap()
                .is_none()
        );
        database.disable_system_user("alice").await.unwrap();
        assert!(access.authenticate_token(token).await.unwrap().is_none());
    }
}
