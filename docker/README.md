# Docker

The production image builds the Rust binary in `casjaysdev/rust:latest` and
runs it in Alpine behind `tini` and the project entrypoint. The server listens
on container port 80. The binary is built from this checkout; no prebuilt
artifact is downloaded during the image build.

## Human deployment files

`docker/docker-compose.yml` is the production deployment example and
`docker/docker-compose.dev.yml` is the development runtime example. Both use
the same fixed service/container name and named network. Copy either file to a
deployment directory before starting it: its `volumes/` paths are relative to
the copied file, so configuration and data stay outside the checkout.

The production file publishes to `172.17.0.1:64580`, suitable for a local
reverse proxy. Change the published port or bind address for your deployment.
Configure TLS at the reverse proxy before allowing remote access. The server
uses `/config/casterm` for configuration, `/data/casterm` for application data
and cache, `/data/db/sqlite` for SQLite databases, and `/data/log/casterm` for
logs. These paths map to the copied Compose file's `volumes/config` and
`volumes/data` directories.

```sh
mkdir -p /srv/casterm/volumes/config /srv/casterm/volumes/data
cp docker/docker-compose.yml /srv/casterm/docker-compose.yml
cd /srv/casterm
docker compose up -d
```

## Development and local gates

Use the Makefile from the repository root. It runs Rust tooling in
`casjaysdev/rust:latest` and stores Cargo caches and build outputs in the
project-scoped temporary directory, outside the checkout.

```sh
make build
make test
make docker
```

`docker/docker-compose.test.yml` is reserved for the test script's isolated
temporary run directory. Do not invoke it from the repository, where relative
volume mounts would create runtime data in the checkout.
