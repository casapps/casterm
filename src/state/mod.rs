//! State persistence for sessions and configuration

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::support::error::Result;

/// Persistent session state
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionState {
    pub name: String,
    pub created_at: i64,
    pub last_attached: i64,
    pub windows: Vec<WindowState>,
    #[serde(default)]
    pub active_window: usize,
}

/// Persistent window state
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowState {
    pub name: String,
    pub index: usize,
    pub panes: Vec<PaneState>,
    pub layout: String,
    #[serde(default)]
    pub active_pane: usize,
}

/// Persistent pane state
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaneState {
    pub index: usize,
    pub cwd: Option<PathBuf>,
    pub command: Option<String>,
}

/// State manager for persisting sessions
pub struct StateManager {
    state_dir: PathBuf,
    sessions: HashMap<String, SessionState>,
}

impl StateManager {
    /// Create a new state manager backed by the standard data directory
    /// (`config::Config::data_dir()/sessions`).
    pub fn new() -> Result<Self> {
        let state_dir = crate::config::Config::data_dir().join("sessions");
        Self::with_dir(state_dir)
    }

    /// Create a state manager backed by an arbitrary directory. Production
    /// code should use `new()`; this exists so tests can exercise
    /// save/load round-trips without touching the real platform data
    /// directory.
    pub fn with_dir(state_dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&state_dir)?;
        let metadata = fs::symlink_metadata(&state_dir)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(crate::support::error::CastermError::Session(
                "session state path must be a directory, not a symlink".to_string(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o700))?;
        }

        let mut manager = Self {
            state_dir,
            sessions: HashMap::new(),
        };

        manager.load_all()?;
        tracing::debug!(dir = %manager.state_dir().display(), "session state directory ready");
        Ok(manager)
    }

    /// Load all saved sessions
    fn load_all(&mut self) -> Result<()> {
        let dir = match std::fs::read_dir(&self.state_dir) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };

        for entry in dir {
            let entry = entry?;
            let path = entry.path();

            if entry.file_type()?.is_file()
                && path.extension().is_some_and(|e| e == "json")
                && let Ok(content) = std::fs::read_to_string(&path)
                && let Ok(state) = serde_json::from_str::<SessionState>(&content)
                && validate_session_name(&state.name).is_ok()
                && path.file_stem().and_then(|name| name.to_str()) == Some(state.name.as_str())
            {
                self.sessions.insert(state.name.clone(), state);
            }
        }

        Ok(())
    }

    /// Save a session state
    pub fn save_session(&mut self, state: SessionState) -> Result<()> {
        validate_session_name(&state.name)?;
        let path = self.state_dir.join(format!("{}.json", state.name));
        let content = serde_json::to_string_pretty(&state)?;
        write_session_atomic(&path, content.as_bytes())?;
        self.sessions.insert(state.name.clone(), state);
        Ok(())
    }

    /// Load a session state
    pub fn load_session(&self, name: &str) -> Option<&SessionState> {
        if validate_session_name(name).is_err() {
            return None;
        }
        self.sessions.get(name)
    }

    /// Remove a session state
    pub fn remove_session(&mut self, name: &str) -> Result<()> {
        validate_session_name(name)?;
        let path = self.state_dir.join(format!("{}.json", name));
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        self.sessions.remove(name);
        Ok(())
    }

    /// List all saved sessions
    pub fn list_sessions(&self) -> impl Iterator<Item = &SessionState> {
        self.sessions.values()
    }

    /// Get the state directory path
    pub fn state_dir(&self) -> &PathBuf {
        &self.state_dir
    }
}

fn write_session_atomic(path: &std::path::Path, contents: &[u8]) -> Result<()> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            crate::support::error::CastermError::Session(
                "invalid session state filename".to_string(),
            )
        })?;
    let temporary = path.with_file_name(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let result = (|| -> Result<()> {
        let mut file = options.open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn validate_session_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(crate::support::error::CastermError::Session(
            "session name must contain 1 to 64 ASCII letters, digits, dots, underscores, or hyphens"
                .to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_state_dir() -> tempfile::TempDir {
        let project_tmp_dir = std::env::var_os("PROJECT_TMP_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let repository = env!("CARGO_PKG_REPOSITORY").trim_end_matches(".git");
                let mut parts = repository.rsplit('/');
                let internal_name = parts.next().unwrap_or(env!("CARGO_PKG_NAME"));
                let project_org = parts
                    .next()
                    .expect("repository URL contains an organization");
                let home = std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .map(PathBuf::from)
                    .expect("a home directory is available when PROJECT_TMP_DIR is unset");
                let base = std::env::var_os("TMPDIR")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".local").join("tmp"));
                base.join(project_org).join(internal_name)
            });
        let runs = project_tmp_dir.join("runs");
        std::fs::create_dir_all(&runs).expect("project-scoped test run directory is creatable");
        tempfile::Builder::new()
            .prefix("casterm-")
            .tempdir_in(runs)
            .expect("project-scoped test run directory is creatable")
    }

    #[test]
    fn save_load_round_trip_preserves_window_pane_tree_and_cwd() {
        let run_dir = temp_state_dir();
        let dir = run_dir.path().to_path_buf();
        let mut manager = StateManager::with_dir(dir.clone()).expect("state dir is creatable");

        let state = SessionState {
            name: "work".to_string(),
            created_at: 1000,
            last_attached: 2000,
            windows: vec![
                WindowState {
                    name: "main".to_string(),
                    index: 0,
                    layout: "H0.5(S0|S1)".to_string(),
                    active_pane: 1,
                    panes: vec![
                        PaneState {
                            index: 0,
                            cwd: Some(PathBuf::from("/tmp/one")),
                            command: None,
                        },
                        PaneState {
                            index: 1,
                            cwd: Some(PathBuf::from("/tmp/two")),
                            command: Some("htop".to_string()),
                        },
                    ],
                },
                WindowState {
                    name: "logs".to_string(),
                    index: 1,
                    layout: "S0".to_string(),
                    active_pane: 0,
                    panes: vec![PaneState {
                        index: 0,
                        cwd: Some(PathBuf::from("/tmp/logs")),
                        command: None,
                    }],
                },
            ],
            active_window: 1,
        };

        manager.save_session(state.clone()).expect("save succeeds");

        // A fresh manager pointed at the same directory picks the session
        // back up from disk, mirroring a process restart.
        let reloaded = StateManager::with_dir(dir.clone()).expect("state dir reopens");
        let loaded = reloaded
            .load_session("work")
            .expect("saved session round-trips");

        assert_eq!(loaded.name, state.name);
        assert_eq!(loaded.last_attached, state.last_attached);
        assert_eq!(loaded.windows.len(), 2);
        assert_eq!(loaded.windows[0].layout, "H0.5(S0|S1)");
        assert_eq!(loaded.windows[0].active_pane, 1);
        assert_eq!(loaded.windows[1].name, "logs");
        assert_eq!(loaded.active_window, 1);
        assert_eq!(loaded.windows[0].panes.len(), 2);
        assert_eq!(
            loaded.windows[0].panes[0].cwd,
            Some(PathBuf::from("/tmp/one"))
        );
        assert_eq!(loaded.windows[0].panes[1].command, Some("htop".to_string()));
    }

    #[test]
    fn remove_session_deletes_from_disk_and_memory() {
        let run_dir = temp_state_dir();
        let dir = run_dir.path().to_path_buf();
        let mut manager = StateManager::with_dir(dir.clone()).expect("state dir is creatable");
        manager
            .save_session(SessionState {
                name: "scratch".to_string(),
                created_at: 0,
                last_attached: 0,
                windows: vec![],
                active_window: 0,
            })
            .expect("save succeeds");

        manager.remove_session("scratch").expect("remove succeeds");
        assert!(manager.load_session("scratch").is_none());
        assert!(!dir.join("scratch.json").exists());
    }

    #[test]
    fn session_names_follow_the_socket_name_charset_and_length() {
        assert!(validate_session_name("Work_2.prod-a").is_ok());
        assert!(validate_session_name("a".repeat(64).as_str()).is_ok());
        assert!(validate_session_name("").is_err());
        assert!(validate_session_name("../outside").is_err());
        assert!(validate_session_name("name/child").is_err());
        assert!(validate_session_name(&"a".repeat(65)).is_err());
        assert!(validate_session_name("nämé").is_err());
    }

    #[test]
    fn invalid_session_names_never_create_state_files() {
        let run_dir = temp_state_dir();
        let root = run_dir.path();
        let dir = root.join("state");
        let mut manager = StateManager::with_dir(dir.clone()).expect("state dir is creatable");
        let state = SessionState {
            name: "../outside".to_string(),
            created_at: 0,
            last_attached: 0,
            windows: vec![],
            active_window: 0,
        };

        assert!(manager.save_session(state).is_err());
        assert!(manager.load_session("../outside").is_none());
        assert!(manager.remove_session("../outside").is_err());
        assert!(!root.join("outside.json").exists());
    }
}
