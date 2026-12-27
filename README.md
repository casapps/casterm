# CASTERM

[![CI](https://github.com/casapps/casterm/actions/workflows/ci.yml/badge.svg)](https://github.com/casapps/casterm/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/casapps/casterm)](https://github.com/casapps/casterm/releases)
[![License](https://img.shields.io/badge/license-MIT%20source%20%7C%20GPL--3.0%20binaries-blue.svg)](LICENSE.md)
[![Docs](https://img.shields.io/badge/docs-repository-blue.svg)](https://github.com/casapps/casterm/tree/main/docs)

CASTERM combines a terminal emulator, multiplexer, SSH and serial connections,
and terminal-adjacent tools in one Rust application. GUI, TUI, CLI, and
authenticated browser surfaces share the same user-owned sessions and panes.

## Features

- Persistent instances, workspaces, windows, tabs, and panes
- Local shells, SSH, serial consoles, and coding-agent workflows
- Splits, pane navigation, layouts, scrollback, search, and synchronized input
- GUI, TUI, CLI, and a server-hosted browser terminal
- Built-in themes, profiles, file browsing, text editing, and image viewing
- Linux virtual-console support and X11 and Wayland desktop support
- Session sharing with scoped guest access

## Installation

Download a release for your platform from [GitHub Releases](https://github.com/casapps/casterm/releases). CASTERM supports Linux, macOS, Windows, and the BSD targets declared by the release workflow.

For a container deployment, use the published image and follow the volume and
listener guidance in the [installation guide](docs/installation.md).

## Usage

Run `casterm` to select an available interactive surface automatically. On a
desktop it selects the GUI when supported; in a capable terminal it selects
the TUI; otherwise it uses the CLI. The GUI supports both X11 and Wayland on
Linux and BSD. Use `--help` for the installed binary's complete command list.

Start a user server with `casterm --server user`. A system service uses
`casterm --server system --service --install` with administrator privileges.
The server provides the browser terminal and API from the same application.
Browser access requires login; the default listener is local, and remote
access requires TLS.

## Configuration

User interface and session settings live in the user's `cli.yml`. The server
uses `server.yml`, ordered `server.d/` drop-ins, and `secrets.yml` in its
platform configuration directory. See the [configuration reference](docs/configuration.md)
for locations, precedence, and settings.

## Development

Rust commands run in the `casjaysdev/rust:latest` Docker image. Build artifacts
and caches are stored under the project-scoped temporary directory, outside
the checkout.

```sh
make build
```

See the [development guide](docs/development.md) for the required test gate,
container workflow, and platform checks. Do not run Cargo or the built binary
directly on the host.

## Documentation

- [Installation](docs/installation.md)
- [CLI reference](docs/cli.md)
- [Configuration](docs/configuration.md)
- [API reference](docs/api.md)
- [Security model](docs/security.md)
- [Integrations](docs/integrations.md)
- [Development](docs/development.md)
- [Translating](docs/translating.md)
- [Theme attributions](docs/theme-attributions.md)

## License

Project source is licensed under MIT. Built binaries are licensed under
GPL-3.0-or-later. Third-party dependencies and bundled content retain their
own licenses and notices; see [LICENSE.md](LICENSE.md).
