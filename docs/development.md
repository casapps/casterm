# Development Guide

## Prerequisites

- Docker
- GNU Make
- Git

All Rust toolchain and project execution runs inside the
`casjaysdev/rust:latest` container. Do not run Cargo or a built CASTERM binary
directly on the host. Build output, coverage, and dependency caches live under
the project-scoped temporary directory outside the checkout.

## Build

```sh
make build
```

The Makefile builds the declared target matrix in a bounded Docker container.
Local binaries are written under `$PROJECT_TMP_DIR/rust/bin/`; release
artifacts use `$PROJECT_TMP_DIR/rust/release/`.

## Test and quality gate

```sh
make test
```

`make test` is the Phase 1 toolchain gate and runs the basic binary-validation
tier. It includes formatting, linting, vulnerability and license checks,
tests, coverage, and basic binary checks. The standalone Incus, VM, browser
end-to-end, and GUI smoke tests are explicit developer-run tiers. Test data
and coverage output stay outside the checkout.

## Browser end-to-end checks

Run the optional E2E suite manually when Docker is available:

```sh
./tests/e2e.sh
```

The runner starts a pinned Selenium Chromium sidecar and a Rust toolchain
container on a private Docker network. The Rust test starts one temporary
server against an isolated SQLite database and runs the SSR, JavaScript-off,
and JavaScript-on browser tiers. Logs, HTML captures, and screenshots are
stored under the project-scoped temporary directory when the run fails and
removed after a successful run. The suite is intentionally not part of
`make test` or the commit gate. It currently checks the implemented public
server pages, content negotiation, static resources, and invalid login
handling; feature flows that the server does not yet implement remain listed
in `TODO.AI.md`.

## Docker image

```sh
make docker
```

The command builds the local-platform image and does not publish it. CI owns
multi-platform publication.

## Documentation

The docs site uses MkDocs Material. Set `SITE_DIR` to a disposable directory
under the project-scoped temporary root before building; output never belongs
in the checkout:

```sh
docker run --rm \
  -v "$PWD":/app \
  -v "$SITE_DIR":/site \
  -w /app \
  python:3.14-slim \
  sh -c 'python -m pip install --disable-pip-version-check -r docs/requirements.txt && python -m mkdocs build --site-dir /site'
```

Review the changed files against the current `AI.md` sections before
committing. `TODO.AI.md` contains only work that remains unfinished.
