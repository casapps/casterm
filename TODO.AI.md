# TODO.AI.md

- Complete the Part 5 configuration model: full schema validation and layered
  secret/environment/CLI precedence, init-only environment seeding, legacy key
  migration, reload/watch behavior, maintenance state, configuration
  write-back, and the complete documented operator surface.
- Resolve the `MODE=server` conflict between AI.md Parts 2/4 and Part 5 before
  implementing persona selection from environment or configuration.
- Implement the remaining Part 0–4 hybrid application requirements, including
  shared server/client core, complete HTTP/API route coverage, embedded web
  terminal assets, session sharing, runtime detection, and graceful service
  lifecycle behavior.
- Verify third-party theme licenses, source revisions, retrieval dates, and
  palette changes for the 93 bundled themes. Restore source provenance for the
  22 themes without recorded upstream URLs. `docs/theme-attributions.md` lists
  the known upstream project references and marks unresolved records.
- Review 10 allowed unmaintained-crate advisories from `cargo audit` and
  assess the duplicate `winreg` 0.10.1 / 0.52.0 versions reported by
  `cargo deny`.
