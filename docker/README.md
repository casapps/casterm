# Docker

All Rust commands run inside `casjaysdev/rust:latest` through the Makefile.
Build outputs and Cargo caches stay in the project temp directory
`${TMPDIR:-$HOME/.local/tmp}/casapps/casterm/`.

## Build and test

```sh
make build
make test
make release
make docker
```

`make build` writes the debug executable to the project temp directory.
`make release` writes Linux, Windows, and macOS amd64/arm64 executables and
aggregate SHA-256 and SHA-512 manifests to the release directory. `make docker`
builds the Linux x86_64 runtime image locally and does not push it.

## Run the GUI with X11

Run this from an X11 or XWayland desktop after building the image with
`make docker`:

```sh
xhost +SI:localuser:"$(id -un)"
docker run --rm --no-healthcheck \
  --name "casterm-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
  --memory=2g --cpus=2 --user "$(id -u):$(id -g)" \
  -e DISPLAY -e XAUTHORITY=/tmp/.docker.xauth \
  -v /tmp/.X11-unix:/tmp/.X11-unix:ro \
  -v "$XAUTHORITY":/tmp/.docker.xauth:ro \
  --device /dev/dri casterm:latest --ui gui
xhost -SI:localuser:"$(id -un)"
```

## Run the GUI with Wayland

Run this from a Wayland desktop after building the image with `make docker`:

```sh
docker run --rm --no-healthcheck \
  --name "casterm-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
  --memory=2g --cpus=2 --user "$(id -u):$(id -g)" \
  -e WAYLAND_DISPLAY -e XDG_RUNTIME_DIR=/tmp/xdg \
  -v "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY":/tmp/xdg/"$WAYLAND_DISPLAY":ro \
  --device /dev/dri casterm:latest --ui gui
```

The X11 access grant is scoped to the current user and is revoked immediately
after the container exits. Do not use `xhost +`.
