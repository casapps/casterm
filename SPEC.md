# CASTERM Project-Specific Rule Overrides (SPEC.md)

This file contains implementation rules that OVERRIDE the template (AI.md) or global conventions. SPEC.md > AI.md > global CLAUDE.md.

---

## Terminal Emulator and Linux Console

### Compatibility Profile

- The terminal core implements the applicable control functions in ECMA-48 and
  a documented xterm-compatible extension profile. The compatibility matrix is
  the source of truth for implemented control sequences and modes; CASTERM
  does not claim full xterm compatibility.
- Terminal text is UTF-8 per RFC 3629. Grapheme segmentation follows the
  current Unicode Standard Annex #29, and character width follows Unicode
  East Asian Width with a user setting for ambiguous-width characters. One
  pinned Unicode data version is used consistently by rendering, cursor
  movement, selection, and copy.
- The default terminal environment advertises `xterm-256color` only when the
  active terminal core implements its required terminfo behavior. CASTERM
  supports 24-bit SGR color as a documented xterm extension. It never advertises
  graphics or input capabilities that the active rendering surface lacks.
- The baseline includes alternate screen, bracketed paste, focus reporting,
  SGR mouse reporting, OSC 8 hyperlinks, and safe title and color handling.
  OSC 52 clipboard reads and writes are separately configurable; clipboard
  reads require explicit user action, and untrusted remote output cannot read
  clipboard contents silently.
- Kitty graphics and Sixel are independent optional protocols. Each is
  negotiated only on surfaces that support it. Image dimensions, decoded
  pixels, memory use, and sequence length are bounded; invalid or unsupported
  graphics produce a safe placeholder or text fallback.
- Hyperlink targets are parsed as untrusted URLs. CASTERM displays the target
  before opening it when it is not a user-approved safe scheme. Terminal
  titles and shell integration metadata are text, never commands.

### Tabs, Profiles, and Shell Integration

- GUI and browser terminal windows provide tabs. A tab owns one independent
  session or workspace view and its terminal state. Users can create, close,
  reorder, rename, and switch tabs by keyboard and pointer. Closing a tab
  detaches its view and does not terminate its session unless the user
  explicitly chooses the separate close-session action.
- The desktop defaults include create tab (`Ctrl+Shift+T`), close tab
  (`Ctrl+Shift+W`), previous/next tab (`Ctrl+PageUp`/`Ctrl+PageDown`), and
  direct tab selection (`Alt+1` through `Alt+9`). Users can rebind these keys.
  Web clients apply equivalent bindings only when the browser does not reserve
  the key for browser navigation.
- The CLI can request a new tab, window, or drop-down window for a command.
  A request without an explicit target creates a new tab in the active window
  when one is available and otherwise creates a normal window. A drop-down
  request uses the dedicated drop-down window and does not change ordinary
  window focus after it is hidden.
- Tab order, labels, selected tab, and session association are persisted and
  restored. A tab may select a profile and working directory. Session-provided
  titles are sanitized and cannot replace a user-pinned tab label.
- Profiles define shell or command, working directory, environment, font,
  theme, cursor, scrollback, bell, and key and mouse bindings. Secret values
  are not stored in profiles. Applicable visual and input settings reload
  without restarting sessions; process, shell, and working-directory changes
  apply only to newly created panes.
- The desktop GUI provides a configurable drop-down window. It has independent
  visibility and tab state and does not replace ordinary windows.
- Optional shell integration may mark prompt, command-start, and command-end
  boundaries, support prompt navigation and command-output selection, and
  report working directories. It is enabled only through explicit CASTERM
  configuration or a user-approved shell setup action. CASTERM never edits
  shell startup files silently and treats all reported paths and titles as
  untrusted data.
- URL detection, semantic selection, bell presentation, and screen-reader
  announcements are available in native surfaces. Screen-reader and keyboard
  operation must not depend on color or mouse input.

### Embedded Font Catalog and Fallback

- Embed these selectable font faces in the binary: SauceCodePro Nerd Font
  (Source Code Pro), SpaceMono Nerd Font, UbuntuMono Nerd Font,
  JetBrainsMono Nerd Font, FiraCode Nerd Font, Noto Sans Mono, Symbols Nerd
  Font Mono, and Noto Color Emoji. SauceCodePro Nerd Font is the default.
- The selected monospaced font renders terminal text. Symbols Nerd Font Mono
  is a separate fallback for Nerd Font and Powerline private-use symbols, so
  users do not need a different patched copy of every text face. Noto Color
  Emoji is used when the current renderer supports its color-font format.
- Fallback order is: selected face; bundled Symbols Nerd Font Mono for its
  covered private-use ranges; bundled Noto Color Emoji for emoji sequences;
  other bundled Noto fallback faces for their covered scripts; then a local
  platform font if local-font fallback is enabled. A missing glyph uses a
  visible replacement and never disappears silently.
- Font fallback may change glyph appearance but must not change the terminal
  cell width reported by the terminal core. Combining marks and emoji
  sequences render as one grapheme cluster; wide glyphs occupy the cell width
  defined by the terminal core. Copy and selection preserve the original
  Unicode text, not a font glyph or raster image.
- The catalog is available in native GUI, enhanced DRM/KMS console, and web
  terminal surfaces. Web font files are embedded in the binary and served
  locally; no CDN or runtime font download is used. Kernel VT compatibility
  mode uses the kernel's configured bitmap font and does not load these
  desktop font files.
- Font settings include family, size, line spacing, available weight/style,
  and ligature enablement. Unsupported styles or ligatures are disabled in the
  UI. Theme selection does not change font selection.
- Each font face and each Nerd Font glyph source keeps its own upstream
  notices and license. Assets are not embedded until the exact upstream
  revision, license, reserved font name, modifications, and required notices
  are recorded in the project's attribution material. The Nerd Font patcher
  license does not replace the licenses of its source fonts or glyph sets.

### Linux Virtual Console Modes

- **Kernel VT compatibility mode** runs the TUI on the existing Linux virtual
  terminal or serial login terminal. It uses that terminal's real dimensions,
  keymap, font, and terminal capabilities. It does not change system console
  settings. Color and glyph rendering are limited to what the kernel console
  driver and installed font support; unsupported emoji are rendered as a
  readable replacement or textual name.
- **Enhanced local console mode** is an explicitly launched Linux GUI
  frontend for an active local VT. It uses the active seat's DRM/KMS display
  access and renders a user-space terminal with 24-bit color, Unicode font
  fallback, and color emoji. It runs as the logged-in user, launches the
  selected shell or command in a PTY, handles VT deactivation, and restores
  the prior VT mode and display state on normal exit, signal, or startup
  failure. It does not replace getty, PAM, login, boot, emergency, or kernel
  console services. If active-seat DRM/KMS access is unavailable, it reports
  the reason and can fall back to kernel VT compatibility mode.
- The enhanced frontend never reads keyboard devices directly or grabs input
  from other sessions. It obtains display access through the active session
  manager and relinquishes it when the VT is inactive.
- **Vconsole settings management** is a separate explicit system action. It
  may inspect or change `KEYMAP`, `KEYMAP_TOGGLE`, `FONT`, `FONT_MAP`,
  `FONT_UNIMAP`, and `FONT_SCALE` only through a supported operating-system
  locale or vconsole management service. On systemd systems this is the
  systemd-localed/localectl interface. On systems without a supported service,
  CASTERM reports settings as read-only and provides the native administration
  command or documentation when known; it does not write `/etc/vconsole.conf`
  or distro-specific files directly.
- System-wide vconsole changes require the normal administrator authorization
  supplied by the operating system. They are never performed on application
  startup, by an ordinary user-level instance, or as a side effect of choosing
  a CASTERM theme. CASTERM does not edit bootloader or kernel command-line
  settings. If a boot-time override takes precedence, the UI identifies that
  the effective value may differ from the persisted vconsole setting.
- Kernel vconsole mode does not promise colored emoji. The enhanced DRM/KMS
  frontend is the supported path for color emoji on a physical Linux console;
  remote SSH and serial clients receive only the capabilities their terminal
  endpoint supports.

### Standards and Protocol References

- Terminal control functions: [ECMA-48](https://ecma-international.org/publications-and-standards/standards/ecma-48/).
- UTF-8 encoding: [RFC 3629](https://www.rfc-editor.org/rfc/rfc3629).
- Text segmentation and display width: [Unicode UAX #29](https://www.unicode.org/reports/tr29/)
  and [Unicode UAX #11](https://www.unicode.org/reports/tr11/).
- xterm extensions and control-sequence behavior: [XTerm Control Sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html). This is an implementation reference, not an IETF RFC.
- Linux framebuffer console limits and behavior: [Linux kernel framebuffer console documentation](https://www.kernel.org/doc/html/latest/fb/fbcon.html).
- Linux virtual-console configuration: [systemd `vconsole.conf`](https://www.freedesktop.org/software/systemd/man/latest/vconsole.conf.html).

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
- Font: embedded SauceCodePro Nerd Font by default; the built-in catalog and
  fallback order follow "Embedded Font Catalog and Fallback"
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
