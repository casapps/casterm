# CASTERM Project-Specific Rule Overrides (SPEC.md)

This file contains implementation rules that OVERRIDE the template (AI.md) or global conventions. SPEC.md > AI.md > global CLAUDE.md.

---

## Web Client Implementation

### Listen Address

`server.address` defaults to `127.0.0.1` outside a container (overrides AI.md's `[::]`). The user may change it.

### Authentication

The web client uses AI.md's per-system-user `sys_` tokens and login; casterm has no web token of its own. The WebSocket upgrade is authenticated by the login session cookie and checks `Origin`. A token is never accepted in a URL.

### TLS Requirements

**Non-localhost connections:**
- TLS required — plain HTTP rejected with 421 Misdirected Request and message: "TLS required for remote access"
- Certificates and TLS settings follow AI.md

**Localhost connections:**
- Plain HTTP allowed (login still required)
- `127.0.0.1` and `::1` only — not `0.0.0.0` or any other interface

### Web UI Design

**Dark-first, design token system:**
- Colors, themes, the theme toggle and its persistence follow AI.md

**Server-side rendering:**
- Askama templates for all HTML generation, as AI.md defines
- Every page except the live terminal view works without JavaScript (progressive enhancement)
- No client-side routing, no SPA, no React/Vue/Angular
- Terminal grid rendered as semantic HTML table with ARIA roles

**Mobile-first layout:**
- Base CSS for mobile; `@media (min-width: ...)` for tablet/desktop
- Layout sizes follow AI.md
- Touch targets minimum 44x44px
- Viewport meta tag: `<meta name="viewport" content="width=device-width, initial-scale=1">`

**Terminal rendering:**
- Canvas-based terminal grid for performance (>1000 cells/frame)
- Fallback: HTML table with `<span>` per cell for browsers without Canvas support
- Font: embedded monospace (same as native GUI — Source Code Pro Nerd Font)
- Font loading: `@font-face` with `font-display: swap`
- Cursor: CSS animation (ibeam shape, theme accent color)

**WebSocket protocol:**
- Endpoint: `/ws`
- Binary frames for terminal I/O (raw bytes, not JSON)
- Text frames for control messages (JSON):
  ```json
  {"type": "resize", "cols": 120, "rows": 40}
  {"type": "ping"}
  {"type": "focus", "pane": "pane-uuid"}
  ```
- Ping/pong every 30s for keepalive
- Reconnect with exponential backoff and jitter, 1s up to 30s

### Session Sharing

This adds to AI.md's authentication, for shared sessions only: a share link lets someone without a `sys_` token join one session.

- The session owner creates a link with one command or from the web UI
- The share token is 32 random bytes; only its SHA-256 is stored, it is compared in constant time and it expires after 24 hours
- Opening the link exchanges the token for a cookie limited to that one session, then redirects so the token leaves the address bar; the page sends `Referrer-Policy: no-referrer`
- The cookie grants no API access and no access to other sessions
- Guests are read-only; the owner can grant or revoke read-write per connected guest
- Revoking a link disconnects its guests at once
- Guests on another machine need a non-loopback `server.address`, and then TLS is required

### Multiplayer Cursor Implementation

**Cursor visibility:**
- Each connected client has a unique cursor color (generated from client ID hash)
- Cursor displayed as colored block with username label on hover
- Cursor positions broadcast to all clients viewing the same session
- Rate limit: cursor position updates max 10/sec per client

**Protocol:**
```json
{"type": "cursor", "pane": "uuid", "row": 10, "col": 25, "user": "alice"}
```

**Privacy:**
- Cursor sharing opt-in per session (config or runtime toggle)
- When disabled, only own cursor visible
- A logged-in user shows their system user name; a share guest shows an auto-generated "Guest-XXXX"

### Status Bar (Web)

- Same segments as native (from IDEA.md)
- Rendered as flex container with left/center/right sections
- Mode indicator always far left
- Responsive: segments collapse to icons on narrow viewports
- Update via WebSocket push, not polling

### Keyboard Handling

- All key bindings from IDEA.md work identically in web client
- Prefix key (default Ctrl+Space) captured before browser gets it
- Browser shortcuts (Ctrl+T, Ctrl+W, etc.) NOT intercepted — user expects browser behavior
- `keydown` event handling with `e.preventDefault()` for terminal-bound keys only

### Accessibility (Web Client)

- WCAG 2.1 AA compliance
- Semantic HTML: `<main>`, `<nav>`, `<aside>` landmarks
- Terminal grid: `role="grid"`, `role="row"`, `role="gridcell"`
- Focus management: focus trapped in modal overlays, returned to trigger on close
- Screen reader: announce mode changes, bell notifications, errors
- Skip link: "Skip to terminal" as first focusable element
- High contrast: respect `@media (prefers-contrast: more)`

### Error States

- Connection lost: banner at top "Connection lost — reconnecting..." with retry countdown
- Auth failed: redirect to the login page (no session cookie = show form)
- Session not found: 404 page with link to session list
- Never `alert()` — toast notifications for transient errors, modal for blocking errors

### Performance

- Initial page load < 500ms (measured at localhost)
- WebSocket latency < 50ms for keystroke → echo on localhost
- Canvas rendering at 60fps when terminal content changes
- Gzip compression for HTML/CSS/JS assets
- No external CDN dependencies — all assets embedded in binary

---

## Rule Overrides

### Web-specific override: client-side JS allowed for terminal

For the live terminal view only, this overrides AI.md's closed JavaScript list and its works-without-JavaScript rule:
- Terminal grid rendering (Canvas API)
- Keyboard event capture and forwarding
- WebSocket message handling
- Cursor position tracking

These are I/O concerns, not business logic. All validation, authentication, and session management remain server-side.
