# CLI Reference

Run `casterm --help` for the installed binary's full help. This page lists the
implemented command-line options; it does not describe planned commands.

## General options

| Option | Purpose |
|---|---|
| `--help`, `-h` | Print help |
| `--version`, `-V` | Print version |
| `--debug` | Enable debug output |
| `--mode MODE` | Set `production`, `development`, or `debug` runtime posture |
| `--color WHEN` | Set `auto`, `on`, or `off` terminal colors |
| `--config FILE`, `-c FILE` | Select configuration file |
| `--status` | Query the running server; exit `0` only when healthy |
| `--list-themes` | Print built-in theme names |
| `--shell COMMAND [SHELL]` | Print shell completions, an eval command, or shell help |

## System-user token

```sh
casterm token rotate
```

CASTERM creates `{cli_config_dir}/user.token` privately on first run and
enrolls its SHA-256 hash when the user's server is available. Rotation sends
the new hash through the peer-credential-verified local registry, then
atomically replaces the private file. The command never prints the token.

## Shell integration

```sh
casterm --shell completions bash
casterm --shell completions zsh
casterm --shell init
eval "$(casterm --shell init)"
```

`--shell completions` generates the current binary's completion script for
`bash`, `zsh`, `fish`, `powershell`, or `pwsh`. If the shell is omitted,
CASTERM detects it from `$SHELL` and falls back to Bash. `--shell init` prints
the command to load completions in the current shell. For `sh`, `dash`, and
`ksh`, completions return usage status 2 and init prints a harmless comment.
Use `casterm --shell --help` for shell integration help.

## Server options

```sh
casterm --server user
casterm --server system
casterm --server user --address 127.0.0.1 --port 64580
```

`--server` accepts `user` or `system`. `--address ADDRESS` and `--port PORT`
override the listener settings for that run. `--baseurl PATH` overrides
`server.baseurl` and runs the server persona with that URL path prefix.
`--pid FILE` overrides the server PID file location on Unix hosts outside
application containers; `PID_FILE` supplies the same override when the flag is
absent. `server.pid: false` disables PID-file checks and creation.
Headless auto-selection uses the
user server persona; use `--server system` to select the system persona.
`--status` queries the system registry first, then the user's registry, and
prints a healthy result to stdout. A missing, degraded, or unhealthy server
returns exit status `1` with its reason on stderr. Service installation and
lifecycle subcommands are not implemented.

## Native terminal options

The standard release artifact contains CLI and TUI surfaces. GUI builds are
separate artifacts produced with the Cargo `gui` feature and are published for
Linux, macOS, and Windows. Automatic mode uses the GUI only in a GUI build;
otherwise it uses TUI when an interactive non-dumb terminal is available,
CLI for a command or interactive dumb terminal, and the server for a headless
launch. Setting
`display.mode: gui` in the standard artifact's CLI configuration exits with
`gui_unavailable` instead of falling back.

| Option | Purpose |
|---|---|
| `--command CMD`, `-e CMD` | Run a command in the starting pane |
| `--directory DIR`, `-d DIR` | Set the starting working directory |
| `--session NAME`, `-s NAME` | Name the session to create or attach |
| `--attach`, `-a` | Attach to an existing session |
| `--detach-others`, `-D` | Detach other clients when attaching |
| `--readonly` | Attach read-only |
| `--ssh USER@HOST[:PORT]` | Start an SSH connection using the SSH agent |
| `--serial DEVICE[@BAUD]` | Start a serial connection (defaults to 115200 baud, 8N1) |

The command's CLI help is authoritative when a release adds or changes an
option. Session, workspace, tab, and service-management commands beyond these
flags remain unfinished.
