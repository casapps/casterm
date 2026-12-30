# API Reference

The optional server persona serves public pages, JSON endpoints, login forms,
protected browser route shells, and static assets. Public information endpoints
do not require authentication. Instance API routes require a per-system-user
`sys_` token in `Authorization: Bearer`. Protected browser `GET` routes accept
either a valid session cookie or bearer token; browser form mutations require
a session cookie and CSRF token. Do not put credentials in URLs. User-scope
server startup authenticates enrolled tokens against its SQLite database;
system-scope startup resolves tokens through the privileged broker. CASTERM
creates a private `user.token` file on first run and enrolls its hash when the
user's server is available. Users can rotate it with `casterm token rotate`;
web self-service rotation remains unfinished.

## Public endpoints

| Method | Path | Response |
|---|---|---|
| `GET`, `HEAD` | `/.well-known/security.txt` | Public RFC 9116 security contacts as plain text; `HEAD` returns headers without a body |
| `GET` | `/server/security` | Public security reporting overview; negotiates HTML, JSON, or plain text |
| `GET` | `/server/security/policy` | Public disclosure policy; negotiates HTML, JSON, or plain text |
| `GET` | `/api/v1/server/security` | Request-resolved security contact document |
| `GET` | `/api/v1/server/security/policy` | Disclosure policy document |
| `GET` | `/api/v1/server/about` | About document as JSON |
| `GET` | `/api/v1/server/help` | Help document as JSON |
| `GET` | `/api/v1/server/help/mcp` | MCP status (`enabled: false`) |
| `GET` | `/api/v1/server/privacy` | Privacy document as JSON |
| `GET` | `/api/v1/server/terms` | Terms document as JSON |
| `GET` | `/api/v1/server/dpo` | DPO/contact document as JSON |
| `GET` | `/api/v1/server/healthz` | Health status |
| `GET` | `/api/v1/server/healthz.txt` | Plain-text health status for probes |
| `GET` | `/api/v1` | API discovery document |
| `GET` | `/api/v1/` | API discovery document (trailing-slash alias) |
| `GET` | `/api/autodiscover` | API discovery compatibility route |
| `GET` | `/api/healthz` | Compatibility health route |

When metrics are enabled, the server also exposes `GET /server/metrics`,
`/server/metrics/prometheus`, `/server/metrics/grafana`,
`/server/metrics/loki`, and `/server/metrics/{service}`. Machine-readable
aliases are `/api/v1/server/metrics`, `/api/v1/server/metrics/{service}`,
`/api/metrics`, and `/api/metrics/{service}`. These routes require the
configured service-specific bearer token. When root metrics are enabled too,
`/metrics` and `/metrics/{service}` are available as aliases. Metrics routes
are internal telemetry endpoints and are not part of the public API schema.

When the server debug flag is active (`--debug`, `DEBUG=true`, or `MODE=debug`
unless `DEBUG=false`), the authenticated `GET /debug/*` routes expose runtime
variables, sanitized effective configuration, registered routes, cache and
scheduler availability, database counts, a deterministic 500 response,
system/process memory, and Tokio task counts. The debug endpoints require
`Authorization: Bearer` with the configured `server.token`; an inactive debug
flag hides them with `404`, and missing or invalid operator authentication
returns `401`. `/debug/error500` uses the same error response renderer as
recovered server failures. Configuration diagnostics redact values whose keys
identify tokens, passwords, secrets, credentials, or private keys. The cache
and scheduler responses report `configured: false` because the server does
not currently provide either subsystem.

The about, help, MCP help, privacy, terms, and DPO pages negotiate HTML by
default, JSON for an exact `application/json` media range with positive `q`,
and plain text for an exact `text/plain` range with positive `q`. JSON wins
when both JSON and plain text are explicitly accepted. Wildcards and media
type substrings do not select a representation. The JSON body is the same
document returned by the paired `/api/v1/server/...` route. `/server/healthz`
uses the same negotiation and health data as `/api/v1/server/healthz`.
`/healthz` is an optional alias mounted only when `healthz.root.enabled` is
true; `/api/healthz` is always available as the API alias. `/instances` returns
the same instance data as `GET /api/v1/instances` for explicit JSON requests.
`/terminal/{name}` has no JSON document pair and returns `406 NOT_ACCEPTABLE`
for an explicit JSON request.

## User instance routes

| Method | Path | Authentication | Request/response |
|---|---|---|---|
| `GET` | `/api/v1/instances` | `sys_` bearer token | JSON object containing `data.instances` |
| `POST` | `/api/v1/instances` | `sys_` bearer token | JSON `{ "name": "optional-name" }`; returns `201` with `data.instance` |
| `DELETE` | `/api/v1/instances/{name}` | `sys_` bearer token | Returns `200` with `data.closed` |

The `name` field may be omitted to let CASTERM choose a name. Names are at
most 64 ASCII letters, digits, periods, underscores, or hyphens, excluding
`.` and `..`. Invalid names return `422` on create and `404` on close. Missing
or invalid API authentication returns `401`; unavailable per-user instance
services return `503`.

## Browser routes and forms

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/` | Landing page |
| `GET` | `/server` | Permanent redirect to `/server/about` |
| `GET` | `/server/about` | Public about page |
| `GET` | `/server/help` | Public help page |
| `GET` | `/server/help/mcp` | Public page stating MCP is not enabled |
| `GET` | `/server/privacy` | Public privacy page |
| `GET` | `/server/terms` | Public terms page |
| `GET` | `/server/dpo` | Public data-protection contact page |
| `GET` | `/server/healthz` | Public health page |
| `GET` | `/healthz` | Optional root alias when `healthz.root.enabled` is true |
| `GET` | `/server/auth/login` | Login form and CSRF challenge |
| `POST` | `/server/auth/login` | URL-encoded `token`, `csrf_token`; valid login redirects to `/instances` |
| `POST` | `/server/auth/logout` | URL-encoded `csrf_token`; expires the session cookie and redirects to login |
| `GET` | `/instances` | Session-cookie or bearer-authenticated instance page |
| `POST` | `/instances` | URL-encoded `name` (optional), `csrf_token`; successful create redirects to `/terminal/{name}`; paired API: `POST /api/v1/instances` |
| `POST` | `/instances/{name}/close` | URL-encoded `csrf_token`; successful close redirects to `/instances`; paired API: `DELETE /api/v1/instances/{name}` |
| `GET` | `/terminal/{name}` | Session-cookie or bearer-authenticated terminal page |
| `GET` | `/ws` | Same-origin WebSocket upgrade; query `instance={name}` required; session cookie or bearer auth |

Login uses a five-minute CSRF challenge cookie and matching form field.
Authenticated mutations use URL-encoded forms with a session CSRF token. A
missing browser credentials redirects page `GET` requests to login; protected
mutations fail with `401`. Invalid CSRF is `403`. The WebSocket checks `Origin`
and requires `?instance={name}`. Its
text control messages and terminal byte stream are defined in the
[web client contract](https://github.com/casapps/casterm/blob/main/SPEC.md#web-client-implementation).

## Static assets

The server serves `/static/css/common.css`, `/static/css/components.css`,
`/static/css/public.css`, `/static/js/app.js`, `/manifest.webmanifest`, and
`/service-worker.js`. `server.baseurl` and `--baseurl` mount application routes
beneath a validated path prefix. Protocol resources stay at their standard
root paths. Trusted requests may supply
`X-Forwarded-Prefix`, `X-Forwarded-Path`, or `X-Script-Name` for generated
links. There is no Swagger or GraphQL documentation endpoint.
`/.well-known/security.txt` is generated from server security settings and
uses only a validated host from a trusted proxy, an own `DOMAIN` host, or the
configured host fallback to construct absolute links. The public security
overview and policy page use the same request-scoped resolver.
`/.well-known/llms.txt` and `/llms.txt` publish the generated API and capability
summary as plain text. Both well-known resources support anonymous `GET` and
`HEAD` requests. `/robots.txt` publishes configured crawler rules and
`/sitemap.xml` lists public pages allowed by those rules; both support `GET`
and `HEAD`. `seo.sitemap.max_urls` sets each file's URL limit, up to 50,000;
larger sitemaps use `/sitemap.xml` as an index and `/sitemap-{n}.xml` children.
Entries include build-date, priority, and change-frequency metadata; enabling
`seo.sitemap.include_images` emits qualifying HTTPS images.

## Token lifecycle status

Login and protected instance routes work when a valid `sys_` token has been
enrolled through the current user's registry. CASTERM creates the private
`user.token` file on first run and provides `casterm token rotate`; web
self-service rotation remains tracked in the repository's
[implementation backlog](https://github.com/casapps/casterm/blob/main/TODO.AI.md).
