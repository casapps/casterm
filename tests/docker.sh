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
# @@File             :  docker.sh
# @@Description      :  Build and smoke test CASTERM in Docker
# @@Changelog        :  Add the required Docker test tier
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

PROJECT_NAME="$(sed -n 's/^project_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')"
PROJECT_ORG="$(sed -n 's/^project_org:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')"
INTERNAL_NAME="$(sed -n 's/^internal_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')"
INTERNAL_NAME="${INTERNAL_NAME:-$PROJECT_NAME}"
PROJECT_TMP_DIR="${PROJECT_TMP_DIR:-${TMPDIR:-$HOME/.local/tmp}/$PROJECT_ORG/$INTERNAL_NAME}"
RUN_DIR=''
CONTAINERS=()
__cleanup() {
  local container
  for container in "${CONTAINERS[@]}"; do
    docker rm -f "$container" >/dev/null 2>&1 || true
  done
  if [[ -n "$RUN_DIR" && -d "$RUN_DIR" ]]; then
    rm -r -- "$RUN_DIR"
  fi
}
trap __cleanup EXIT INT TERM

if ! command -v docker >/dev/null 2>&1; then
  echo 'ERROR: Docker is required.' >&2
  exit 69
fi
if ! docker info >/dev/null 2>&1; then
  echo 'ERROR: Docker is installed but its daemon is unavailable.' >&2
  exit 69
fi
if [[ -z "$PROJECT_NAME" || -z "$PROJECT_ORG" ]]; then
  echo 'ERROR: IDEA.md must define project_name and project_org.' >&2
  exit 1
fi
mkdir -p "$PROJECT_TMP_DIR/runs" "$PROJECT_TMP_DIR/rust/cargo/registry" "$PROJECT_TMP_DIR/rust/cargo/git" "$PROJECT_TMP_DIR/rust/sccache" "$PROJECT_TMP_DIR/rust/target"
RUN_DIR="$(mktemp -d "$PROJECT_TMP_DIR/runs/${INTERNAL_NAME}-XXXXXX")"
SUFFIX="$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')"
BUILD_NAME="${PROJECT_NAME}-${SUFFIX}"
BUILD_IMAGE='casjaysdev/rust:latest'
CONTAINERS+=("$BUILD_NAME")

echo 'Building CASTERM debug binary in the Rust toolchain container.'
docker run --rm --name "$BUILD_NAME" --memory=8g --cpus=2 \
  -v "$PWD:/app" \
  -v "$PROJECT_TMP_DIR/rust/cargo/registry:/usr/local/share/cargo/registry" \
  -v "$PROJECT_TMP_DIR/rust/cargo/git:/usr/local/share/cargo/git" \
  -v "$PROJECT_TMP_DIR/rust/sccache:/root/.cache/sccache" \
  -v "$PROJECT_TMP_DIR/rust/target:/app/target" \
  -w /app "$BUILD_IMAGE" sh -c 'cargo build --bin casterm --target x86_64-unknown-linux-musl'
cp "$PROJECT_TMP_DIR/rust/target/x86_64-unknown-linux-musl/debug/$PROJECT_NAME" "$RUN_DIR/$PROJECT_NAME"

TEST_NAME="${PROJECT_NAME}-$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')"
CONTAINERS+=("$TEST_NAME")
echo 'Checking version, help, binary metadata, and authenticated server pages in Alpine.'
docker run --rm --name "$TEST_NAME" -v "$RUN_DIR:/app" alpine:latest sh -c '
  set -e
  apk add --no-cache curl bash file jq tzdata ca-certificates >/dev/null
  export XDG_CONFIG_HOME=/app/config XDG_DATA_HOME=/app/data XDG_CACHE_HOME=/app/cache
  chmod +x "/app/'"$PROJECT_NAME"'"
  "/app/'"$PROJECT_NAME"'" --version
  "/app/'"$PROJECT_NAME"'" --help >/app/help.txt
  grep -- "'"$PROJECT_NAME"'" /app/help.txt >/dev/null
  file "/app/'"$PROJECT_NAME"'"
  cp "/app/'"$PROJECT_NAME"'" /app/casterm-renamed
  chmod +x /app/casterm-renamed
  /app/casterm-renamed --help >/app/renamed-help.txt
  grep -- casterm-renamed /app/renamed-help.txt >/dev/null
  if ! "/app/'"$PROJECT_NAME"'" --list-themes >/app/themes.txt; then
    echo ERROR: --list-themes failed in Alpine. >&2
    exit 1
  fi
  if [ ! -s /app/themes.txt ]; then
    echo ERROR: --list-themes returned no embedded themes in Alpine. >&2
    exit 1
  fi
  instance_name=docker-smoke
  server_pid=
  cleanup() {
    if [ -n "$server_pid" ]; then
      "/app/'"$PROJECT_NAME"'" --close-instance --socket "$instance_name" >/dev/null 2>&1 || true
      kill "$server_pid" 2>/dev/null || true
    fi
  }
  trap cleanup EXIT INT TERM
  "/app/'"$PROJECT_NAME"'" --server user --address 0.0.0.0 --port 64580 >/app/casterm.log 2>&1 &
  server_pid=$!
  ready=0
  for attempt in $(seq 1 30); do
    if curl -q -fsS -H "Accept: application/json" http://127.0.0.1:64580/server/healthz >/app/health.json 2>/dev/null; then ready=1; break; fi
    sleep 1
  done
  [ "$ready" = 1 ] || { grep -v "operator token" /app/casterm.log >&2; echo "ERROR: server did not become ready" >&2; exit 1; }
  if ! jq -e ".status == \"healthy\" or .status == \"degraded\" or .status == \"restart_required\" or .status == \"maintenance\"" /app/health.json >/dev/null; then
    cat /app/health.json >&2
    grep -v "operator token" /app/casterm.log >&2
    echo ERROR: health endpoint returned an invalid status payload. >&2
    exit 1
  fi
  health_status=$(jq -r ".status" /app/health.json)
  if "/app/'"$PROJECT_NAME"'" --status >/app/status.txt 2>/app/status-error.txt; then
    status_exit=0
  else
    status_exit=$?
  fi
  if [ "$health_status" = healthy ]; then
    [ "$status_exit" = 0 ] || { cat /app/status-error.txt >&2; echo "ERROR: healthy server status command failed" >&2; exit 1; }
  else
    [ "$status_exit" = 1 ] || { echo "ERROR: non-healthy server status returned $status_exit" >&2; exit 1; }
  fi
  status=$(curl -q -sS -o /app/root.html -w "%{http_code}" http://127.0.0.1:64580/)
  [ "$status" = 200 ] || { echo "ERROR: / returned $status" >&2; exit 1; }
  status=$(curl -q -sS -o /dev/null -w "%{http_code}" http://127.0.0.1:64580/server)
  [ "$status" = 308 ] || { echo "ERROR: /server returned $status instead of its permanent redirect" >&2; exit 1; }
  curl -q -fsS http://127.0.0.1:64580/server/auth/login | grep -- "Sign in" >/dev/null
  for path in /server/about /server/help /server/help/mcp /server/privacy /server/terms /server/dpo; do
    status=$(curl -q -sS -o /app/page.html -w "%{http_code}" "http://127.0.0.1:64580$path")
    [ "$status" = 200 ] || { echo "ERROR: $path returned $status" >&2; exit 1; }
  done
  curl -q -fsS -H "Accept: application/json" http://127.0.0.1:64580/server/about | jq -e ".ok == true" >/dev/null
  curl -q -fsS -H "Accept: text/plain" http://127.0.0.1:64580/server/about | grep -- "CASTERM is" >/dev/null
  curl -q -fsS -H "Accept: text/html" http://127.0.0.1:64580/server/about | grep -- "<!doctype html>" >/dev/null
  for path in /api/v1/server/about /api/v1/server/help /api/v1/server/help/mcp \
    /api/v1/server/privacy /api/v1/server/terms /api/v1/server/dpo \
    ; do
    curl -q -fsS "http://127.0.0.1:64580$path" | jq -e ".ok == true" >/dev/null
  done
  for path in /api/v1/server/healthz /api/healthz; do
    curl -q -fsS "http://127.0.0.1:64580$path" | jq -e ".status == \"healthy\" or .status == \"degraded\" or .status == \"restart_required\"" >/dev/null
  done
  for path in /static/css/common.css /static/css/components.css /static/css/public.css /static/js/app.js /manifest.webmanifest /service-worker.js; do
    status=$(curl -q -sS -o /app/asset -w "%{http_code}" "http://127.0.0.1:64580$path")
    [ "$status" = 200 ] || { echo "ERROR: $path returned $status" >&2; exit 1; }
  done
  status=$(curl -q -sS -o /app/login-rejected.html -w "%{http_code}" -X POST -d "token=sys_invalid&csrf_token=invalid" http://127.0.0.1:64580/server/auth/login)
  [ "$status" = 401 ] || { echo "ERROR: invalid login returned $status" >&2; exit 1; }
  status=$(curl -q -sS -o /app/unauthorized.json -w "%{http_code}" http://127.0.0.1:64580/api/v1/instances)
  [ "$status" = 401 ] || { echo "ERROR: unauthenticated instance API returned $status" >&2; exit 1; }
  status=$(curl -q -sS -o /app/unauthorized.json -w "%{http_code}" -H "Authorization: Bearer wrong" http://127.0.0.1:64580/api/v1/instances)
  [ "$status" = 401 ] || { echo "ERROR: invalid user token returned $status" >&2; exit 1; }
  "/app/'"$PROJECT_NAME"'" --list-instances >/app/instances-before.txt
  if ! "/app/'"$PROJECT_NAME"'" --new-instance --socket "$instance_name" >/app/created-instance.txt 2>/app/instance-create.log; then
    cat /app/instance-create.log >&2
    grep -v "operator token" /app/casterm.log >&2
    echo ERROR: local instance creation failed. >&2
    exit 1
  fi
  grep -Fx "$instance_name" /app/created-instance.txt >/dev/null
  "/app/'"$PROJECT_NAME"'" --list-instances >/app/instances-during.txt
  grep -F "$instance_name" /app/instances-during.txt >/dev/null
  "/app/'"$PROJECT_NAME"'" --close-instance --socket "$instance_name"
  "/app/'"$PROJECT_NAME"'" --list-instances >/app/instances-after.txt
  if grep -F "$instance_name" /app/instances-after.txt >/dev/null; then
    echo "ERROR: closed instance remains in the local CLI listing" >&2
    exit 1
  fi
  echo "Basic Docker checks passed."
'
# - - - - - - - - - - - - - - - - - - - - - - - - -
# ex: ts=2 sw=2 et filetype=sh
