#!/usr/bin/env bash
# shellcheck shell=bash
set -euo pipefail

IMAGE=${1:?usage: image_check.sh IMAGE}
SCRIPT_DIR=${BASH_SOURCE[0]%/*}
if [[ "$SCRIPT_DIR" == "${BASH_SOURCE[0]}" ]]; then SCRIPT_DIR=.; fi
SCRIPT_DIR=$(cd -- "$SCRIPT_DIR" && pwd)
PROJECT_DIR=$(cd -- "$SCRIPT_DIR/.." && pwd)
PROJECT_NAME=$(sed -n 's/^project_name:[[:space:]]*//p' "$PROJECT_DIR/IDEA.md" | head -n1 | tr -d '[:space:]')
if [[ -z "$PROJECT_NAME" ]]; then
  echo 'ERROR: IDEA.md does not define project_name.' >&2
  exit 1
fi
if ! docker info >/dev/null 2>&1; then
  echo 'ERROR: Docker daemon is unavailable.' >&2
  exit 69
fi

docker run --rm --entrypoint sh "$IMAGE" -c 'for c in bash curl tini; do command -v "$c" >/dev/null || exit 1; done'
CONTAINER_NAME="${PROJECT_NAME}-$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')"
trap 'docker rm -f "$CONTAINER_NAME" >/dev/null 2>&1 || true' EXIT INT TERM
docker run --detach --name "$CONTAINER_NAME" \
  --health-start-period=30s --health-interval=5s --health-timeout=5s \
  --health-retries=2 "$IMAGE" >/dev/null
DEADLINE=$((SECONDS + 180))
while ((SECONDS < DEADLINE)); do
  HEALTH=$(docker inspect --format '{{.State.Health.Status}}' "$CONTAINER_NAME" 2>/dev/null || true)
  case "$HEALTH" in
    healthy)
      echo "Image package and HTTP health checks passed: $IMAGE"
      exit 0
      ;;
    unhealthy)
      docker logs "$CONTAINER_NAME" 2>/dev/null | sed '/operator token/s/: .*/: [redacted]/' >&2 || true
      echo "ERROR: image became unhealthy: $IMAGE" >&2
      exit 1
      ;;
  esac
  sleep 1
done
docker logs "$CONTAINER_NAME" 2>/dev/null | sed '/operator token/s/: .*/: [redacted]/' >&2 || true
echo "ERROR: image did not become healthy within 180 seconds: $IMAGE" >&2
exit 1
