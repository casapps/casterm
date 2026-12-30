# TODO.AI.md

- Complete the remaining product behavior in IDEA.md and SPEC.md: persistent
  instances and session relationships across native/server surfaces, complete
  workspace/window/pane management, GUI/web tabs, server-side terminal
  execution, file/security tools, localization and accessibility support, and
  graceful service lifecycle. Keep route, command, and page inventories paired
  with their docs as each feature lands.
- Finish the per-system-user token lifecycle: add web self-service rotation and
  verify all broker/database consistency and recovery cases. First-run private
  `user.token` creation and enrollment, plus `{project_name} token rotate`, are
  implemented and documented.
- Validate the separate GUI artifact across every supported release workflow
  and bundle the eight selectable/fallback font faces with their notices. The
  default binary now excludes GUI dependencies; the GitHub release and
  Makefile release paths build separate GUI artifacts. GUI startup still
  searches host font paths instead of embedding the required font catalog.
- Implement the shared component catalog and `/debug/components` gallery from
  AI.md, including every component state and size in both themes and directions.
  `components.css` still lacks the catalog's `.btn`, `.input`, `.panel`, and
  other shared component styles. The debug variables, sanitized-config, route,
  database, memory, and Tokio task diagnostics are mounted only in debug mode
  and require the configured operator token; `/debug/cache` reports unavailable
  because the server cache subsystem is not implemented, and `/debug/scheduler`
  reports unavailable because the scheduler is not implemented. `/debug/error500`
  uses the shared error renderer under the same gate. A private Unix PID file now
  honors `server.pid`, `--pid`, and `PID_FILE`, removes stale or reused-PID
  entries, and is removed
  on shutdown. Its check uses an ordered, read-only early peek of `server.pid`.
  Complete the signal-driven server startup and shutdown sequence.
- Implement the always-running built-in scheduler from AI.md PART 17, including
  persistent task history, catch-up, panic isolation, registered project tasks,
  and read-only status. `/debug/scheduler` currently reports that no scheduler
  is configured; it does not satisfy the scheduler implementation or status
  requirements.
- Complete `--status` with the Unix PID and Windows Service Control Manager
  informational lines and the persisted update result. The read-only
  `server.status` request, healthy-only success exit, CLI help, and Docker
  healthcheck wiring are implemented. Implement `--service` values `start`,
  `restart`, `stop`, `reload`, `--install`, `--uninstall`, `--disable`, and
  `--help` for supported init systems, and update installation docs from the
  real lifecycle.
- Implement durable maintenance recovery from AI.md: persist each open episode
  atomically with private permissions and fsync ordering; resume it after
  startup; make the audit exit event idempotent; record the notification
  decision before its at-most-once attempt; and remove the episode state only
  after audit and notification terminal state are durable. Current maintenance
  state is process-local.
- Complete frontend response mapping and route inventories. About, help, MCP
  help, privacy, terms, DPO, health, and instance-list pages now return their
  paired JSON documents for exact media ranges with positive quality values;
  the terminal page returns `406 NOT_ACCEPTABLE` because it has no JSON pair.
  Check every remaining server-owned page/action against AI.md's mapping and
  declared exceptions. The project-defined POST/DELETE instance API, instance
  form actions, terminal page, and WebSocket routes are now listed separately
  in IDEA.md's `### API routes` and `### Page routes`; GET instance listing is
  now inventoried too. A project-inventory test checks those methods against
  mounted routes, but the full AI.md drift test must also parse AI.md template
  inventories and compare RouteRegistry, PageRegistry, OpenAPI, and conditional
  mounts.
- Implement the remaining server template routes from AI.md: the security
  contact form, Swagger and GraphiQL pages, Swagger/GraphQL/MCP API routes,
  and guest preference pages and API/sync routes. API discovery/root and
  compatibility aliases, metrics endpoints and aliases, and versioned health
  text are mounted and documented. The `/healthz` alias is conditional on
  `healthz.root.enabled`.
- Complete the server configuration surface beyond the current `server` and
  `db` fields: validation and precedence, init-only environment seeding,
  migration and reload behavior, runtime administration, database/cache/log
  settings, and the full operator reference. `docs/configuration.md` currently
  documents only keys represented by the current loaders.
- Complete PART 8 URL and FQDN resolution: add Windows public-interface
  discovery, detect direct HTTPS from the listener, make `live_reload` fully
  refresh all URL consumers, and integrate the startup URL with the required
  startup banner. Verify wildcard/eTLD+1 behavior across every consumer. The
  resolver now validates and de-duplicates normalized `DOMAIN` entries,
  separates system hostname and `HOSTNAME` priorities, applies trusted proxy
  base-path headers, mounts configured base paths, and rejects WebSocket
  origins outside the own-origin set. Public security routes use request-time
  URL resolution and persisted learned-origin rows.
- Implement remaining required security/public protocol routes and controls,
  including the contact/security report flows, acknowledgments and report
  status pages, PGP publication/key management, MCP, generated llms endpoint
  discovery/schema output, other discovery resources, and session sharing.
  The llms.txt aliases, request-scoped API base URL, endpoint summary, custom
  sections, and anonymous GET/HEAD handling are implemented. `robots.txt` and
  a public-page `sitemap.xml` now use the configured allow/deny rules. Sitemap
  splitting is implemented with a configurable 1–50,000 URL file limit and
  numbered child routes. Sitemap entries include build-date metadata, page
  priority/frequency, and up to 1,000 HTTPS images when enabled. Add automatic
  route discovery so every eligible public page is included.
  Update
  `docs/integrations.md` from the implemented route inventory. The public
  security overview, policy page, and `security.txt` are documented in
  `docs/api.md` and `docs/security.md`.
- Complete `tests/docker.sh` and `tests/incus.sh` with the full required test
  cases. Incus still lacks the Docker suite parity and the systemd/OpenRC
  service install, lifecycle, and reboot-persistence checks; those depend on
  service commands and data persistence that are not implemented yet.
- Finish the PART 23 E2E contract. `tests/e2e/main.rs` and `tests/e2e.sh` provide
  ignored SSR, JavaScript-off, and JavaScript-on checks for implemented public
  server pages, static resources, content negotiation, invalid login handling,
  console errors, and failed asset/XHR requests. Cargo integration, the pinned
  `thirtyfour` API, and all three current browser tiers were verified in the
  isolated E2E runner.
  Keep cases ignored so all-features tests do not launch a browser. Expand the
  suite as the app implements the
  required authenticated instance/session flows, terminal and workspace
  operations, theme and responsive controls, locale switching, and remaining
  feature create/read/update/error paths. The operator-authenticated
  `/debug/error500` response now has an E2E status, body, and shared-theme-shell
  check, and the shared fallback renderer has HTML-theme and JSON-envelope unit
  checks. Add the universal full-link crawl, viewport overflow/navigation
  assertions, positive CSRF rejection coverage, and deterministic scenario
  fixtures/reset once their routes and supported service behavior exist.
- Complete the AI.md thin-entrypoint architecture: `src/main.rs` must contain
  only `main()`, configuration parsing/building belongs in `src/config.rs`,
  and startup, cancellation, and graceful shutdown belong in a testable
  library `app::run`. The thin entrypoint and library module now exist, and
  `app::run` has a listener-ready, request, cancellation, and clean-return test.
  `ServerConfig` still wraps CLI state instead of aggregating the merged file
  configuration. Linux system startup now creates the service group and user,
  prepares the account home, and repairs ownership of the config and home trees
  before starting the web child. Docker images set CONFIG_DIR, DATA_DIR,
  DATABASE_DIR, CACHE_DIR, and LOG_DIR; only CONFIG_DIR and DATABASE_DIR are
  fully used by their owning loaders, while registry files still use platform
  paths and cache/log path handling remains incomplete. Complete the ordered
  startup pipeline, cross-platform identity setup, remaining path and mode
  repair, logging, PID handling, and step 13 file-backed config loading. SIGTERM,
  SIGINT, and SIGQUIT
  now enter graceful
  cancellation; SIGHUP handling, log reopen, status dump, and the complete
  startup signal table remain. Move the startup responsibilities into the
  library runtime and test empty-install and prior-release startup shapes.
- Verify all 89 bundled theme records, including exact source revision,
  retrieval date, license terms, and modifications; restore provenance for
  themes marked with no source in `docs/theme-attributions.md`.
- Complete bundled-asset attribution, including the exact provenance and
  licensing details for every embedded theme and font.
- Run and resolve each applicable provider workflow after the current source
  and governance changes are integrated.
- Run the FreeBSD release binary on a FreeBSD guest and verify startup,
  `--status`, and the required service behavior. The Docker toolchain now
  cross-compiles the release target with AWS-LC assembly disabled, and
  `llvm23-objdump -p` confirms that it depends only on AI.md's four permitted
  FreeBSD base libraries. The available Incus host has `/dev/kvm` but no QEMU
  executable, so the FreeBSD guest runtime checks remain outstanding.
