#!/usr/bin/env bash
# H5: run the same kind of turns through Goose's agent loop instead of raw curl.
# Requires goose-cli built (see ../../docs or the spike README).
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=env.sh
source ./env.sh

GOOSE="${GOOSE:-/home/alexv/src/goose/target/release/goose}"
[[ -x "$GOOSE" ]] || { echo "no goose at $GOOSE — build it first" >&2; exit 1; }

export GOOSE_PROVIDER=openai
export GOOSE_MODEL="$MODEL_NAME"
export OPENAI_HOST="$BASE"
export OPENAI_BASE_PATH=v1/chat/completions
export OPENAI_API_KEY="${OPENAI_API_KEY:-dummy}"
export GOOSE_DISABLE_KEYRING=1

run() {
  local label="$1" prompt="$2" expect="$3"
  echo "── $label"
  local t0 t1 out rc
  t0=$(date +%s.%N)
  # --with-builtin developer gives the model a real tool (shell/file access).
  out=$("$GOOSE" run --no-session -t "$prompt" --with-builtin developer 2>&1) || rc=$?
  t1=$(date +%s.%N)
  local dt
  dt=$(awk "BEGIN{printf \"%.1f\", $t1-$t0}")
  echo "$out" | tail -12
  echo "   [${dt}s]"
  if [[ -n "$expect" ]]; then
    if echo "$out" | grep -qi "$expect"; then echo "   ok: contains '$expect'"; else echo "   FAIL: missing '$expect'"; fi
  fi
  echo
}

run "read a file (tool loop)" \
  "Read the first heading of README.md in this directory and tell me the project name in one sentence." \
  "Komorebi"

run "no tool needed" \
  "In one short sentence, what's a good name for a cat?" \
  ""

run "tool refused / error path" \
  "Read the file ./does-not-exist.txt and tell me what it says." \
  ""

echo "Provider: $GOOSE_PROVIDER  model: $GOOSE_MODEL  server: $BASE"
