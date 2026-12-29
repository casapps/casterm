# Installation

## Binary

Download the release artifact for the operating system and architecture from
[GitHub Releases](https://github.com/casapps/casterm/releases). The standard
artifact contains the server, CLI, and TUI. A separate `casterm-gui-*`
artifact adds the GUI on Linux, macOS, and Windows; GUI artifacts are not
published for BSD.

Run the binary as the ordinary user who owns the sessions:

```sh
./casterm
```

Use the matching `casterm-gui-*` artifact to launch a graphical window. The
standard artifact maps automatic display detection to the TUI when an
interactive terminal is available, or to CLI/headless behavior otherwise.
Setting `display.mode: gui` in the user's CLI configuration with a standard
artifact exits with `gui_unavailable`.

## Docker

The production image starts the system server persona on port 80. For a
persistent deployment, copy the Compose file outside the checkout so its
relative config and data volumes remain outside the project:

```sh
mkdir -p /srv/casterm/volumes/config /srv/casterm/volumes/data
cp docker/docker-compose.yml /srv/casterm/docker-compose.yml
cd /srv/casterm
docker compose up -d
```

The Compose example publishes the listener on `172.17.0.1:64580` for a local
reverse proxy. It persists configuration in `/srv/casterm/volumes/config` and
application data in `/srv/casterm/volumes/data`. Configure TLS at the reverse
proxy before allowing remote access. See [Security](security.md) before
changing the listener.

Inside the container, configuration is stored in `/config/casterm`, application
data and cache in `/data/casterm`, SQLite databases in `/data/db/sqlite`, and
logs in `/data/log/casterm`.

## System persona

The binary accepts `--server system` to select the system server persona.
Service installation and lifecycle commands are not available in the current
CLI; inspect `casterm --help` for the options supported by the installed
version.

## systemd service

CASTERM does not currently ship a systemd unit or CLI commands to install,
enable, inspect, or remove a service. Run the server in the foreground under
your service manager's normal supervision only after reviewing the server's
user, configuration, data, and listener requirements. Do not treat
`--server system` as an installer; it selects the system server persona.

## Configuration

The server creates its configuration on first start. See
[Configuration](configuration.md) for file locations, precedence, and
settings.
