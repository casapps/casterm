# TODO.AI.md

- Complete the remaining product behavior in IDEA.md and SPEC.md: persistent
  instances and session relationships across native/server surfaces, complete
  workspace/window/pane management, GUI/web tabs, server-side terminal
  execution, file/security tools, localization and accessibility support, and
  graceful service lifecycle. Keep route, command, and page inventories paired
  with their docs as each feature lands.
- Implement durable maintenance recovery from AI.md: persist each open episode
  atomically with private permissions and fsync ordering; resume it after
  startup; make the audit exit event idempotent; record the notification
  decision before its at-most-once attempt; and remove the episode state only
  after audit and notification terminal state are durable. Current maintenance
  state is process-local.
- Complete frontend response mapping and route inventories. Current HTML
  about/help/health pages negotiate representations, while privacy, terms,
  DPO, MCP help, and the instance page do not return their paired API document
  for `Accept: application/json`; check every other server-owned page/action
  against AI.md's mapping and declared exceptions. Replace the current
  substring-based `Accept` checks with the specified media-range and quality
  negotiation. IDEA.md currently has no
  `### API routes` or `### Page routes` subsection; add the required inventories
  for project-defined routes, or explicit `No project-defined ...` entries
  where appropriate, before treating the current router as the contract.
- Complete the server configuration surface beyond the current `server` and
  `db` fields: validation and precedence, init-only environment seeding,
  migration and reload behavior, runtime administration, database/cache/log
  settings, and the full operator reference. `docs/configuration.md` currently
  documents only keys represented by the current loaders.
- Implement remaining required security/public protocol routes and controls,
  including security reporting, `security.txt`, PGP publication, discovery
  resources, and session sharing. Update `docs/api.md`, `docs/security.md`,
  and `docs/integrations.md` from the implemented route inventory.
- Complete `tests/docker.sh` and `tests/incus.sh` with the full required test
  cases. Incus still lacks the Docker suite parity and the systemd/OpenRC
  service install, lifecycle, and reboot-persistence checks; those depend on
  service commands and data persistence that are not implemented yet.
- Finish the PART 23 E2E contract. `tests/e2e/main.rs` and `tests/e2e.sh` now provide
  ignored SSR, JavaScript-off, and JavaScript-on checks for implemented public
  server pages, static resources, content negotiation, and invalid login
  handling. Cargo integration is still required: add `e2e = []` under
  `[features]`, add `thirtyfour` as a dev-dependency, and declare
  `[[test]] name = "e2e"`, `path = "tests/e2e/main.rs"`, and
  `required-features = ["e2e"]`. Keep cases ignored so all-features tests do
  not launch a browser. Then expand the suite as the app implements the
  required authenticated instance/session flows, terminal and workspace
  operations, theme and responsive controls, locale switching, and remaining
  feature create/read/update/delete/error paths. Add the universal full-link
  crawl, 500 error-page assertions, viewport overflow/navigation assertions,
  positive CSRF rejection coverage, and deterministic scenario fixtures/reset
  once their routes and supported service behavior exist. The test runner has
  not been executed, so runtime behavior remains unverified.
- Verify all 89 bundled theme records, including exact source revision,
  retrieval date, license terms, and modifications; restore provenance for
  themes marked with no source in `docs/theme-attributions.md`.
- Review the currently reported unmaintained-crate advisories and duplicate
  `winreg` versions; resolve or document each accepted finding in the project
  dependency policy.
- Regenerate and verify the third-party `LICENSE.md` section from the current
  Cargo.lock and complete bundled-asset attribution. Verify the project
  attribution and license drift gates against the generated output.
- Run the project-defined Docker test and quality gates and each applicable
  provider workflow after the current source and governance changes are
  integrated. No validation was run in the documentation/governance work
  session.
