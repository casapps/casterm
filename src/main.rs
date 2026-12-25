//! CASTERM - Modern terminal emulator, multiplexer, and connection manager

mod app;
mod assets;
pub mod config;
mod platform;
mod server;
mod state;
mod support;
mod ui;

use clap::Parser;
use tracing::Level;
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::support::error::Result;
use crate::ui::UiMode;

/// Build metadata
pub mod build_info {
    /// Const-compatible `Option::unwrap_or` for `&'static str`
    const fn str_or(opt: Option<&'static str>, default: &'static str) -> &'static str {
        match opt {
            Some(s) => s,
            None => default,
        }
    }

    pub const VERSION: &str = str_or(option_env!("APP_VERSION"), env!("CARGO_PKG_VERSION"));
    pub const OFFICIAL_SITE: &str = str_or(option_env!("APP_OFFICIAL_SITE"), "");
    pub const COMMIT_ID: &str = str_or(option_env!("APP_COMMIT_ID"), "unknown");
    pub const BUILD_EPOCH: &str = str_or(option_env!("APP_BUILD_EPOCH"), "0");
}

#[derive(Parser, Debug)]
#[command(
    name = "casterm",
    version = build_info::VERSION,
    about = "Modern terminal emulator, multiplexer, and connection manager",
    long_about = None
)]
struct Cli {
    /// Optional persona command (`serve` starts the embedded server)
    #[arg(value_name = "PERSONA")]
    persona: Option<String>,

    /// Start the embedded web server
    #[arg(long, alias = "serve")]
    server: bool,

    /// Enable debug output
    #[arg(long)]
    debug: bool,

    /// Runtime posture: production, development, or debug
    #[arg(long, value_name = "MODE")]
    mode: Option<String>,

    /// Color output mode
    #[arg(long, value_name = "WHEN", default_value = "auto", value_parser = parse_color_mode)]
    color: ColorMode,

    /// Force UI mode
    #[arg(long, value_name = "MODE")]
    ui: Option<UiModeArg>,

    /// Configuration file path
    #[arg(short, long, value_name = "FILE")]
    config: Option<std::path::PathBuf>,

    /// Override the server listen port
    #[arg(long, value_name = "PORT")]
    port: Option<String>,

    /// Override the server listen address
    #[arg(long, value_name = "ADDRESS")]
    address: Option<String>,

    /// Command to execute
    #[arg(short = 'e', long, value_name = "CMD")]
    command: Option<String>,

    /// Working directory
    #[arg(short = 'd', long, value_name = "DIR")]
    directory: Option<std::path::PathBuf>,

    /// Session name to create or attach
    #[arg(short, long, value_name = "NAME")]
    session: Option<String>,

    /// Attach to existing session
    #[arg(short, long)]
    attach: bool,

    /// Detach other clients when attaching
    #[arg(short = 'D', long)]
    detach_others: bool,

    /// Read-only attach
    #[arg(long)]
    readonly: bool,

    /// Skip restoring a saved session; always start fresh
    #[arg(long)]
    no_restore: bool,

    /// Connect the starting pane over SSH instead of a local shell
    /// (`user@host` or `user@host:port`); authenticates via ssh-agent,
    /// matching a plain `ssh user@host` invocation with no `-i`/`-o`
    #[arg(long, value_name = "USER@HOST[:PORT]")]
    ssh: Option<String>,

    /// Connect the starting pane to a serial device instead of a local
    /// shell or SSH (device path, e.g. `/dev/ttyUSB0` or `COM3`; optionally
    /// `device@baud`, e.g. `/dev/ttyUSB0@9600` — defaults to 115200 8N1)
    #[arg(long, value_name = "DEVICE[@BAUD]")]
    serial: Option<String>,

    /// List all built-in theme names and exit
    #[arg(long)]
    list_themes: bool,
}

/// Parse the `--ssh user@host[:port]` flag into an `SshConfig`, defaulting
/// to ssh-agent authentication (the CLI has no flags yet for choosing a
/// password/key/jump-host from the command line — see `TODO.AI.md`).
fn parse_ssh_target(spec: &str) -> Result<app::ssh::SshConfig> {
    let (username, host_port) = spec.split_once('@').ok_or_else(|| {
        crate::support::error::CastermError::Config(format!(
            "--ssh expects user@host[:port], got {spec:?}"
        ))
    })?;
    let (host, port) = match host_port.rsplit_once(':') {
        Some((host, port_str)) => {
            let port: u16 = port_str.parse().map_err(|_| {
                crate::support::error::CastermError::Config(format!(
                    "--ssh has an invalid port: {port_str:?}"
                ))
            })?;
            (host.to_string(), port)
        }
        None => (host_port.to_string(), 22),
    };
    if username.is_empty() || host.is_empty() {
        return Err(crate::support::error::CastermError::Config(format!(
            "--ssh expects user@host[:port], got {spec:?}"
        )));
    }
    let config = app::ssh::SshConfig {
        id: app::ssh::ConnectionId::next(),
        name: spec.to_string(),
        host,
        port,
        username: username.to_string(),
        auth: app::ssh::AuthMethod::Agent,
        ..Default::default()
    };
    app::ssh::validate(&config)?;
    tracing::info!(
        target = app::ssh::connection_url(&config),
        "SSH target parsed"
    );
    Ok(config)
}

/// Parse the `--serial device[@baud]` flag into a `SerialConfig`, defaulting
/// to 115200 8N1 (the CLI has no flags yet for choosing data/parity/stop
/// bits or flow control from the command line — see `TODO.AI.md`).
fn parse_serial_target(spec: &str) -> Result<app::serial::SerialConfig> {
    let (device, baud_rate) = match spec.rsplit_once('@') {
        Some((device, baud_str)) => {
            let baud: u32 = baud_str.parse().map_err(|_| {
                crate::support::error::CastermError::Config(format!(
                    "--serial has an invalid baud rate: {baud_str:?}"
                ))
            })?;
            (device.to_string(), baud)
        }
        None => (spec.to_string(), 115200),
    };
    if device.is_empty() {
        return Err(crate::support::error::CastermError::Config(format!(
            "--serial expects device[@baud], got {spec:?}"
        )));
    }
    let config = app::serial::SerialConfig {
        id: app::serial::SerialId::next(),
        name: spec.to_string(),
        device,
        baud_rate,
        ..Default::default()
    };
    app::serial::validate(&config)?;
    Ok(config)
}

#[derive(Clone, Debug, Default)]
enum ColorMode {
    #[default]
    Auto,
    On,
    Off,
}

fn parse_color_mode(value: &str) -> std::result::Result<ColorMode, String> {
    match value.to_ascii_lowercase().as_str() {
        "auto" => Ok(ColorMode::Auto),
        value => crate::config::parse_bool(value, false)
            .map(|enabled| {
                if enabled {
                    ColorMode::On
                } else {
                    ColorMode::Off
                }
            })
            .map_err(|_| format!("invalid color mode {value:?}; use auto, on, or off")),
    }
}

#[derive(Clone, Debug, clap::ValueEnum)]
enum UiModeArg {
    Gui,
    Tui,
    Cli,
}

/// Apply the `--color` flag by setting the standard color-control env vars
/// that downstream terminal/formatting crates (tracing-subscriber, crossterm,
/// ratatui) honor. `Auto` leaves the environment untouched (NO_COLOR/terminal
/// detection stays in control); `On`/`Off` apply the requested preference.
fn apply_color_mode(mode: &ColorMode) {
    match mode {
        ColorMode::Auto => {}
        ColorMode::On => {
            use std::io::IsTerminal;
            if std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
                && std::io::stdout().is_terminal()
            {
                std::env::set_var("CLICOLOR_FORCE", "1");
            }
        }
        ColorMode::Off => {
            std::env::remove_var("CLICOLOR_FORCE");
            std::env::set_var("NO_COLOR", "1");
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let mode = resolve_runtime_mode(cli.mode.as_deref());
    let debug = cli.debug
        || std::env::var("DEBUG")
            .map(|value| crate::config::parse_bool_or_default("DEBUG", &value, mode == "debug"))
            .unwrap_or(mode == "debug");

    if cli.server || matches!(cli.persona.as_deref(), Some("serve" | "server")) || mode == "server"
    {
        apply_color_mode(&cli.color);
        let filter = if debug {
            EnvFilter::new(Level::DEBUG.to_string())
        } else {
            EnvFilter::from_default_env().add_directive(Level::INFO.into())
        };
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .init();
        return server::run(
            cli.config.as_deref(),
            cli.port.as_deref(),
            cli.address.as_deref(),
        )
        .await;
    }

    if let Some(persona) = cli.persona.as_deref() {
        if !matches!(persona, "gui" | "tui" | "cli") {
            return Err(crate::support::error::CastermError::Config(format!(
                "unknown runtime persona: {persona}"
            )));
        }
    }

    if cli.list_themes {
        let mut names = assets::list_themes();
        names.sort();
        for name in names {
            println!("{name}");
        }
        return Ok(());
    }

    apply_color_mode(&cli.color);

    // Initialize logging
    let filter = if debug {
        EnvFilter::new(Level::DEBUG.to_string())
    } else {
        EnvFilter::from_default_env().add_directive(Level::INFO.into())
    };

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    // Load configuration
    let config = Config::load(cli.config.as_deref())?;

    // Detect UI mode
    let ui_mode = match cli.ui {
        Some(UiModeArg::Gui) => UiMode::Gui,
        Some(UiModeArg::Tui) => UiMode::Tui,
        Some(UiModeArg::Cli) => UiMode::Cli,
        None => match cli.persona.as_deref() {
            Some("gui") => UiMode::Gui,
            Some("tui") => UiMode::Tui,
            Some("cli") => UiMode::Cli,
            _ => ui::detect_ui_mode(&config),
        },
    };

    tracing::info!(
        version = build_info::VERSION,
        commit = build_info::COMMIT_ID,
        mode = ?ui_mode,
        "Starting casterm"
    );

    let ssh_target = cli.ssh.as_deref().map(parse_ssh_target).transpose()?;
    let serial_target = cli.serial.as_deref().map(parse_serial_target).transpose()?;

    // Run in detected mode
    match ui_mode {
        UiMode::Gui => ui::gui::run(&config, &cli.command, cli.directory.as_deref()),
        UiMode::Tui => ui::tui::run(
            &config,
            &cli.command,
            cli.directory.as_deref(),
            cli.session.as_deref(),
            !cli.no_restore,
            ssh_target,
            serial_target,
        ),
        UiMode::Cli => ui::cli::run(&config, &cli.command, cli.directory.as_deref()),
    }
}

fn resolve_runtime_mode(cli_mode: Option<&str>) -> String {
    let requested = cli_mode
        .map(str::to_owned)
        .or_else(|| std::env::var("MODE").ok())
        .unwrap_or_else(|| "production".into())
        .to_ascii_lowercase();
    match requested.as_str() {
        "prod" | "production" => "production".into(),
        "dev" | "devel" | "development" => "development".into(),
        "debug" => requested,
        _ => {
            tracing::warn!(setting = "MODE", "ignoring invalid runtime mode");
            "production".into()
        }
    }
}

#[cfg(test)]
mod runtime_mode_tests {
    use super::resolve_runtime_mode;

    #[test]
    fn accepts_runtime_postures_and_rejects_server_as_a_mode() {
        assert_eq!(resolve_runtime_mode(Some("prod")), "production");
        assert_eq!(resolve_runtime_mode(Some("devel")), "development");
        assert_eq!(resolve_runtime_mode(Some("debug")), "debug");
        assert_eq!(resolve_runtime_mode(Some("server")), "production");
    }
}
