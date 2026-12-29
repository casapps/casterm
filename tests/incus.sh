#!/usr/bin/env bash
# shellcheck shell=bash
# - - - - - - - - - - - - - - - - - - - - - - - - -
##@Version           :  202612271609-git
# @@Author           :  Casapps
# @@Contact          :
# @@License          :  MIT
# @@ReadME            :  README.md
# @@Copyright        :  Copyright (c) 2026 Casapps
# @@Created          :  Sunday, December 27, 2026 11:36 EST
# @@File             :  incus.sh
# @@Description      :  Run CASTERM checks in disposable Incus containers
# @@Changelog        :  Add the required Incus test entrypoint
# @@TODO             :
# @@Other            :
# @@Resource         :
# @@Terminal App     :  no
# @@sudo/root        :  no
# @@Template         :  shell/bash
# - - - - - - - - - - - - - - - - - - - - - - - - -
# shellcheck disable=SC1001,SC1003,SC2001,SC2003,SC2016,SC2031,SC2090,SC2115,SC2120,SC2155,SC2199,SC2229,SC2317,SC2329
# - - - - - - - - - - - - - - - - - - - - - - - - -
export VERSION="202612271609-git"
set -eo pipefail

SCRIPT_DIR=${BASH_SOURCE[0]%/*}
if [[ "$SCRIPT_DIR" == "${BASH_SOURCE[0]}" ]]; then SCRIPT_DIR=.; fi
SCRIPT_DIR="$(cd -- "$SCRIPT_DIR" && pwd)"
PROJECT_DIR="$(cd -- "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_DIR"

MODE="${1:-all}"
case "$MODE" in
  systemd | openrc) MODES=("$MODE") ;;
  all) MODES=(systemd openrc) ;;
  *)
    echo "Usage: $0 [systemd|openrc|all]" >&2
    exit 2
    ;;
esac
if ! command -v incus >/dev/null 2>&1; then
  echo 'ERROR: Incus is required for this test tier.' >&2
  exit 69
fi
if ! command -v docker >/dev/null 2>&1; then
  echo 'ERROR: Docker is required to build the test binary.' >&2
  exit 69
fi
if ! docker info >/dev/null 2>&1; then
  echo 'ERROR: Docker is installed but its daemon is unavailable.' >&2
  exit 69
fi
if ! incus info >/dev/null 2>&1; then
  echo 'ERROR: Incus is installed but unavailable to this user.' >&2
  exit 69
fi

PROJECT_NAME="$(sed -n 's/^project_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')"
PROJECT_ORG="$(sed -n 's/^project_org:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')"
INTERNAL_NAME="$(sed -n 's/^internal_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')"
INTERNAL_NAME="${INTERNAL_NAME:-$PROJECT_NAME}"
PROJECT_TMP_DIR="${PROJECT_TMP_DIR:-${TMPDIR:-$HOME/.local/tmp}/$PROJECT_ORG/$INTERNAL_NAME}"
RUN_DIR=''
INSTANCES=()
__cleanup() {
  local instance
  for instance in "${INSTANCES[@]}"; do
    incus delete --force "$instance" >/dev/null 2>&1 || true
  done
  if [[ -n "$RUN_DIR" && -d "$RUN_DIR" ]]; then rm -r -- "$RUN_DIR"; fi
}
trap __cleanup EXIT INT TERM

mkdir -p "$PROJECT_TMP_DIR/runs" "$PROJECT_TMP_DIR/rust/cargo/registry" "$PROJECT_TMP_DIR/rust/cargo/git" "$PROJECT_TMP_DIR/rust/sccache" "$PROJECT_TMP_DIR/rust/target"
RUN_DIR="$(mktemp -d "$PROJECT_TMP_DIR/runs/${INTERNAL_NAME}-XXXXXX")"
BUILD_ID="$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')"
docker run --rm --name "${PROJECT_NAME}-${BUILD_ID}" --memory=8g --cpus=2 \
  -v "$PWD:/app" \
  -v "$PROJECT_TMP_DIR/rust/cargo/registry:/usr/local/share/cargo/registry" \
  -v "$PROJECT_TMP_DIR/rust/cargo/git:/usr/local/share/cargo/git" \
  -v "$PROJECT_TMP_DIR/rust/sccache:/root/.cache/sccache" \
  -v "$PROJECT_TMP_DIR/rust/target:/app/target" \
  -w /app casjaysdev/rust:latest sh -c 'cargo build --bin casterm --target x86_64-unknown-linux-musl'
cp "$PROJECT_TMP_DIR/rust/target/x86_64-unknown-linux-musl/debug/$PROJECT_NAME" "$RUN_DIR/$PROJECT_NAME"

for mode in "${MODES[@]}"; do
  SUFFIX="$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')"
  INSTANCE="${PROJECT_NAME}-${SUFFIX}"
  INSTANCES+=("$INSTANCE")
  if [[ "$mode" == systemd ]]; then
    IMAGE='images:debian/trixie'
    incus launch "$IMAGE" "$INSTANCE" --ephemeral -c limits.cpu=2 -c limits.memory=6GiB -c limits.cpu.priority=2
    timeout 900 incus exec "$INSTANCE" -- sh -c 'apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y curl jq ca-certificates'
  else
    IMAGE='images:alpine/3.25'
    incus launch "$IMAGE" "$INSTANCE" --ephemeral -c limits.cpu=2 -c limits.memory=6GiB -c limits.cpu.priority=2
  fi
  timeout 60 incus file push "$RUN_DIR/$PROJECT_NAME" "$INSTANCE/tmp/$PROJECT_NAME"
  timeout 60 incus exec "$INSTANCE" -- chmod 0755 "/tmp/$PROJECT_NAME"
  timeout 60 incus exec "$INSTANCE" -- "/tmp/$PROJECT_NAME" --version
  timeout 60 incus exec "$INSTANCE" -- "/tmp/$PROJECT_NAME" --help
  timeout 60 incus exec "$INSTANCE" -- sh -c "/tmp/$PROJECT_NAME --server user --port 64580 >/tmp/casterm.log 2>&1 &"
  ready=0
  for _ in $(seq 1 60); do
    if [[ "$mode" == systemd ]]; then
      health_command=(curl -q -fsS -H 'Accept: application/json' http://127.0.0.1:64580/server/healthz)
    else
      health_command=(wget -q -O - --header='Accept: application/json' http://127.0.0.1:64580/server/healthz)
    fi
    if timeout 60 incus exec "$INSTANCE" -- "${health_command[@]}" >"$RUN_DIR/${mode}-health.json"; then
      ready=1
      break
    fi
    sleep 1
  done
  if [[ "$ready" != 1 ]]; then
    timeout 60 incus exec "$INSTANCE" -- cat /tmp/casterm.log >&2 || true
    echo "ERROR: CASTERM server did not become ready in $mode container." >&2
    exit 1
  fi
  grep -- '"status"' "$RUN_DIR/${mode}-health.json" >/dev/null || {
    echo "ERROR: health response missing status in $mode container." >&2
    exit 1
  }
  echo "Incus $mode container smoke checks passed."
done
# - - - - - - - - - - - - - - - - - - - - - - - - -
# ex: ts=2 sw=2 et filetype=sh
