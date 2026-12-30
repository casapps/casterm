//! Core application logic

#[cfg(any(unix, windows))]
pub mod broker_ipc;
pub mod editor;
pub mod file_browser;
pub mod image_state;
pub mod instance_host;
pub mod instance_service;
pub mod instance_socket;
pub mod keybindings;
pub mod multiplexer;
pub mod pane_runtime;
pub mod pty;
#[cfg(any(unix, windows))]
pub mod relay;
pub mod serial;
pub mod serial_transport;
pub mod session;
pub mod ssh;
pub mod ssh_transport;
pub mod system_token;
pub mod terminal;
pub mod vte_processor;

use crate::config::Config;
use crate::state::StateManager;
use crate::support::error::Result;

/// Run the selected application surface until it exits or is cancelled.
pub async fn run(
    cancel: tokio_util::sync::CancellationToken,
    cfg: crate::config::ServerConfig,
) -> anyhow::Result<()> {
    let signal_cancel = cancel.clone();
    let signal_task = tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            if let (Ok(mut terminate), Ok(mut quit)) =
                (signal(SignalKind::terminate()), signal(SignalKind::quit()))
            {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {},
                    _ = terminate.recv() => {},
                    _ = quit.recv() => {},
                }
            } else {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        signal_cancel.cancel();
    });
    let result = crate::cli::run(cfg.cli, cancel, cfg.ready).await;
    signal_task.abort();
    result.map_err(anyhow::Error::from)
}

/// Core application state
pub struct App {
    config: Config,
    sessions: session::SessionManager,
    state: StateManager,
}

impl App {
    /// Create a new application instance
    pub fn new(config: Config) -> Result<Self> {
        Ok(Self {
            config,
            sessions: session::SessionManager::new(),
            state: StateManager::new()?,
        })
    }

    /// Get the configuration
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Get the session manager
    pub fn sessions(&self) -> &session::SessionManager {
        &self.sessions
    }

    /// Get mutable session manager
    pub fn sessions_mut(&mut self) -> &mut session::SessionManager {
        &mut self.sessions
    }

    /// Get the persisted-session state manager
    pub fn state(&self) -> &StateManager {
        &self.state
    }

    /// Get the mutable persisted-session state manager
    pub fn state_mut(&mut self) -> &mut StateManager {
        &mut self.state
    }
}

#[cfg(test)]
mod runtime_tests {
    use super::run;
    use crate::config;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
        sync::oneshot,
    };
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn server_signals_ready_serves_request_and_shuts_down() {
        let directory = tempfile::tempdir().unwrap();
        let config_path = directory.path().join("server.yml");
        let args = vec![
            "casterm".to_owned(),
            "--server".to_owned(),
            "user".to_owned(),
            "--config".to_owned(),
            config_path.to_string_lossy().into_owned(),
            "--port".to_owned(),
            "0".to_owned(),
            "--address".to_owned(),
            "127.0.0.1".to_owned(),
        ];
        let mut config = config::load(args).unwrap();
        let (ready_sender, ready_receiver) = oneshot::channel();
        config.ready = Some(ready_sender);
        let cancel = CancellationToken::new();
        let runtime_cancel = cancel.clone();
        let task = tokio::spawn(async move { run(runtime_cancel, config).await });
        let address = tokio::time::timeout(std::time::Duration::from_secs(20), ready_receiver)
            .await
            .expect("server startup timed out")
            .expect("server exited before signaling readiness");

        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET /api/v1/server/healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        assert!(String::from_utf8_lossy(&response).starts_with("HTTP/1.1 200"));

        cancel.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(10), task)
            .await
            .expect("server did not shut down after cancellation")
            .expect("server task panicked")
            .expect("server returned an error during graceful shutdown");
    }
}
