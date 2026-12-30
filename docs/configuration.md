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
| `server.baseurl` | Validated URL path prefix for application routes and generated links; `/` by default. Protocol discovery files remain at their canonical root paths |
| `server.pid` | Create and check the Unix server PID file; defaults to `true`. Ignored on Windows and in application containers |
| `db.driver` | `sqlite`, `libsql`, or `turso` database mode |
| `db.url` | Database path or remote database URL, according to `db.driver` |
| `web.security.report_url` | Absolute HTTPS primary security-reporting URL; defaults to the CASTERM GitHub private vulnerability form |
| `web.security.keyservers` | Bare keyserver hostnames used to publish a configured PGP key; defaults to `[keys.openpgp.org]` |
| `web.security.expires` | RFC 3339 expiration timestamp, or `{1year}` for a timestamp generated one year ahead |
| `web.security.policy` | Markdown disclosure policy text; defaults to empty, selecting built-in safe-harbor text when the policy page is implemented |
| `web.robots.allow` | Paths emitted as `Allow` rules in the generated `/robots.txt`; defaults to `/` and `/api` |
| `web.robots.deny` | Paths emitted as `Disallow` rules and excluded from the sitemap; defaults to an empty list |
| `seo.sitemap.max_urls` | Maximum URLs in one sitemap file, from 1 through 50,000; defaults to 50,000. Larger page sets use an index at `/sitemap.xml` and numbered child files |
| `seo.sitemap.include_images` | Include qualifying page images in sitemap entries; defaults to `false` |
| `web.llms.include_endpoints` | Include the implemented API routes in the generated llms.txt; defaults to `true` |
| `web.llms.include_schemas` | Include request and response schemas when schema publication is available; defaults to `false` |
| `web.llms.custom_sections` | Up to 10 Markdown sections appended to llms.txt; titles are 1–80 characters, content is at most 4096 characters, and links allow HTTPS or relative paths |
| `contact.security.email` | Public security-report email; defaults to `security@{fqdn}` and is omitted while the host placeholder is unresolved |

`/.well-known/security.txt` is always public and supports `GET` and `HEAD`.
The generated file publishes the configured report URL first and the email
second when it is a usable address. Invalid report URLs and email values are
ignored with a warning. The request `Host` header is never used to invent a
public contact URL.
`/.well-known/llms.txt` and `/llms.txt` are also public and support `GET` and
`HEAD`; endpoint URLs are resolved for each request.

`PORT` and `LISTEN` provide per-start overrides. `--port` and `--address`
override those environment values; `--baseurl` overrides `server.baseurl`.
The PID file path is selected by `--pid`, then `PID_FILE`, then the platform
default. `server.pid: false` disables PID-file handling. Windows and application
containers do not use a PID file.
Trusted proxy `X-Forwarded-Prefix`, `X-Forwarded-Path`, and `X-Script-Name`
headers take precedence for request-generated links. `--server user` and `--server system`
select the server persona; they do not change `MODE`.

The server configuration is loaded at startup. Restart CASTERM after changing
its listener, URL prefix, or database settings. This implementation does not yet provide
the complete schema, reload, and write-back behavior specified for the final
configuration surface.

## Secrets

Keep `secrets.yml` private and do not copy its values into command arguments,
URLs, shell history, or issue reports. The server creates its operator and
database credential files as required. Browser login and authenticated API
requests use a system-user `sys_` token; API clients send it in an
`Authorization: Bearer` header.
