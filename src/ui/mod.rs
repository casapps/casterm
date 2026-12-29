//! UI layer: GUI, TUI, and CLI modes

pub mod cli;
#[cfg(feature = "gui")]
pub mod gui;
pub mod render_model;
pub mod tui;

use crate::config::Config;

/// UI mode enumeration
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMode {
    Gui,
    Tui,
    Cli,
    Server,
}

/// Runtime capabilities for UI detection
#[derive(Default)]
struct Capabilities {
    gui_supported: bool,
    tui_supported: bool,
    stdin_tty: bool,
    stdout_tty: bool,
    interactive_launch: bool,
    tui_requires_formatting: bool,
    machine_output_requested: bool,
    local_windows_session: bool,
    local_macos_session: bool,
    service_manager: bool,
}

#[derive(Default)]
struct RuntimeEnvironment {
    remote_shell: bool,
    display_available: bool,
    term_is_dumb: bool,
    ci: bool,
    no_color: bool,
}

impl Capabilities {
    fn detect() -> Self {
        use std::io::IsTerminal;

        Self {
            gui_supported: cfg!(feature = "gui"),
            tui_supported: cfg!(feature = "tui"),
            stdin_tty: std::io::stdin().is_terminal(),
            stdout_tty: std::io::stdout().is_terminal(),
            interactive_launch: std::io::stdin().is_terminal() || std::io::stdout().is_terminal(),
            tui_requires_formatting: true,
            machine_output_requested: false,
            #[cfg(windows)]
            local_windows_session: std::env::var("SESSIONNAME")
                .is_ok_and(|name| !name.eq_ignore_ascii_case("Services")),
            #[cfg(not(windows))]
            local_windows_session: false,
            #[cfg(target_os = "macos")]
            local_macos_session: std::env::var("__CFBundleIdentifier").is_ok()
                || std::env::var("TERM_PROGRAM").is_ok(),
            #[cfg(not(target_os = "macos"))]
            local_macos_session: false,
            service_manager: ["INVOCATION_ID", "RC_SVCNAME", "SVDIR", "S6_LOGGING"]
                .iter()
                .any(|name| std::env::var_os(name).is_some())
                || (cfg!(windows)
                    && std::env::var("SESSIONNAME")
                        .is_ok_and(|name| name.eq_ignore_ascii_case("Services"))),
        }
    }
}

/// Environment variable checker
struct Env;

impl Env {
    fn has(name: &str) -> bool {
        std::env::var(name).is_ok()
    }

    fn is(name: &str, value: &str) -> bool {
        std::env::var(name).map(|v| v == value).unwrap_or(false)
    }

    fn truthy(name: &str) -> bool {
        std::env::var(name)
            .map(|value| crate::config::is_truthy(&value))
            .unwrap_or(false)
    }
}

/// Detect the appropriate runtime mode from the user's client display setting
/// and the current process capabilities.
pub fn detect_ui_mode(config: &Config, has_cli_command: bool, native_request: bool) -> UiMode {
    let caps = Capabilities::detect();
    let env = RuntimeEnvironment {
        remote_shell: crate::platform::Platform::is_remote_session(),
        display_available: Env::has("WAYLAND_DISPLAY")
            || Env::has("DISPLAY")
            || caps.local_windows_session
            || caps.local_macos_session,
        term_is_dumb: Env::is("TERM", "dumb"),
        ci: Env::truthy("CI"),
        no_color: std::env::var("NO_COLOR").is_ok_and(|value| !value.is_empty()),
    };

    select_ui_mode(
        config.display.mode,
        &caps,
        &env,
        has_cli_command,
        native_request,
    )
}

/// Ensure an explicitly selected surface is available before its event loop
/// starts, preserving the requested mode instead of silently falling back.
pub fn ensure_mode_available(mode: UiMode) -> crate::support::error::Result<()> {
    use crate::support::error::CastermError;

    let caps = Capabilities::detect();
    match mode {
        UiMode::Gui if !caps.gui_supported => Err(CastermError::Gui("gui_unavailable".to_string())),
        UiMode::Gui if !crate::platform::Platform::has_display() => Err(CastermError::Gui(
            "gui_unavailable: no display is available".to_string(),
        )),
        UiMode::Tui
            if !caps.tui_supported
                || !caps.stdin_tty
                || !caps.stdout_tty
                || Env::is("TERM", "dumb") =>
        {
            Err(CastermError::Tui(
                "TUI requires an interactive terminal and a non-dumb TERM".to_string(),
            ))
        }
        _ => Ok(()),
    }
}

fn select_ui_mode(
    display_mode: crate::config::DisplayMode,
    caps: &Capabilities,
    env: &RuntimeEnvironment,
    has_cli_command: bool,
    _native_request: bool,
) -> UiMode {
    if caps.service_manager {
        return UiMode::Server;
    }

    if has_cli_command {
        return UiMode::Cli;
    }

    if display_mode == crate::config::DisplayMode::Auto
        && env.display_available
        && !caps.gui_supported
    {
        if caps.tui_supported && caps.stdin_tty && caps.stdout_tty && !env.term_is_dumb {
            return UiMode::Tui;
        }
        if caps.stdin_tty && caps.stdout_tty && env.term_is_dumb {
            return UiMode::Cli;
        }
        return UiMode::Server;
    }

    match display_mode {
        crate::config::DisplayMode::Gui => return UiMode::Gui,
        crate::config::DisplayMode::Tui => return UiMode::Tui,
        crate::config::DisplayMode::Auto => {}
    }

    if !caps.stdin_tty && !caps.stdout_tty && !env.display_available {
        return UiMode::Server;
    }

    if caps.gui_supported
        && !env.remote_shell
        && env.display_available
        && caps.interactive_launch
        && !env.term_is_dumb
    {
        return UiMode::Gui;
    }

    let plain_or_noninteractive = !caps.stdin_tty
        || !caps.stdout_tty
        || env.term_is_dumb
        || env.ci
        || (env.no_color && caps.tui_requires_formatting)
        || caps.machine_output_requested;

    if caps.tui_supported && !plain_or_noninteractive {
        return UiMode::Tui;
    }

    UiMode::Cli
}

#[cfg(test)]
mod runtime_detection_tests {
    use super::{Capabilities, RuntimeEnvironment, UiMode, select_ui_mode};
    use crate::config::DisplayMode;

    fn interactive_caps() -> Capabilities {
        Capabilities {
            gui_supported: true,
            tui_supported: true,
            stdin_tty: true,
            stdout_tty: true,
            interactive_launch: true,
            tui_requires_formatting: true,
            ..Capabilities::default()
        }
    }

    #[test]
    fn service_manager_selection_precedes_a_forced_display_mode() {
        let caps = Capabilities {
            service_manager: true,
            ..interactive_caps()
        };

        assert_eq!(
            select_ui_mode(
                DisplayMode::Gui,
                &caps,
                &RuntimeEnvironment::default(),
                false,
                true,
            ),
            UiMode::Server
        );
    }

    #[test]
    fn no_terminal_display_or_command_selects_the_server() {
        let caps = Capabilities {
            gui_supported: true,
            tui_supported: true,
            ..Capabilities::default()
        };

        assert_eq!(
            select_ui_mode(
                DisplayMode::Auto,
                &caps,
                &RuntimeEnvironment::default(),
                false,
                false,
            ),
            UiMode::Server
        );
    }

    #[test]
    fn a_command_without_an_interactive_surface_uses_cli() {
        let caps = Capabilities::default();

        assert_eq!(
            select_ui_mode(
                DisplayMode::Auto,
                &caps,
                &RuntimeEnvironment::default(),
                true,
                false,
            ),
            UiMode::Cli
        );
    }

    #[test]
    fn command_request_precedes_forced_display_preferences() {
        let caps = interactive_caps();
        let env = RuntimeEnvironment::default();

        assert_eq!(
            select_ui_mode(DisplayMode::Gui, &caps, &env, true, true),
            UiMode::Cli
        );
        assert_eq!(
            select_ui_mode(DisplayMode::Tui, &caps, &env, true, true),
            UiMode::Cli
        );
    }

    #[test]
    fn automatic_gui_is_blocked_in_remote_shell_and_dumb_terminal_uses_cli() {
        let mut env = RuntimeEnvironment {
            display_available: true,
            ..RuntimeEnvironment::default()
        };
        let caps = interactive_caps();
        env.remote_shell = true;
        assert_eq!(
            select_ui_mode(DisplayMode::Auto, &caps, &env, false, false),
            UiMode::Tui
        );

        env.remote_shell = false;
        env.term_is_dumb = true;
        assert_eq!(
            select_ui_mode(DisplayMode::Auto, &caps, &env, false, false),
            UiMode::Cli
        );
    }

    #[test]
    fn automatic_display_without_gui_uses_interactive_tui() {
        let caps = Capabilities {
            gui_supported: false,
            tui_supported: true,
            stdin_tty: true,
            stdout_tty: true,
            interactive_launch: true,
            ..Capabilities::default()
        };
        let env = RuntimeEnvironment {
            display_available: true,
            ..RuntimeEnvironment::default()
        };

        assert_eq!(
            select_ui_mode(DisplayMode::Auto, &caps, &env, false, false),
            UiMode::Tui
        );
    }

    #[test]
    fn automatic_display_without_gui_uses_cli_for_dumb_terminal() {
        let caps = Capabilities {
            gui_supported: false,
            tui_supported: true,
            stdin_tty: true,
            stdout_tty: true,
            interactive_launch: true,
            ..Capabilities::default()
        };
        let env = RuntimeEnvironment {
            display_available: true,
            term_is_dumb: true,
            ..RuntimeEnvironment::default()
        };

        assert_eq!(
            select_ui_mode(DisplayMode::Auto, &caps, &env, false, false),
            UiMode::Cli
        );
    }

    #[test]
    fn automatic_display_without_gui_or_terminal_selects_server() {
        let caps = Capabilities {
            gui_supported: false,
            ..Capabilities::default()
        };
        let env = RuntimeEnvironment {
            display_available: true,
            ..RuntimeEnvironment::default()
        };

        assert_eq!(
            select_ui_mode(DisplayMode::Auto, &caps, &env, false, false),
            UiMode::Server
        );
    }

    #[test]
    fn explicit_display_preferences_override_automatic_detection() {
        let caps = Capabilities::default();
        let env = RuntimeEnvironment::default();

        assert_eq!(
            select_ui_mode(DisplayMode::Gui, &caps, &env, false, false),
            UiMode::Gui
        );
        assert_eq!(
            select_ui_mode(DisplayMode::Tui, &caps, &env, false, false),
            UiMode::Tui
        );
    }

    #[cfg(not(feature = "gui"))]
    #[test]
    fn forced_gui_mode_reports_unavailable_without_gui_feature() {
        let error = super::ensure_mode_available(UiMode::Gui).unwrap_err();
        assert!(error.to_string().contains("gui_unavailable"));
    }
}
