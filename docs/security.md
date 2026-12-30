# Security

## Browser authentication

The browser login form is served at `/server/auth/login`. It issues a
short-lived CSRF challenge and accepts a `sys_` system-user token and
challenge on its `POST` action. Successful login sets an HTTP-only,
`SameSite=Strict` session cookie with a 12-hour lifetime. The challenge cookie
lasts five minutes. Logout is a URL-encoded `POST` action that requires the
session CSRF token and clears the session cookie. Instance API requests use
only a `sys_` bearer token. Protected browser `GET` routes accept a valid
session cookie or bearer token; HTML form mutations require a session cookie
and CSRF token. WebSocket requests also require a same-origin `Origin` header.
Credentials must not be placed in URLs.

User-scope server startup validates enrolled `sys_` tokens against the SQLite
system-user table. System-scope startup resolves token hashes through the
privileged broker before the web child authorizes a user. Invalid or
unavailable credentials receive a generic unauthorized response. CASTERM
stores each system user's raw token only in that user's private `user.token`
file. The `casterm token rotate` command replaces it after the registry
accepts the new hash; web self-service rotation remains unfinished.

The public health routes are `/server/healthz`, `/api/v1/server/healthz`, and
`/api/healthz`. `/healthz` is an optional browser alias and is mounted only
when `healthz.root.enabled` is true. Browser paths negotiate HTML by
default, JSON for an exact `application/json` media range with positive
quality, or plain text for an exact `text/plain` range with positive quality;
API paths return JSON. Health output includes build and
uptime metadata plus application, database, cache, disk, and maintenance
status. Maintenance state currently exists only in process memory; durable
recovery is unfinished and tracked in `TODO.AI.md`.

## Network exposure

The server defaults to a local listener. Review the listener configuration
before binding a non-loopback address, and put a TLS reverse proxy in front
of remote access. Keep configuration and credential files private.

## Public security resources

The application serves `GET` and `HEAD /.well-known/security.txt` without
authentication. It includes the configured private vulnerability reporting
URL, a `mailto:` contact when a public host resolves, an expiration one
calendar year ahead by default, and a policy link when a safe absolute origin
resolves. The public `/server/security` overview and `/server/security/policy`
page use the same request-scoped origin resolver. Forwarded host, scheme, and
port headers are accepted only from configured or always-trusted proxy peers.

The security report intake form, PGP publication, and browser session sharing
are not currently implemented.

The server also exposes the public health resources listed in the
[API reference](api.md). PGP key publication and browser session sharing are
not currently available.
