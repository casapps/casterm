# CASTERM

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE.md)

CASTERM is a terminal application for local shells, SSH and serial sessions.
It combines terminal emulation, persistent sessions, a multiplexer, and
terminal-adjacent tools in one Rust binary.

## Features

- GUI, TUI, and plain CLI modes selected for the current machine
- Local shell, SSH, and serial connections
- Multiple tabs, windows, and panes with saved session layouts
- Terminal themes, scrollback, keyboard controls, and clipboard support
- File browsing, text editing, and image viewing
- Optional local web server entry point (`--server` or `serve`)

## Run

CASTERM is built for Linux, macOS, and Windows. Download a release binary from
[GitHub Releases](https://github.com/casapps/casterm/releases), then run:

```sh
casterm
```

Useful options:

```text
casterm --help
casterm --version
casterm --ui gui|tui|cli
casterm --ssh user@host[:port]
casterm --serial device[@baud]
casterm --list-themes
```

Start the embedded server explicitly with `casterm --server` or
`casterm serve`. Its initial configuration is written to the platform
configuration directory as `server.yml`. The server chooses and saves a
high port on first run outside a container; in a container it defaults to
port 80. The operator token is written to `secrets.yml` and printed once at
first creation. The health endpoint is `/server/healthz`.

## Build from source

The repository's Makefile runs Rust commands in the `casjaysdev/rust:latest`
Docker image and stores build output in a project-scoped temporary directory.
Docker is required for these commands:

```sh
make build
make test
```

## Configuration

The native application reads its user configuration from the platform
configuration directory under `casapps/casterm`. Themes are bundled with the
binary. The server uses `server.yml` for its listener settings and
`secrets.yml` for its operator token.

## License

Project-authored code is licensed under the MIT License. See [LICENSE.md](LICENSE.md).
