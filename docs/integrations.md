# Integrations

CASTERM supports local terminal sessions, SSH and serial connection startup,
and an optional browser server. The server mounts an authenticated instance
page and a same-origin WebSocket endpoint at `/ws?instance={name}`. User-scope
authentication uses the SQLite system-user table; system-scope authentication
resolves token hashes through the privileged broker. CASTERM creates the
private `user.token` file on first run and enrolls its hash when the user's
server is available. Run `casterm token rotate` from the user's shell to
replace the token.

The server may be mounted beneath `server.baseurl` or `--baseurl`. Trusted
proxy prefix headers affect generated URLs, page navigation, static assets,
and the browser WebSocket and service worker paths.

The browser server provides public about, help, MCP status, privacy, terms,
DPO, health, and security overview and policy pages, plus paired JSON
endpoints for those public representations. These pages negotiate HTML by
default, exact JSON or plain
text media ranges when requested, and positive quality values. The instance
list also negotiates its JSON representation; the terminal page has no JSON
pair. Login and instance forms are URL-encoded and CSRF-protected. MCP is
explicitly disabled. `/robots.txt`, `/sitemap.xml`, `/.well-known/security.txt`,
`/.well-known/llms.txt`, and `/llms.txt` are public. Security report submission, PGP publication,
federation, and external identity protocols are not currently available. See the
[API reference](api.md) for mounted routes and their current availability.
