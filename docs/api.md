# API Reference

The optional server persona serves public pages, JSON endpoints, login forms,
protected browser route shells, and static assets. Public information endpoints
do not require authentication. Instance API routes require a per-system-user
`sys_` token in `Authorization: Bearer`. Protected browser `GET` routes accept
either a valid session cookie or bearer token; browser form mutations require
a session cookie and CSRF token. Do not put credentials in URLs. The normal
server startup currently uses an unavailable system-user provider, so
protected flows cannot complete.

## Public endpoints

| Method | Path | Response |
|---|---|---|
| `GET` | `/api/v1/server/about` | About document as JSON |
| `GET` | `/api/v1/server/help` | Help document as JSON |
| `GET` | `/api/v1/server/help/mcp` | MCP status (`enabled: false`) |
| `GET` | `/api/v1/server/privacy` | Privacy document as JSON |
| `GET` | `/api/v1/server/terms` | Terms document as JSON |
| `GET` | `/api/v1/server/dpo` | DPO/contact document as JSON |
| `GET` | `/api/v1/server/healthz` | Health status |
| `GET` | `/api/healthz` | Compatibility health route |

`/server/about` and `/server/help` negotiate HTML by default, JSON when
`Accept` contains `application/json`, and plain text when it contains
`text/plain`. `/server/healthz` and its `/healthz` alias use the same
negotiation and health data as `/api/v1/server/healthz`; `/api/healthz` is the
API alias. The privacy, terms, DPO, and MCP information pages return HTML;
their `/api/v1/server/...` counterparts return JSON and are separate routes.
The implementation checks for JSON before plain text when both media types
appear in `Accept`.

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
| `GET` | `/healthz` | Root alias for the public health page |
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
[web client contract](../SPEC.md#web-client-implementation).

## Static assets

The server serves `/static/css/common.css`, `/static/css/components.css`,
`/static/css/public.css`, `/static/js/app.js`, `/manifest.webmanifest`, and
`/service-worker.js`. There is no Swagger or GraphQL documentation endpoint.

## Current authentication limitation

The normal `--server` startup currently wires an unavailable system-user
provider. Login therefore rejects credentials, and protected instance/API
operations cannot reach a working per-user instance service. The browser forms
and route handlers are mounted, but they do not provide a working authenticated
terminal session yet. Public pages and public API representations remain
available. See [TODO.AI.md](../TODO.AI.md).
