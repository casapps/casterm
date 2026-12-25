# Runtime and Configuration

- Select exactly one runtime persona per process: GUI, TUI, CLI, or server.
- Explicit server flags and subcommands select the server; noninteractive
  conditions alone must not start listeners.
- GUI detection considers both Wayland and X11 and avoids remote-shell GUI.
- TUI requires an interactive capable terminal; otherwise fall back to CLI.
- Outside application containers, the server bind default is `127.0.0.1` per
  `SPEC.md`; application containers use `[::]:80`.
- Configuration uses `server.yml`, ordered `server.d/` drop-ins, and
  `secrets.yml`; higher layers override lower layers without merging lists.
- Credentials stay in private `secrets.yml`; invalid tokens fail closed.
- Validate filesystem paths and reject traversal before using them.
- Parse flexible boolean inputs through `config::parse_bool()` or
  `config::is_truthy()`; never use `str::parse::<bool>()`.
- Preserve `NO_COLOR`, `TERM=dumb`, non-TTY, and CLI-over-environment output
  behavior.
