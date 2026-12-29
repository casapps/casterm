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
# @@File             :  run_tests.sh
# @@Description      :  Run CASTERM's Docker based basic test tier
# @@Changelog        :  Add the required basic test entrypoint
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
if ! command -v docker >/dev/null 2>&1; then
  echo 'ERROR: Docker is required because every test script builds in Docker.' >&2
  exit 69
fi
if ! docker info >/dev/null 2>&1; then
  echo 'ERROR: Docker is installed but its daemon is unavailable.' >&2
  exit 69
fi
exec "$SCRIPT_DIR/docker.sh"
# - - - - - - - - - - - - - - - - - - - - - - - - -
# ex: ts=2 sw=2 et filetype=sh
