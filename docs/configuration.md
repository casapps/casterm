# Configuration

CASTERM currently has separate configuration loaders for interactive terminal
settings and the HTTP server. Their files and supported keys are different;
`cli.yml` values do not configure the server.

## Interactive application

The per-user configuration file is `cli.yml` under the platform configuration
directory `casapps/casterm`. On Linux this is normally
`~/.config/casapps/casterm/cli.yml`. An administrator may provide a system
file at `/etc/casapps/cli/casterm.yml`; per-user values override it. A
`--config FILE` argument selects the user file path. When the file does not
exist, CASTERM creates a private file with defaults.

The current top-level sections are:

| Section | Purpose |
|---|---|
| `output` | CLI output format, color, emoji, pager, verbosity |
| `tui` | TUI availability, mouse and Unicode preferences, theme |
| `display` | Interactive surface selection |
| `debug` | Debug posture |
| `defaults` | Default language and startup choices |
| `shell` | Shell path, arguments, and login behavior |
| `theme`, `font`, `cursor` | Terminal appearance |
| `behavior` | Scrollback, bells, paste confirmation, close behavior, URL detection |
| `multiplexer` | Prefix key, mouse, layout, and pane naming behavior |
| `status_bar` | Status bar visibility and position |
| `keybindings` | Keyboard mappings |
| `connections` | SSH and serial connection defaults |
| `file_browser` | Local file browser settings |
| `log` | Logging settings (`logging` is accepted as an alias) |
| `updates` | Update-check settings |

The generated configuration is the authoritative reference for defaults in
that build. Invalid values are normalized to safe defaults with a warning.
`display.mode` accepts `auto`, `gui`, or `tui`; it is a configuration setting,
not a CLI flag. The default release artifact has no GUI feature. In automatic
mode it uses the TUI when an interactive non-dumb terminal is available, uses
CLI in an interactive dumb terminal, and selects headless/server behavior
without an interactive terminal. A forced `gui` setting exits with
`gui_unavailable`; use the separate GUI artifact to open a window.

## Server

The server reads `server.yml` from the platform server configuration directory.
`CONFIG_DIR` selects the directory; `--config FILE` selects an explicit file.
Files in `server.d/` are merged in byte-wise filename order after the base
file. `secrets.yml` is kept beside them and stores generated server/database
credentials. Configuration files and directories are created with private
permissions where supported.

Current server settings are:

| Key | Meaning |
|---|---|
| `server.address` | Listener IP address; defaults to loopback outside a container and all interfaces in a container |
| `server.port` | Listener port; an unset/zero value selects an available port outside a container and port 80 in a container |
| `db.driver` | `sqlite`, `libsql`, or `turso` database mode |
| `db.url` | Database path or remote database URL, according to `db.driver` |

`PORT` and `LISTEN` provide per-start overrides. `--port` and `--address`
override those environment values. `--server user` and `--server system`
select the server persona; they do not change `MODE`.

The server configuration is loaded at startup. Restart CASTERM after changing
its listener or database settings. This implementation does not yet provide
the complete schema, reload, and write-back behavior specified for the final
configuration surface.

## Secrets

Keep `secrets.yml` private and do not copy its values into command arguments,
URLs, shell history, or issue reports. The server creates its operator and
database credential files as required. Browser login and authenticated API
requests use a system-user `sys_` token; API clients send it in an
`Authorization: Bearer` header.
