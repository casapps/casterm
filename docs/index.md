# CASTERM

CASTERM is a Rust terminal application with GUI, TUI, CLI, and optional server
surfaces. Its scope includes local shells, SSH, serial connections, and
persistent terminal sessions. See the command and API references for the
capabilities currently exposed by the application.

## Quick start

Download a release for your platform from [GitHub Releases](https://github.com/casapps/casterm/releases), then run `casterm`. Use `casterm --help` for the flags supported by the installed version.

The server persona is opt-in with `--server user` or `--server system`. It
serves public information and health pages, JSON representations, login and
instance forms, and a same-origin WebSocket route. User-scope authentication
uses the SQLite system-user table; system-scope authentication resolves token
hashes through the privileged broker. First-run `user.token` creation and
token enrollment are not implemented, so a fresh installation cannot
authenticate to protected instance and terminal routes. The default listener
is local. Put a TLS reverse proxy in front before allowing remote access.

## Features

- GUI and TUI interactive surfaces, plus CLI startup options
- Local shell, SSH, and serial connection startup
- Session, pane, and built-in theme support
- Optional browser server with public information pages and mounted
  authenticated instance routes; a fresh installation has no generated
  system-user token yet
- Linux virtual-console rendering, X11, and Wayland support

## Documentation

- [Installation](installation.md)
- [CLI reference](cli.md)
- [Configuration](configuration.md)
- [API reference](api.md)
- [Security](security.md)
- [Integrations](integrations.md)
- [Development](development.md)
- [Translating](translating.md)
- [Theme attributions](theme-attributions.md)

## Links

- [Repository](https://github.com/casapps/casterm)

## License

Source: MIT. Binaries: GPL-3.0-or-later. See [LICENSE.md](https://github.com/casapps/casterm/blob/main/LICENSE.md).
