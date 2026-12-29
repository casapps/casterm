//! PTY (pseudo-terminal) handling

use std::io::{Read, Write};
use std::path::PathBuf;

use portable_pty::{CommandBuilder, PtyPair, PtySize, native_pty_system};

use crate::support::error::{CastermError, Result};

/// PTY configuration
#[derive(Debug, Clone)]
pub struct PtyConfig {
    pub shell: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,
    pub rows: u16,
    pub cols: u16,
}

fn default_shell() -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from("cmd.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/bin/sh")
    }
}

impl Default for PtyConfig {
    fn default() -> Self {
        let shell = crate::config::detect_shell().unwrap_or_else(default_shell);

        Self {
            shell,
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
            rows: 24,
            cols: 80,
        }
    }
}

/// A running PTY process
pub struct Pty {
    pair: PtyPair,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    /// Reader is stored as Option so it can be moved into a background thread
    reader: Option<Box<dyn Read + Send>>,
    writer: Box<dyn Write + Send>,
}

impl Pty {
    /// Spawn a new PTY with the given configuration
    pub fn spawn(config: PtyConfig) -> Result<Self> {
        let pty_system = native_pty_system();

        let pair = pty_system
            .openpty(PtySize {
                rows: config.rows,
                cols: config.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| CastermError::Pty(e.to_string()))?;

        let mut cmd = CommandBuilder::new(&config.shell);
        cmd.args(&config.args);

        if let Some(cwd) = &config.cwd {
            cmd.cwd(cwd);
        }

        for (key, value) in &config.env {
            cmd.env(key, value);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| CastermError::Pty(e.to_string()))?;

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| CastermError::Pty(e.to_string()))?;

        let writer = pair
            .master
            .take_writer()
            .map_err(|e| CastermError::Pty(e.to_string()))?;

        Ok(Self {
            pair,
            child,
            reader: Some(reader),
            writer,
        })
    }

    /// Resize the PTY
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        self.pair
            .master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| CastermError::Pty(e.to_string()))
    }

    /// Take the reader out of this Pty, transferring ownership (e.g. to a background thread).
    /// After calling this, `read()` will return an error.
    pub fn take_reader(&mut self) -> Option<Box<dyn Read + Send>> {
        self.reader.take()
    }

    /// Write data to the PTY
    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        self.writer
            .write(data)
            .map_err(|e| CastermError::Pty(e.to_string()))
    }

    /// Flush the PTY writer
    pub fn flush(&mut self) -> Result<()> {
        self.writer
            .flush()
            .map_err(|e| CastermError::Pty(e.to_string()))
    }

    /// Wait for the child process to exit
    pub fn wait(&mut self) -> Result<portable_pty::ExitStatus> {
        self.child
            .wait()
            .map_err(|e| CastermError::Pty(e.to_string()))
    }

    /// Kill the child process
    pub fn kill(&mut self) -> Result<()> {
        self.child
            .kill()
            .map_err(|e| CastermError::Pty(e.to_string()))
    }
}

impl Drop for Pty {
    /// Kill and reap the child shell so a closed pane never leaves an
    /// orphaned process behind.
    fn drop(&mut self) {
        let _ = self.kill();
        let _ = self.wait();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn pty_spawns_with_environment_and_directory_and_can_resize() {
        let directory = tempfile::tempdir().unwrap();
        let config = PtyConfig {
            shell: PathBuf::from("/bin/sh"),
            args: vec![
                "-c".into(),
                "printf '%s\\n' \"$CASTERM_PTY_TEST\"; pwd".into(),
            ],
            env: vec![("CASTERM_PTY_TEST".into(), "pty-ready".into())],
            cwd: Some(directory.path().to_path_buf()),
            rows: 24,
            cols: 80,
        };
        let mut pty = Pty::spawn(config).unwrap();
        pty.resize(40, 120).unwrap();
        let status = pty.wait().unwrap();
        assert!(status.success());
        let mut output = [0; 512];
        let count = pty.take_reader().unwrap().read(&mut output).unwrap();
        let output = String::from_utf8_lossy(&output[..count]);
        assert!(output.contains("pty-ready"));
        assert!(output.contains(&directory.path().display().to_string()));
        assert!(pty.take_reader().is_none());
    }

    #[test]
    fn pty_spawn_reports_an_unavailable_executable() {
        let config = PtyConfig {
            shell: PathBuf::from("/does/not/exist/casterm-shell"),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
            rows: 24,
            cols: 80,
        };
        assert!(Pty::spawn(config).is_err());
    }
}
