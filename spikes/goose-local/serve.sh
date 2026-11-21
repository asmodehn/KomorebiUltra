#!/usr/bin/env bash
# Start llama-server and block. Ctrl-C to stop.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=env.sh
source ./env.sh

[[ -x "$LLAMA_BIN/llama-server" ]] || { echo "no llama-server at $LLAMA_BIN" >&2; exit 1; }
[[ -f "$MODEL" ]]                  || { echo "no model at $MODEL" >&2; exit 1; }

echo "model : $MODEL"
echo "port  : $BASE  (ngl=$NG threads=$THREADS ctx=$CTX)"
echo "log   : /tmp/opencode/llama-server.log"

exec "$LLAMA_BIN/llama-server" \
  --model "$MODEL" \
  --alias "$MODEL_NAME" \
  --host "$HOST" --port "$PORT" \
  --ctx-size "$CTX" \
  --threads "$THREADS" \
  --n-gpu-layers "$NG" \
  --parallel "$PARALLEL" \
  --jinja \
  --no-webui \
  --log-file /tmp/opencode/llama-server.log
