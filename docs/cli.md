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
| `--list-themes` | Print built-in theme names |

## Server options

```sh
casterm --server user
casterm --server system
casterm --server user --address 127.0.0.1 --port 64580
```

`--server` accepts `user` or `system`. `--address ADDRESS` and `--port PORT`
override the listener settings for that run. Headless auto-selection uses the
user server persona; use `--server system` to select the system persona.
Service installation and lifecycle subcommands are not implemented.

## Native terminal options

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
