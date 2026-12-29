use std::{
    collections::BTreeMap,
    fmt::Write as _,
    net::IpAddr,
    sync::{
        Arc, Mutex as StdMutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use tracing::Subscriber;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, Layer};

use crate::support::error::{CastermError, Result};

const QUEUE_CAPACITY: usize = 10_000;
const BATCH_SIZE: usize = 1_000;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);
static GLOBAL_LOKI: OnceLock<LokiSink> = OnceLock::new();
static LAST_QUEUE_WARNING: AtomicU64 = AtomicU64::new(0);

pub struct LokiTracingLayer;

impl<S> Layer<S> for LokiTracingLayer
where
    S: Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        let metadata = event.metadata();
        if metadata.target() == "casterm::loki" {
            return;
        }
        let level = metadata.level().as_str();
        let target = metadata.target();
        let category = if target.contains("security") {
            "security"
        } else if target.contains("audit") {
            "audit"
        } else if level == "ERROR" {
            "error"
        } else if level == "DEBUG" || level == "TRACE" {
            "debug"
        } else {
            "server"
        };
        let mut visitor = EventVisitor::default();
        event.record(&mut visitor);
        if let Some(sink) = GLOBAL_LOKI.get() {
            let _ = sink.enqueue(category, level, &visitor.message);
        }
    }
}

#[derive(Default)]
struct EventVisitor {
    message: String,
}

impl Visit for EventVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if !self.message.is_empty() {
            self.message.push(' ');
        }
        let _ = write!(self.message, "{}={value:?}", field.name());
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if !self.message.is_empty() {
            self.message.push(' ');
        }
        let _ = write!(self.message, "{}={value}", field.name());
    }
}

#[derive(Clone)]
pub struct LokiSink {
    sender: mpsc::Sender<LokiLine>,
    queued: Arc<AtomicUsize>,
    state: Arc<StdMutex<DeliveryState>>,
    debug_enabled: bool,
    redactions: Arc<Vec<String>>,
}

#[derive(Clone)]
struct LokiLine {
    level: String,
    body: String,
    timestamp: String,
}

#[derive(Clone, Default)]
struct DeliveryState {
    state: &'static str,
    last_success_at: Option<String>,
    last_failure_code: Option<&'static str>,
}

impl LokiSink {
    pub async fn start(
        config: &super::settings::MetricsLokiSection,
        push_token: &str,
        debug_enabled: bool,
        secrets: &[&str],
    ) -> Result<Option<Self>> {
        if !config.enabled {
            return Ok(None);
        }
        let (client, url) = configured_client(&config.url).await?;
        let (sender, receiver) = mpsc::channel(QUEUE_CAPACITY);
        let queued = Arc::new(AtomicUsize::new(0));
        let state = Arc::new(StdMutex::new(DeliveryState {
            state: "idle",
            ..DeliveryState::default()
        }));
        let mut redactions = secrets
            .iter()
            .filter(|secret| !secret.is_empty())
            .map(|secret| (*secret).to_owned())
            .collect::<Vec<_>>();
        if !config.password.is_empty() {
            redactions.push(config.password.clone());
        }
        tokio::spawn(delivery_worker(
            receiver,
            Arc::clone(&queued),
            Arc::clone(&state),
            client,
            url,
            config.tenant.clone(),
            config.environment.clone(),
            config.username.clone(),
            config.password.clone(),
            push_token.to_owned(),
        ));
        let sink = Self {
            sender,
            queued,
            state,
            debug_enabled,
            redactions: Arc::new(redactions),
        };
        let _ = GLOBAL_LOKI.set(sink.clone());
        Ok(Some(sink))
    }

    pub fn enqueue(&self, category: &str, level: &str, message: &str) -> bool {
        if !matches!(
            category,
            "access" | "server" | "error" | "audit" | "security"
        ) && !(category == "debug" && self.debug_enabled)
        {
            return false;
        }
        let body = self
            .redactions
            .iter()
            .fold(message.to_owned(), |body, secret| {
                body.replace(secret, "xxxxx")
            });
        let line = LokiLine {
            level: normalize_level(level).to_owned(),
            body: format!("{category} {body}"),
            timestamp: unix_nanos(),
        };
        self.queued.fetch_add(1, Ordering::Relaxed);
        match self.sender.try_send(line) {
            Ok(()) => true,
            Err(_) => {
                self.queued.fetch_sub(1, Ordering::Relaxed);
                super::metrics::MetricsRuntime::global_loki_drop();
                warn_queue_full();
                false
            }
        }
    }

    pub fn status(&self) -> Value {
        let state = self
            .state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default();
        json!({
            "enabled": true,
            "state": state.state,
            "queue_depth": self.queued.load(Ordering::Relaxed),
            "last_success_at": state.last_success_at,
            "last_failure_code": state.last_failure_code
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn delivery_worker(
    mut receiver: mpsc::Receiver<LokiLine>,
    queued: Arc<AtomicUsize>,
    state: Arc<StdMutex<DeliveryState>>,
    client: reqwest::Client,
    url: reqwest::Url,
    tenant: String,
    environment: String,
    username: String,
    password: String,
    push_token: String,
) {
    while let Some(first) = receiver.recv().await {
        let mut batch = vec![first];
        let deadline = tokio::time::Instant::now() + FLUSH_INTERVAL;
        while batch.len() < BATCH_SIZE {
            match tokio::time::timeout_at(deadline, receiver.recv()).await {
                Ok(Some(line)) => batch.push(line),
                Ok(None) | Err(_) => break,
            }
        }
        queued.fetch_sub(batch.len(), Ordering::Relaxed);
        let mut retry_delay = Duration::from_secs(1);
        loop {
            if let Ok(mut status) = state.lock() {
                status.state = "sending";
            }
            match send_batch(
                &client,
                &url,
                &batch,
                &tenant,
                &environment,
                &username,
                &password,
                &push_token,
            )
            .await
            {
                Ok(()) => {
                    if let Ok(mut status) = state.lock() {
                        status.state = "idle";
                        status.last_success_at = Some(super::registry::rfc3339_utc_now());
                        status.last_failure_code = None;
                    }
                    break;
                }
                Err(code) => {
                    if let Ok(mut status) = state.lock() {
                        status.state = "error";
                        status.last_failure_code = Some(code);
                    }
                    if code == "http_4xx" {
                        break;
                    }
                    tokio::time::sleep(retry_delay).await;
                    retry_delay = (retry_delay * 2).min(MAX_RETRY_DELAY);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_batch(
    client: &reqwest::Client,
    url: &reqwest::Url,
    batch: &[LokiLine],
    tenant: &str,
    environment: &str,
    username: &str,
    password: &str,
    push_token: &str,
) -> std::result::Result<(), &'static str> {
    let mut by_level = BTreeMap::<&str, Vec<[String; 2]>>::new();
    for line in batch {
        by_level
            .entry(&line.level)
            .or_default()
            .push([line.timestamp.clone(), line.body.clone()]);
    }
    let streams = by_level
        .into_iter()
        .map(|(level, values)| {
            let mut labels = serde_json::Map::new();
            labels.insert("service".into(), json!(env!("CARGO_PKG_NAME")));
            labels.insert("level".into(), json!(level));
            if !environment.is_empty() {
                labels.insert("environment".into(), json!(environment));
            }
            json!({"stream": labels, "values": values})
        })
        .collect::<Vec<_>>();
    let mut request = client
        .post(url.clone())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&json!({"streams": streams}));
    if !tenant.is_empty() {
        request = request.header("X-Scope-OrgID", tenant);
    }
    if !push_token.is_empty() {
        request = request.bearer_auth(push_token);
    } else if !username.is_empty() {
        request = request.basic_auth(username, Some(password));
    }
    let response = request.send().await.map_err(|_| "network_error")?;
    if response.status().is_success() {
        Ok(())
    } else if response.status().is_client_error() {
        Err("http_4xx")
    } else if response.status().is_server_error() {
        Err("http_5xx")
    } else {
        Err("http_rejected")
    }
}

async fn configured_client(url_text: &str) -> Result<(reqwest::Client, reqwest::Url)> {
    let url = reqwest::Url::parse(url_text)
        .map_err(|_| CastermError::Config("invalid Loki push URL".into()))?;
    if !url.path().ends_with("/loki/api/v1/push")
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(CastermError::Config("invalid Loki push URL".into()));
    }
    if url.scheme() != "https" && url.scheme() != "http" {
        return Err(CastermError::Config(
            "Loki push URL must use HTTP or HTTPS".into(),
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| CastermError::Config("invalid Loki push URL".into()))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| CastermError::Config("invalid Loki push URL".into()))?;
    let addresses = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| CastermError::Config("Loki host could not be resolved".into()))?
        .collect::<Vec<_>>();
    let address = addresses
        .iter()
        .find(|address| valid_loki_address(address.ip(), url.scheme()))
        .copied()
        .ok_or_else(|| CastermError::Config("Loki host resolves to a disallowed address".into()))?;
    if url.scheme() == "http" && !address.ip().is_loopback() && !is_private_ip(address.ip()) {
        return Err(CastermError::Config(
            "public Loki hosts require HTTPS".into(),
        ));
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .resolve(host, address)
        .build()
        .map_err(|_| CastermError::Config("cannot initialize Loki client".into()))?;
    Ok((client, url))
}

fn valid_loki_address(address: IpAddr, scheme: &str) -> bool {
    match address {
        IpAddr::V4(address) => {
            !address.is_link_local()
                && !address.is_multicast()
                && !address.is_unspecified()
                && !(address.octets()[0] == 169 && address.octets()[1] == 254)
                && !(address.octets()[0] == 100 && (64..=127).contains(&address.octets()[1]))
                && (scheme != "http" || address.is_private() || address.is_loopback())
        }
        IpAddr::V6(address) => {
            !address.is_multicast()
                && !address.is_unspecified()
                && !address.is_unicast_link_local()
                && address.to_ipv4_mapped().is_none_or(|mapped| {
                    !mapped.is_link_local()
                        && !mapped.is_multicast()
                        && !mapped.is_unspecified()
                        && !(mapped.octets()[0] == 100 && (64..=127).contains(&mapped.octets()[1]))
                })
                && (scheme != "http" || address.is_loopback() || is_unique_local(address))
        }
    }
}

fn is_unique_local(address: std::net::Ipv6Addr) -> bool {
    address.segments()[0] & 0xfe00 == 0xfc00
}

fn is_private_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.is_private(),
        IpAddr::V6(address) => is_unique_local(address),
    }
}

fn normalize_level(level: &str) -> &str {
    match level.to_ascii_lowercase().as_str() {
        "error" => "error",
        "warn" | "warning" => "warn",
        "debug" | "trace" => "debug",
        _ => "info",
    }
}

fn unix_nanos() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_string()
}

fn warn_queue_full() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let previous = LAST_QUEUE_WARNING.load(Ordering::Relaxed);
    if now.saturating_sub(previous) >= 60
        && LAST_QUEUE_WARNING
            .compare_exchange(previous, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        tracing::warn!(target: "casterm::loki", "Loki queue is full; dropping newest event");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_sink(debug_enabled: bool, capacity: usize) -> (LokiSink, mpsc::Receiver<LokiLine>) {
        let (sender, receiver) = mpsc::channel(capacity);
        let sink = LokiSink {
            sender,
            queued: Arc::new(AtomicUsize::new(0)),
            state: Arc::new(StdMutex::new(DeliveryState {
                state: "idle",
                ..DeliveryState::default()
            })),
            debug_enabled,
            redactions: Arc::new(vec!["secret-value".into()]),
        };
        (sink, receiver)
    }

    fn install_test_tls_provider() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }

    #[test]
    fn loki_address_policy_allows_private_http_and_rejects_public_or_link_local_targets() {
        assert!(valid_loki_address(
            IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 8)),
            "http"
        ));
        assert!(valid_loki_address(
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            "http"
        ));
        assert!(!valid_loki_address(
            IpAddr::V4(std::net::Ipv4Addr::new(8, 8, 8, 8)),
            "http"
        ));
        assert!(!valid_loki_address(
            IpAddr::V4(std::net::Ipv4Addr::new(169, 254, 169, 254)),
            "https"
        ));
        assert!(!valid_loki_address(
            IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 1)),
            "https"
        ));
        assert!(valid_loki_address(
            IpAddr::V4(std::net::Ipv4Addr::new(8, 8, 8, 8)),
            "https"
        ));
        assert!(valid_loki_address(
            IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            "http"
        ));
        assert!(valid_loki_address(
            IpAddr::V6("fd00::1".parse().unwrap()),
            "http"
        ));
        assert!(!valid_loki_address(
            IpAddr::V6("fe80::1".parse().unwrap()),
            "https"
        ));
        assert!(!valid_loki_address(
            IpAddr::V6("::ffff:169.254.1.1".parse().unwrap()),
            "https"
        ));
    }

    #[test]
    fn enqueue_filters_debug_redacts_secrets_and_tracks_queue_depth() {
        let (sink, mut receiver) = test_sink(false, 1);

        assert!(!sink.enqueue("debug", "DEBUG", "hidden"));
        assert!(sink.enqueue("audit", "WARNING", "credential=secret-value"));
        assert!(!sink.enqueue("unknown", "INFO", "ignored"));
        assert!(!sink.enqueue("server", "INFO", "overflow"));
        assert_eq!(sink.status()["queue_depth"], 1);

        let line = receiver.try_recv().unwrap();
        assert_eq!(line.level, "warn");
        assert_eq!(line.body, "audit credential=xxxxx");
        assert!(line.timestamp.parse::<u128>().is_ok());
        assert_eq!(sink.status()["state"], "idle");
        assert_eq!(sink.queued.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn enabled_debug_events_use_the_debug_stream() {
        let (sink, mut receiver) = test_sink(true, 1);

        assert!(sink.enqueue("debug", "TRACE", "details"));

        let line = receiver.try_recv().unwrap();
        assert_eq!(line.level, "debug");
        assert_eq!(line.body, "debug details");
    }

    #[test]
    fn level_normalization_is_stable_for_known_and_unknown_names() {
        assert_eq!(normalize_level("ERROR"), "error");
        assert_eq!(normalize_level("warn"), "warn");
        assert_eq!(normalize_level("Warning"), "warn");
        assert_eq!(normalize_level("DEBUG"), "debug");
        assert_eq!(normalize_level("trace"), "debug");
        assert_eq!(normalize_level("notice"), "info");
    }

    #[tokio::test]
    async fn loki_url_validation_accepts_loopback_and_rejects_credentials_and_query() {
        install_test_tls_provider();
        let (client, url) = configured_client("http://127.0.0.1:3100/loki/api/v1/push")
            .await
            .unwrap();
        assert_eq!(url.path(), "/loki/api/v1/push");
        drop(client);
        for url in [
            "not a URL",
            "ftp://127.0.0.1/loki/api/v1/push",
            "http://user:password@127.0.0.1/loki/api/v1/push",
            "http://127.0.0.1/loki/api/v1/push?tenant=other",
            "http://127.0.0.1/api/v1/push",
        ] {
            assert!(configured_client(url).await.is_err(), "accepted {url}");
        }
    }

    #[tokio::test]
    async fn send_batch_maps_success_client_server_and_redirect_responses() {
        install_test_tls_provider();
        async fn result_for(status: &'static str) -> std::result::Result<(), &'static str> {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let _ = stream.read(&mut request).await.unwrap();
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            });
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let url = reqwest::Url::parse(&format!("http://{address}/loki/api/v1/push")).unwrap();
            let batch = [LokiLine {
                level: "info".into(),
                body: "server started".into(),
                timestamp: "123456789".into(),
            }];
            let result = send_batch(
                &client,
                &url,
                &batch,
                "tenant-a",
                "test",
                "",
                "",
                "push-token",
            )
            .await;
            server.await.unwrap();
            result
        }

        assert_eq!(result_for("204 No Content").await, Ok(()));
        assert_eq!(result_for("400 Bad Request").await, Err("http_4xx"));
        assert_eq!(
            result_for("500 Internal Server Error").await,
            Err("http_5xx")
        );
        assert_eq!(result_for("302 Found").await, Err("http_rejected"));
    }
}
