//! Session management

use std::collections::HashMap;

/// Unique session identifier
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId(u64);

impl SessionId {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        Self(COUNTER.fetch_add(1, Ordering::Relaxed))
    }
}

impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Session state
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Active,
    Detached,
    Dead,
}

/// A named session containing an ordered set of windows.
pub struct Session {
    id: SessionId,
    name: String,
    state: SessionState,
    windows: Vec<super::multiplexer::Window>,
    active_window: usize,
}

impl Session {
    /// Create a session wrapping an already-constructed window (used when
    /// restoring a saved session).
    pub fn with_window(name: impl Into<String>, window: super::multiplexer::Window) -> Self {
        Self {
            id: SessionId::new(),
            name: name.into(),
            state: SessionState::Active,
            windows: vec![window],
            active_window: 0,
        }
    }

    /// Create a session with restored windows and an active-window index.
    pub fn with_windows(
        name: impl Into<String>,
        windows: Vec<super::multiplexer::Window>,
        active_window: usize,
    ) -> Self {
        let windows = if windows.is_empty() {
            vec![super::multiplexer::Window::new("main")]
        } else {
            windows
        };
        Self {
            id: SessionId::new(),
            name: name.into(),
            state: SessionState::Active,
            active_window: active_window.min(windows.len() - 1),
            windows,
        }
    }

    pub fn id(&self) -> SessionId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn state(&self) -> SessionState {
        self.state
    }

    pub fn set_state(&mut self, state: SessionState) {
        self.state = state;
    }

    pub fn window(&self) -> &super::multiplexer::Window {
        &self.windows[self.active_window]
    }

    pub fn window_mut(&mut self) -> &mut super::multiplexer::Window {
        &mut self.windows[self.active_window]
    }

    pub fn windows(&self) -> &[super::multiplexer::Window] {
        &self.windows
    }

    pub fn windows_mut(&mut self) -> &mut [super::multiplexer::Window] {
        &mut self.windows
    }

    pub fn active_window_index(&self) -> usize {
        self.active_window
    }

    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    pub fn add_window(&mut self, window: super::multiplexer::Window) {
        self.windows.push(window);
        self.active_window = self.windows.len() - 1;
    }

    pub fn select_window(&mut self, index: usize) -> bool {
        if index >= self.windows.len() {
            return false;
        }
        self.active_window = index;
        true
    }

    pub fn next_window(&mut self, direction: isize) {
        if self.windows.len() < 2 {
            return;
        }
        let count = self.windows.len() as isize;
        self.active_window = (self.active_window as isize + direction).rem_euclid(count) as usize;
    }

    pub fn remove_window(&mut self, index: usize) -> Option<super::multiplexer::Window> {
        if self.windows.len() < 2 || index >= self.windows.len() {
            return None;
        }
        let removed = self.windows.remove(index);
        if index < self.active_window {
            self.active_window -= 1;
        } else if self.active_window >= self.windows.len() {
            self.active_window = self.windows.len() - 1;
        }
        Some(removed)
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Session manager
pub struct SessionManager {
    sessions: HashMap<SessionId, Session>,
    active_session: Option<SessionId>,
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            active_session: None,
        }
    }

    /// Insert an already-constructed session (e.g. one restored from
    /// `state::SessionState` with its window/pane tree pre-populated, or a
    /// fresh `Session::with_window(..)`).
    pub fn insert(&mut self, session: Session) -> SessionId {
        let id = session.id();
        self.sessions.insert(id, session);
        if self.active_session.is_none() {
            self.active_session = Some(id);
        }
        id
    }

    /// Get the active session
    pub fn active(&self) -> Option<&Session> {
        self.active_session.and_then(|id| self.sessions.get(&id))
    }

    /// Get the active session, mutably
    pub fn active_mut(&mut self) -> Option<&mut Session> {
        let id = self.active_session?;
        self.sessions.get_mut(&id)
    }

    /// Remove a session
    pub fn remove(&mut self, id: SessionId) -> Option<Session> {
        let session = self.sessions.remove(&id);
        if self.active_session == Some(id) {
            self.active_session = self.sessions.keys().next().copied();
        }
        session
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::Session;
    use crate::app::multiplexer::Window;

    #[test]
    fn session_switches_and_removes_windows_without_losing_active_selection() {
        let first = Window::new("first");
        let second = Window::new("second");
        let mut session = Session::with_windows("work", vec![first, second], 1);

        assert_eq!(session.window().name(), "second");
        session.next_window(1);
        assert_eq!(session.window().name(), "first");
        assert_eq!(session.remove_window(0).unwrap().name(), "first");
        assert_eq!(session.window().name(), "second");
    }
}
