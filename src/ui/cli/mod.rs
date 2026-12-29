//! CLI mode for non-interactive use

use std::path::{Path, PathBuf};

use crate::app::instance_service::InstanceService;
use crate::config::Config;
use crate::support::error::Result;

fn default_shell_fallback() -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from("cmd.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/bin/sh")
    }
}

/// Run in CLI mode (non-interactive)
pub fn run(
    _config: &Config,
    command: &Option<String>,
    directory: Option<&Path>,
    socket: Option<&str>,
) -> Result<()> {
    tracing::info!("Starting CLI mode");

    if let Some(name) = socket {
        if command.is_some() {
            return Err(crate::support::error::CastermError::Session(
                "a command cannot be started through an existing instance socket".to_string(),
            ));
        }
        return attach_instance(name);
    }

    // If a command is specified, execute it
    if let Some(cmd) = command {
        return execute_command(cmd, directory);
    }

    // Otherwise show help/status
    println!("CASTERM {}", crate::build_info::VERSION);
    println!();
    println!("Modern terminal emulator, multiplexer, and connection manager");
    println!();
    println!("Usage:");
    println!("  casterm                   Start terminal (auto-detects GUI/TUI)");
    println!("  casterm -e <cmd>          Execute command");
    println!("  casterm -s <name>         Create or attach to session");
    println!("  casterm --attach          Attach to existing session");
    println!();
    println!("Run 'casterm --help' for full options.");

    Ok(())
}

fn attach_instance(name: &str) -> Result<()> {
    use std::io::{IsTerminal, Read, Write};
    use std::sync::mpsc;

    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        return Err(crate::support::error::CastermError::Tui(
            "interactive instance attachment must use the TUI".to_string(),
        ));
    }
    let service = crate::app::instance_service::CurrentUserInstanceService::for_current_user()?;
    let mut stream = service.attach(name, 80, 24)?;
    let (input_tx, input_rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buffer = [0u8; 4096];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) => {
                    let _ = input_tx.send(vec![0x04]);
                    break;
                }
                Ok(count) => {
                    if input_tx.send(buffer[..count].to_vec()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut stdout = std::io::stdout().lock();
    loop {
        while let Ok(bytes) = input_rx.try_recv() {
            stream.input(&bytes)?;
        }
        if let Some(bytes) = stream.recv_timeout(std::time::Duration::from_millis(25))? {
            stdout.write_all(&bytes)?;
            stdout.flush()?;
        }
        if stream.is_closed() {
            break;
        }
    }
    let _ = stream.detach();
    Ok(())
}

fn execute_command(command: &str, directory: Option<&Path>) -> Result<()> {
    use std::process::Command;

    let fallback_shell = default_shell_fallback();
    let shell = crate::config::detect_shell().unwrap_or(fallback_shell);

    let mut cmd = Command::new(&shell);

    #[cfg(unix)]
    cmd.arg("-c").arg(command);
    #[cfg(windows)]
    cmd.arg("/C").arg(command);
    #[cfg(not(any(unix, windows)))]
    cmd.arg("-c").arg(command);

    if let Some(dir) = directory {
        cmd.current_dir(dir);
    }

    let status = cmd.status()?;

    std::process::exit(status.code().unwrap_or(1));
}
