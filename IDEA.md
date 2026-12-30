## Project description

CASTERM is a unified terminal application for local shells, remote
connections, serial consoles, and persistent multi-pane sessions. It combines
graphical, terminal, command-line, and optional authenticated browser access
with built-in terminal-adjacent tools and coding-agent workflows.

## Project variables

project_name: casterm
project_org: casapps
internal_name: casterm
internal_org: casapps

## Business logic

### Product surfaces and platforms

- Provide GUI, TUI, CLI, and optional browser surfaces over shared session,
  workspace, window, pane, connection, and agent capabilities. Select a useful
  available surface automatically and let users choose one explicitly.
- Provide desktop-style tabs in the GUI and browser terminal. Each tab holds
  an independent session or workspace view; users can create, close, reorder,
  rename, and switch tabs with the keyboard or pointer. Preserve tab state on
  restart and allow each tab to have its own profile and working directory.
  The CLI can request a new tab, window, or drop-down window for a command.
- Support graphical desktops and console environments on Linux, macOS,
  Windows, and BSD. Support X11 and Wayland as first-class Linux and BSD GUI
  backends.
- Keep the web client off until the user starts it. It always requires login,
  defaults to localhost, and follows the listener, authentication, TLS, and
  WebSocket contracts in `SPEC.md`.
- Make the web client responsive across phones, tablets, laptops, desktops,
  and high-resolution displays, with touch, keyboard, and pointer controls.
- Work without mandatory configuration. Let users customize settings and key
  bindings.

### Sessions, workspaces, windows, and panes

- Organize persistent terminal work into named user-owned instances, sessions,
  workspaces, windows, and panes. A named socket instance can contain many
  workspaces; a workspace contains windows and panes. Use names consistently
  in the native, TUI, CLI, and web interfaces, and explain their relationship
  in user-facing help.
- A pane can run a local shell or command, SSH connection, serial console, or
  coding agent. Preserve its working directory and connection context when
  creating a related pane where the target supports it.
- Create, attach to, detach from, switch, list, rename, clone, move, and close
  instances, workspaces, windows, and panes as appropriate to each layer.
  Allow a pane name without an explicit workspace to target the current
  workspace.
- The CLI accepts socket, workspace, pane, and directory options in any
  order, with an optional command. Without a directory, use the caller's
  current directory; without a command, start the user's shell. When the
  requested workspace or pane already exists, select it and ignore the
  supplied directory and command.
- Provide a batch operation that takes a workspace, parent directory, and
  command. For each immediate child directory, create or select a pane named
  for that directory, use it as the pane's working directory, and start the
  command. Ignore non-directory entries. Existing matching panes are selected
  without replacing their directory or command.
- Provide a repository shortcut on the current instance. Use the repository's
  push destination owner or organization as the workspace and repository name
  as the pane; resolve the push destination first and fall back to `origin`.
- Persist and restore instance, workspace, window, pane, and command state.
  Restore everything by default. An `ask` setting prompts once for an all-or-
  none restore; a falsey value or `none` disables restore, and `always` enables
  it. Discarding a recovery snapshot does not silently deregister an instance.
- Support reusable workspace presets for shells, development languages,
  coding-agent work, DevOps, monitoring, databases, builds, tests, SSH, serial
  work, and general productivity. Users can customize and name presets.

### Multiplexer and terminal workflows

- Provide splits, pane navigation and resizing, pane reordering, layouts,
  zoom, copy mode, scrollback, search, nested multiplexer use, and consistent
  numbering within instance, workspace, window, and pane switchers.
- Support synchronized input and sending a command or input to selected or all
  panes. Show which panes will receive broadcast input and identify targets
  before applying it.
- Make keyboard and mouse simultaneous first-class input methods for focus,
  switching, splitting, resizing, scrolling, selection, and copying. Forward
  mouse events when a pane application requests terminal mouse input, with an
  explicit modifier override for CASTERM selection and scrolling.
- Provide platform clipboard integration through mouse selection and keyboard
  shortcuts. Use familiar terminal copy/paste shortcuts (Ctrl+Shift+C/V and
  platform equivalents) while preserving Ctrl+C as the pane interrupt.
  Extract only selected pane text, without gutters or decorations; join
  soft-wrapped rows and preserve real line breaks.
- Support terminal applications and common terminal protocols, input methods,
  terminal sizing, accessibility, and keyboard-driven workflows.
- Show status for the active instance, workspace, window, pane, prefix, copy
  mode, synchronized input, Git state, and process state. Adapt status content
  to available width. Optional online or availability widgets may be enabled
  by the user.
- Provide activity, silence, and bell notifications, desktop notifications,
  and in-application notification history across panes.
- Provide built-in equivalents of common multiplexer plugins and conveniences,
  including persistence and restore, prefix and Git indicators, tiling
  navigation, file-tree access, file opening, pane controls, editor-aware
  navigation, status widgets, and clipboard support. Do not require a plugin
  manager or runtime plugin ecosystem.

### Terminal emulation and desktop features

- Implement a documented, tested terminal compatibility profile based on
  ECMA-48 and the common xterm application interface. Support UTF-8, 256-color
  SGR, 24-bit color, alternate screen, bracketed paste, focus and mouse
  reporting, OSC 8 hyperlinks, and safe clipboard integration. Advertise only
  capabilities that CASTERM actually implements.
- Render Unicode combining sequences, grapheme clusters, wide characters,
  emoji, font fallback, and optional ligatures correctly. Keep terminal cell
  width, cursor movement, selection, copy, and resize behavior consistent.
- Support Kitty graphics and Sixel as optional negotiated terminal graphics
  protocols, with bounded resource use and a text or placeholder fallback
  where a surface does not support graphics.
- Provide configurable profiles for shell or command, working directory,
  environment, font, theme, cursor, scrollback, bell, and key and mouse
  bindings. Support live reload of applicable settings and make profile
  selection available when creating a tab or pane.
- Support clickable safe URLs, semantic selection, command-output selection,
  prompt navigation, visual and audio bell choices, and optional shell
  integration for supported shells without silently editing shell startup
  files.
- Provide a drop-down desktop window that can be shown or hidden by a
  configurable shortcut. Keep it separate from ordinary windows and tabs.
- Support native accessibility, high-contrast themes, and screen-reader
  announcements for terminal controls and state.

### Built-in font library

- Embed a curated font library in the CASTERM binary so fonts work offline and
  do not require system-wide installation. The default is SauceCodePro Nerd
  Font (Source Code Pro); also include SpaceMono Nerd Font, UbuntuMono Nerd
  Font, JetBrainsMono Nerd Font, FiraCode Nerd Font, Noto Sans Mono, Symbols
  Nerd Font Mono, and Noto Color Emoji.
- Use the selected monospaced face for terminal cells and use the separate
  Symbols Nerd Font Mono face as a shared fallback for Nerd Font and Powerline
  private-use glyphs. Use Noto Color Emoji for color emoji where the rendering
  surface supports its color-font format. Keep emoji and symbols aligned to
  terminal cells without changing cursor or selection widths.
- Let users select a built-in or locally installed font, set size and line
  spacing, choose available weights and styles, and enable or disable font
  ligatures. Profiles can choose these settings. Font settings are independent
  of color themes.
- Provide deterministic font fallback for combining marks, wide characters,
  emoji, and configured script coverage. Show a readable missing-glyph
  replacement when no available face contains a character.
- Keep the font catalog curated and extensible. Additional families are added
  only with their exact upstream source, version, license, notices, and any
  reserved-font-name requirements recorded before bundling.

### Linux console and vconsole

- Run the TUI from existing Linux virtual terminals and serial login consoles,
  respecting their actual terminal size, keymap, font, and advertised
  capabilities.
- Provide an optional enhanced Linux console frontend that uses the active
  local display through DRM/KMS and renders a full Unicode terminal with
  24-bit color, font fallback, and color emoji. It runs as the logged-in user,
  restores the kernel text console on exit or failure, and does not replace
  login, PAM, getty, boot, or emergency-console services.
- Provide an explicit, opt-in vconsole settings manager for supported Linux
  systems. It can inspect and change the virtual-console keymap, toggle
  keymap, font, font map, Unicode map, and supported font scaling through the
  platform's locale or console-management service. It does not change boot
  loader or kernel command-line settings.
- Keep the kernel virtual console as a reliable fallback. Its color, Unicode,
  and glyph rendering remain limited by the kernel, driver, and installed
  bitmap font; unsupported emoji use a readable text fallback. Enhanced
  color emoji require CASTERM's DRM/KMS frontend and a compatible display
  driver.
- Do not require administrator privileges for ordinary terminal use. Applying
  system-wide vconsole settings requires the operating system's normal
  administrator authorization and is never done implicitly.

### Connections and terminal-adjacent tools

- Support local shells, remote SSH connections, and serial consoles as
  first-class pane types. Provide connection management and useful reconnect,
  authentication, and connection-state workflows.
- Include built-in file browsing, text editing, image viewing, and other
  frequently used terminal-adjacent features.
- Support automation of terminal sessions and common development workflows.

### Coding-agent workflows

- Treat Claude Code, Codex, OpenCode, Gemini, and other command-line coding
  agents as first-class pane participants alongside ordinary shells.
- Let users start and stop agents, send input to their panes, group agents,
  inspect their state, and broadcast input to selected agent panes.
- Show states such as working, waiting, blocked, done, and error when they can
  be inferred from observed process and terminal activity. Keep detection
  useful for unknown command-line agents.
- Keep agent processes and data local to the user's machine. CASTERM does not
  send commands, terminal output, environment values, or workspace state to a
  remote service as part of ordinary operation. Optional AI assistance may use
  a remote service only when the user configures and invokes it.

### Browser access and session sharing

- When the operator explicitly enables server debug mode, provide diagnostic
  routes (`/debug/vars`, `/debug/config`, `/debug/routes`, `/debug/cache`,
  `/debug/db`, `/debug/scheduler`, `/debug/error500`, `/debug/components`,
  `/debug/memory`, and `/debug/tasks`) only behind the configured server
  operator token. Debug mode never bypasses authentication. The component
  gallery covers the complete shared component state matrix in both themes
  and text directions.
- On Unix hosts outside application containers, prevent duplicate foreground
  server instances with a private PID file. Allow the file path to be set by
  `--pid` or `PID_FILE`, and let `server.pid: false` disable PID tracking.
- Give each operating-system user a private `sys_` token on first run. Store
  the raw token in that user's private `user.token` file, enroll only its
  SHA-256 hash with the local server, and allow rotation from the user's shell
  with `casterm token rotate`. Browser self-service rotation discloses the new
  token once and updates the same private file.
- Let an authenticated user list, open, close, and switch among their own
  instances, workspaces, and panes in the browser, then attach to terminal
  work without SSH or a native client.
- Let a session owner create a time-limited share link for one session. Guests
  are read-only by default; the owner may grant or revoke input access per
  guest and revoke a link at any time. Revoking a link disconnects its guests
  immediately.
- A share link uses a random 32-byte token; store only its SHA-256 hash and
  compare it in constant time. It expires after 24 hours. Exchange it for a
  cookie scoped to that session, redirect to remove the token from the address
  bar, and set `Referrer-Policy: no-referrer`. A share cookie grants no access
  to other sessions or APIs.
- Guests connecting from another machine require a non-loopback listener and
  TLS as defined in `SPEC.md`.
- Support simultaneous viewers with a distinct cursor color per client,
  optional cursor sharing per session, and cursor updates limited to 10 per
  second per client. Show a logged-in user's system username and a generated
  guest label for a share guest. Cursor sharing does not grant input access.

### API routes

| Path | Method | Auth | Purpose | Request/response |
|---|---|---|---|---|
| `/api/v1/instances` | GET | `sys_` bearer token | List the user's instances | No body; `200` with `data.instances`; `503` when the per-user instance service is unavailable |
| `/api/v1/instances` | POST | `sys_` bearer token | Create a named or automatically named instance | JSON `{ "name": "optional-name" }`; `201` with `data.instance`; `422` for an invalid name; `503` when the per-user instance service is unavailable |
| `/api/v1/instances/{name}` | DELETE | `sys_` bearer token | Close one of the user's instances | No body; `200` with `data.closed`; `404` for an invalid name; `503` when the per-user instance service is unavailable |
| `/ws` | GET | Same-origin request with a valid system-user session cookie or `sys_` bearer token | Upgrade to the terminal WebSocket relay for an instance | Query `instance` is required; successful requests upgrade to WebSocket; invalid Origin returns `403`, missing identity `401`, invalid instance `400`, unavailable instance service `503` |

### Page routes

| Path | Method | Page or action | Auth | Purpose | Form fields | Paired API route |
|---|---|---|---|---|---|---|
| `/instances` | GET | Instance list page | Browser session cookie or `sys_` bearer token | List the user's active instances | N/A | `GET /api/v1/instances` |
| `/instances` | POST | Create instance action | Browser session cookie and valid CSRF token | Create an instance and redirect to its terminal page | URL-encoded `name` (optional), `csrf_token` | `/api/v1/instances` |
| `/instances/{name}/close` | POST | Close instance action | Browser session cookie and valid CSRF token | Close an instance and redirect to the instance list | URL-encoded `csrf_token` | `/api/v1/instances/{name}` |
| `/terminal/{name}` | GET | Terminal page | Browser session cookie or `sys_` bearer token | Render the terminal page for an instance; its terminal transport uses the WebSocket API route | N/A | `/ws` |

### Stored data, ownership, and trust boundaries

- Store configuration, instance records and runtime state, layouts, recovery
  snapshots, notification history, and agent metadata in per-user,
  platform-standard locations.
- Each user's named instances and terminal processes remain owned and
  controlled by that user. The optional `{internal_name}_server.sock` registry
  records and discovers named instances across users but does not carry
  terminal I/O, start processes, or grant cross-user control. Users may
  register, update, and remove only their own records; discovery returns only
  the caller's instances. Instance control uses that user's own socket.
- A user-level socket trusts same-user local clients and verifies access using
  private per-user IPC paths and peer identity where supported. Ordinary
  operation requires no administrator privileges; a system-scope registry is
  optional and does not change ownership of clients, instances, or processes.
- Browser clients authenticate as a user and can access only that user's
  instances, except for the explicit, session-scoped guest permissions created
  through session sharing.
- Treat configuration, process output, command lines, working directories,
  agent text, and session content as untrusted and sensitive. Render them as
  data, validate them before filesystem or process actions, and exclude them
  from ordinary logs.
- Starting, stopping, or sending input to a process can affect the user's
  projects. The interface identifies the target pane and any additional
  recipients before applying those actions.
- Protect registry records, user sockets, process input, saved state, and
  configuration. Resist attempts by another local user to discover or control
  instances, and attempts by remote users to bypass browser authentication or
  Origin checks. Render terminal escape sequences and agent text safely.
- CASTERM has no required external service, paid tier, account, or mandatory
  telemetry. Do not send multiplexer or terminal state to a remote service as
  part of ordinary operation.

### Compatibility and non-goals

- Preserve familiar screen and tmux session, socket, workspace, pane, and
  keybinding workflows where practical, with built-in equivalents for common
  plugin features.
- Existing screen, tmux, or other terminal configuration and saved state do
  not need to be imported for the initial product.
- Do not require a plugin ecosystem, paid tier, account, administrator
  privileges, or mandatory telemetry for ordinary local use.
- Session sharing is an explicit permission granted by the owner; it does not
  expose unrelated sessions or grant general access to the owner's processes.

### Third-party content

- Bundled terminal themes are third-party content and use cited upstream
  projects as their sources. Each theme may be redistributed only when its
  upstream terms permit it; the per-file source and license record is
  maintained in `docs/theme-attributions.md`.
- The built-in font catalog contains third-party font files and Nerd Font
  glyphs. Preserve each upstream font and glyph-set license and required
  notices in `LICENSE.md`; identify exact asset versions, sources, and
  modifications in the font attribution record before adding font binaries.

| Built-in item | Upstream source | License basis |
|---|---|---|
| SauceCodePro Nerd Font | [Nerd Fonts](https://github.com/ryanoasis/nerd-fonts), based on [Adobe Source Code Pro](https://github.com/adobe-fonts/source-code-pro) | Source Code Pro SIL OFL 1.1 with reserved name `Source`; use the patched family name and retain Nerd Font glyph-set notices and licenses |
| SpaceMono Nerd Font | [Nerd Fonts](https://github.com/ryanoasis/nerd-fonts), based on [Space Mono](https://github.com/googlefonts/spacemono) | SIL OFL 1.1 plus Nerd Font glyph-set notices and licenses |
| UbuntuMono Nerd Font | [Nerd Fonts](https://github.com/ryanoasis/nerd-fonts), based on the [Ubuntu Font Family](https://canonical.com/legal/font-licence) | Ubuntu Font Licence 1.0 plus Nerd Font glyph-set notices and licenses |
| JetBrainsMono Nerd Font | [Nerd Fonts](https://github.com/ryanoasis/nerd-fonts), based on [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) | SIL OFL 1.1 plus Nerd Font glyph-set notices and licenses |
| FiraCode Nerd Font | [Nerd Fonts](https://github.com/ryanoasis/nerd-fonts), based on [Fira Code](https://github.com/tonsky/FiraCode) | SIL OFL 1.1 plus Nerd Font glyph-set notices and licenses |
| Noto Sans Mono | [Noto Sans Mono](https://github.com/notofonts/NotoSansMono) | SIL OFL 1.1 |
| Symbols Nerd Font Mono | [Nerd Fonts Symbols Only](https://github.com/ryanoasis/nerd-fonts) | Preserve every included symbol source's license and notice |
| Noto Color Emoji | [Noto Emoji](https://github.com/googlefonts/noto-emoji) | SIL OFL 1.1 for the font asset |

The first bundled asset update records the exact upstream release and font
revision for every row, retrieval date, file hash, license text or reference,
and any patching or subset changes. Nerd Fonts is an aggregator and patcher;
its own license does not replace the licenses of its source fonts or glyph
sets.
