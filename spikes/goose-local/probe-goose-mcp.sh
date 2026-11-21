#!/usr/bin/env bash
# H5 with a realistic tool surface (4 tools) instead of the `developer` builtin's
# huge toolset. Goose still merges its defaults, so this also measures how much
# a crowded tool list hurts a 3B.
set -uo pipefail
cd "$(dirname "$0")"
# shellcheck source=env.sh
source ./env.sh

GOOSE="${GOOSE:-/home/alexv/src/goose/target/release/goose}"
[[ -x "$GOOSE" ]] || { echo "no goose at $GOOSE" >&2; exit 1; }

export GOOSE_PROVIDER=openai
export GOOSE_MODEL="$MODEL_NAME"
export OPENAI_HOST="$BASE"
export OPENAI_BASE_PATH=v1/chat/completions
export OPENAI_API_KEY="${OPENAI_API_KEY:-local}"

# name:command — without the prefix the extension is named after `python3`.
EXT="komorebi:python3 $(pwd)/fake-mcp.py"

run() {
  local label="$1" prompt="$2" expect="$3"
  echo "── $label  ($prompt)"
  local t0 t1 out dt
  t0=$(date +%s%N)
  out=$("$GOOSE" run --no-session -t "$prompt" --with-extension "$EXT" 2>&1)
  t1=$(date +%s%N)
  echo "$out" | grep -vE "new session|goose is ready|__\( O\)|____\)|L L|^\s*$" | tail -6
  dt=$(awk "BEGIN{printf \"%.1f\", ($t1-$t0)/1000000000}")
  echo "   [${dt}s]"
  if [[ -n "$expect" ]]; then
    if echo "$out" | grep -qiE "$expect"; then echo "   ok: /$expect/"; else echo "   MISS: /$expect/"; fi
  fi
  echo
}

run "active window" \
  "what am i working on right now? answer in one sentence." \
  "runner\.rs|visual studio code|code"

run "screen text" \
  "read my screen and tell me the exact error message, nothing else." \
  "E0308|mismatched types"

run "no tool" \
  "in one short sentence: what's a good name for a cat?" \
  ""
