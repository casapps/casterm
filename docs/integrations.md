# Integrations

CASTERM supports local terminal sessions, SSH and serial connection startup,
and an optional authenticated browser server. The server includes a
same-origin WebSocket endpoint at `/ws` for an instance terminal.

The browser server provides public about, help, privacy, terms, DPO, and
health pages, plus a CSRF-protected login form. MCP is explicitly disabled.
No security discovery, PGP, federation, or external identity protocol is
currently enabled. The current route list is in the
[API reference](api.md). Do not assume that a product-scope integration is
available until it appears in the route or command reference.
