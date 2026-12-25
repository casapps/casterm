#!/usr/bin/env bash

set -euo pipefail

PROJECT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$PROJECT_DIR"

PROJECT_ORG=$(sed -n 's/^project_org:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
INTERNAL_NAME=$(sed -n 's/^internal_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
if [[ -z "$INTERNAL_NAME" ]]; then
  INTERNAL_NAME=$(sed -n 's/^project_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
fi

if [[ -z "$PROJECT_ORG" || -z "$INTERNAL_NAME" ]]; then
  echo "ERROR: project_org and internal_name must be set in IDEA.md" >&2
  exit 1
fi

if ! command -v cargo-deny >/dev/null 2>&1; then
  echo "ERROR: cargo-deny not found; run inside casjaysdev/rust:latest" >&2
  exit 1
fi

echo "Checking dependency licenses..."
cargo deny check licenses
if ! command -v cargo >/dev/null 2>&1; then
  echo "ERROR: cargo not found; run inside casjaysdev/rust:latest" >&2
  exit 1
fi

RUNS_DIR="${TMPDIR:-$HOME/.local/tmp}/${PROJECT_ORG}/${INTERNAL_NAME}/runs"
mkdir -p "$RUNS_DIR"
LICDIR=$(mktemp -d "$RUNS_DIR/${INTERNAL_NAME}-XXXXXX")
trap 'rm -r -- "$LICDIR"' EXIT

echo "Generating dependency license report..."
cargo deny list >"$LICDIR/licenses.csv"
cat "$LICDIR/licenses.csv"

echo "Verifying the committed cargo-about attribution..."
cargo about generate --fail about.hbs | sed '${/^$/d;}' >"$LICDIR/third-party.md"
awk '
  /^<!-- GENERATED: third-party crate attributions -->$/ { in_block = 1; next }
  /^<!-- END GENERATED: third-party crate attributions -->$/ { exit }
  in_block { print }
' LICENSE.md | sed '${/^$/d;}' >"$LICDIR/committed-third-party.md"
if ! cmp -s "$LICDIR/third-party.md" "$LICDIR/committed-third-party.md"; then
  echo "ERROR: LICENSE.md attribution does not match cargo-about output" >&2
  diff -u "$LICDIR/committed-third-party.md" "$LICDIR/third-party.md" || true
  exit 1
fi
