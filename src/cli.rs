//! Command parsing and dispatch for CASTERM's native and server surfaces.

use clap::{CommandFactory, Parser};
use clap_complete::{Shell, generate};
use std::io::Write;
use tracing::Level;
use tracing_subscriber::{EnvFilter, prelude::*};

use crate::app::instance_service::InstanceService;
use crate::config::Config;
use crate::support::error::Result;
use crate::ui::UiMode;
use crate::{app, assets, build_info, server, state, ui};

#[derive(Parser, Debug)]
#[command(
    name = "casterm",
    version = build_info::VERSION,
    about = "Modern terminal emulator, multiplexer, and connection manager",
    long_about = None
)]
pub(crate) struct Cli {
    /// Print shell integration help or completions
    #[arg(long, num_args = 1..=2, value_name = "COMMAND", allow_hyphen_values = true)]
    shell: Option<Vec<String>>,

    /// Run the server as this scope; headless starts default to user scope
    #[arg(long, value_enum, value_name = "SCOPE")]
    server: Option<ServerScope>,

    /// Show the running server's health and exit
    #[arg(long)]
    status: bool,

    /// Enable debug output
    #[arg(long)]
    debug: bool,

    /// Runtime posture: production, development, or debug
    #[arg(long, value_name = "MODE")]
    mode: Option<String>,

    /// Color output mode
    #[arg(long, value_name = "WHEN", default_value = "auto", value_parser = parse_color_mode)]
    color: ColorMode,

    /// Configuration file path
    #[arg(short, long, value_name = "FILE")]
    config: Option<std::path::PathBuf>,

    /// Override the server listen port
    #[arg(long, value_name = "PORT")]
    port: Option<String>,

    /// Override the server listen address
    #[arg(long, value_name = "ADDRESS")]
    address: Option<String>,

    /// Override the server URL path prefix
    #[arg(long, value_name = "PATH")]
    baseurl: Option<String>,

    /// PID file path for the server process
    #[arg(long, value_name = "FILE")]
    pid: Option<std::path::PathBuf>,

    /// Command to execute
    #[arg(short = 'e', long, value_name = "CMD")]
    command: Option<String>,

    /// Working directory
    #[arg(short = 'd', long, value_name = "DIR")]
    directory: Option<std::path::PathBuf>,

    /// Select or name a local instance socket
    #[arg(long, value_name = "NAME")]
    socket: Option<String>,

    /// Select a workspace within the current instance
    #[arg(long, value_name = "NAME")]
    workspace: Option<String>,

    /// Select a pane within the current workspace
    #[arg(long, value_name = "NAME")]
    pane: Option<String>,

    /// List the current user's named instances and exit
    #[arg(long)]
    list_instances: bool,

    /// Create a named instance and exit; --socket supplies its name
    #[arg(long)]
    new_instance: bool,

    /// Close the instance selected by --socket and exit
    #[arg(long)]
    close_instance: bool,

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

    #[command(subcommand)]
    action: Option<CliAction>,

    /// Internal entrypoint for a detached named instance host
    #[arg(long, value_name = "NAME", hide = true)]
    instance_host: Option<String>,

    /// Internal restore override for a detached named instance host
    #[arg(long, hide = true, conflicts_with = "fresh_instance")]
    restore_instance: bool,

    /// Internal fresh-start override for a detached named instance host
    #[arg(long, hide = true)]
    fresh_instance: bool,

    /// Internal inherited channel for the system web child
    #[arg(long, value_name = "FD", hide = true)]
    web_child_ipc_fd: Option<i32>,

    /// Internal inherited listener for the system web child
    #[arg(long, value_name = "FD", hide = true)]
    web_child_listener_fd: Option<i32>,

    /// Internal inherited channel for a user-scoped relay
    #[arg(long, value_name = "FD", hide = true)]
    relay_ipc_fd: Option<i32>,

    /// Internal inherited channel handle for a user-scoped Windows relay
    #[arg(long, value_name = "HANDLE", hide = true)]
    relay_ipc_handle: Option<usize>,

    /// Internal inherited channel handle for the Windows system web child
    #[arg(long, value_name = "HANDLE", hide = true)]
    web_child_ipc_handle: Option<usize>,

    /// Internal inherited listener socket for the Windows system web child
    #[arg(long, value_name = "SOCKET", hide = true)]
    web_child_listener_socket: Option<usize>,
}

#[derive(clap::Subcommand, Debug)]
enum CliAction {
    /// Manage the current system user's web token
    Token {
        #[command(subcommand)]
        action: TokenAction,
    },
}

#[derive(clap::Subcommand, Debug)]
enum TokenAction {
    /// Rotate the token and save it to the private user.token file
    Rotate,
}

impl Cli {
    fn has_native_request(&self) -> bool {
        self.command.is_some()
            || self.directory.is_some()
            || self.socket.is_some()
            || self.workspace.is_some()
            || self.pane.is_some()
            || self.session.is_some()
            || self.attach
            || self.detach_others
            || self.readonly
            || self.ssh.is_some()
            || self.serial.is_some()
    }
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
enum ServerScope {
    User,
    System,
}

/// Resolve ANSI output without mutating process environment state.
fn color_enabled(mode: &ColorMode) -> bool {
    use std::io::IsTerminal;

    if !std::io::stdout().is_terminal() {
        return false;
    }
    if std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        return false;
    }
    match mode {
        ColorMode::Off => false,
        ColorMode::On => true,
        ColorMode::Auto => std::env::var("TERM").as_deref() != Ok("dumb"),
    }
}

fn detected_shell(shell_path: Option<&str>) -> String {
    shell_path
        .and_then(|path| std::path::Path::new(path).file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "bash".into())
}

fn status_output(health: &serde_json::Value) -> Result<String> {
    let status = health
        .get("status")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            crate::support::error::CastermError::Config(
                "server health response has no status".to_owned(),
            )
        })?;
    if status != "healthy" {
        let detail = health
            .get("maintenance")
            .and_then(|value| value.get("message"))
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                health
                    .get("degraded_reasons")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|values| values.first())
                    .and_then(serde_json::Value::as_str)
            })
            .unwrap_or(status);
        return Err(crate::support::error::CastermError::Config(format!(
            "server is {status}: {detail}"
        )));
    }
    let version = health
        .get("version")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    Ok(format!("CASTERM is healthy (version {version})"))
}

fn shell_output(
    arguments: &[String],
    binary_name: &str,
    detected: &str,
) -> std::result::Result<String, (i32, String)> {
    let Some(action) = arguments.first().map(String::as_str) else {
        return Err((2, "Usage: --shell {completions,init,--help} [SHELL]".into()));
    };
    if action == "--help" {
        return Ok("Shell integration commands:\n\n  completions [SHELL]   Print shell completion script\n                        Auto-detects shell if SHELL omitted\n                        Supported: bash, zsh, fish, powershell, pwsh (sh, dash and ksh have no programmable completion: exit 2)\n\n  init [SHELL]          Print shell init command for eval\n                        Auto-detects shell if SHELL omitted\n\nUsage:\n  eval \"$(casterm --shell init)\"\n".into());
    }
    if !matches!(action, "completions" | "init") || arguments.len() > 2 {
        return Err((2, "Usage: --shell {completions,init,--help} [SHELL]".into()));
    }
    let shell = arguments.get(1).map(String::as_str).unwrap_or(detected);
    let shell_kind = match shell {
        "bash" => Shell::Bash,
        "zsh" => Shell::Zsh,
        "fish" => Shell::Fish,
        "powershell" | "pwsh" => Shell::PowerShell,
        "sh" | "dash" | "ksh" if action == "init" => {
            return Ok(format!("# {shell} has no programmable completions.\n"));
        }
        "sh" | "dash" | "ksh" => {
            return Err((2, format!("{shell} has no programmable completions")));
        }
        _ => return Err((2, format!("Unsupported shell: {shell}"))),
    };
    if action == "init" {
        let command = match shell {
            "bash" | "zsh" => format!(
                "source <({} --shell completions {shell})\n",
                quote_posix(binary_name)
            ),
            "fish" => format!(
                "{} --shell completions fish | source\n",
                quote_posix(binary_name)
            ),
            _ => format!(
                "Invoke-Expression (& {} --shell completions {shell} | Out-String)\n",
                quote_powershell(binary_name)
            ),
        };
        return Ok(command);
    }
    let mut command = Cli::command();
    let mut output = Vec::new();
    generate(shell_kind, &mut command, binary_name, &mut output);
    String::from_utf8(output).map_err(|_| (74, "Completion output was not valid UTF-8".into()))
}

fn quote_posix(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn quote_powershell(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub(crate) async fn run(
    cli: Cli,
    cancel: tokio_util::sync::CancellationToken,
    ready: Option<tokio::sync::oneshot::Sender<std::net::SocketAddr>>,
) -> Result<()> {
    if let Some(arguments) = cli.shell.as_deref() {
        let binary_name = std::env::current_exe()?
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "casterm".into());
        let output = match shell_output(
            arguments,
            &binary_name,
            &detected_shell(std::env::var("SHELL").ok().as_deref()),
        ) {
            Ok(output) => output,
            Err((code, message)) => {
                eprintln!("{message}");
                std::process::exit(code);
            }
        };
        std::io::stdout().write_all(output.as_bytes())?;
        return Ok(());
    }
    if cli.status {
        let health = app::instance_socket::registry_status()?;
        println!("{}", status_output(&health)?);
        return Ok(());
    }
    if let Some(CliAction::Token {
        action: TokenAction::Rotate,
    }) = cli.action
    {
        rotate_system_user_token()?;
        return Ok(());
    }
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| {
            crate::support::error::CastermError::Config(
                "failed to install the AWS-LC TLS provider".to_string(),
            )
        })?;

    if let Some(fd) = cli.relay_ipc_fd {
        if cli.server.is_some()
            || cli.web_child_ipc_fd.is_some()
            || cli.web_child_listener_fd.is_some()
            || cli.web_child_ipc_handle.is_some()
            || cli.web_child_listener_socket.is_some()
            || cli.relay_ipc_handle.is_some()
            || cli.has_native_request()
            || cli.list_instances
            || cli.new_instance
            || cli.close_instance
            || cli.list_themes
            || cli.instance_host.is_some()
            || cli.restore_instance
            || cli.fresh_instance
        {
            return Err(crate::support::error::CastermError::Config(
                "relay entrypoint cannot be combined with another runtime action".into(),
            ));
        }
        #[cfg(unix)]
        {
            return app::relay::run_relay_from_inherited_fd(fd);
        }
        #[cfg(not(unix))]
        {
            let _ = fd;
            return Err(crate::support::error::CastermError::Config(
                "inherited relay handles are unavailable on this platform".into(),
            ));
        }
    }

    if let Some(handle) = cli.relay_ipc_handle {
        if cli.server.is_some()
            || cli.web_child_ipc_fd.is_some()
            || cli.web_child_listener_fd.is_some()
            || cli.web_child_ipc_handle.is_some()
            || cli.web_child_listener_socket.is_some()
            || cli.relay_ipc_fd.is_some()
            || cli.has_native_request()
            || cli.list_instances
            || cli.new_instance
            || cli.close_instance
            || cli.list_themes
            || cli.instance_host.is_some()
            || cli.restore_instance
            || cli.fresh_instance
        {
            return Err(crate::support::error::CastermError::Config(
                "relay entrypoint cannot be combined with another runtime action".into(),
            ));
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::RawHandle;
            return app::relay::run_relay_from_inherited_handle(handle as RawHandle);
        }
        #[cfg(not(windows))]
        {
            let _ = handle;
            return Err(crate::support::error::CastermError::Config(
                "inherited relay handles are unavailable on this platform".into(),
            ));
        }
    }

    let mode = resolve_runtime_mode(cli.mode.as_deref());
    let debug = cli.debug
        || std::env::var("DEBUG")
            .map(|value| crate::config::parse_bool_or_default("DEBUG", &value, mode == "debug"))
            .unwrap_or(mode == "debug");

    if cli.web_child_ipc_fd.is_some()
        || cli.web_child_listener_fd.is_some()
        || cli.web_child_ipc_handle.is_some()
        || cli.web_child_listener_socket.is_some()
    {
        #[cfg(unix)]
        let ipc_fd = cli.web_child_ipc_fd.ok_or_else(|| {
            crate::support::error::CastermError::Config(
                "web child requires both inherited descriptors".into(),
            )
        })?;
        #[cfg(unix)]
        let listener_fd = cli.web_child_listener_fd.ok_or_else(|| {
            crate::support::error::CastermError::Config(
                "web child requires both inherited descriptors".into(),
            )
        })?;
        if cli.server.is_some()
            || cli.instance_host.is_some()
            || cli.relay_ipc_fd.is_some()
            || cli.relay_ipc_handle.is_some()
            || cli.has_native_request()
            || cli.list_instances
            || cli.new_instance
            || cli.close_instance
            || cli.list_themes
            || cli.restore_instance
            || cli.fresh_instance
        {
            return Err(crate::support::error::CastermError::Config(
                "web child entrypoint cannot be combined with another runtime action".into(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::fd::FromRawFd;
            let broker = app::broker_ipc::BrokerClient::from_inherited_fd(ipc_fd)?;
            let listener = unsafe { std::net::TcpListener::from_raw_fd(listener_fd) };
            return server::run_web_child(
                broker,
                listener,
                cli.config.as_deref(),
                cli.port.as_deref(),
                cli.address.as_deref(),
                cli.baseurl.as_deref(),
                debug,
            )
            .await;
        }
        #[cfg(windows)]
        {
            if cli.web_child_ipc_fd.is_some() || cli.web_child_listener_fd.is_some() {
                return Err(crate::support::error::CastermError::Config(
                    "Windows web child requires inherited HANDLE and SOCKET values".into(),
                ));
            }
            use std::os::windows::io::{FromRawHandle, FromRawSocket};
            let ipc_handle = cli.web_child_ipc_handle.ok_or_else(|| {
                crate::support::error::CastermError::Config(
                    "web child requires both inherited handles".into(),
                )
            })?;
            let listener_socket = cli.web_child_listener_socket.ok_or_else(|| {
                crate::support::error::CastermError::Config(
                    "web child requires both inherited handles".into(),
                )
            })?;
            let broker = app::broker_ipc::BrokerClient::from_inherited_handle(
                ipc_handle as std::os::windows::io::RawHandle,
            )?;
            let listener = unsafe {
                std::net::TcpListener::from_raw_socket(
                    listener_socket as std::os::windows::io::RawSocket,
                )
            };
            return server::run_web_child(
                broker,
                listener,
                cli.config.as_deref(),
                cli.port.as_deref(),
                cli.address.as_deref(),
                cli.baseurl.as_deref(),
                debug,
            )
            .await;
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (
                &cli.web_child_ipc_fd,
                &cli.web_child_listener_fd,
                &cli.web_child_ipc_handle,
                &cli.web_child_listener_socket,
            );
            return Err(crate::support::error::CastermError::Config(
                "inherited web-child handles are unavailable on this platform".into(),
            ));
        }
    }
    if let Some(scope) = cli.server.as_ref() {
        let filter = if debug {
            EnvFilter::new(Level::DEBUG.to_string())
        } else {
            EnvFilter::from_default_env().add_directive(Level::INFO.into())
        };
        tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(false)
                    .with_ansi(color_enabled(&cli.color)),
            )
            .with(server::LokiTracingLayer)
            .init();
        return server::run(
            server::ServerLaunchOptions {
                persona: match scope {
                    ServerScope::User => server::ServerPersona::User,
                    ServerScope::System => server::ServerPersona::System,
                },
                config_path: cli.config.as_deref(),
                port: cli.port.as_deref(),
                address: cli.address.as_deref(),
                baseurl: cli.baseurl.as_deref(),
                pid_file: cli.pid.as_deref(),
                debug_enabled: debug,
            },
            cancel.clone(),
            ready,
        )
        .await;
    }

    if cli.port.is_some() || cli.address.is_some() || cli.baseurl.is_some() || cli.pid.is_some() {
        return server::run(
            server::ServerLaunchOptions {
                persona: server::ServerPersona::User,
                config_path: cli.config.as_deref(),
                port: cli.port.as_deref(),
                address: cli.address.as_deref(),
                baseurl: cli.baseurl.as_deref(),
                pid_file: cli.pid.as_deref(),
                debug_enabled: debug,
            },
            cancel.clone(),
            ready,
        )
        .await;
    }

    if cli.list_themes {
        let mut names = assets::list_themes();
        names.sort();
        for name in names {
            println!("{name}");
        }
        return Ok(());
    }

    // Initialize logging
    let filter = if debug {
        EnvFilter::new(Level::DEBUG.to_string())
    } else {
        EnvFilter::from_default_env().add_directive(Level::INFO.into())
    };

    tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_target(false)
                .with_ansi(color_enabled(&cli.color)),
        )
        .init();

    // Load configuration
    let mut config = Config::load(cli.config.as_deref())?;
    let (system_token, created) =
        app::system_token::load_or_create_with_status(&Config::config_dir())?;
    if created {
        app::system_token::schedule_enrollment(system_token);
    }

    if cli.list_instances || cli.new_instance || cli.close_instance {
        if cli.list_instances as u8 + cli.new_instance as u8 + cli.close_instance as u8 > 1 {
            return Err(crate::support::error::CastermError::Config(
                "instance list, create, and close actions are mutually exclusive".to_string(),
            ));
        }
        let service = app::instance_service::CurrentUserInstanceService::for_current_user()?;
        if cli.list_instances {
            for record in service.list()? {
                println!(
                    "{}\t{}\t{}",
                    record.name,
                    record.state.as_label(),
                    record.title
                );
            }
        } else if cli.new_instance {
            let has_saved_sessions = {
                let saved_sessions = state::StateManager::new()?;
                saved_sessions.list_sessions().next().is_some()
            };
            let restore = ui::tui::resolve_restore_policy(
                config.multiplexer.restore_sessions,
                has_saved_sessions,
                ui::tui::ask_restore,
            )?;
            let record = service.create_with_restore(cli.socket.as_deref(), restore)?;
            println!("{}", record.name);
        } else if let Some(name) = cli.socket.as_deref() {
            service.close(name)?;
        } else {
            return Err(crate::support::error::CastermError::Config(
                "--close-instance requires --socket NAME".to_string(),
            ));
        }
        return Ok(());
    }

    if let Some(name) = cli.instance_host.as_deref() {
        if cli.server.is_some() || cli.command.is_some() || cli.session.is_some() {
            return Err(crate::support::error::CastermError::Config(
                "--instance-host cannot be combined with other runtime actions".to_string(),
            ));
        }
        let restore = if cli.restore_instance {
            Some(true)
        } else if cli.fresh_instance {
            Some(false)
        } else {
            None
        };
        return app::instance_host::run(&config, name, restore);
    }

    // Detect UI mode
    let ui_mode = ui::detect_ui_mode(&config, cli.command.is_some(), cli.has_native_request());
    ui::ensure_mode_available(ui_mode)?;

    if config.theme.mode == crate::config::ThemeMode::Auto {
        config.theme.mode = crate::config::detect_terminal_background()
            .unwrap_or(crate::config::detect_system_theme().await);
    }

    tracing::info!(
        version = build_info::VERSION,
        commit = build_info::COMMIT_ID,
        mode = ?ui_mode,
        "Starting casterm"
    );

    let ssh_target = cli.ssh.as_deref().map(parse_ssh_target).transpose()?;
    let serial_target = cli.serial.as_deref().map(parse_serial_target).transpose()?;

    match ui_mode {
        UiMode::Server => {
            return server::run(
                server::ServerLaunchOptions {
                    persona: server::ServerPersona::User,
                    config_path: cli.config.as_deref(),
                    port: cli.port.as_deref(),
                    address: cli.address.as_deref(),
                    baseurl: cli.baseurl.as_deref(),
                    pid_file: cli.pid.as_deref(),
                    debug_enabled: debug,
                },
                cancel.clone(),
                ready,
            )
            .await;
        }
        UiMode::Gui if cli.socket.is_some() || cli.workspace.is_some() || cli.pane.is_some() => {
            Err(crate::support::error::CastermError::Gui(
                "named instance selection is not available in this GUI surface".to_string(),
            ))
        }
        UiMode::Gui => run_gui(&config, &cli.command, cli.directory.as_deref()),
        UiMode::Tui => ui::tui::run(
            &config,
            &cli.command,
            cli.directory.as_deref(),
            cli.session.as_deref(),
            cli.socket.as_deref(),
            cli.workspace.as_deref(),
            cli.pane.as_deref(),
            ssh_target,
            serial_target,
        ),
        UiMode::Cli => ui::cli::run(
            &config,
            &cli.command,
            cli.directory.as_deref(),
            cli.socket.as_deref(),
        ),
    }
}

fn rotate_system_user_token() -> Result<()> {
    let current = app::system_token::load_or_create(&Config::config_dir())?;
    let replacement = app::system_token::generate_token()?;
    app::instance_socket::registry_token_request(
        "token.set",
        serde_json::json!({"hash":app::system_token::hash(&replacement)}),
    )?;
    if let Err(error) = app::system_token::replace(&Config::config_dir(), &replacement) {
        let restore = app::instance_socket::registry_token_request(
            "token.set",
            serde_json::json!({"hash":app::system_token::hash(&current)}),
        );
        if let Err(restore_error) = restore {
            return Err(crate::support::error::CastermError::Config(format!(
                "token file update failed and previous token could not be restored: {error}; {restore_error}"
            )));
        }
        return Err(error);
    }
    println!(
        "System-user token rotated and saved to {}",
        Config::config_dir().join("user.token").display()
    );
    Ok(())
}

#[cfg(feature = "gui")]
fn run_gui(
    config: &Config,
    command: &Option<String>,
    directory: Option<&std::path::Path>,
) -> Result<()> {
    ui::gui::run(config, command, directory)
}

#[cfg(not(feature = "gui"))]
fn run_gui(
    _config: &Config,
    _command: &Option<String>,
    _directory: Option<&std::path::Path>,
) -> Result<()> {
    Err(crate::support::error::CastermError::Gui(
        "gui_unavailable".to_string(),
    ))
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
    use super::{
        Cli, detected_shell, parse_serial_target, parse_ssh_target, resolve_runtime_mode,
        shell_output, status_output,
    };
    use clap::{CommandFactory, Parser};

    #[test]
    fn compiled_version_is_never_empty() {
        assert!(!crate::build_info::VERSION.is_empty());
    }

    #[test]
    fn status_flag_parses_and_reports_only_healthy_as_success() {
        let parsed = Cli::try_parse_from(["casterm", "--status"]).unwrap();
        assert!(parsed.status);
        assert_eq!(
            status_output(&serde_json::json!({"status":"healthy","version":"1.2.3"})).unwrap(),
            "CASTERM is healthy (version 1.2.3)"
        );
        assert!(status_output(&serde_json::json!({"status":"degraded"})).is_err());
        assert!(status_output(&serde_json::json!({})).is_err());
    }

    #[test]
    fn user_token_rotation_command_is_available() {
        let parsed = Cli::try_parse_from(["casterm", "token", "rotate"]).unwrap();
        assert!(matches!(
            parsed.action,
            Some(super::CliAction::Token {
                action: super::TokenAction::Rotate
            })
        ));
    }

    #[test]
    fn accepts_runtime_postures_and_rejects_server_as_a_mode() {
        assert_eq!(resolve_runtime_mode(Some("prod")), "production");
        assert_eq!(resolve_runtime_mode(Some("devel")), "development");
        assert_eq!(resolve_runtime_mode(Some("debug")), "debug");
        assert_eq!(resolve_runtime_mode(Some("server")), "production");
    }

    #[test]
    fn shell_integration_auto_detects_and_generates_each_supported_shell() {
        assert_eq!(detected_shell(Some("/bin/zsh")), "zsh");
        assert_eq!(detected_shell(Some("")), "bash");
        for shell in ["bash", "zsh", "fish", "powershell", "pwsh"] {
            let output =
                shell_output(&["completions".into(), shell.into()], "casterm", "bash").unwrap();
            assert!(!output.is_empty(), "{shell}");
        }
    }

    #[test]
    fn shell_init_quotes_binary_names_and_handles_non_completion_shells() {
        assert_eq!(
            shell_output(&["init".into(), "bash".into()], "casterm", "zsh").unwrap(),
            "source <('casterm' --shell completions bash)\n"
        );
        assert!(
            shell_output(&["init".into(), "fish".into()], "casterm", "bash")
                .unwrap()
                .contains("| source")
        );
        assert!(
            shell_output(&["init".into(), "powershell".into()], "casterm", "bash")
                .unwrap()
                .starts_with("Invoke-Expression")
        );
        assert!(
            shell_output(&["init".into(), "sh".into()], "casterm", "bash")
                .unwrap()
                .starts_with("#")
        );
        assert!(shell_output(&["completions".into(), "sh".into()], "casterm", "bash").is_err());
        assert!(
            shell_output(&["init".into()], "app's name", "bash")
                .unwrap()
                .contains("'app'\\''s name'")
        );
    }

    #[test]
    fn shell_argument_accepts_actions_and_help_without_starting_runtime() {
        let parsed = Cli::try_parse_from(["casterm", "--shell", "completions", "bash"]).unwrap();
        assert_eq!(parsed.shell.unwrap(), ["completions", "bash"]);
        let help = Cli::try_parse_from(["casterm", "--shell", "--help"]).unwrap();
        assert_eq!(help.shell.unwrap(), ["--help"]);
        assert!(
            shell_output(&["--help".into()], "casterm", "bash")
                .unwrap()
                .contains("Shell integration commands")
        );
    }

    #[test]
    fn pid_file_flag_is_available_for_server_startup() {
        let parsed = Cli::try_parse_from(["casterm", "--pid", "/run/casterm.pid"]).unwrap();
        assert_eq!(
            parsed.pid.as_deref(),
            Some(std::path::Path::new("/run/casterm.pid"))
        );
    }

    #[test]
    fn renamed_binary_is_used_in_help_and_version_output() {
        let help = Cli::command()
            .name("casterm-renamed")
            .try_get_matches_from(["casterm-renamed", "--help"])
            .unwrap_err()
            .to_string();
        assert!(help.contains("Usage: casterm-renamed"), "{help}");

        let version = Cli::command()
            .name("casterm-renamed")
            .try_get_matches_from(["casterm-renamed", "--version"])
            .unwrap_err()
            .to_string();
        assert!(version.starts_with("casterm-renamed "), "{version}");
    }

    #[test]
    fn ssh_target_parser_applies_default_port_and_rejects_invalid_targets() {
        let default_port = parse_ssh_target("alice@example.com").unwrap();
        assert_eq!(default_port.username, "alice");
        assert_eq!(default_port.host, "example.com");
        assert_eq!(default_port.port, 22);
        let explicit_port = parse_ssh_target("alice@example.com:2222").unwrap();
        assert_eq!(explicit_port.port, 2222);
        for invalid in [
            "example.com",
            "@example.com",
            "alice@",
            "alice@host:0",
            "alice@host:no",
        ] {
            assert!(parse_ssh_target(invalid).is_err(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn serial_target_parser_applies_defaults_and_rejects_invalid_values() {
        let default_baud = parse_serial_target("/dev/ttyUSB0").unwrap();
        assert_eq!(default_baud.device, "/dev/ttyUSB0");
        assert_eq!(default_baud.baud_rate, 115200);
        let explicit_baud = parse_serial_target("/dev/ttyUSB0@9600").unwrap();
        assert_eq!(explicit_baud.baud_rate, 9600);
        for invalid in ["", "@9600", "/dev/ttyUSB0@0", "/dev/ttyUSB0@fast"] {
            assert!(
                parse_serial_target(invalid).is_err(),
                "accepted {invalid:?}"
            );
        }
    }
}
