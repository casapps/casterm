//! Per-user instance operations shared by native surfaces and the web relay.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::support::error::Result;

/// Lifecycle state exposed for one named per-user instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    Live,
    Unconfirmed,
    Gone,
}

impl InstanceState {
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Unconfirmed => "unconfirmed",
            Self::Gone => "gone",
        }
    }
}

/// Native surface registered by one running instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceSurface {
    Gui,
    Tui,
    Cli,
    Headless,
}

/// Public, non-secret metadata for a user's named instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceRecord {
    pub name: String,
    pub surface: InstanceSurface,
    pub title: String,
    pub pid: u32,
    pub started_at: String,
    pub boot_id: String,
    pub version: String,
    pub protocol: u32,
    pub state: InstanceState,
}

/// Operations available to a process already running as one system user.
///
/// Implementations must connect to that user's instance registry and named
/// sockets. They must not accept a user identity from a browser request.
pub trait InstanceService: Send + Sync {
    /// Return the current user's registered instances.
    fn list(&self) -> Result<Vec<InstanceRecord>>;

    /// Start an instance for the current user, choosing a default name when
    /// `name` is absent.
    fn create(&self, name: Option<&str>) -> Result<InstanceRecord>;

    /// Close an instance owned by the current user.
    fn close(&self, name: &str) -> Result<()>;

    /// Attach to one of the current user's instances at the requested size.
    fn attach(&self, name: &str, cols: u16, rows: u16) -> Result<Box<dyn InstanceStream>>;
}

/// Bidirectional terminal stream returned by [`InstanceService::attach`].
pub trait InstanceStream: Send {
    /// Send raw terminal input bytes to the attached instance.
    fn input(&mut self, bytes: &[u8]) -> Result<()>;

    /// Change the attached terminal's dimensions.
    fn resize(&mut self, cols: u16, rows: u16) -> Result<()>;

    /// Receive the next output chunk, or `None` when the wait times out.
    fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>>;

    /// Detach this client without closing the named instance.
    fn detach(&mut self) -> Result<()>;

    /// Whether the remote instance has sent its final EOF notification.
    fn is_closed(&self) -> bool {
        false
    }
}

/// Concrete adapter for the OS user running this process.
///
/// The adapter never accepts a UID or account name: socket paths and kernel
/// peer credentials bind it to the current user.
pub struct CurrentUserInstanceService;

impl CurrentUserInstanceService {
    pub fn for_current_user() -> Result<Self> {
        #[cfg(any(unix, windows))]
        ensure_user_registry()?;
        Ok(Self)
    }

    pub fn create_with_restore(&self, name: Option<&str>, restore: bool) -> Result<InstanceRecord> {
        if name.is_some_and(|name| !crate::app::instance_socket::validate_name(name)) {
            return Err(crate::support::error::CastermError::Session(
                "instance socket: invalid instance name".to_string(),
            ));
        }
        #[cfg(unix)]
        {
            let name = name
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
            ensure_user_registry()?;
            let existing = self.list()?;
            if existing.iter().any(|record| {
                record.name.eq_ignore_ascii_case(&name) && record.state == InstanceState::Live
            }) {
                return Err(crate::support::error::CastermError::Session(
                    "instance socket: a live instance already uses that name".to_string(),
                ));
            }
            start_named_host(&name, Some(restore))
        }
        #[cfg(not(unix))]
        {
            #[cfg(windows)]
            {
                let name = name
                    .map(str::to_owned)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
                ensure_user_registry()?;
                if self.list()?.iter().any(|record| {
                    record.name.eq_ignore_ascii_case(&name) && record.state == InstanceState::Live
                }) {
                    return Err(crate::support::error::CastermError::Session(
                        "instance socket: a live instance already uses that name".to_string(),
                    ));
                }
                return start_named_host(&name, Some(restore));
            }
            #[cfg(not(windows))]
            {
                let _ = (name, restore);
                Err(crate::support::error::CastermError::Session(
                    "instance socket: named instance hosts require a local socket transport"
                        .to_string(),
                ))
            }
        }
    }
}

impl InstanceService for CurrentUserInstanceService {
    fn list(&self) -> Result<Vec<InstanceRecord>> {
        crate::app::instance_socket::registry_list()
    }

    fn create(&self, name: Option<&str>) -> Result<InstanceRecord> {
        if name.is_some_and(|name| !crate::app::instance_socket::validate_name(name)) {
            return Err(crate::support::error::CastermError::Session(
                "instance socket: invalid instance name".to_string(),
            ));
        }
        #[cfg(unix)]
        {
            let name = name
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
            ensure_user_registry()?;
            let existing = self.list()?;
            if existing.iter().any(|record| {
                record.name.eq_ignore_ascii_case(&name) && record.state == InstanceState::Live
            }) {
                return Err(crate::support::error::CastermError::Session(
                    "instance socket: a live instance already uses that name".to_string(),
                ));
            }
            start_named_host(&name, None)
        }
        #[cfg(windows)]
        {
            let name = name
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
            ensure_user_registry()?;
            if self.list()?.iter().any(|record| {
                record.name.eq_ignore_ascii_case(&name) && record.state == InstanceState::Live
            }) {
                return Err(crate::support::error::CastermError::Session(
                    "instance socket: a live instance already uses that name".to_string(),
                ));
            }
            return start_named_host(&name, None);
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = name;
            Err(crate::support::error::CastermError::Session(
                "instance socket: named instance hosts require a local socket transport"
                    .to_string(),
            ))
        }
    }

    fn close(&self, name: &str) -> Result<()> {
        crate::app::instance_socket::close_instance(name)
    }

    fn attach(&self, name: &str, cols: u16, rows: u16) -> Result<Box<dyn InstanceStream>> {
        Ok(Box::new(
            crate::app::instance_socket::LocalInstanceSocket::attach(name, cols, rows)?,
        ))
    }
}

#[cfg(any(unix, windows))]
fn ensure_user_registry() -> Result<()> {
    if crate::app::instance_socket::registry_list().is_ok() {
        return Ok(());
    }
    let executable = std::env::current_exe()?;
    let mut command = std::process::Command::new(executable);
    command
        .args(["--server", "user"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000 | 0x0000_0200);
    }
    let mut child = command.spawn()?;
    for _ in 0..150 {
        if crate::app::instance_socket::registry_list().is_ok() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(());
        }
        if child.try_wait()?.is_some() {
            return Err(crate::support::error::CastermError::Session(
                "instance socket: the per-user registry server exited during startup".to_string(),
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Err(crate::support::error::CastermError::Session(
        "instance socket: the per-user registry server did not become ready".to_string(),
    ))
}

#[cfg(any(unix, windows))]
fn start_named_host(name: &str, restore: Option<bool>) -> Result<InstanceRecord> {
    let executable = std::env::current_exe()?;
    let mut command = std::process::Command::new(executable);
    command
        .arg("--instance-host")
        .arg(name)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit());
    if let Some(restore) = restore {
        command.arg(if restore {
            "--restore-instance"
        } else {
            "--fresh-instance"
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000 | 0x0000_0200);
    }
    let mut child = command.spawn()?;
    for _ in 0..30 {
        if let Ok(records) = crate::app::instance_socket::registry_list()
            && let Some(record) = records.into_iter().find(|record| {
                record.name.eq_ignore_ascii_case(name) && record.state == InstanceState::Live
            })
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(record);
        }
        if child.try_wait()?.is_some() {
            return Err(crate::support::error::CastermError::Session(
                "instance socket: the named shell host exited during startup".to_string(),
            ));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    #[cfg(unix)]
    {
        let pid = child.id() as libc::pid_t;
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    #[cfg(windows)]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
    Err(crate::support::error::CastermError::Session(
        "instance socket: the named shell host did not register in time".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_states_have_stable_labels_and_wire_names() {
        let states = [
            (InstanceState::Live, "live"),
            (InstanceState::Unconfirmed, "unconfirmed"),
            (InstanceState::Gone, "gone"),
        ];
        for (state, label) in states {
            assert_eq!(state.as_label(), label);
            assert_eq!(
                serde_json::to_string(&state).unwrap(),
                format!("\"{label}\"")
            );
        }
    }

    #[test]
    fn instance_surfaces_use_lowercase_wire_names() {
        let surfaces = [
            (InstanceSurface::Gui, "gui"),
            (InstanceSurface::Tui, "tui"),
            (InstanceSurface::Cli, "cli"),
            (InstanceSurface::Headless, "headless"),
        ];
        for (surface, expected) in surfaces {
            assert_eq!(
                serde_json::to_string(&surface).unwrap(),
                format!("\"{expected}\"")
            );
        }
    }

    #[test]
    fn invalid_instance_names_fail_before_starting_a_host() {
        let service = CurrentUserInstanceService;
        assert!(service.create(Some("../outside")).is_err());
        assert!(service.create_with_restore(Some("bad/name"), true).is_err());
    }
}
