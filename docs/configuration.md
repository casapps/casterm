# Configuration

CASTERM's server reads `server.yml` from the config directory. Pass `--config`
with a directory or a YAML file path to select another location. `CONFIG_DIR`
selects the default directory when `--config` is absent.

```yaml
server:
  address: 127.0.0.1
  port: 64000
```

On first start, CASTERM creates `server.yml` with mode `0600`. Outside an
application container, the address defaults to `127.0.0.1`; an unset port is
selected from `64000` through `64999` and saved. In an application container,
the default is `[::]:80`.

If `server.yml` is absent and `server.yaml` exists, startup renames the latter
to `server.yml`. If `server.d/` is absent and the legacy `yaml.d/` exists,
startup renames it to `server.d/`. When that directory rename fails, CASTERM
reads `yaml.d/` for the current run and warns. If both directories exist,
`server.d/` is used and `yaml.d/` is ignored with a warning.

Optional files in `server.d/` override the base file. Files ending in `.yml`
or `.yaml` are loaded in byte-wise filename order. Maps merge recursively;
scalar values replace earlier values. Empty values and `null` do not override
an earlier value. Invalid or unreadable drop-ins are skipped with a warning.

`--port` overrides `PORT`, which overrides the configured port. `--address`
overrides `LISTEN`, which overrides the configured address. Invalid overrides
are ignored with a warning. Ports must be between 1 and 65535.

The first start creates `secrets.yml` with the operator token at
`server.token`. The token is printed once for the operator to save. The
secrets file is created with mode `0600`; an existing token must have the
`adm_` prefix followed by 32 ASCII letters or digits for authentication to
work. An invalid token leaves the server running in degraded health and
authentication fails closed.

The public health endpoint is `GET /server/healthz`. The server currently
provides the authenticated landing page and token login at `/` and `/login`.
