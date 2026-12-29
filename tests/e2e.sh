#!/usr/bin/env bash
# shellcheck shell=bash
set -euo pipefail

SCRIPT_DIR=${BASH_SOURCE[0]%/*}
if [[ "$SCRIPT_DIR" == "${BASH_SOURCE[0]}" ]]; then SCRIPT_DIR=.; fi
SCRIPT_DIR=$(cd -- "$SCRIPT_DIR" && pwd)
PROJECT_DIR=$(cd -- "$SCRIPT_DIR/.." && pwd)
cd "$PROJECT_DIR"

PROJECT_NAME=$(sed -n 's/^project_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
PROJECT_ORG=$(sed -n 's/^project_org:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
INTERNAL_NAME=$(sed -n 's/^internal_name:[[:space:]]*//p' IDEA.md | head -n1 | tr -d '[:space:]')
INTERNAL_NAME=${INTERNAL_NAME:-$PROJECT_NAME}
PROJECT_TMP_DIR=${PROJECT_TMP_DIR:-${TMPDIR:-$HOME/.local/tmp}/$PROJECT_ORG/$INTERNAL_NAME}
SELENIUM_IMAGE='selenium/standalone-chromium:latest@sha256:d0e779c70b1a656007100111274aebef9e40075a24bb6c138de2025de092e1b3'
SERVER_PORT=64550

if [[ -z "$PROJECT_NAME" || -z "$PROJECT_ORG" ]]; then
  echo 'ERROR: IDEA.md must define project_name and project_org.' >&2
  exit 1
fi
if ! command -v docker >/dev/null 2>&1 || ! command -v curl >/dev/null 2>&1; then
  echo 'ERROR: Docker and curl are required to manage the isolated browser sidecar.' >&2
  exit 69
fi
if ! docker info >/dev/null 2>&1; then
  echo 'ERROR: Docker is installed but its daemon is unavailable.' >&2
  exit 69
fi

mkdir -p "$PROJECT_TMP_DIR/runs" "$PROJECT_TMP_DIR/rust/cargo/registry" "$PROJECT_TMP_DIR/rust/cargo/git" "$PROJECT_TMP_DIR/rust/sccache" "$PROJECT_TMP_DIR/rust/target"
RUN_DIR=$(mktemp -d "$PROJECT_TMP_DIR/runs/${INTERNAL_NAME}-e2e-XXXXXX")
chmod 0700 "$RUN_DIR"
mkdir -p "$RUN_DIR/artifacts"
SUFFIX=$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')
NETWORK_NAME="${PROJECT_NAME}-${SUFFIX}-e2e"
BROWSER_NAME="${PROJECT_NAME}-${SUFFIX}-browser"
RUNNER_NAME="${PROJECT_NAME}-${SUFFIX}-runner"
SUCCESS=0
NETWORK_CREATED=0

__cleanup() {
  local exit_code=$?
  docker rm -f "$RUNNER_NAME" >/dev/null 2>&1 || true
  if docker inspect "$BROWSER_NAME" >/dev/null 2>&1; then
    docker logs "$BROWSER_NAME" >"$RUN_DIR/selenium.log" 2>&1 || true
    docker rm -f "$BROWSER_NAME" >/dev/null 2>&1 || true
  fi
  if [[ "$NETWORK_CREATED" = 1 ]]; then
    docker network rm "$NETWORK_NAME" >/dev/null 2>&1 || true
  fi
  if [[ "$SUCCESS" = 1 && -d "$RUN_DIR" ]]; then
    rm -r -- "$RUN_DIR"
  elif [[ -d "$RUN_DIR" ]]; then
    echo "E2E failure artifacts retained at $RUN_DIR" >&2
  fi
  return "$exit_code"
}
trap __cleanup EXIT INT TERM

docker network create --driver bridge "$NETWORK_NAME" >/dev/null
NETWORK_CREATED=1
docker run --detach \
  --name "$BROWSER_NAME" \
  --network "$NETWORK_NAME" \
  --network-alias browser \
  --memory=4g --cpus=2 --shm-size=2g \
  --publish 127.0.0.1::4444 \
  "$SELENIUM_IMAGE" >/dev/null
BROWSER_PORT=$(docker port "$BROWSER_NAME" 4444/tcp | head -n1 | sed 's/.*://')
if [[ -z "$BROWSER_PORT" ]]; then
  echo 'ERROR: Selenium did not publish its WebDriver port.' >&2
  exit 1
fi
BROWSER_IP=$(docker inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$BROWSER_NAME")
if [[ -z "$BROWSER_IP" ]]; then
  echo 'ERROR: Selenium did not receive an address on the private E2E network.' >&2
  exit 1
fi

DEADLINE=$((SECONDS + 120))
while ((SECONDS < DEADLINE)); do
  if curl --fail --silent "http://127.0.0.1:$BROWSER_PORT/status" | grep -Eq -- '"ready"[[:space:]]*:[[:space:]]*true'; then
    break
  fi
  sleep 1
done
if ! curl --fail --silent "http://127.0.0.1:$BROWSER_PORT/status" | grep -Eq -- '"ready"[[:space:]]*:[[:space:]]*true'; then
  echo 'ERROR: Selenium did not become ready within 120 seconds.' >&2
  exit 1
fi

timeout -k 30 1800 docker run --rm \
  --name "$RUNNER_NAME" \
  --network "$NETWORK_NAME" \
  --network-alias app \
  --memory=8g --cpus=2 \
  -v "$PROJECT_DIR:/app:ro" \
  -v "$PROJECT_TMP_DIR/rust/cargo/registry:/usr/local/share/cargo/registry" \
  -v "$PROJECT_TMP_DIR/rust/cargo/git:/usr/local/share/cargo/git" \
  -v "$PROJECT_TMP_DIR/rust/sccache:/root/.cache/sccache" \
  -v "$PROJECT_TMP_DIR/rust/target:/e2e-target" \
  -v "$RUN_DIR:/e2e-run" \
  -e CARGO_HOME=/usr/local/share/cargo \
  -e CARGO_TARGET_DIR=/e2e-target \
  -e CASTERM_E2E_PORT="$SERVER_PORT" \
  -e CASTERM_WEBDRIVER_URL="http://$BROWSER_IP:4444" \
  -e CASTERM_E2E_ARTIFACT_DIR=/e2e-run/artifacts \
  -w /app casjaysdev/rust:latest \
  cargo test --features e2e --test e2e -- --ignored --test-threads=1 --nocapture

SUCCESS=1
echo 'Browser E2E tiers passed.'
