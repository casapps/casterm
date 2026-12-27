# Security

## Browser authentication

The browser login form is served at `/server/auth/login`. It issues a
short-lived CSRF challenge and accepts a `sys_` system-user token and
challenge on its `POST` action. Successful login creates an HTTP-only,
`SameSite=Strict` session cookie. Logout is a `POST` action that requires the
session CSRF token. API requests use a `sys_` bearer token; credentials must
not be placed in URLs.

The public health routes are `/server/healthz`, `/healthz`,
`/api/v1/server/healthz`, and `/api/healthz`. Health output is limited to the
application status and fixed degraded-state reasons.

## Network exposure

The server defaults to a local listener. Review the listener configuration
before binding a non-loopback address, and put a TLS reverse proxy in front
of remote access. Keep configuration and credential files private.

## Public security resources

The application currently exposes public health and policy pages listed in
the [API reference](api.md). Security contact reporting, a `security.txt`
resource, PGP key publication, and browser session sharing are not currently
available. Do not treat their product-scope descriptions as implemented
security controls.
