#!/usr/bin/env bash
# Shared configuration for the spike. Override with env vars.
set -euo pipefail

export LLAMA_BIN="${LLAMA_BIN:-/home/alexv/src/llama.cpp/build/bin}"
export MODEL="${MODEL:-/home/alexv/models/qwen2.5-3b-instruct-q4_k_m.gguf}"
export MODEL_NAME="${MODEL_NAME:-local}"
export HOST="${HOST:-127.0.0.1}"
export PORT="${PORT:-8080}"
export CTX="${CTX:-8192}"
export THREADS="${THREADS:-8}"
export NG="${NG:-0}"          # 0 = CPU; 99 once Vulkan is installed
export PARALLEL="${PARALLEL:-1}"
export BASE="http://${HOST}:${PORT}"
