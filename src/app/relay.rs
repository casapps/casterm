//! Per-user relay process entrypoint used by the privileged broker.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::instance_service::{CurrentUserInstanceService, InstanceService, InstanceStream};
use crate::support::error::{CastermError, Result};

const RELAY_FRAME_LIMIT: usize = 4 * 1024;

/// Hidden command-line option used by the broker to pass its private relay pipe.
pub const RELAY_IPC_ARG: &str = "--relay-ipc-fd";
/// Hidden Windows argument used to pass the broker's inherited relay handle.
pub const RELAY_IPC_HANDLE_ARG: &str = "--relay-ipc-handle";

type RelayStream = Arc<Mutex<Box<dyn InstanceStream>>>;

struct RelayRecord {
    name: String,
    stream: RelayStream,
}

/// Runs a user-scoped relay over a duplex descriptor inherited from the broker.
///
/// The broker must already have switched to the user's verified group, user,
/// home directory, and environment before spawning this fixed entrypoint.
#[cfg(unix)]
pub fn run_relay_from_inherited_fd(fd: std::os::fd::RawFd) -> Result<()> {
    if fd < 0 {
        return Err(relay_error("invalid inherited relay descriptor"));
    }
    use std::os::fd::FromRawFd;
    run_relay(unsafe { File::from_raw_fd(fd) })
}

/// Runs the relay from a restricted inherited Windows pipe handle.
#[cfg(windows)]
pub fn run_relay_from_inherited_handle(handle: std::os::windows::io::RawHandle) -> Result<()> {
    use std::os::windows::io::FromRawHandle;
    if handle.is_null() {
        return Err(relay_error("invalid inherited relay handle"));
    }
    run_relay(unsafe { File::from_raw_handle(handle) })
}

fn run_relay(writer: File) -> Result<()> {
    let reader = writer.try_clone()?;
    let writer = Arc::new(Mutex::new(writer));
    let service = CurrentUserInstanceService::for_current_user()?;
    let mut streams: HashMap<String, RelayRecord> = HashMap::new();
    let mut reader = BufReader::new(reader);
    let mut partial = Vec::new();

    while let Some(frame) = read_frame(&mut reader, &mut partial)? {
        let parsed: Result<(String, String, Value)> = (|| {
            let request: Value = serde_json::from_slice(&frame)?;
            let object = request
                .as_object()
                .ok_or_else(|| relay_error("request must be an object"))?;
            const FIELDS: &[&str] = &["jsonrpc", "id", "method", "params"];
            if object.keys().any(|key| !FIELDS.contains(&key.as_str()))
                || object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            {
                return Err(relay_error("invalid JSON-RPC request"));
            }
            let id = object
                .get("id")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| relay_error("request id must be a non-empty string"))?
                .to_owned();
            let method = object
                .get("method")
                .and_then(Value::as_str)
                .ok_or_else(|| relay_error("request method is invalid"))?
                .to_owned();
            let params = object
                .get("params")
                .cloned()
                .filter(Value::is_object)
                .ok_or_else(|| relay_error("request params must be an object"))?;
            Ok((id, method, params))
        })();

        let result = match parsed {
            Ok((id, method, params)) => {
                dispatch(&service, &mut streams, &writer, &id, &method, params)
            }
            Err(error) => write_error(&writer, Value::Null, -32600, &error.to_string()),
        };
        if let Err(error) = result {
            tracing::warn!(error = %error, "per-user relay request failed");
        }
    }

    for (_, record) in streams.drain() {
        if let Ok(mut stream) = record.stream.lock() {
            let _ = stream.detach();
        }
    }
    Ok(())
}

fn dispatch(
    service: &dyn InstanceService,
    streams: &mut HashMap<String, RelayRecord>,
    writer: &Arc<Mutex<File>>,
    id: &str,
    method: &str,
    params: Value,
) -> Result<()> {
    let result: Result<Value> = (|| match method {
        "socket.list" => {
            require_empty_params(&params)?;
            Ok(json!({"sockets":service.list()?}))
        }
        "instance.create" => {
            let name = parse_instance_create_params(params)?;
            Ok(json!({"socket":service.create(name.as_deref())?}))
        }
        "instance.attach" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Params {
                name: String,
                rows: u16,
                cols: u16,
            }
            let params: Params = serde_json::from_value(params)
                .map_err(|_| relay_error("invalid instance.attach params"))?;
            if !crate::app::instance_socket::validate_name(&params.name)
                || !(1..=1000).contains(&params.rows)
                || !(1..=1000).contains(&params.cols)
            {
                Err(relay_error("invalid instance.attach params"))
            } else {
                let stream_id = uuid::Uuid::now_v7().to_string();
                let stream: RelayStream = Arc::new(Mutex::new(service.attach(
                    &params.name,
                    params.cols,
                    params.rows,
                )?));
                streams.insert(
                    stream_id.clone(),
                    RelayRecord {
                        name: params.name.clone(),
                        stream: Arc::clone(&stream),
                    },
                );
                spawn_output(Arc::clone(writer), params.name, stream_id.clone(), stream);
                Ok(json!({"stream_id":stream_id,"rows":params.rows,"cols":params.cols}))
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
                .map_err(|_| relay_error("invalid instance.input params"))?;
            let record = streams
                .get(&params.stream_id)
                .filter(|record| stream_name_matches(record, &params.name))
                .ok_or_else(|| relay_error("unknown or detached stream"))?;
            if params.data.len() > RELAY_FRAME_LIMIT {
                Err(relay_error("input exceeds private relay IPC limit"))
            } else {
                let data = decode_base64(&params.data)?;
                let mut stream = record
                    .stream
                    .lock()
                    .map_err(|_| relay_error("relay stream lock is poisoned"))?;
                stream.input(&data)?;
                Ok(json!({"accepted_bytes":data.len()}))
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
                .map_err(|_| relay_error("invalid instance.resize params"))?;
            let record = streams
                .get(&params.stream_id)
                .filter(|record| stream_name_matches(record, &params.name))
                .ok_or_else(|| relay_error("unknown or detached stream"))?;
            record
                .stream
                .lock()
                .map_err(|_| relay_error("relay stream lock is poisoned"))?
                .resize(params.cols, params.rows)?;
            Ok(json!({"rows":params.rows,"cols":params.cols}))
        }
        "instance.detach" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Params {
                name: String,
                stream_id: String,
            }
            let params: Params = serde_json::from_value(params)
                .map_err(|_| relay_error("invalid instance.detach params"))?;
            if !streams
                .get(&params.stream_id)
                .is_some_and(|record| stream_name_matches(record, &params.name))
            {
                return Err(relay_error("unknown or detached stream"));
            }
            let record = streams
                .remove(&params.stream_id)
                .ok_or_else(|| relay_error("unknown or detached stream"))?;
            record
                .stream
                .lock()
                .map_err(|_| relay_error("relay stream lock is poisoned"))?
                .detach()?;
            Ok(json!({"detached":true}))
        }
        "instance.close" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Params {
                name: String,
            }
            let params: Params = serde_json::from_value(params)
                .map_err(|_| relay_error("invalid instance.close params"))?;
            if !crate::app::instance_socket::validate_name(&params.name) {
                return Err(relay_error("invalid instance.close params"));
            }
            let stream_ids = streams
                .iter()
                .filter(|(_, record)| stream_name_matches(record, &params.name))
                .map(|(stream_id, _)| stream_id.clone())
                .collect::<Vec<_>>();
            for stream_id in stream_ids {
                if let Some(record) = streams.remove(&stream_id)
                    && let Ok(mut stream) = record.stream.lock()
                {
                    let _ = stream.detach();
                }
            }
            service.close(&params.name)?;
            Ok(json!({"closed":true}))
        }
        #[cfg(unix)]
        "token.set" | "token.revoke" | "token.list" => {
            crate::app::instance_socket::registry_token_request(method, params)
        }
        _ => Err(relay_error("method not found")),
    })();

    match result {
        Ok(value) => write_frame(writer, &json!({"jsonrpc":"2.0","id":id,"result":value})),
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
            write_error(writer, json!(id), code, &message)
        }
    }
}

fn parse_instance_create_params(params: Value) -> Result<Option<String>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Params {
        name: Option<String>,
    }
    if !params
        .as_object()
        .is_some_and(|object| object.contains_key("name"))
    {
        return Err(relay_error("invalid instance.create params"));
    }
    let params: Params = serde_json::from_value(params)
        .map_err(|_| relay_error("invalid instance.create params"))?;
    if params
        .name
        .as_deref()
        .is_some_and(|name| !crate::app::instance_socket::validate_name(name))
    {
        return Err(relay_error("invalid instance.create params"));
    }
    Ok(params.name)
}

fn spawn_output(writer: Arc<Mutex<File>>, name: String, stream_id: String, stream: RelayStream) {
    thread::spawn(move || {
        let mut sequence = 1u64;
        loop {
            let output = stream.lock().ok().and_then(|mut stream| {
                stream
                    .recv_timeout(Duration::from_millis(100))
                    .ok()
                    .flatten()
            });
            match output {
                Some(bytes) => {
                    for chunk in bytes.chunks(1024) {
                        let notification = json!({"jsonrpc":"2.0","method":"instance.output","params":{"name":name,"stream_id":stream_id,"sequence":sequence,"data":crate::app::instance_socket::encode_base64(chunk),"eof":false}});
                        sequence += 1;
                        if write_frame(&writer, &notification).is_err() {
                            return;
                        }
                    }
                }
                None => {
                    let done = stream.lock().is_ok_and(|stream| stream.is_closed());
                    if done {
                        let notification = json!({"jsonrpc":"2.0","method":"instance.output","params":{"name":name,"stream_id":stream_id,"sequence":sequence,"data":"","eof":true}});
                        let _ = write_frame(&writer, &notification);
                        return;
                    }
                }
            }
        }
    });
}

fn require_empty_params(params: &Value) -> Result<()> {
    if params.as_object().is_some_and(serde_json::Map::is_empty) {
        Ok(())
    } else {
        Err(relay_error("invalid params"))
    }
}

fn stream_name_matches(record: &RelayRecord, requested_name: &str) -> bool {
    record.name == requested_name
}

fn decode_base64(value: &str) -> Result<Vec<u8>> {
    if value.len() % 4 != 0 {
        return Err(relay_error("invalid base64 input"));
    }
    let mut output = Vec::with_capacity(value.len() / 4 * 3);
    for chunk in value.as_bytes().as_chunks::<4>().0 {
        let digits = [base64_digit(chunk[0])?, base64_digit(chunk[1])?];
        let third = if chunk[2] == b'=' {
            0
        } else {
            base64_digit(chunk[2])?
        };
        let fourth = if chunk[3] == b'=' {
            0
        } else {
            base64_digit(chunk[3])?
        };
        output.push((digits[0] << 2) | (digits[1] >> 4));
        if chunk[2] != b'=' {
            output.push((digits[1] << 4) | (third >> 2));
        }
        if chunk[3] != b'=' {
            output.push((third << 6) | fourth);
        }
    }
    if output.len() > 48 * 1024 {
        return Err(relay_error("input exceeds 48 KiB"));
    }
    Ok(output)
}

fn base64_digit(byte: u8) -> Result<u8> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(relay_error("invalid base64 input")),
    }
}

fn write_frame(writer: &Arc<Mutex<File>>, value: &Value) -> Result<()> {
    let mut frame = serde_json::to_vec(value)?;
    if frame.len() + 1 > RELAY_FRAME_LIMIT {
        return Err(relay_error("relay message exceeds 4 KiB"));
    }
    frame.push(b'\n');
    let mut writer = writer
        .lock()
        .map_err(|_| relay_error("relay writer lock is poisoned"))?;
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

fn write_error(writer: &Arc<Mutex<File>>, id: Value, code: i32, message: &str) -> Result<()> {
    write_frame(
        writer,
        &json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
    )
}

fn read_frame(reader: &mut impl BufRead, partial: &mut Vec<u8>) -> Result<Option<Vec<u8>>> {
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return if partial.is_empty() {
                Ok(None)
            } else {
                Err(relay_error("truncated relay request"))
            };
        }
        let count = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |index| index + 1);
        if partial.len().saturating_add(count) > RELAY_FRAME_LIMIT {
            return Err(relay_error("relay message exceeds 4 KiB"));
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

fn relay_error(message: &str) -> CastermError {
    CastermError::Session(format!("per-user relay: {message}"))
}

#[cfg(test)]
mod tests {
    use super::dispatch;
    use super::stream_name_matches;
    use super::{RelayRecord, RelayStream, parse_instance_create_params};
    use crate::app::instance_service::{
        InstanceRecord, InstanceService, InstanceState, InstanceStream, InstanceSurface,
    };
    use serde_json::json;
    use std::{
        collections::HashMap,
        io::{Read, Seek, SeekFrom},
        sync::{Arc, Mutex},
    };

    #[test]
    fn relay_stream_is_bound_to_its_instance_name() {
        let stream: RelayStream = Arc::new(Mutex::new(Box::new(ClosedStream)));
        let record = RelayRecord {
            name: "Build".into(),
            stream,
        };

        assert!(stream_name_matches(&record, "Build"));
        assert!(!stream_name_matches(&record, "Other"));
    }

    #[test]
    fn instance_create_requires_a_closed_valid_name_or_null() {
        assert_eq!(
            parse_instance_create_params(json!({"name":"Build-1"})).unwrap(),
            Some("Build-1".into())
        );
        assert_eq!(
            parse_instance_create_params(json!({"name":null})).unwrap(),
            None
        );
        assert!(parse_instance_create_params(json!({})).is_err());
        assert!(parse_instance_create_params(json!({"name":"../escape"})).is_err());
        assert!(parse_instance_create_params(json!({"name":"safe","extra":true})).is_err());
    }

    #[test]
    fn relay_dispatch_lists_creates_and_closes_only_named_instances() {
        let service = TestInstanceService::default();
        let mut streams = HashMap::new();
        let list = dispatch_result(&service, &mut streams, "socket.list", json!({}));
        assert_eq!(list["result"]["sockets"].as_array().unwrap().len(), 0);

        let created = dispatch_result(
            &service,
            &mut streams,
            "instance.create",
            json!({"name":"Build"}),
        );
        assert_eq!(created["result"]["socket"]["name"], "Build");
        let listed = dispatch_result(&service, &mut streams, "socket.list", json!({}));
        assert_eq!(listed["result"]["sockets"][0]["name"], "Build");

        let closed = dispatch_result(
            &service,
            &mut streams,
            "instance.close",
            json!({"name":"Build"}),
        );
        assert_eq!(closed["result"]["closed"], true);
        let missing = dispatch_result(
            &service,
            &mut streams,
            "instance.create",
            json!({"name":"../unsafe"}),
        );
        assert_eq!(missing["error"]["code"], -32602);
        let unsupported = dispatch_result(&service, &mut streams, "socket.register", json!({}));
        assert_eq!(unsupported["error"]["code"], -32601);
    }

    fn dispatch_result(
        service: &dyn InstanceService,
        streams: &mut HashMap<String, RelayRecord>,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        let file = tempfile::tempfile().unwrap();
        let mut reader = file.try_clone().unwrap();
        let writer = Arc::new(Mutex::new(file));
        dispatch(service, streams, &writer, "request", method, params).unwrap();
        reader.seek(SeekFrom::Start(0)).unwrap();
        let mut frame = String::new();
        reader.read_to_string(&mut frame).unwrap();
        serde_json::from_str(frame.lines().next().unwrap()).unwrap()
    }

    #[derive(Default)]
    struct TestInstanceService(Mutex<Vec<InstanceRecord>>);

    impl InstanceService for TestInstanceService {
        fn list(&self) -> crate::support::error::Result<Vec<InstanceRecord>> {
            Ok(self.0.lock().unwrap().clone())
        }

        fn create(&self, name: Option<&str>) -> crate::support::error::Result<InstanceRecord> {
            let record = InstanceRecord {
                name: name.unwrap_or("generated").into(),
                surface: InstanceSurface::Headless,
                title: "test".into(),
                pid: 1,
                started_at: "2026-12-27T00:00:00Z".into(),
                boot_id: "test".into(),
                version: "1.0.0".into(),
                protocol: 1,
                state: InstanceState::Live,
            };
            self.0.lock().unwrap().push(record.clone());
            Ok(record)
        }

        fn close(&self, name: &str) -> crate::support::error::Result<()> {
            self.0.lock().unwrap().retain(|record| record.name != name);
            Ok(())
        }

        fn attach(
            &self,
            _name: &str,
            _cols: u16,
            _rows: u16,
        ) -> crate::support::error::Result<Box<dyn InstanceStream>> {
            Err(crate::support::error::CastermError::Session(
                "test attachment is unavailable".into(),
            ))
        }
    }

    struct ClosedStream;

    impl crate::app::instance_service::InstanceStream for ClosedStream {
        fn input(&mut self, _bytes: &[u8]) -> crate::support::error::Result<()> {
            Ok(())
        }

        fn resize(&mut self, _cols: u16, _rows: u16) -> crate::support::error::Result<()> {
            Ok(())
        }

        fn recv_timeout(
            &mut self,
            _timeout: std::time::Duration,
        ) -> crate::support::error::Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn detach(&mut self) -> crate::support::error::Result<()> {
            Ok(())
        }

        fn is_closed(&self) -> bool {
            true
        }
    }
}
