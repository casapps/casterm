//! TUI mode using ratatui + crossterm with full PTY-backed terminal emulation

mod editor;
mod file_browser;

use std::collections::HashMap;
use std::io::stdout;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, MouseButton,
        MouseEvent, MouseEventKind,
    },
    execute,
    terminal::{
        EnterAlternateScreen, LeaveAlternateScreen, SetTitle, disable_raw_mode, enable_raw_mode,
        size as terminal_size,
    },
};
use ratatui::{
    Terminal,
    buffer::Buffer,
    layout::Rect,
    prelude::*,
    style::{Color, Modifier, Style},
    widgets::Widget,
};

use crate::app::App;
use crate::app::editor::{EditorKeyOutcome, dispatch_editor_key};
use crate::app::instance_service::InstanceService;
use crate::app::keybindings::{KeymapResolver, Resolved};
use crate::app::multiplexer::{Layout, PaneId, SplitDirection, Window};
use crate::app::pane_runtime::{
    PaneBackend, PaneRuntime, PtyMsg, attach_instance_pane_runtime, spawn_pane_runtime,
    spawn_serial_pane_runtime, spawn_ssh_pane_runtime,
};
use crate::app::serial::SerialConfig;
use crate::app::session::{Session, SessionId};
use crate::app::ssh::SshConfig;
use crate::app::terminal::{Terminal as TerminalEmulator, TerminalSize};
use crate::config::{Config, FileBrowserPosition, StatusBarPosition, ThemePalette};
use crate::state::{PaneState, WindowState};
use crate::support::error::{CastermError, Result};
use crate::ui::render_model::{Rgb, encode_key, resolve_cell, resolve_grid};

use editor::EditorPanel;
use file_browser::FileBrowserPanel;

/// Convert a live window + its running panes into a serializable
/// `WindowState`, pairing each pane with the working directory its
/// `PaneRuntime` was spawned in.
fn window_to_state(
    window: &Window,
    panes: &HashMap<PaneId, PaneRuntime>,
    window_index: usize,
) -> WindowState {
    let ordered = window.pane_ids_sorted();
    let index_of: HashMap<PaneId, usize> =
        ordered.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let layout = window
        .layout()
        .map(|l| l.encode(&index_of))
        .unwrap_or_default();
    let panes = ordered
        .iter()
        .enumerate()
        .map(|(index, id)| PaneState {
            index,
            cwd: panes.get(id).map(|p| p.cwd.clone()),
            command: None,
        })
        .collect();
    let active_pane = window
        .active_pane()
        .and_then(|id| ordered.iter().position(|candidate| *candidate == id))
        .unwrap_or(0);
    WindowState {
        name: window.name().to_string(),
        index: window_index,
        panes,
        layout,
        active_pane,
    }
}

/// Reconstruct a blank `Window` (panes present, no live `PaneRuntime` yet)
/// plus each restored pane's saved `cwd`, from a saved `WindowState`. Falls
/// back to a single-pane layout if the saved layout string is malformed
/// rather than producing a window with no layout at all.
fn window_from_state(state: &WindowState) -> (Window, Vec<Option<PathBuf>>) {
    let mut window = Window::new(state.name.clone());
    let ids = window.restore_panes(state.panes.len());
    let active = ids
        .get(state.active_pane)
        .copied()
        .or_else(|| ids.first().copied());
    match Layout::decode(&state.layout, &ids) {
        Some(layout) => window.set_layout(layout, active),
        None => {
            if let Some(id) = active {
                window.set_layout(Layout::Single(id), Some(id));
            }
        }
    }
    let cwds = state.panes.iter().map(|p| p.cwd.clone()).collect();
    (window, cwds)
}

/// Bundles the fresh-session startup knobs `TuiApp::new`/`run_app` need, so
/// they take one parameter instead of five separate ones (directory/restore/
/// ssh/serial all only matter for a *fresh* session — see `TuiApp::new`'s
/// doc comment for the full precedence rules).
struct StartupOptions<'a> {
    session_name: String,
    session_requested: bool,
    instance_name: Option<String>,
    workspace: Option<&'a str>,
    pane_name: Option<&'a str>,
    directory: Option<&'a Path>,
    restore: bool,
    ssh: Option<SshConfig>,
    serial: Option<SerialConfig>,
}

/// Full TUI application state
struct TuiApp {
    app: App,
    session_id: SessionId,
    panes: HashMap<PaneId, PaneRuntime>,
    config: Config,
    theme: ThemePalette,
    session_name: String,
    keymap: KeymapResolver,
    hostname: String,
    should_quit: bool,
    /// `Some` while the local file-browser tree panel is open. Rendered as
    /// a carved-out region alongside pane rendering (not part of the pane
    /// layout tree) — see `.claude/plans/inherited-painting-lark.md`.
    file_browser: Option<crate::app::file_browser::FileBrowserState>,
    /// What the panel is currently showing: the tree, or (Phase 4) the
    /// built-in editor for a `FileKind::Text` file opened from the tree.
    /// Reset to `Tree` whenever the panel closes.
    viewer: crate::app::file_browser::ViewerContent,
    /// Transient status message shown in the editor's bottom key-hint bar
    /// in place of the hint text (e.g. after `Ctrl+S`) — cleared on the
    /// next key press.
    editor_status: Option<String>,
    zoomed_pane: Option<PaneId>,
    copy_mode: Option<CopyMode>,
    copy_notice: Option<String>,
    pane_rects: HashMap<PaneId, Rect>,
}

struct CopyMode {
    cursor_row: usize,
    cursor_col: usize,
    selection_anchor: Option<(usize, usize)>,
    offset: usize,
    search_input: Option<String>,
    last_search: String,
}

impl CopyMode {
    fn new(emulator: &TerminalEmulator) -> Self {
        Self {
            cursor_row: emulator.scrollback().len() + emulator.cursor().row as usize,
            cursor_col: emulator.cursor().col as usize,
            selection_anchor: None,
            offset: 0,
            search_input: None,
            last_search: String::new(),
        }
    }

    fn update_offset(&mut self, total_lines: usize, visible_rows: usize) {
        let visible_rows = visible_rows.max(1);
        let max_start = total_lines.saturating_sub(visible_rows);
        let current_start = max_start.saturating_sub(self.offset.min(max_start));
        let current_end = current_start.saturating_add(visible_rows);
        let start = if self.cursor_row < current_start {
            self.cursor_row
        } else if self.cursor_row >= current_end {
            self.cursor_row
                .saturating_add(1)
                .saturating_sub(visible_rows)
        } else {
            current_start
        }
        .min(max_start);
        self.offset = total_lines.saturating_sub(start + visible_rows);
    }
}

impl TuiApp {
    /// Construct the TUI application, either starting a fresh session or —
    /// when `restore` is true — resuming the exact named session or the
    /// most-recently-attached saved session, re-spawning each restored pane's
    /// shell in its saved `cwd`. `directory` seeds the first pane's
    /// cwd for a fresh session (this is what the `-d`/`--directory` CLI flag
    /// controls). When `ssh` is set and the session is fresh, the starting
    /// pane connects to that remote host instead of spawning a local shell
    /// (this is what the `--ssh` CLI flag controls), or — when `serial` is
    /// set — opens that device instead (the `--serial` CLI flag); restored
    /// sessions always re-spawn local shells since SSH/serial panes aren't
    /// part of session persistence yet.
    fn new(config: Config, theme: ThemePalette, opts: StartupOptions) -> Result<Self> {
        let StartupOptions {
            session_name,
            session_requested,
            instance_name,
            workspace,
            pane_name,
            directory,
            restore,
            ssh,
            serial,
        } = opts;
        let (cols, rows) = terminal_size().map_err(|e| CastermError::Tui(e.to_string()))?;
        // Reserve one row for the status bar when enabled
        let status_rows: u16 = if config.status_bar.enabled { 1 } else { 0 };
        let term_rows = rows.saturating_sub(status_rows);
        let size = TerminalSize {
            cols,
            rows: term_rows,
        };

        let mut app = App::new(config.clone())?;

        let saved_state = if restore && instance_name.is_none() {
            app.state()
                .load_session(&session_name)
                .cloned()
                .or_else(|| {
                    if session_requested {
                        return None;
                    }
                    app.state()
                        .list_sessions()
                        .max_by_key(|s| s.last_attached)
                        .cloned()
                })
        } else {
            None
        };

        let restored_name = saved_state.as_ref().map(|state| state.name.clone());
        let effective_name = instance_name
            .clone()
            .or(restored_name)
            .unwrap_or_else(|| session_name.clone());
        let mut windows_with_cwds: Vec<(Window, Vec<Option<PathBuf>>)> = saved_state
            .as_ref()
            .map(|state| {
                let mut saved_windows: Vec<_> = state.windows.iter().collect();
                saved_windows.sort_by_key(|window| window.index);
                saved_windows.into_iter().map(window_from_state).collect()
            })
            .unwrap_or_default();
        if windows_with_cwds.is_empty() {
            windows_with_cwds.push((Window::new(workspace.unwrap_or("main")), Vec::new()));
        }

        let mut panes = HashMap::new();
        for (window_index, (window, pane_cwds)) in windows_with_cwds.iter_mut().enumerate() {
            if window.pane_count() == 0 {
                let pane_id = window.create_pane();
                let mut runtime = if let Some(instance_name) = instance_name.as_deref() {
                    attach_instance_pane_runtime(&config, instance_name, size)?
                } else if saved_state.is_none() && window_index == 0 {
                    match (&ssh, &serial) {
                        (Some(ssh_config), _) => spawn_ssh_pane_runtime(ssh_config, size)?,
                        (None, Some(serial_config)) => {
                            spawn_serial_pane_runtime(serial_config, size)?
                        }
                        (None, None) => {
                            spawn_pane_runtime(&config, size, directory.map(Path::to_path_buf))?
                        }
                    }
                } else {
                    spawn_pane_runtime(&config, size, directory.map(Path::to_path_buf))?
                };
                runtime
                    .emulator
                    .set_scrollback_limit(config.behavior.scrollback_lines as usize);
                if let Some(pane_name) = pane_name {
                    window.set_name(workspace.unwrap_or("main"));
                    if let Some(pane) = window.get_pane_mut(pane_id) {
                        pane.set_title(pane_name);
                    }
                }
                panes.insert(pane_id, runtime);
                continue;
            }

            let ordered = window.pane_ids_sorted();
            for (idx, id) in ordered.iter().enumerate() {
                let cwd = pane_cwds
                    .get(idx)
                    .cloned()
                    .flatten()
                    .or_else(|| directory.map(Path::to_path_buf));
                panes.insert(*id, spawn_pane_runtime(&config, size, cwd)?);
            }
        }

        let windows = windows_with_cwds
            .into_iter()
            .map(|(window, _)| window)
            .collect();
        let active_window = saved_state
            .as_ref()
            .map(|state| state.active_window)
            .unwrap_or(0);
        let session = Session::with_windows(effective_name.clone(), windows, active_window);
        let session_id = app.sessions_mut().insert(session);

        let hostname = get_hostname();
        let keymap = KeymapResolver::new(&config.keybindings, &config.file_browser.keybinding);

        Ok(Self {
            app,
            session_id,
            panes,
            config,
            theme,
            session_name: effective_name,
            keymap,
            hostname,
            should_quit: false,
            file_browser: None,
            viewer: crate::app::file_browser::ViewerContent::Tree,
            editor_status: None,
            zoomed_pane: None,
            copy_mode: None,
            copy_notice: None,
            pane_rects: HashMap::new(),
        })
    }

    /// The selected window in the TUI session inserted by `TuiApp::new`.
    /// The app keeps that session active for the lifetime of this view.
    fn window(&self) -> &Window {
        self.app
            .sessions()
            .active()
            .expect("TuiApp's own session is always the active one")
            .window()
    }

    fn window_mut(&mut self) -> &mut Window {
        self.app
            .sessions_mut()
            .active_mut()
            .expect("TuiApp's own session is always the active one")
            .window_mut()
    }

    /// Serialize the live window/pane tree on clean shutdown so the next
    /// launch can restore it. Also marks the in-memory
    /// session `Detached` (a clean save, distinct from `Dead` when every
    /// pane already exited on its own) and removes it from the app's
    /// session table, since this `TuiApp`'s process is about to exit.
    fn save_session(&mut self) -> Result<()> {
        let already_dead = self
            .app
            .sessions()
            .active()
            .map(|s| s.state() == crate::app::session::SessionState::Dead)
            .unwrap_or(false);

        if !already_dead && let Some(session) = self.app.sessions_mut().active_mut() {
            session.set_state(crate::app::session::SessionState::Detached);
        }

        // A `Dead` session (every pane already exited on its own) has
        // nothing left worth resuming; only persist a clean/`Detached` one,
        // and drop any stale on-disk copy from an earlier save this run.
        let result = if already_dead {
            let _ = self.app.state_mut().remove_session(&self.session_name);
            Ok(())
        } else {
            self.persist_session_state()
        };

        self.app.sessions_mut().remove(self.session_id);
        result
    }

    fn persist_session_state(&mut self) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let name = self
            .app
            .sessions()
            .active()
            .map(|s| s.name().to_string())
            .unwrap_or_else(|| self.session_name.clone());
        let session = self
            .app
            .sessions()
            .active()
            .expect("TuiApp's own session is always active");
        let windows = session
            .windows()
            .iter()
            .enumerate()
            .map(|(index, window)| window_to_state(window, &self.panes, index))
            .collect();
        let created_at = self
            .app
            .state()
            .load_session(&name)
            .map(|saved| saved.created_at)
            .unwrap_or(now);
        let state = crate::state::SessionState {
            name,
            created_at,
            last_attached: now,
            windows,
            active_window: session.active_window_index(),
        };
        self.app.state_mut().save_session(state)
    }

    fn active_pane_id(&self) -> Option<PaneId> {
        self.window().active_pane()
    }

    fn active_pane_mut(&mut self) -> Option<&mut PaneRuntime> {
        let id = self.window().active_pane()?;
        self.panes.get_mut(&id)
    }

    fn write_to_pty(&mut self, data: &[u8]) -> Result<()> {
        if let Some(pane) = self.active_pane_mut() {
            pane.backend.write(data)?;
        }
        Ok(())
    }

    fn paste_to_pty(&mut self, text: &str) -> Result<()> {
        if self.copy_mode.is_some() {
            return Ok(());
        }
        let bracketed = self
            .active_pane_mut()
            .is_some_and(|pane| pane.emulator.bracketed_paste_enabled());
        if bracketed {
            self.write_to_pty(b"\x1b[200~")?;
            self.write_to_pty(text.as_bytes())?;
            self.write_to_pty(b"\x1b[201~")
        } else {
            self.write_to_pty(text.as_bytes())
        }
    }

    fn report_focus(&mut self, focused: bool) -> Result<()> {
        let report = self
            .active_pane_mut()
            .is_some_and(|pane| pane.emulator.focus_reporting_enabled());
        if report {
            self.write_to_pty(if focused { b"\x1b[I" } else { b"\x1b[O" })?;
        }
        Ok(())
    }

    fn handle_mouse(&mut self, event: MouseEvent) -> Result<()> {
        let shift = event
            .modifiers
            .contains(crossterm::event::KeyModifiers::SHIFT);
        let hit = self
            .pane_rects
            .iter()
            .find(|(_, rect)| rect.contains(Position::new(event.column, event.row)))
            .map(|(id, rect)| (*id, *rect));

        if self.copy_mode.is_some() {
            if let Some((id, rect)) = hit {
                let row = event.row.saturating_sub(rect.y) as usize;
                let col = event.column.saturating_sub(rect.x) as usize;
                if self.active_pane_id() != Some(id) {
                    self.window_mut().set_active_pane(id);
                }
                let visible_start = self
                    .panes
                    .get(&id)
                    .zip(self.copy_mode.as_ref())
                    .map(|(pane, mode)| {
                        pane.emulator.total_lines().saturating_sub(
                            mode.offset
                                .saturating_add(pane.emulator.size().rows as usize),
                        )
                    })
                    .unwrap_or(0);
                if let Some(mode) = self.copy_mode.as_mut() {
                    match event.kind {
                        MouseEventKind::Down(MouseButton::Left) => {
                            mode.selection_anchor = Some((visible_start + row, col));
                            mode.cursor_row = visible_start + row;
                            mode.cursor_col = col;
                        }
                        MouseEventKind::Drag(MouseButton::Left) => {
                            mode.cursor_row = visible_start + row;
                            mode.cursor_col = col;
                        }
                        MouseEventKind::ScrollUp => {
                            mode.cursor_row = mode.cursor_row.saturating_sub(3)
                        }
                        MouseEventKind::ScrollDown => {
                            mode.cursor_row = mode.cursor_row.saturating_add(3)
                        }
                        _ => {}
                    }
                }
                self.update_copy_viewport();
            }
            return Ok(());
        }

        if shift {
            if let Some((id, rect)) = hit {
                if matches!(event.kind, MouseEventKind::Down(MouseButton::Left)) {
                    self.window_mut().set_active_pane(id);
                    if let Some(pane) = self.panes.get(&id) {
                        let mut mode = CopyMode::new(&pane.emulator);
                        mode.cursor_row = pane
                            .emulator
                            .total_lines()
                            .saturating_sub(pane.emulator.size().rows as usize)
                            + event.row.saturating_sub(rect.y) as usize;
                        mode.cursor_col = event.column.saturating_sub(rect.x) as usize;
                        mode.selection_anchor = Some((mode.cursor_row, mode.cursor_col));
                        self.copy_mode = Some(mode);
                    }
                } else if matches!(
                    event.kind,
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                ) {
                    self.copy_mode = self
                        .panes
                        .get(&id)
                        .map(|pane| CopyMode::new(&pane.emulator));
                    if let Some(mode) = self.copy_mode.as_mut() {
                        mode.cursor_row = if matches!(event.kind, MouseEventKind::ScrollUp) {
                            mode.cursor_row.saturating_sub(3)
                        } else {
                            mode.cursor_row.saturating_add(3)
                        };
                    }
                    self.update_copy_viewport();
                }
            }
            return Ok(());
        }

        let Some((id, rect)) = hit else {
            return Ok(());
        };
        if matches!(event.kind, MouseEventKind::Down(MouseButton::Left)) {
            self.window_mut().set_active_pane(id);
        }
        let Some(pane) = self.panes.get_mut(&id) else {
            return Ok(());
        };
        if matches!(event.kind, MouseEventKind::Drag(_) | MouseEventKind::Moved)
            && !pane.emulator.mouse_motion_reporting_enabled()
        {
            return Ok(());
        }
        if !pane.emulator.mouse_reporting_enabled() || !pane.emulator.sgr_mouse_enabled() {
            if matches!(
                event.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            ) {
                let mut mode = CopyMode::new(&pane.emulator);
                mode.cursor_row = if matches!(event.kind, MouseEventKind::ScrollUp) {
                    mode.cursor_row.saturating_sub(3)
                } else {
                    mode.cursor_row.saturating_add(3)
                };
                self.copy_mode = Some(mode);
                self.update_copy_viewport();
            }
            return Ok(());
        }

        let (button, release) = match event.kind {
            MouseEventKind::Down(MouseButton::Left) => (0u8, false),
            MouseEventKind::Down(MouseButton::Middle) => (1, false),
            MouseEventKind::Down(MouseButton::Right) => (2, false),
            MouseEventKind::Up(MouseButton::Left) => (0, true),
            MouseEventKind::Up(MouseButton::Middle) => (1, true),
            MouseEventKind::Up(MouseButton::Right) => (2, true),
            MouseEventKind::Drag(MouseButton::Left) => (32, false),
            MouseEventKind::Drag(MouseButton::Middle) => (33, false),
            MouseEventKind::Drag(MouseButton::Right) => (34, false),
            MouseEventKind::Moved => (35, false),
            MouseEventKind::ScrollUp => (64, false),
            MouseEventKind::ScrollDown => (65, false),
            MouseEventKind::ScrollLeft => (66, false),
            MouseEventKind::ScrollRight => (67, false),
        };
        let mut button = button;
        if event
            .modifiers
            .contains(crossterm::event::KeyModifiers::SHIFT)
        {
            button |= 4;
        }
        if event
            .modifiers
            .contains(crossterm::event::KeyModifiers::ALT)
        {
            button |= 8;
        }
        if event
            .modifiers
            .contains(crossterm::event::KeyModifiers::CONTROL)
        {
            button |= 16;
        }
        let x = event.column.saturating_sub(rect.x) as usize + 1;
        let y = event.row.saturating_sub(rect.y) as usize + 1;
        let suffix = if release { 'm' } else { 'M' };
        pane.backend
            .write(format!("\x1b[<{button};{x};{y}{suffix}").as_bytes())
    }

    /// Resize every pane to the rect the current layout tree assigns it.
    fn resize_panes(&mut self, term_area: Rect) {
        let rects = self
            .zoomed_pane
            .filter(|id| self.window().get_pane(*id).is_some())
            .map(|id| vec![(id, term_area)])
            .unwrap_or_else(|| layout_rects(self.window().layout(), term_area));
        let pane_count = self.window().pane_count();
        for (id, rect) in rects {
            let size = pane_inner_size(rect, pane_count);
            if let Some(pane) = self.panes.get_mut(&id)
                && pane.emulator.size() != size
                && size.cols > 0
                && size.rows > 0
            {
                pane.emulator.resize(size);
                let _ = pane.backend.resize(size.rows, size.cols);
            }
        }
    }

    /// Drain all pending PTY data into each pane's emulator; panes whose
    /// shell exited are removed from the window.
    fn drain_pty(&mut self) {
        let mut exited = Vec::new();
        for (id, pane) in self.panes.iter_mut() {
            loop {
                match pane.backend.try_recv() {
                    Some(PtyMsg::Data(data)) => {
                        pane.vte.process(&mut pane.emulator, &data);
                    }
                    Some(PtyMsg::Exit) => {
                        exited.push(*id);
                        break;
                    }
                    None => break,
                }
            }
        }
        for id in exited {
            self.close_pane(id);
        }

        // Mirror each pane's OSC-reported terminal title into the window's
        // own pane model, so future window-list/status UI can read it back
        // from `Window` without reaching into TUI-runtime internals. Titles
        // are collected first, then applied, so the read pass (shared
        // borrow of `self.panes`) never overlaps the write pass (exclusive
        // borrow of `self.window_mut()`).
        let mut title_updates: Vec<(PaneId, String)> = Vec::new();
        if let Some(session) = self.app.sessions().active() {
            for window in session.windows() {
                for id in window.pane_ids() {
                    let Some(pane) = self.panes.get(&id) else {
                        continue;
                    };
                    let mut title = pane.emulator.title().to_string();
                    if let PaneBackend::Serial { conn } = &pane.backend
                        && conn.hex_mode()
                    {
                        title = format!("[HEX] {title}");
                    }
                    if window
                        .get_pane(id)
                        .is_some_and(|model| model.title() != title)
                    {
                        title_updates.push((id, title));
                    }
                }
            }
        }
        for (id, title) in title_updates {
            if let Some(session) = self.app.sessions_mut().active_mut()
                && let Some(model_pane) = session
                    .windows_mut()
                    .iter_mut()
                    .find_map(|window| window.get_pane_mut(id))
            {
                model_pane.set_title(title);
            }
        }
    }

    fn close_pane(&mut self, id: PaneId) {
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.backend.disconnect();
        }
        self.panes.remove(&id);
        let empty_window = self.app.sessions().active().and_then(|session| {
            session
                .windows()
                .iter()
                .position(|window| window.get_pane(id).is_some())
        });
        let Some(index) = empty_window else {
            return;
        };
        let session = self
            .app
            .sessions_mut()
            .active_mut()
            .expect("TuiApp's own session is always active");
        session.windows_mut()[index].remove_pane(id);
        if session.windows()[index].pane_count() == 0 && session.remove_window(index).is_none() {
            self.should_quit = true;
            session.set_state(crate::app::session::SessionState::Dead);
        }
    }

    fn split(&mut self, direction: SplitDirection) -> Result<()> {
        let Some(active) = self.active_pane_id() else {
            return Ok(());
        };
        let size = self
            .panes
            .get(&active)
            .map(|p| p.emulator.size())
            .unwrap_or(TerminalSize { cols: 80, rows: 24 });
        if let Some(new_id) = self.window_mut().split_pane(active, direction) {
            let mut runtime = spawn_pane_runtime(&self.config, size, None)?;
            runtime
                .emulator
                .set_scrollback_limit(self.config.behavior.scrollback_lines as usize);
            self.panes.insert(new_id, runtime);
            self.window_mut().set_active_pane(new_id);
        }
        Ok(())
    }

    fn focus_next_pane(&mut self) {
        let mut ids: Vec<PaneId> = self.window().pane_ids().collect();
        if ids.len() < 2 {
            return;
        }
        ids.sort_by_key(|id| id.value());
        let Some(current) = self.active_pane_id() else {
            return;
        };
        let idx = ids.iter().position(|&id| id == current).unwrap_or(0);
        let next = ids[(idx + 1) % ids.len()];
        self.window_mut().set_active_pane(next);
    }

    fn create_window(&mut self) -> Result<()> {
        let mut suffix = self
            .app
            .sessions()
            .active()
            .map(|session| session.window_count() + 1)
            .unwrap_or(0);
        let name = loop {
            let candidate = format!("window-{suffix}");
            let exists = self
                .app
                .sessions()
                .active()
                .is_some_and(|session| session.windows().iter().any(|w| w.name() == candidate));
            if !exists {
                break candidate;
            }
            suffix += 1;
        };
        let mut window = Window::new(name);
        let pane_id = window.create_pane();
        let size = self
            .active_pane_mut()
            .map(|pane| pane.emulator.size())
            .unwrap_or(TerminalSize { cols: 80, rows: 24 });
        let mut runtime = spawn_pane_runtime(&self.config, size, None)?;
        runtime
            .emulator
            .set_scrollback_limit(self.config.behavior.scrollback_lines as usize);
        self.panes.insert(pane_id, runtime);
        self.app
            .sessions_mut()
            .active_mut()
            .expect("TuiApp's own session is always active")
            .add_window(window);
        Ok(())
    }

    fn close_window(&mut self) {
        let active_index = self
            .app
            .sessions()
            .active()
            .map(Session::active_window_index)
            .unwrap_or(0);
        let removed = self
            .app
            .sessions_mut()
            .active_mut()
            .and_then(|session| session.remove_window(active_index));
        if let Some(window) = removed {
            for pane_id in window.pane_ids() {
                if let Some(mut pane) = self.panes.remove(&pane_id) {
                    pane.backend.disconnect();
                }
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> Result<()> {
        // While the file-browser panel is open, keys are swallowed by the
        // panel first — same "swallow while active" precedent as the
        // locked/awaiting_input branches below — except any key that
        // resolves to a bound action (notably the toggle key itself, to
        // close the panel again) still goes through the normal resolver.
        if self.file_browser.is_some() {
            if let Resolved::Action(action) = self.keymap.resolve(key.modifiers, key.code) {
                return self.dispatch_action(&action);
            }
            return if self.viewer.is_tree() {
                self.handle_file_browser_key(key)
            } else {
                self.handle_editor_key(key)
            };
        }

        if key.modifiers.contains(
            crossterm::event::KeyModifiers::CONTROL | crossterm::event::KeyModifiers::SHIFT,
        ) {
            match key.code {
                KeyCode::Char('c' | 'C') if self.copy_mode.is_some() => {
                    self.copy_selection_to_clipboard();
                    return Ok(());
                }
                KeyCode::Char('v' | 'V') => {
                    match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()) {
                        Ok(text) => self.paste_to_pty(&text)?,
                        Err(error) => {
                            self.copy_notice = Some(format!("Clipboard unavailable: {error}"));
                        }
                    }
                    return Ok(());
                }
                _ => {}
            }
        }

        if self.copy_mode.is_some() {
            return self.handle_copy_mode_key(key);
        }

        // A sequence already in progress (or locked mode) means an
        // unmatched key must be swallowed rather than sent to the PTY —
        // mirrors tmux's "prefix eats the next key" behavior.
        let mid_sequence = self.keymap.awaiting_input();
        match self.keymap.resolve(key.modifiers, key.code) {
            Resolved::Action(action) => self.dispatch_action(&action),
            Resolved::Pending => Ok(()),
            Resolved::NoMatch if mid_sequence => Ok(()),
            Resolved::NoMatch => {
                let bytes = encode_key(key);
                if !bytes.is_empty() {
                    self.write_to_pty(&bytes)?;
                }
                Ok(())
            }
        }
    }

    fn handle_copy_mode_key(&mut self, key: KeyEvent) -> Result<()> {
        if self
            .copy_mode
            .as_ref()
            .is_some_and(|mode| mode.search_input.is_some())
        {
            match key.code {
                KeyCode::Esc => {
                    if let Some(mode) = self.copy_mode.as_mut() {
                        mode.search_input = None;
                    }
                }
                KeyCode::Enter => {
                    let query = self
                        .copy_mode
                        .as_mut()
                        .and_then(|mode| mode.search_input.take())
                        .unwrap_or_default();
                    if !query.is_empty() {
                        self.copy_notice = if self.search_copy_mode(&query, true) {
                            Some(format!("/{query}"))
                        } else {
                            Some("No match".to_string())
                        };
                    }
                    self.update_copy_viewport();
                }
                KeyCode::Backspace => {
                    if let Some(query) = self
                        .copy_mode
                        .as_mut()
                        .and_then(|mode| mode.search_input.as_mut())
                    {
                        query.pop();
                    }
                }
                KeyCode::Char(character) => {
                    if let Some(query) = self
                        .copy_mode
                        .as_mut()
                        .and_then(|mode| mode.search_input.as_mut())
                    {
                        query.push(character);
                    }
                }
                _ => {}
            }
            return Ok(());
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.copy_mode = None;
                self.copy_notice = None;
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_copy_cursor(-1, 0),
            KeyCode::Down | KeyCode::Char('j') => self.move_copy_cursor(1, 0),
            KeyCode::Left | KeyCode::Char('h') => self.move_copy_cursor(0, -1),
            KeyCode::Right | KeyCode::Char('l') => self.move_copy_cursor(0, 1),
            KeyCode::PageUp => self.move_copy_cursor(-12, 0),
            KeyCode::PageDown => self.move_copy_cursor(12, 0),
            KeyCode::Home => self.move_copy_to_edge(false),
            KeyCode::End => self.move_copy_to_edge(true),
            KeyCode::Char('v') => {
                if let Some(mode) = self.copy_mode.as_mut() {
                    mode.selection_anchor = if mode.selection_anchor.is_some() {
                        None
                    } else {
                        Some((mode.cursor_row, mode.cursor_col))
                    };
                }
            }
            KeyCode::Char('y') => self.copy_selection_to_clipboard(),
            KeyCode::Char('/') => {
                if let Some(mode) = self.copy_mode.as_mut() {
                    mode.search_input = Some(String::new());
                }
                self.copy_notice = None;
            }
            KeyCode::Char('n') => {
                let query = self
                    .copy_mode
                    .as_ref()
                    .map(|mode| mode.last_search.clone())
                    .unwrap_or_default();
                if !query.is_empty() {
                    self.copy_notice = if self.search_copy_mode(&query, true) {
                        Some(format!("/{query}"))
                    } else {
                        Some("No match".to_string())
                    };
                }
            }
            _ => {}
        }
        self.update_copy_viewport();
        Ok(())
    }

    fn move_copy_cursor(&mut self, row_delta: isize, col_delta: isize) {
        let total_lines = self
            .active_pane_id()
            .and_then(|id| self.panes.get(&id))
            .map(|pane| pane.emulator.total_lines())
            .unwrap_or(1);
        let cols = self
            .active_pane_id()
            .and_then(|id| self.panes.get(&id))
            .map(|pane| pane.emulator.size().cols as usize)
            .unwrap_or(1);
        let Some(mode) = self.copy_mode.as_mut() else {
            return;
        };
        mode.cursor_row = (mode.cursor_row as isize + row_delta)
            .clamp(0, total_lines.saturating_sub(1) as isize) as usize;
        mode.cursor_col = (mode.cursor_col as isize + col_delta)
            .clamp(0, cols.saturating_sub(1) as isize) as usize;
    }

    fn move_copy_to_edge(&mut self, bottom: bool) {
        let total_lines = self
            .active_pane_id()
            .and_then(|id| self.panes.get(&id))
            .map(|pane| pane.emulator.total_lines())
            .unwrap_or(1);
        if let Some(mode) = self.copy_mode.as_mut() {
            mode.cursor_row = if bottom {
                total_lines.saturating_sub(1)
            } else {
                0
            };
            mode.cursor_col = 0;
        }
    }

    fn update_copy_viewport(&mut self) {
        let (total_lines, visible_rows) = self
            .active_pane_id()
            .and_then(|id| self.panes.get(&id))
            .map(|pane| {
                (
                    pane.emulator.total_lines(),
                    pane.emulator.size().rows as usize,
                )
            })
            .unwrap_or((1, 1));
        if let Some(mode) = self.copy_mode.as_mut() {
            mode.cursor_row = mode.cursor_row.min(total_lines.saturating_sub(1));
            mode.update_offset(total_lines, visible_rows);
        }
    }

    fn search_copy_mode(&mut self, query: &str, forward: bool) -> bool {
        let Some(id) = self.active_pane_id() else {
            return false;
        };
        let Some(pane) = self.panes.get(&id) else {
            return false;
        };
        let Some(mode) = self.copy_mode.as_ref() else {
            return false;
        };
        let start = if forward {
            mode.cursor_row.saturating_add(1)
        } else {
            mode.cursor_row.saturating_sub(1)
        };
        let total = pane.emulator.total_lines();
        let query = query.to_lowercase();
        let ranges: Vec<usize> = if forward {
            (start..total).chain(0..start.min(total)).collect()
        } else {
            (0..=start.min(total.saturating_sub(1))).rev().collect()
        };
        let found = ranges.into_iter().find_map(|row| {
            let line = pane.emulator.line(row)?;
            let column = find_case_insensitive_cell_column(line, &query)?;
            Some((row, column))
        });
        if let Some(mode) = self.copy_mode.as_mut() {
            mode.last_search = query;
            if let Some((row, column)) = found {
                mode.cursor_row = row;
                mode.cursor_col = column;
                return true;
            }
        }
        false
    }

    fn copy_selection_to_clipboard(&mut self) {
        let Some(id) = self.active_pane_id() else {
            return;
        };
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        let Some(mode) = self.copy_mode.as_ref() else {
            return;
        };
        let anchor = mode.selection_anchor.unwrap_or((mode.cursor_row, 0));
        let current = (mode.cursor_row, mode.cursor_col);
        let (start, end) = if anchor <= current {
            (anchor, current)
        } else {
            (current, anchor)
        };
        let mut copied = String::new();
        for row in start.0..=end.0 {
            let Some(cells) = pane.emulator.line(row) else {
                continue;
            };
            let first_col = if row == start.0 { start.1 } else { 0 };
            let last_col = if row == end.0 {
                end.1.min(cells.len().saturating_sub(1))
            } else {
                cells.len().saturating_sub(1)
            };
            if first_col <= last_col {
                copied.extend(
                    cells[first_col..=last_col]
                        .iter()
                        .filter(|cell| cell.width != 0)
                        .map(|cell| {
                            if cell.text.is_empty() {
                                " ".to_string()
                            } else {
                                cell.text.clone()
                            }
                        }),
                );
                while copied.ends_with(' ') {
                    copied.pop();
                }
            }
            if row != end.0 {
                copied.push('\n');
            }
        }
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(copied)) {
            Ok(()) => self.copy_notice = Some("Copied selection".to_string()),
            Err(error) => self.copy_notice = Some(format!("Clipboard unavailable: {error}")),
        }
    }

    /// Handle a key event while the file-browser panel has focus: move the
    /// selection, expand/collapse a directory, or open a file (classified
    /// via `app::file_browser::classify_path` and, in this phase, always
    /// handed off to the OS default application — the built-in editor lands
    /// in Phase 4). `Esc` closes the panel.
    fn handle_file_browser_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => {
                self.file_browser = None;
                Ok(())
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(browser) = self.file_browser.as_mut() {
                    browser.move_selection(-1);
                }
                Ok(())
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(browser) = self.file_browser.as_mut() {
                    browser.move_selection(1);
                }
                Ok(())
            }
            KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
                self.open_selected_file_browser_entry()
            }
            KeyCode::Char('r') => {
                if let Some(browser) = self.file_browser.as_mut() {
                    browser.refresh();
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Act on the currently-selected file-browser entry: expand/collapse a
    /// directory, switch to the built-in editor for `FileKind::Text`
    /// (Phase 4), or hand everything else off to the OS default
    /// application. Image viewing narrows further in Phase 6.
    fn open_selected_file_browser_entry(&mut self) -> Result<()> {
        let Some(browser) = self.file_browser.as_mut() else {
            return Ok(());
        };
        let Some(entry) = browser.selected_entry() else {
            return Ok(());
        };
        if entry.is_dir {
            browser.toggle_selected();
            return Ok(());
        }
        let path = entry.path.clone();
        match crate::app::file_browser::classify_path(&path) {
            crate::app::file_browser::FileKind::Directory => Ok(()),
            crate::app::file_browser::FileKind::Text => {
                let editor = crate::app::file_browser::open_for_edit(&path)?;
                self.viewer = crate::app::file_browser::ViewerContent::Editor(editor);
                self.editor_status = None;
                Ok(())
            }
            crate::app::file_browser::FileKind::Image
            | crate::app::file_browser::FileKind::Other => {
                crate::platform::Platform::open_with_default_app(&path)
            }
        }
    }

    /// Handle a key event while the built-in editor has focus. Delegates
    /// the actual dispatch table to `app::editor::dispatch_editor_key`
    /// (shared with the GUI editor, Phase 5, since both front ends' key
    /// events are `crossterm::event::KeyCode`) so the routing logic — which
    /// hint-bar binding maps to which `EditorState` call, and that unmapped
    /// keys fall through to `insert_char` — isn't duplicated between front
    /// ends and is unit-testable without constructing a full `TuiApp`
    /// (which spawns a real PTY pane). The panel's own toggle key closes
    /// the whole panel (handled earlier in `handle_key`, before this is
    /// reached).
    fn handle_editor_key(&mut self, key: KeyEvent) -> Result<()> {
        let crate::app::file_browser::ViewerContent::Editor(editor) = &mut self.viewer else {
            return Ok(());
        };
        let ctrl = key
            .modifiers
            .contains(crossterm::event::KeyModifiers::CONTROL);
        match dispatch_editor_key(editor, key.code, ctrl) {
            EditorKeyOutcome::Handled => self.editor_status = None,
            EditorKeyOutcome::Saved(Ok(())) => {
                self.editor_status = Some("Saved".to_string());
            }
            EditorKeyOutcome::Saved(Err(e)) => {
                self.editor_status = Some(format!("Save failed: {e}"));
            }
            EditorKeyOutcome::Exit => {
                self.viewer = crate::app::file_browser::ViewerContent::Tree;
                self.editor_status = None;
            }
        }
        Ok(())
    }

    /// Interpret a resolved keybinding action name.
    fn dispatch_action(&mut self, action: &str) -> Result<()> {
        match action {
            "split-horizontal" => self.split(SplitDirection::Horizontal),
            "split-vertical" => self.split(SplitDirection::Vertical),
            "close-pane" => {
                if let Some(id) = self.active_pane_id() {
                    self.close_pane(id);
                }
                Ok(())
            }
            "focus-next-pane" => {
                self.focus_next_pane();
                Ok(())
            }
            "next-window" => {
                if let Some(session) = self.app.sessions_mut().active_mut() {
                    session.next_window(1);
                }
                Ok(())
            }
            "prev-window" => {
                if let Some(session) = self.app.sessions_mut().active_mut() {
                    session.next_window(-1);
                }
                Ok(())
            }
            "new-window" => self.create_window(),
            "expand-pane" => {
                self.window_mut().adjust_active_split(0.05);
                Ok(())
            }
            "shrink-pane" => {
                self.window_mut().adjust_active_split(-0.05);
                Ok(())
            }
            "swap-pane-next" => {
                self.window_mut().swap_active_with_next();
                Ok(())
            }
            "zoom-pane" => {
                self.zoomed_pane = if self.zoomed_pane == self.active_pane_id() {
                    None
                } else {
                    self.active_pane_id()
                };
                Ok(())
            }
            "copy-mode" => {
                self.copy_mode = self
                    .active_pane_mut()
                    .map(|pane| CopyMode::new(&pane.emulator));
                self.copy_notice = None;
                Ok(())
            }
            "close-window" => {
                self.close_window();
                Ok(())
            }
            "detach" | "quit" => {
                self.should_quit = true;
                Ok(())
            }
            "send-literal-prefix" => self.write_to_pty(&[0x00]),
            "toggle-file-browser" => {
                self.file_browser = match self.file_browser.take() {
                    Some(_) => None,
                    None => {
                        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                        Some(crate::app::file_browser::FileBrowserState::new(
                            root,
                            self.config.file_browser.show_hidden,
                        ))
                    }
                };
                self.viewer = crate::app::file_browser::ViewerContent::Tree;
                self.editor_status = None;
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn find_case_insensitive_column(text: &str, query: &str) -> Option<usize> {
    if query.is_empty() {
        return None;
    }
    let mut folded = String::new();
    let mut source_columns = Vec::new();
    for (column, character) in text.chars().enumerate() {
        let normalized: String = character.to_lowercase().collect();
        source_columns.extend(std::iter::repeat_n(column, normalized.chars().count()));
        folded.push_str(&normalized);
    }
    let byte_index = folded.find(query)?;
    let folded_column = folded[..byte_index].chars().count();
    source_columns.get(folded_column).copied()
}

fn find_case_insensitive_cell_column(
    cells: &[crate::app::terminal::Cell],
    query: &str,
) -> Option<usize> {
    let mut text = String::new();
    let mut source_cells = Vec::new();
    for (column, cell) in cells.iter().enumerate() {
        if cell.width == 0 {
            continue;
        }
        let grapheme = if cell.text.is_empty() {
            " "
        } else {
            &cell.text
        };
        for character in grapheme.chars() {
            text.push(character);
            source_cells.push(column);
        }
    }
    let char_column = find_case_insensitive_column(&text, query)?;
    source_cells.get(char_column).copied()
}

#[cfg(test)]
mod copy_search_tests {
    use super::find_case_insensitive_column;

    #[test]
    fn case_insensitive_search_returns_original_character_columns() {
        assert_eq!(find_case_insensitive_column("ÄBC", "bc"), Some(1));
        assert_eq!(find_case_insensitive_column("İx", "x"), Some(1));
        assert_eq!(find_case_insensitive_column("text", "missing"), None);
    }
}

/// Recursively resolve a pane layout tree into `(PaneId, Rect)` leaves.
/// `SplitDirection::Horizontal` arranges panes side by side (splitting
/// width); `Vertical` stacks them top/bottom (splitting height) — matching
/// tmux's `split-window -h`/`-v` convention.
fn layout_rects(layout: Option<&Layout>, area: Rect) -> Vec<(PaneId, Rect)> {
    let mut out = Vec::new();
    if let Some(layout) = layout {
        collect_layout_rects(layout, area, &mut out);
    }
    out
}

fn collect_layout_rects(layout: &Layout, area: Rect, out: &mut Vec<(PaneId, Rect)>) {
    match layout {
        Layout::Single(id) => out.push((*id, area)),
        Layout::Split {
            direction,
            ratio,
            first,
            second,
        } => {
            let (first_area, second_area) = split_rect(area, *direction, *ratio);
            collect_layout_rects(first, first_area, out);
            collect_layout_rects(second, second_area, out);
        }
    }
}

fn split_rect(area: Rect, direction: SplitDirection, ratio: f32) -> (Rect, Rect) {
    match direction {
        SplitDirection::Horizontal => {
            let first_w = ((area.width as f32) * ratio).round() as u16;
            let first = Rect::new(area.x, area.y, first_w, area.height);
            let second = Rect::new(
                area.x + first_w,
                area.y,
                area.width.saturating_sub(first_w),
                area.height,
            );
            (first, second)
        }
        SplitDirection::Vertical => {
            let first_h = ((area.height as f32) * ratio).round() as u16;
            let first = Rect::new(area.x, area.y, area.width, first_h);
            let second = Rect::new(
                area.x,
                area.y + first_h,
                area.width,
                area.height.saturating_sub(first_h),
            );
            (first, second)
        }
    }
}

/// The terminal size a pane should render at, given its screen rect. With
/// more than one pane a 1-cell border is drawn around each, so the usable
/// interior is 2 cells smaller on each axis.
fn pane_inner_size(rect: Rect, pane_count: usize) -> TerminalSize {
    if pane_count > 1 {
        TerminalSize {
            cols: rect.width.saturating_sub(2),
            rows: rect.height.saturating_sub(2),
        }
    } else {
        TerminalSize {
            cols: rect.width,
            rows: rect.height,
        }
    }
}

/// Widget that renders the terminal emulator grid into a ratatui Buffer.
/// Cell-to-color/attribute resolution lives in `ui::render_model`, shared
/// with `ui::gui`'s wgpu renderer, so cursor/reverse-video/attribute logic
/// only exists in one place.
struct TerminalGrid<'a> {
    emulator: &'a TerminalEmulator,
    theme: &'a ThemePalette,
    copy_mode: Option<&'a CopyMode>,
}

impl<'a> Widget for TerminalGrid<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let size = self.emulator.size();
        let (dfr, dfg, dfb) = self.theme.fg_rgb();
        let (dbr, dbg, dbb) = self.theme.bg_rgb();
        let default_fg = Color::Rgb(dfr, dfg, dfb);
        let default_bg = Color::Rgb(dbr, dbg, dbb);
        let resolved = if self.copy_mode.is_none() {
            Some(resolve_grid(self.emulator, self.theme))
        } else {
            None
        };
        let copy_start = self.copy_mode.map(|mode| {
            self.emulator
                .total_lines()
                .saturating_sub(mode.offset.saturating_add(area.height as usize))
        });

        for row in 0..area.height {
            for col in 0..area.width {
                let x = area.x + col;
                let y = area.y + row;

                // Out-of-bounds terminal cells → render as blank with theme background
                if col >= size.cols || (self.copy_mode.is_none() && row >= size.rows) {
                    if let Some(cell) = buf.cell_mut((x, y)) {
                        cell.set_symbol(" ").set_fg(default_fg).set_bg(default_bg);
                    }
                    continue;
                }

                let absolute_row = copy_start
                    .map(|start| start + row as usize)
                    .unwrap_or(row as usize);
                let terminal_cell = self
                    .copy_mode
                    .and_then(|_| self.emulator.line(absolute_row))
                    .and_then(|line| line.get(col as usize))
                    .cloned()
                    .or_else(|| {
                        if self.copy_mode.is_none() {
                            self.emulator.grid().get(row, col).cloned()
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                let is_cursor = self.copy_mode.is_some_and(|mode| {
                    mode.cursor_row == absolute_row && mode.cursor_col == col as usize
                });
                let mut resolved_cell = resolved.as_ref().map_or_else(
                    || {
                        let (dr, dg, db) = self.theme.fg_rgb();
                        let (br, bg, bb) = self.theme.bg_rgb();
                        resolve_cell(
                            &terminal_cell,
                            is_cursor,
                            self.theme,
                            Rgb(dr, dg, db),
                            Rgb(br, bg, bb),
                        )
                    },
                    |cells| cells[row as usize * size.cols as usize + col as usize].clone(),
                );
                if let Some(mode) = self.copy_mode {
                    let selected = mode.selection_anchor.is_some_and(|anchor| {
                        let current = (mode.cursor_row, mode.cursor_col);
                        let (start, end) = if anchor <= current {
                            (anchor, current)
                        } else {
                            (current, anchor)
                        };
                        let cell_start = (absolute_row, col as usize);
                        let cell_end = (
                            absolute_row,
                            col as usize + terminal_cell.width.saturating_sub(1) as usize,
                        );
                        cell_start <= end && cell_end >= start
                    });
                    if selected {
                        let (r, g, b) = self.theme.ansi_color(4);
                        resolved_cell.bg = Rgb(r, g, b);
                    }
                }

                let mut modifier = Modifier::empty();
                if resolved_cell.bold {
                    modifier |= Modifier::BOLD;
                }
                if resolved_cell.italic {
                    modifier |= Modifier::ITALIC;
                }
                if resolved_cell.underline {
                    modifier |= Modifier::UNDERLINED;
                }
                if resolved_cell.blink {
                    modifier |= Modifier::SLOW_BLINK;
                }
                if resolved_cell.hidden {
                    modifier |= Modifier::HIDDEN;
                }
                if resolved_cell.strikethrough {
                    modifier |= Modifier::CROSSED_OUT;
                }

                let Rgb(fr, fg, fb) = resolved_cell.fg;
                let Rgb(br, bg, bb) = resolved_cell.bg;

                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.set_symbol(&resolved_cell.text)
                        .set_fg(Color::Rgb(fr, fg, fb))
                        .set_bg(Color::Rgb(br, bg, bb))
                        .set_style(Style::default().add_modifier(modifier));
                }
            }
        }
    }
}

/// Status-bar mode badge — derived each frame from the keymap resolver's
/// state rather than owned by `TuiApp` directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusMode {
    /// Keys go straight to the PTY.
    Terminal,
    /// A multi-chord keybinding sequence is in progress.
    Waiting,
    /// Locked mode: all keys except the unlock sequence are swallowed.
    Locked,
    Copy,
}

/// Responsive status bar widget with 7 breakpoints
struct StatusBar<'a> {
    theme: &'a ThemePalette,
    session_name: &'a str,
    window_index: usize,
    pane_index: usize,
    hostname: &'a str,
    mode: StatusMode,
    notice: Option<&'a str>,
    pane_title: &'a str,
    git_branch: Option<&'a str>,
}

impl<'a> Widget for StatusBar<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let (bg_r, bg_g, bg_b) = self.theme.ansi_color(8); // bright_black as bar background
        let (fg_r, fg_g, fg_b) = self.theme.fg_rgb();
        let bar_bg = Color::Rgb(bg_r, bg_g, bg_b);
        let bar_fg = Color::Rgb(fg_r, fg_g, fg_b);

        // Mode badge uses a distinctive accent color
        let mode_bg = match self.mode {
            StatusMode::Terminal => {
                let (r, g, b) = self.theme.ansi_color(4);
                Color::Rgb(r, g, b)
            }
            StatusMode::Waiting => {
                let (r, g, b) = self.theme.ansi_color(3);
                Color::Rgb(r, g, b)
            }
            StatusMode::Locked => {
                let (r, g, b) = self.theme.ansi_color(1);
                Color::Rgb(r, g, b)
            }
            StatusMode::Copy => {
                let (r, g, b) = self.theme.ansi_color(5);
                Color::Rgb(r, g, b)
            }
        };
        let (mfr, mfg, mfb) = self.theme.bg_rgb();
        let mode_fg = Color::Rgb(mfr, mfg, mfb);

        let mode_str = match self.mode {
            StatusMode::Terminal => "TERM",
            StatusMode::Waiting => "WAIT",
            StatusMode::Locked => "LOCK",
            StatusMode::Copy => self.notice.unwrap_or("COPY"),
        };

        let width = area.width as usize;
        let (left, right) = self.build_segments(width, mode_str);

        // Fill row with bar background
        for x in area.x..area.x + area.width {
            if let Some(cell) = buf.cell_mut((x, area.y)) {
                cell.set_symbol(" ").set_fg(bar_fg).set_bg(bar_bg);
            }
        }

        // Render mode badge on the left
        let mode_display = format!(" {} ", mode_str);
        let mut x = area.x;
        for c in mode_display.chars() {
            if x >= area.x + area.width {
                break;
            }
            let mut s = [0u8; 4];
            if let Some(cell) = buf.cell_mut((x, area.y)) {
                cell.set_symbol(c.encode_utf8(&mut s))
                    .set_fg(mode_fg)
                    .set_bg(mode_bg)
                    .set_style(Style::default().add_modifier(Modifier::BOLD));
            }
            x += 1;
        }

        // Separator space after badge
        if x < area.x + area.width && !left.is_empty() {
            if let Some(cell) = buf.cell_mut((x, area.y)) {
                cell.set_symbol(" ").set_fg(bar_fg).set_bg(bar_bg);
            }
            x += 1;
        }

        // Left content
        for c in left.chars() {
            if x >= area.x + area.width {
                break;
            }
            let mut s = [0u8; 4];
            if let Some(cell) = buf.cell_mut((x, area.y)) {
                cell.set_symbol(c.encode_utf8(&mut s))
                    .set_fg(bar_fg)
                    .set_bg(bar_bg);
            }
            x += 1;
        }

        // Right content (right-aligned)
        if !right.is_empty() {
            let right_display = format!(" {} ", right);
            let right_len = right_display.chars().count() as u16;
            let right_start = (area.x + area.width).saturating_sub(right_len);
            for (rx, c) in (right_start..).zip(right_display.chars()) {
                if rx >= area.x + area.width || rx < x {
                    break;
                }
                let mut s = [0u8; 4];
                if let Some(cell) = buf.cell_mut((rx, area.y)) {
                    cell.set_symbol(c.encode_utf8(&mut s))
                        .set_fg(bar_fg)
                        .set_bg(bar_bg);
                }
            }
        }
    }
}

impl<'a> StatusBar<'a> {
    fn build_segments(&self, width: usize, _mode_str: &str) -> (String, String) {
        match width {
            // nano (<60): only mode badge visible, no text segments
            w if w < 60 => (String::new(), String::new()),

            // tiny (60-79): session name truncated, no right segment
            w if w < 80 => {
                let avail = w.saturating_sub(10);
                (
                    truncate(self.session_name, avail).to_string(),
                    String::new(),
                )
            }

            // small (80-119): session:win, HH:MM
            w if w < 120 => {
                let left = format!("{}:{}", self.session_name, self.window_index);
                (left, current_time_hhmm())
            }

            // medium (120-159): session win:pane, HH:MM
            w if w < 160 => {
                let left = format!(
                    "{}  {}:{}",
                    self.session_name, self.window_index, self.pane_index
                );
                (left, current_time_hhmm())
            }

            // large (160-199): + pane title, HH:MM:SS
            w if w < 200 => {
                let mut left = format!(
                    "{}  {}:{}",
                    self.session_name, self.window_index, self.pane_index
                );
                if !self.pane_title.is_empty() {
                    left.push_str(&format!("  {}", self.pane_title));
                }
                (left, current_time_hhmmss())
            }

            // xlarge (200-239): + hostname
            w if w < 240 => {
                let mut left = format!(
                    "{}  {}:{}",
                    self.session_name, self.window_index, self.pane_index
                );
                if !self.pane_title.is_empty() {
                    left.push_str(&format!("  {}", self.pane_title));
                }
                let right = format!("{}  {}", self.hostname, current_time_hhmmss());
                (left, right)
            }

            // xxlarge (≥240): + git branch
            _ => {
                let mut left = format!(
                    "{}  {}:{}",
                    self.session_name, self.window_index, self.pane_index
                );
                if !self.pane_title.is_empty() {
                    left.push_str(&format!("  {}", self.pane_title));
                }
                if let Some(branch) = self.git_branch {
                    left.push_str(&format!("   {}", branch));
                }
                let right = format!("{}  {}", self.hostname, current_time_hhmmss());
                (left, right)
            }
        }
    }
}

fn truncate(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        None => s,
        Some((idx, _)) => &s[..idx],
    }
}

fn get_hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()))
        .unwrap_or_else(|_| "localhost".to_string())
}

fn current_time_hhmm() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let tod = secs % 86400;
    format!("{:02}:{:02}", tod / 3600, (tod % 3600) / 60)
}

fn current_time_hhmmss() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let tod = secs % 86400;
    format!("{:02}:{:02}:{:02}", tod / 3600, (tod % 3600) / 60, tod % 60)
}

/// Read the current git branch from `.git/HEAD` in the given directory tree
fn detect_git_branch(dir: &Path) -> Option<String> {
    // Walk up to find a .git directory
    let mut current = dir.to_path_buf();
    loop {
        let head = current.join(".git").join("HEAD");
        if let Ok(content) = std::fs::read_to_string(&head) {
            let content = content.trim();
            return if let Some(branch) = content.strip_prefix("ref: refs/heads/") {
                Some(format!(" {}", branch.trim()))
            } else if content.len() >= 7 {
                Some(format!(" {}", &content[..7]))
            } else {
                None
            };
        }
        if !current.pop() {
            break;
        }
    }
    None
}

/// Run the TUI terminal
#[allow(clippy::too_many_arguments)]
pub fn run(
    config: &Config,
    _command: &Option<String>,
    directory: Option<&Path>,
    session: Option<&str>,
    instance: Option<&str>,
    workspace: Option<&str>,
    pane_name: Option<&str>,
    ssh: Option<SshConfig>,
    serial: Option<SerialConfig>,
) -> Result<()> {
    tracing::info!("Starting TUI mode");
    let mouse_enabled = config.tui.mouse;

    let saved_sessions = crate::state::StateManager::new()?;
    let restore = resolve_restore_policy(
        config.multiplexer.restore_sessions,
        saved_sessions.list_sessions().next().is_some(),
        ask_restore,
    )?;

    let service = crate::app::instance_service::CurrentUserInstanceService::for_current_user()?;
    let records = service.list()?;
    let instance_name = if let Some(name) = instance {
        records
            .iter()
            .find(|record| {
                record.name.eq_ignore_ascii_case(name)
                    && record.state == crate::app::instance_service::InstanceState::Live
            })
            .map(|record| record.name.clone())
            .ok_or_else(|| {
                CastermError::Session(format!("named instance `{name}` does not exist"))
            })?
    } else if let Some(name) = session {
        if let Some(record) = records.iter().find(|record| {
            record.name.eq_ignore_ascii_case(name)
                && record.state == crate::app::instance_service::InstanceState::Live
        }) {
            record.name.clone()
        } else {
            service.create_with_restore(Some(name), restore)?.name
        }
    } else if let Some(record) = records
        .into_iter()
        .find(|record| record.state == crate::app::instance_service::InstanceState::Live)
    {
        record.name
    } else {
        let saved_name = if restore {
            saved_sessions
                .list_sessions()
                .max_by_key(|saved| saved.last_attached)
                .map(|saved| saved.name.clone())
        } else {
            None
        };
        service
            .create_with_restore(saved_name.as_deref(), restore)?
            .name
    };

    let theme_name =
        crate::config::ThemeCatalog::resolve_theme_name(&config.theme.name, config.theme.mode);
    let theme = crate::assets::load_theme(&theme_name)
        .unwrap_or_else(|_| crate::config::ThemePalette::default());

    enable_raw_mode().map_err(|e| CastermError::Tui(e.to_string()))?;
    let mut out = stdout();
    if mouse_enabled {
        execute!(
            out,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableFocusChange,
            EnableMouseCapture
        )
        .map_err(|e| CastermError::Tui(e.to_string()))?;
    } else {
        execute!(
            out,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableFocusChange
        )
        .map_err(|e| CastermError::Tui(e.to_string()))?;
    }
    let backend = CrosstermBackend::new(out);
    let mut ratatui_term = Terminal::new(backend).map_err(|e| CastermError::Tui(e.to_string()))?;
    ratatui_term
        .hide_cursor()
        .map_err(|e| CastermError::Tui(e.to_string()))?;

    let session_name = instance_name.clone();
    let result = run_app(
        &mut ratatui_term,
        config.clone(),
        theme,
        StartupOptions {
            session_name,
            session_requested: session.is_some(),
            instance_name: Some(instance_name),
            workspace,
            pane_name,
            directory,
            restore,
            ssh,
            serial,
        },
    );

    disable_raw_mode().map_err(|e| CastermError::Tui(e.to_string()))?;
    if mouse_enabled {
        execute!(
            ratatui_term.backend_mut(),
            DisableMouseCapture,
            DisableBracketedPaste,
            DisableFocusChange,
            LeaveAlternateScreen
        )
        .map_err(|e| CastermError::Tui(e.to_string()))?;
    } else {
        execute!(
            ratatui_term.backend_mut(),
            DisableBracketedPaste,
            DisableFocusChange,
            LeaveAlternateScreen
        )
        .map_err(|e| CastermError::Tui(e.to_string()))?;
    }
    ratatui_term
        .show_cursor()
        .map_err(|e| CastermError::Tui(e.to_string()))?;

    result
}

pub fn resolve_restore_policy(
    policy: crate::config::RestorePolicy,
    has_saved_sessions: bool,
    ask: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    if !has_saved_sessions {
        return Ok(false);
    }
    match policy {
        crate::config::RestorePolicy::Always => Ok(true),
        crate::config::RestorePolicy::None => Ok(false),
        crate::config::RestorePolicy::Ask => ask(),
    }
}

pub fn ask_restore() -> Result<bool> {
    use std::io::{self, IsTerminal, Write};

    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(CastermError::Tui(
            "restore policy `ask` requires an interactive terminal".to_string(),
        ));
    }

    loop {
        eprint!("Restore all saved sessions and panes? [yes/no] ");
        io::stderr()
            .flush()
            .map_err(|e| CastermError::Tui(e.to_string()))?;
        let mut answer = String::new();
        io::stdin()
            .read_line(&mut answer)
            .map_err(|e| CastermError::Tui(e.to_string()))?;
        match answer.trim().to_ascii_lowercase().as_str() {
            "yes" | "y" => return Ok(true),
            "no" | "n" => return Ok(false),
            _ => eprintln!("Enter yes or no."),
        }
    }
}

#[cfg(test)]
mod restore_policy_tests {
    use super::resolve_restore_policy;
    use crate::config::RestorePolicy;

    #[test]
    fn always_restores_when_saved_sessions_exist() {
        let restore = resolve_restore_policy(RestorePolicy::Always, true, || Ok(false))
            .expect("always policy is resolved");

        assert!(restore);
    }

    #[test]
    fn none_never_restores_saved_sessions() {
        let restore = resolve_restore_policy(RestorePolicy::None, true, || Ok(true))
            .expect("none policy is resolved");

        assert!(!restore);
    }

    #[test]
    fn ask_policy_uses_one_all_or_none_answer() {
        let restore = resolve_restore_policy(RestorePolicy::Ask, true, || Ok(false))
            .expect("ask policy is resolved");

        assert!(!restore);
    }

    #[test]
    fn empty_state_does_not_prompt() {
        let restore = resolve_restore_policy(RestorePolicy::Ask, false, || {
            Err(crate::support::error::CastermError::Tui(
                "prompt should not run without saved state".to_string(),
            ))
        })
        .expect("empty state never prompts");

        assert!(!restore);
    }
}

fn run_app<B: Backend + std::io::Write>(
    ratatui_term: &mut Terminal<B>,
    config: Config,
    theme: ThemePalette,
    opts: StartupOptions,
) -> Result<()> {
    let directory = opts.directory;
    let mut app = TuiApp::new(config, theme, opts)?;

    // Propagate the window's own name (and id, for multi-window
    // disambiguation once real multi-window sessions land) into the host
    // terminal emulator's title bar.
    let _ = execute!(
        ratatui_term.backend_mut(),
        SetTitle(format!(
            "casterm — {} [{}]",
            app.window().name(),
            app.window().id()
        ))
    );

    let cwd = directory
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let git_branch = detect_git_branch(&cwd);

    loop {
        app.drain_pty();
        app.update_copy_viewport();

        if app.should_quit {
            break;
        }

        let full_size = ratatui_term
            .size()
            .map_err(|e| CastermError::Tui(e.to_string()))?;
        let full_area = Rect::new(0, 0, full_size.width, full_size.height);

        let (term_area, status_area) = if app.config.status_bar.enabled {
            match app.config.status_bar.position {
                StatusBarPosition::Bottom => {
                    let ta = Rect::new(
                        full_area.x,
                        full_area.y,
                        full_area.width,
                        full_area.height.saturating_sub(1),
                    );
                    let sa = Rect::new(full_area.x, full_area.y + ta.height, full_area.width, 1);
                    (ta, Some(sa))
                }
                StatusBarPosition::Top => {
                    let sa = Rect::new(full_area.x, full_area.y, full_area.width, 1);
                    let ta = Rect::new(
                        full_area.x,
                        full_area.y + 1,
                        full_area.width,
                        full_area.height.saturating_sub(1),
                    );
                    (ta, Some(sa))
                }
            }
        } else {
            (full_area, None)
        };

        // Carve a width-wide strip off the left/right edge of `term_area`
        // for the file-browser panel, before `layout_rects()` runs — same
        // carve-out pattern already used above for `status_area`.
        let panel_width = app
            .file_browser
            .as_ref()
            .map(|_| {
                app.config
                    .file_browser
                    .width
                    .min(term_area.width.saturating_sub(1))
            })
            .unwrap_or(0);
        let (term_area, panel_area) = if panel_width > 0 {
            match app.config.file_browser.position {
                FileBrowserPosition::Left => {
                    let panel = Rect::new(term_area.x, term_area.y, panel_width, term_area.height);
                    let rest = Rect::new(
                        term_area.x + panel_width,
                        term_area.y,
                        term_area.width - panel_width,
                        term_area.height,
                    );
                    (rest, Some(panel))
                }
                FileBrowserPosition::Right => {
                    let panel = Rect::new(
                        term_area.x + term_area.width - panel_width,
                        term_area.y,
                        panel_width,
                        term_area.height,
                    );
                    let rest = Rect::new(
                        term_area.x,
                        term_area.y,
                        term_area.width - panel_width,
                        term_area.height,
                    );
                    (rest, Some(panel))
                }
            }
        } else {
            (term_area, None)
        };

        // Keep the selected row scrolled into view before rendering.
        if let (Some(fb), Some(panel)) = (app.file_browser.as_mut(), panel_area) {
            let visible = panel.height as usize;
            let selected = fb.selected_index();
            let offset = fb.scroll_offset();
            let new_offset = if selected < offset {
                selected
            } else if visible > 0 && selected >= offset + visible {
                selected + 1 - visible
            } else {
                offset
            };
            fb.set_scroll_offset(new_offset);
        }

        // Resize every pane to whatever rect the current split layout
        // assigns it; only the panes whose rect actually changed size
        // touch their PTY/emulator (checked inside resize_panes).
        app.resize_panes(term_area);

        let rects = app
            .zoomed_pane
            .filter(|id| app.window().get_pane(*id).is_some())
            .map(|id| vec![(id, term_area)])
            .unwrap_or_else(|| layout_rects(app.window().layout(), term_area));
        app.pane_rects.clear();
        for (id, rect) in &rects {
            let inner = if rects.len() > 1 {
                ratatui::widgets::Block::bordered().inner(*rect)
            } else {
                *rect
            };
            app.pane_rects.insert(*id, inner);
        }
        let active_id = app.active_pane_id();
        let pane_title = active_id
            .and_then(|id| app.panes.get(&id))
            .map(|p| p.emulator.title().to_string())
            .unwrap_or_default();
        let mut sorted_ids: Vec<PaneId> = app.window().pane_ids().collect();
        sorted_ids.sort_by_key(|id| id.value());
        let pane_idx = active_id
            .and_then(|id| sorted_ids.iter().position(|&p| p == id))
            .unwrap_or(0)
            + 1;
        let window_index = app
            .app
            .sessions()
            .active()
            .map(Session::active_window_index)
            .unwrap_or(0)
            + 1;
        let mode = if app.copy_mode.is_some() {
            StatusMode::Copy
        } else if app.keymap.is_locked() {
            StatusMode::Locked
        } else if app.keymap.awaiting_input() {
            StatusMode::Waiting
        } else {
            StatusMode::Terminal
        };
        let branch = git_branch.as_deref();
        let multi_pane = rects.len() > 1;

        ratatui_term
            .draw(|frame| {
                for (id, rect) in &rects {
                    let Some(pane) = app.panes.get(id) else {
                        continue;
                    };
                    let is_active = Some(*id) == active_id;
                    let inner = if multi_pane {
                        let border_color = if is_active {
                            let (r, g, b) = app.theme.ansi_color(4);
                            Color::Rgb(r, g, b)
                        } else {
                            let (r, g, b) = app.theme.ansi_color(8);
                            Color::Rgb(r, g, b)
                        };
                        let block = ratatui::widgets::Block::bordered()
                            .border_style(Style::default().fg(border_color));
                        let inner = block.inner(*rect);
                        frame.render_widget(block, *rect);
                        inner
                    } else {
                        *rect
                    };
                    frame.render_widget(
                        TerminalGrid {
                            emulator: &pane.emulator,
                            theme: &app.theme,
                            copy_mode: if Some(*id) == active_id {
                                app.copy_mode.as_ref()
                            } else {
                                None
                            },
                        },
                        inner,
                    );
                }

                if let Some(sa) = status_area {
                    frame.render_widget(
                        StatusBar {
                            theme: &app.theme,
                            session_name: &app.session_name,
                            window_index,
                            pane_index: pane_idx,
                            hostname: &app.hostname,
                            mode,
                            notice: app.copy_notice.as_deref().or_else(|| {
                                app.copy_mode
                                    .as_ref()
                                    .and_then(|copy| copy.search_input.as_deref())
                                    .map(|query| if query.is_empty() { "/" } else { query })
                            }),
                            pane_title: &pane_title,
                            git_branch: branch,
                        },
                        sa,
                    );
                }

                if let Some(panel) = panel_area {
                    match &app.viewer {
                        crate::app::file_browser::ViewerContent::Tree => {
                            if let Some(fb) = app.file_browser.as_ref() {
                                frame.render_widget(
                                    FileBrowserPanel {
                                        state: fb,
                                        theme: &app.theme,
                                    },
                                    panel,
                                );
                            }
                        }
                        crate::app::file_browser::ViewerContent::Editor(editor) => {
                            frame.render_widget(
                                EditorPanel {
                                    state: editor,
                                    theme: &app.theme,
                                    status: app.editor_status.as_deref(),
                                },
                                panel,
                            );
                        }
                        // GUI-only per the plan's Phase 6 TUI/GUI asymmetry
                        // note: the TUI never constructs `Image` (image
                        // files always go through `Platform::open_with_default_app`
                        // instead), so this arm is unreachable in practice
                        // but still required for exhaustiveness since the
                        // enum is shared with the GUI front end.
                        crate::app::file_browser::ViewerContent::Image(_) => {}
                    }
                }
            })
            .map_err(|e| CastermError::Tui(e.to_string()))?;

        // 16 ms poll ≈ 60 fps; draining the channel keeps latency low
        if event::poll(Duration::from_millis(16)).map_err(|e| CastermError::Tui(e.to_string()))? {
            match event::read().map_err(|e| CastermError::Tui(e.to_string()))? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    app.handle_key(key)?;
                }
                Event::Paste(text) => app.paste_to_pty(&text)?,
                Event::Mouse(mouse) if app.config.tui.mouse => app.handle_mouse(mouse)?,
                Event::FocusGained => app.report_focus(true)?,
                Event::FocusLost => app.report_focus(false)?,
                // Resize is picked up next iteration via ratatui_term.size()
                // + resize_panes(), no separate handling needed here.
                _ => {}
            }
        }

        if app.should_quit {
            break;
        }
    }

    app.save_session()?;

    Ok(())
}

#[cfg(test)]
mod layout_and_state_tests {
    use super::{
        CopyMode, StatusBar, StatusMode, TerminalGrid, detect_git_branch, layout_rects,
        pane_inner_size, split_rect, truncate, window_from_state, window_to_state,
    };
    use crate::app::multiplexer::{SplitDirection, Window};
    use crate::app::terminal::{Terminal as TerminalEmulator, TerminalSize};
    use crate::config::ThemePalette;
    use crate::state::{PaneState, WindowState};
    use ratatui::{buffer::Buffer, layout::Rect, widgets::Widget};
    use std::{collections::HashMap, fs};

    #[test]
    fn split_rect_and_pane_size_preserve_bounded_terminal_geometry() {
        let area = Rect::new(4, 6, 81, 25);
        let (left, right) = split_rect(area, SplitDirection::Horizontal, 0.5);
        assert_eq!(left, Rect::new(4, 6, 41, 25));
        assert_eq!(right, Rect::new(45, 6, 40, 25));
        let (top, bottom) = split_rect(area, SplitDirection::Vertical, 0.4);
        assert_eq!(top, Rect::new(4, 6, 81, 10));
        assert_eq!(bottom, Rect::new(4, 16, 81, 15));
        assert_eq!(pane_inner_size(left, 2).cols, 39);
        assert_eq!(pane_inner_size(left, 2).rows, 23);
        assert_eq!(pane_inner_size(Rect::new(0, 0, 1, 1), 2).cols, 0);
        assert_eq!(pane_inner_size(area, 1).cols, 81);
        assert_eq!(pane_inner_size(area, 1).rows, 25);
    }

    #[test]
    fn layout_rects_resolve_empty_single_and_nested_layouts() {
        let area = Rect::new(0, 0, 100, 40);
        let mut window = Window::new("main");
        let first = window.create_pane();
        assert!(layout_rects(None, area).is_empty());
        assert_eq!(layout_rects(window.layout(), area), [(first, area)]);
        let second = window
            .split_pane(first, SplitDirection::Horizontal)
            .unwrap();
        let third = window.split_pane(second, SplitDirection::Vertical).unwrap();
        let rects = layout_rects(window.layout(), area);
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0], (first, Rect::new(0, 0, 50, 40)));
        assert_eq!(rects[1], (second, Rect::new(50, 0, 50, 20)));
        assert_eq!(rects[2], (third, Rect::new(50, 20, 50, 20)));
    }

    #[test]
    fn window_state_round_trip_keeps_layout_active_pane_and_directories() {
        let state = WindowState {
            name: "restored".into(),
            index: 3,
            panes: vec![
                PaneState {
                    index: 0,
                    cwd: Some("/work/one".into()),
                    command: Some("shell".into()),
                },
                PaneState {
                    index: 1,
                    cwd: Some("/work/two".into()),
                    command: None,
                },
            ],
            layout: "V0.25(S0|S1)".into(),
            active_pane: 1,
        };
        let (window, directories) = window_from_state(&state);
        assert_eq!(window.name(), "restored");
        assert_eq!(
            directories,
            vec![Some("/work/one".into()), Some("/work/two".into())]
        );
        assert_eq!(window.pane_ids_sorted().len(), 2);
        assert_eq!(window.active_pane(), Some(window.pane_ids_sorted()[1]));
        let saved = window_to_state(&window, &HashMap::new(), 3);
        assert_eq!(saved.name, "restored");
        assert_eq!(saved.index, 3);
        assert_eq!(saved.layout, "V0.25(S0|S1)");
        assert_eq!(saved.active_pane, 1);
        assert_eq!(saved.panes.len(), 2);
        assert!(saved.panes.iter().all(|pane| pane.cwd.is_none()));
    }

    #[test]
    fn malformed_window_layout_falls_back_to_one_pane_and_safe_active_index() {
        let state = WindowState {
            name: "fallback".into(),
            index: 0,
            panes: vec![PaneState {
                index: 0,
                cwd: None,
                command: None,
            }],
            layout: "invalid".into(),
            active_pane: usize::MAX,
        };
        let (window, directories) = window_from_state(&state);
        assert_eq!(window.pane_ids_sorted().len(), 1);
        assert_eq!(
            window.active_pane(),
            window.pane_ids_sorted().first().copied()
        );
        assert_eq!(directories, vec![None]);
    }

    #[test]
    fn git_branch_detection_handles_ref_detached_and_missing_heads() {
        let directory = tempfile::tempdir().unwrap();
        let nested = directory.path().join("nested/child");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(directory.path().join(".git")).unwrap();
        fs::write(
            directory.path().join(".git/HEAD"),
            "ref: refs/heads/topic\n",
        )
        .unwrap();
        assert_eq!(detect_git_branch(&nested).as_deref(), Some(" topic"));
        fs::write(directory.path().join(".git/HEAD"), "0123456789abcdef\n").unwrap();
        assert_eq!(detect_git_branch(&nested).as_deref(), Some(" 0123456"));
        fs::remove_file(directory.path().join(".git/HEAD")).unwrap();
        assert_eq!(detect_git_branch(&nested), None);
    }

    #[test]
    fn truncation_respects_unicode_character_boundaries() {
        assert_eq!(truncate("terminal", 4), "term");
        assert_eq!(truncate("éclair", 1), "é");
        assert_eq!(truncate("short", 100), "short");
        assert_eq!(truncate("text", 0), "");
    }

    #[test]
    fn status_bar_builds_all_seven_responsive_segments_and_mode_badges() {
        let theme = ThemePalette::default();
        let status = StatusBar {
            theme: &theme,
            session_name: "session-name",
            window_index: 2,
            pane_index: 3,
            hostname: "host",
            mode: StatusMode::Terminal,
            notice: None,
            pane_title: "editor",
            git_branch: Some("topic"),
        };
        assert_eq!(
            status.build_segments(59, "TERM"),
            (String::new(), String::new())
        );
        assert_eq!(status.build_segments(60, "TERM").0, "session-name");
        assert_eq!(status.build_segments(80, "TERM").0, "session-name:2");
        let (medium, _) = status.build_segments(120, "TERM");
        assert_eq!(medium, "session-name  2:3");
        let (large, _) = status.build_segments(160, "TERM");
        assert!(large.contains("editor"));
        let (xlarge, xlarge_right) = status.build_segments(200, "TERM");
        assert!(xlarge.contains("editor"));
        assert!(xlarge_right.starts_with("host  "));
        let (xxlarge, xxlarge_right) = status.build_segments(240, "TERM");
        assert!(xxlarge.ends_with("topic"));
        assert!(xxlarge_right.starts_with("host  "));

        for (mode, label, notice) in [
            (StatusMode::Terminal, "T", None),
            (StatusMode::Waiting, "W", None),
            (StatusMode::Locked, "L", None),
            (StatusMode::Copy, "S", Some("SELECT")),
        ] {
            let area = Rect::new(0, 0, 80, 1);
            let mut buffer = Buffer::empty(area);
            StatusBar {
                theme: &theme,
                session_name: "session",
                window_index: 0,
                pane_index: 0,
                hostname: "host",
                mode,
                notice,
                pane_title: "",
                git_branch: None,
            }
            .render(area, &mut buffer);
            assert_eq!(buffer[(1, 0)].symbol(), label);
        }
    }

    #[test]
    fn terminal_grid_renders_visible_cells_copy_selection_and_out_of_bounds_space() {
        let mut emulator = TerminalEmulator::new(TerminalSize { cols: 2, rows: 1 });
        emulator.write_char('A');
        let theme = ThemePalette::default();
        let area = Rect::new(0, 0, 3, 2);
        let mut buffer = Buffer::empty(area);
        TerminalGrid {
            emulator: &emulator,
            theme: &theme,
            copy_mode: None,
        }
        .render(area, &mut buffer);
        assert_eq!(buffer[(0, 0)].symbol(), "A");
        assert_eq!(buffer[(2, 0)].symbol(), " ");
        assert_eq!(buffer[(0, 1)].symbol(), " ");

        let copy_mode = CopyMode {
            cursor_row: 0,
            cursor_col: 0,
            selection_anchor: Some((0, 0)),
            offset: 0,
            search_input: None,
            last_search: String::new(),
        };
        let mut copy_buffer = Buffer::empty(area);
        TerminalGrid {
            emulator: &emulator,
            theme: &theme,
            copy_mode: Some(&copy_mode),
        }
        .render(area, &mut copy_buffer);
        assert_eq!(copy_buffer[(0, 0)].symbol(), "A");
        assert_eq!(copy_buffer[(2, 0)].symbol(), " ");
    }

    #[test]
    fn copy_mode_scroll_offset_tracks_cursor_and_clamps_small_viewports() {
        let mut mode = CopyMode {
            cursor_row: 10,
            cursor_col: 0,
            selection_anchor: None,
            offset: 0,
            search_input: None,
            last_search: String::new(),
        };
        mode.update_offset(100, 20);
        assert_eq!(mode.offset, 70);

        mode.cursor_row = 99;
        mode.offset = 0;
        mode.update_offset(100, 20);
        assert_eq!(mode.offset, 0);

        mode.cursor_row = 0;
        mode.offset = usize::MAX;
        mode.update_offset(100, 0);
        assert_eq!(mode.offset, 99);

        mode.update_offset(0, 0);
        assert_eq!(mode.offset, 0);
    }
}
