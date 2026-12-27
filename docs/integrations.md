# Integrations

CASTERM supports local terminal sessions, SSH and serial connection startup,
and an optional browser server. The server mounts an authenticated instance
page and a same-origin WebSocket endpoint at `/ws?instance={name}`. The normal
server startup currently has no working system-user provider, so browser login,
instance operations, and the WebSocket terminal relay cannot establish a
usable authenticated session.

The browser server provides public about, help, MCP status, privacy, terms,
DPO, and health pages, plus separate JSON endpoints for those public
representations. Only about, help, and health browser pages currently negotiate
JSON or plain text through `Accept`. Login and instance forms are URL-encoded
and CSRF-protected. MCP is explicitly disabled. No security discovery, PGP,
federation, or external identity protocol is currently enabled. See the
[API reference](api.md) for mounted routes and their current availability.
