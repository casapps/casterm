//! Long-lived user-owned host for one named local-shell instance.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::app::instance_socket::{
    HostOutput, InstanceHostStream, InstanceSocketHost, SocketRegistration,
};
use crate::app::pane_runtime::{PaneBackend, PtyMsg, spawn_pane_runtime};
use crate::app::terminal::TerminalSize;
use crate::config::Config;
use crate::state::{PaneState, SessionState, StateManager, WindowState};
use crate::support::error::{CastermError, Result};

struct ShellHost {
    backend: Arc<Mutex<PaneBackend>>,
    subscribers: Arc<Mutex<Vec<mpsc::Sender<HostOutput>>>>,
    closed: Arc<AtomicBool>,
}

struct ShellStream {
    backend: Arc<Mutex<PaneBackend>>,
    receiver: Mutex<mpsc::Receiver<HostOutput>>,
    detached: AtomicBool,
}

impl InstanceHostStream for ShellStream {
    fn input(&self, bytes: &[u8]) -> Result<()> {
        if self.detached.load(Ordering::Acquire) {
            return Err(CastermError::Session("instance stream is detached".into()));
        }
        self.backend
            .lock()
            .map_err(|_| CastermError::Session("instance PTY lock is poisoned".into()))?
            .write(bytes)?;
        Ok(())
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<(u16, u16)> {
        if self.detached.load(Ordering::Acquire) {
            return Err(CastermError::Session("instance stream is detached".into()));
        }
        self.backend
            .lock()
            .map_err(|_| CastermError::Session("instance PTY lock is poisoned".into()))?
            .resize(rows, cols)?;
        Ok((rows, cols))
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<Option<HostOutput>> {
        if self.detached.load(Ordering::Acquire) {
            return Ok(Some(HostOutput::Done));
        }
        match self
            .receiver
            .lock()
            .map_err(|_| CastermError::Session("instance stream lock is poisoned".into()))?
            .recv_timeout(timeout)
        {
            Ok(output) => Ok(Some(output)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Some(HostOutput::Eof(None))),
        }
    }

    fn detach(&self) -> Result<()> {
        self.detached.store(true, Ordering::Release);
        Ok(())
    }
}

impl ShellHost {
    fn new(config: &Config, cwd: Option<PathBuf>) -> Result<Arc<Self>> {
        let runtime = spawn_pane_runtime(config, TerminalSize { cols: 80, rows: 24 }, cwd)?;
        let backend = Arc::new(Mutex::new(runtime.backend));
        let subscribers = Arc::new(Mutex::new(Vec::<mpsc::Sender<HostOutput>>::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let host = Arc::new(Self {
            backend: Arc::clone(&backend),
            subscribers: Arc::clone(&subscribers),
            closed: Arc::clone(&closed),
        });
        thread::spawn(move || {
            loop {
                if closed.load(Ordering::Acquire) {
                    break;
                }
                let message = backend.lock().ok().and_then(|backend| backend.try_recv());
                match message {
                    Some(PtyMsg::Data(data)) => {
                        if let Ok(mut streams) = subscribers.lock() {
                            streams.retain(|stream| {
                                stream.send(HostOutput::Data(data.clone())).is_ok()
                            });
                        }
                    }
                    Some(PtyMsg::Exit) => {
                        closed.store(true, Ordering::Release);
                        if let Ok(mut streams) = subscribers.lock() {
                            for stream in streams.drain(..) {
                                let _ = stream.send(HostOutput::Eof(None));
                            }
                        }
                        break;
                    }
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Ok(host)
    }
}

impl InstanceSocketHost for ShellHost {
    fn attach(&self, rows: u16, cols: u16) -> Result<(u16, u16, Arc<dyn InstanceHostStream>)> {
        if self.is_closed() {
            return Err(CastermError::Session("instance has exited".into()));
        }
        self.backend
            .lock()
            .map_err(|_| CastermError::Session("instance PTY lock is poisoned".into()))?
            .resize(rows, cols)?;
        let (sender, receiver) = mpsc::channel();
        self.subscribers
            .lock()
            .map_err(|_| CastermError::Session("instance subscriber lock is poisoned".into()))?
            .push(sender);
        Ok((
            rows,
            cols,
            Arc::new(ShellStream {
                backend: Arc::clone(&self.backend),
                receiver: Mutex::new(receiver),
                detached: AtomicBool::new(false),
            }),
        ))
    }

    fn close(&self) -> Result<()> {
        if !self.closed.swap(true, Ordering::AcqRel) {
            if let Ok(mut streams) = self.subscribers.lock() {
                for stream in streams.drain(..) {
                    let _ = stream.send(HostOutput::Eof(None));
                }
            }
            if let Ok(mut backend) = self.backend.lock()
                && let PaneBackend::Local { pty, .. } = &mut *backend
            {
                pty.kill()?;
            }
        }
        Ok(())
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

/// Run the default local-shell host for the hidden internal process entrypoint.
#[cfg(unix)]
pub fn run(config: &Config, name: &str, restore_override: Option<bool>) -> Result<()> {
    if !crate::app::instance_socket::validate_name(name) {
        return Err(CastermError::Session("invalid instance name".into()));
    }
    let state = StateManager::new()?;
    let restore = restore_override.unwrap_or_else(|| {
        config.multiplexer.restore_sessions == crate::config::RestorePolicy::Always
    });
    let restored = if restore {
        state
            .load_session(name)
            .and_then(|session| session.windows.first())
            .and_then(|window| window.panes.first())
            .and_then(|pane| pane.cwd.clone())
    } else {
        None
    };
    let host = ShellHost::new(config, restored)?;
    persist_initial_session(name)?;
    let listener = crate::app::instance_socket::bind_instance_socket(name)?;
    let _registration = crate::app::instance_socket::RegistryLease::start(SocketRegistration {
        name: name.to_owned(),
        surface: crate::app::instance_service::InstanceSurface::Headless,
        pid: std::process::id(),
        title: name.to_owned(),
        version: crate::build_info::VERSION.to_owned(),
        protocol: crate::app::instance_socket::PROTOCOL_VERSION,
    })?;
    crate::app::instance_socket::serve_bound_instance_socket(name, host, listener)
}

#[cfg(windows)]
pub fn run(config: &Config, name: &str, restore_override: Option<bool>) -> Result<()> {
    if !crate::app::instance_socket::validate_name(name) {
        return Err(CastermError::Session("invalid instance name".into()));
    }
    let state = StateManager::new()?;
    let restore = restore_override.unwrap_or_else(|| {
        config.multiplexer.restore_sessions == crate::config::RestorePolicy::Always
    });
    let restored = if restore {
        state
            .load_session(name)
            .and_then(|session| session.windows.first())
            .and_then(|window| window.panes.first())
            .and_then(|pane| pane.cwd.clone())
    } else {
        None
    };
    let host = ShellHost::new(config, restored)?;
    persist_initial_session(name)?;
    crate::app::instance_socket::registry_register(&SocketRegistration {
        name: name.to_owned(),
        surface: crate::app::instance_service::InstanceSurface::Headless,
        pid: std::process::id(),
        title: name.to_owned(),
        version: crate::build_info::VERSION.to_owned(),
        protocol: crate::app::instance_socket::PROTOCOL_VERSION,
    })?;
    let heartbeat_host = Arc::clone(&host);
    let heartbeat_name = name.to_owned();
    let heartbeat = thread::spawn(move || {
        while !heartbeat_host.is_closed() {
            thread::sleep(Duration::from_secs(5));
            if !heartbeat_host.is_closed()
                && crate::app::instance_socket::registry_heartbeat(&heartbeat_name, &heartbeat_name)
                    .is_err()
            {
                tracing::warn!(name = %heartbeat_name, "instance registry heartbeat failed");
            }
        }
    });
    let served = crate::app::instance_socket::serve_instance_socket(name, host);
    let _ = heartbeat.join();
    let deregistered = crate::app::instance_socket::registry_deregister(name).map(|_| ());
    served.and(deregistered)
}

#[cfg(not(any(unix, windows)))]
pub fn run(_config: &Config, _name: &str, _restore_override: Option<bool>) -> Result<()> {
    Err(CastermError::Session(
        "named instance hosts require a local socket transport".into(),
    ))
}

fn persist_initial_session(name: &str) -> Result<()> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let mut state = StateManager::new()?;
    if state.load_session(name).is_none() {
        state.save_session(SessionState {
            name: name.to_owned(),
            created_at: now,
            last_attached: now,
            windows: vec![WindowState {
                name: "main".to_owned(),
                index: 0,
                panes: vec![PaneState {
                    index: 0,
                    cwd: std::env::current_dir().ok(),
                    command: None,
                }],
                layout: "S0".to_owned(),
                active_pane: 0,
            }],
            active_window: 0,
        })?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell_host() -> Arc<ShellHost> {
        let mut config = Config::default();
        config.shell.path = Some(PathBuf::from("/bin/sh"));
        ShellHost::new(&config, None).unwrap()
    }

    #[test]
    fn attachment_resizes_detaches_and_leaves_instance_running() {
        let host = shell_host();
        let (rows, cols, stream) = host.attach(32, 100).unwrap();
        assert_eq!((rows, cols), (32, 100));

        stream.detach().unwrap();
        assert!(matches!(
            stream.recv_timeout(Duration::ZERO).unwrap(),
            Some(HostOutput::Done)
        ));
        assert!(stream.input(b"echo unreachable\n").is_err());
        assert!(!host.is_closed());
        host.close().unwrap();
    }

    #[test]
    fn closing_instance_notifies_attachments_and_rejects_new_ones() {
        let host = shell_host();
        let (_, _, stream) = host.attach(24, 80).unwrap();

        host.close().unwrap();
        assert!(host.is_closed());
        assert!(matches!(
            stream.recv_timeout(Duration::from_secs(1)).unwrap(),
            Some(HostOutput::Eof(None))
        ));
        assert!(host.attach(24, 80).is_err());
        host.close().unwrap();
    }

    #[test]
    fn attached_shell_output_is_broadcast_to_subscribers() {
        let host = shell_host();
        let (_, _, stream) = host.attach(24, 80).unwrap();

        stream
            .input(b"printf 'casterm-host-output\\n'; sleep 0.1; exit\n")
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut output = Vec::new();
        while std::time::Instant::now() < deadline {
            match stream.recv_timeout(Duration::from_millis(100)).unwrap() {
                Some(HostOutput::Data(bytes)) => output.extend(bytes),
                Some(HostOutput::Eof(_)) => break,
                Some(HostOutput::Done) | None => {}
            }
            if output
                .windows(b"casterm-host-output".len())
                .any(|window| window == b"casterm-host-output")
            {
                break;
            }
        }
        assert!(
            output
                .windows(b"casterm-host-output".len())
                .any(|window| window == b"casterm-host-output"),
            "shell output was not broadcast: {:?}",
            String::from_utf8_lossy(&output)
        );
        host.close().unwrap();
    }
}
