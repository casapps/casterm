# Project, Product, and Paths

- CASTERM is one Rust binary with native terminal surfaces and a full server.
- The server includes its web frontend and JSON backend; it is not a separate
  binary. Both personas share the project's application logic.
- Embedded application assets must work without network access at first run.
- Preserve the native application's terminal, session, SSH, serial, and file
  workflows while implementing the web client.
- Support Linux, macOS, and Windows, plus the BSD paths and service rules.
- Use stable `internal_name` and `internal_org` for on-disk identities.
- Keep config, data, cache, logs, and backups in their separate platform paths.
- Container-only paths `/config` and `/data` apply only inside containers.
- Release binary names use `{project_name}-{platform}-{arch}` and `.exe` on
  Windows; local binaries use the bare project name.
