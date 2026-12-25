## Project description

CASTERM is a unified terminal application for local shells, remote connections, serial consoles, and persistent multi-pane sessions.

## Project variables

project_name: casterm
project_org: casapps
internal_name: casterm
internal_org: casapps

## Business logic

- Provide terminal-emulator experiences for graphical desktops and console environments.
- Manage sessions, tabs, windows, and panes, including remote SSH and serial connections.
- Provide an optional web client: a browser terminal for attaching to and controlling sessions without SSH or a native client. It is off until the user starts it, always requires a login, and is reachable from the local machine only unless the user changes the listen address.
- Let a session owner share one session by link with other people, who watch read-only unless the owner grants them input; the owner can revoke access at any time. Several people can use a shared session at once, each with their own cursor.
- Support terminal applications and common terminal protocols, input methods, scrollback, search, and clipboard workflows.
- Include built-in file browsing, text editing, image viewing, connection management, and other frequently used terminal-adjacent features.
- Preserve and restore session organization and support automation of terminal sessions.
- Support theming, accessibility, and keyboard-driven workflows across supported platforms.
- Provide integrated AI assistance and project awareness as optional parts of terminal work.

## Third-party content

- Bundled terminal themes are third-party content and use cited upstream projects as their sources. Each theme may be redistributed only when its upstream terms permit it; the per-file source and license record is maintained in `docs/theme-attributions.md`.
