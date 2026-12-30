# CASTERM

[![CI](https://github.com/casapps/casterm/actions/workflows/ci.yml/badge.svg)](https://github.com/casapps/casterm/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/casapps/casterm)](https://github.com/casapps/casterm/releases)
[![License](https://img.shields.io/badge/license-MIT%20source%20%7C%20GPL--3.0%20binaries-blue.svg)](LICENSE.md)
[![Docs](https://img.shields.io/badge/docs-repository-blue.svg)](https://github.com/casapps/casterm/tree/main/docs)

## About

CASTERM combines a terminal emulator, multiplexer, SSH and serial connections,
and terminal-adjacent tools in one Rust application. It provides GUI, TUI, and
CLI surfaces with optional browser access. Authenticated browser operations
require an enrolled system-user token. CASTERM creates the private
`user.token` file on first run and enrolls its hash when the user's server is
available. Use `casterm token rotate` to rotate it from that user's shell.

## Features

- Local terminal sessions with GUI, TUI, and command-line launch options
- SSH and serial connection startup options
- Built-in themes, keyboard-driven panes, and session attach options
- An optional HTTP server with public information and health pages, JSON
  representations, and mounted login and instance routes
- Linux virtual-console rendering and native X11 and Wayland desktop support

## Installation

Download a release for your platform from [GitHub Releases](https://github.com/casapps/casterm/releases). CASTERM supports Linux, macOS, Windows, and the BSD targets declared by the release workflow.

For a container deployment, use the published image and follow the volume and
listener guidance in the [installation guide](docs/installation.md).

## Usage

Run `casterm` to select an available interactive surface automatically. Use
`--help` for the installed binary's complete command list.

Start the server explicitly with `casterm --server user` or
`casterm --server system`. It exposes public information and health pages,
JSON representations, and login and instance routes. User-scope authentication
uses the SQLite system-user table; system-scope authentication resolves token
hashes through the privileged broker. First-run `user.token` creation and
enrollment happen automatically; `casterm token rotate` replaces the token
after the user's server accepts it. The default listener
is local; configure TLS before allowing remote access. See the
[API reference](docs/api.md) for route methods, forms, and authentication
behavior.

Use `--baseurl /myproject` or set `server.baseurl` to mount the server beneath
a URL path prefix.
On Unix hosts, `--pid /path/to/casterm.pid` selects the server PID file;
`PID_FILE` is the environment fallback and `server.pid: false` disables it.

## GUI, TUI, and CLI modes

CASTERM selects an interactive surface when launched in an interactive
environment. A headless launch selects the user server persona. Use `--help`
to see the options supported by the installed build.
The standard artifact contains the server, CLI, and TUI. A separate GUI
artifact is published for Linux, macOS, and Windows; Linux supports X11 and
Wayland. A standard artifact reports `gui_unavailable` when the user's CLI
configuration forces `display.mode: gui`.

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

## Testing

Run the test and quality gate in Docker:

```sh
make test
```

Separate Incus, VM, browser end-to-end, and X11/Wayland GUI checks are
developer-initiated tiers described in the [development guide](docs/development.md).

For an X11 session, grant access only to the current local user, run the GUI
inside the Rust container, then revoke the grant:

```sh
PROJECT_TMP_DIR="${PROJECT_TMP_DIR:-${TMPDIR:-$HOME/.local/tmp}/casapps/casterm}"
mkdir -p "$PROJECT_TMP_DIR/rust/target"
xhost +SI:localuser:"$(id -un)"
docker run --rm --user "$(id -u):$(id -g)" \
  -e DISPLAY="$DISPLAY" -e XAUTHORITY=/tmp/.docker.xauth \
  -e CARGO_TARGET_DIR=/app/target \
  -v /tmp/.X11-unix:/tmp/.X11-unix:rw \
  -v "$XAUTHORITY:/tmp/.docker.xauth:ro" -v "$PWD:/app" \
  -v "$PROJECT_TMP_DIR/rust/target:/app/target" -w /app \
  casjaysdev/rust:latest cargo run --features gui
xhost -SI:localuser:"$(id -un)"
```

For Wayland, forward the active compositor socket:

```sh
PROJECT_TMP_DIR="${PROJECT_TMP_DIR:-${TMPDIR:-$HOME/.local/tmp}/casapps/casterm}"
mkdir -p "$PROJECT_TMP_DIR/rust/target"
docker run --rm --user "$(id -u):$(id -g)" \
  -e WAYLAND_DISPLAY="$WAYLAND_DISPLAY" -e CARGO_TARGET_DIR=/app/target \
  -e XDG_RUNTIME_DIR=/tmp/xdg -e GDK_BACKEND=wayland \
  -v "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY:/tmp/xdg/$WAYLAND_DISPLAY" \
  -v "$PWD:/app" -v "$PROJECT_TMP_DIR/rust/target:/app/target" \
  -w /app casjaysdev/rust:latest cargo run --features gui
```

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
