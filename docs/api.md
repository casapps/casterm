# API Reference

The server's JSON API uses `/api/v1`. The browser pages and their API
representations are both served by the optional server persona. Authentication
uses a per-system-user `sys_` token in an `Authorization: Bearer` header or a
browser session cookie. Do not put credentials in URLs.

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

The page routes `/server/about`, `/server/help`, `/server/privacy`,
`/server/terms`, and `/server/dpo` support HTML and content negotiation for
JSON or plain text. `/server/help/mcp` documents that MCP is not enabled.
`/server/healthz` and `/healthz` provide the public health page.

## User instance routes

| Method | Path | Authentication | Request/response |
|---|---|---|---|
| `GET` | `/api/v1/instances` | `sys_` bearer token | JSON object containing `data.instances` |
| `POST` | `/api/v1/instances` | `sys_` bearer token | JSON `{ "name": "optional-name" }`; returns `201` with `data.instance` |
| `DELETE` | `/api/v1/instances/{name}` | `sys_` bearer token | Returns `200` with `data.closed` |

The `name` field may be omitted to let CASTERM choose a name. Names are at
most 64 ASCII letters, digits, periods, underscores, or hyphens, excluding
`.` and `..`. Invalid names return `422` on create and `404` on close. Missing
authentication returns `401`; unavailable per-user instance services return
`503`.

## Browser routes and forms

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/` | Landing page |
| `GET` | `/server` | Permanent redirect to `/server/about` |
| `GET` | `/server/auth/login` | Login form and CSRF challenge |
| `POST` | `/server/auth/login` | Form fields `token`, `csrf_token`; success redirects to `/instances` |
| `POST` | `/server/auth/logout` | Form field `csrf_token`; expires the session cookie |
| `GET` | `/instances` | Authenticated instance list |
| `POST` | `/instances` | Form fields `name` (optional), `csrf_token`; creates an instance |
| `POST` | `/instances/{name}/close` | Form field `csrf_token`; closes an instance |
| `GET` | `/terminal/{name}` | Terminal page |
| `GET` | `/ws?instance={name}` | Same-origin authenticated WebSocket terminal relay |

Login and state-changing browser forms use CSRF tokens. The WebSocket checks
the `Origin` header and requires a valid system-user session. Its text control
messages and terminal byte stream are defined in the [web client contract](../SPEC.md#web-client-implementation).

## Static assets

The server serves `/static/css/common.css`, `/static/css/components.css`,
`/static/css/public.css`, `/static/js/app.js`, `/manifest.webmanifest`, and
`/service-worker.js`. There is no Swagger or GraphQL documentation endpoint.

## Current authentication limitation

The normal `--server` startup currently wires an unavailable system-user
provider, so valid `sys_` login and instance operations cannot succeed until
the per-user socket/token provider is connected. Public routes and rejection
behavior remain available. See [TODO.AI.md](../TODO.AI.md).
