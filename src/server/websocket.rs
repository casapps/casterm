use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::extract::ws::{Message, WebSocket};
use serde_json::Value;

use crate::app::instance_service::InstanceService;

enum IncomingControl {
    Ping,
    Resize { cols: u16, rows: u16 },
    Focus,
    Invalid,
    InvalidSize,
}

fn parse_control(text: &str) -> IncomingControl {
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return IncomingControl::Invalid;
    };
    match message.get("type").and_then(Value::as_str) {
        Some("ping") => IncomingControl::Ping,
        Some("resize") => {
            let cols = message
                .get("cols")
                .and_then(Value::as_u64)
                .and_then(|value| u16::try_from(value).ok());
            let rows = message
                .get("rows")
                .and_then(Value::as_u64)
                .and_then(|value| u16::try_from(value).ok());
            let (Some(cols), Some(rows)) = (cols, rows) else {
                return IncomingControl::InvalidSize;
            };
            if !(1..=500).contains(&cols) || !(1..=300).contains(&rows) {
                IncomingControl::InvalidSize
            } else {
                IncomingControl::Resize { cols, rows }
            }
        }
        Some("focus") => IncomingControl::Focus,
        _ => IncomingControl::Invalid,
    }
}

pub async fn serve(mut socket: WebSocket, service: Arc<dyn InstanceService>, name: String) {
    let stream = match tokio::task::spawn_blocking(move || service.attach(&name, 120, 40)).await {
        Ok(Ok(stream)) => stream,
        _ => return,
    };
    let stream = Arc::new(Mutex::new(stream));
    let stopped = Arc::new(AtomicBool::new(false));
    let (output_tx, mut output_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let output_stream = Arc::clone(&stream);
    let output_stopped = Arc::clone(&stopped);
    let mut output_task = tokio::task::spawn_blocking(move || {
        while !output_stopped.load(Ordering::Relaxed) {
            let output = match output_stream.lock() {
                Ok(mut stream) => stream.recv_timeout(Duration::from_millis(100)),
                Err(_) => return,
            };
            match output {
                Ok(Some(bytes)) => {
                    if output_tx.send(bytes).is_err() {
                        return;
                    }
                }
                Ok(None) => {}
                Err(_) => return,
            }
        }
    });

    let mut heartbeat = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            message = socket.recv() => {
                match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        let stream = Arc::clone(&stream);
                        let bytes = bytes.to_vec();
                        let result = tokio::task::spawn_blocking(move || {
                            stream.lock().map_err(|_| ())?.input(&bytes).map_err(|_| ())
                        }).await;
                        if !matches!(result, Ok(Ok(()))) {
                            break;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        match parse_control(text.as_str()) {
                            IncomingControl::Ping => {
                                if socket.send(Message::Text("{\"type\":\"pong\"}".into())).await.is_err() {
                                    break;
                                }
                            }
                            IncomingControl::Resize { cols, rows } => {
                                let stream = Arc::clone(&stream);
                                let result = tokio::task::spawn_blocking(move || {
                                    stream.lock().map_err(|_| ())?.resize(cols, rows).map_err(|_| ())
                                }).await;
                                if !matches!(result, Ok(Ok(()))) {
                                    break;
                                }
                            }
                            IncomingControl::InvalidSize => {
                                let _ = socket.send(Message::Text("{\"type\":\"error\",\"code\":\"INVALID_SIZE\"}".into())).await;
                            }
                            IncomingControl::Focus => {
                                if socket.send(Message::Text("{\"type\":\"error\",\"code\":\"UNSUPPORTED_CONTROL\"}".into())).await.is_err() {
                                    break;
                                }
                            }
                            IncomingControl::Invalid => {
                                if socket.send(Message::Text("{\"type\":\"error\",\"code\":\"INVALID_MESSAGE\"}".into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(Message::Pong(_))) => {}
                }
            }
            output = output_rx.recv() => {
                let Some(output) = output else { break; };
                if socket.send(Message::Binary(output.into())).await.is_err() {
                    break;
                }
            }
            _ = heartbeat.tick() => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            _ = &mut output_task => break,
        }
    }

    stopped.store(true, Ordering::Relaxed);
    if !output_task.is_finished() {
        let _ = output_task.await;
    }
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(mut stream) = stream.lock() {
            let _ = stream.detach();
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::{IncomingControl, parse_control};

    #[test]
    fn parses_ping_and_supported_resize_dimensions() {
        assert!(matches!(
            parse_control(r#"{"type":"ping"}"#),
            IncomingControl::Ping
        ));
        assert!(matches!(
            parse_control(r#"{"type":"resize","cols":120,"rows":40}"#),
            IncomingControl::Resize {
                cols: 120,
                rows: 40
            }
        ));
        assert!(matches!(
            parse_control(r#"{"type":"resize","cols":500,"rows":300}"#),
            IncomingControl::Resize {
                cols: 500,
                rows: 300
            }
        ));
    }

    #[test]
    fn rejects_malformed_unknown_and_out_of_range_controls() {
        for input in ["{", r#"{"type":"unknown"}"#, r#"{"type":3}"#] {
            assert!(matches!(parse_control(input), IncomingControl::Invalid));
        }
        for input in [
            r#"{"type":"resize"}"#,
            r#"{"type":"resize","cols":0,"rows":40}"#,
            r#"{"type":"resize","cols":501,"rows":40}"#,
            r#"{"type":"resize","cols":80,"rows":301}"#,
            r#"{"type":"resize","cols":65536,"rows":40}"#,
        ] {
            assert!(matches!(parse_control(input), IncomingControl::InvalidSize));
        }
    }

    #[test]
    fn focus_is_recognized_for_the_explicit_unsupported_response() {
        assert!(matches!(
            parse_control(r#"{"type":"focus","pane":"pane-uuid"}"#),
            IncomingControl::Focus
        ));
    }
}
