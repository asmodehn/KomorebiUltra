#!/usr/bin/env python3
"""Tiny scripted ACP agent for testing the transport without Goose or a model.

Speaks just enough of the protocol for `probe-acp.py` / a future `AgentSession`:
initialize, session/new, `_goose/unstable/session/system-prompt/set`,
session/prompt, session/cancel. Every inbound JSON-RPC line is recorded to a
JSONL file so a test can assert *how many* of each request it saw.

    python3 probe-acp.py --agent fake-acp.py override

Environment:
  FAKE_ACP_REPLY          text to stream (default: one short sentence)
  FAKE_ACP_CHUNKS         number of agent_message_chunk updates (default 3)
  FAKE_ACP_DELAY          seconds between chunks (default 0.05)
  FAKE_ACP_LOG            JSONL path (default results/fake-acp-<epoch>.jsonl)
  FAKE_ACP_IGNORE_CANCEL  =1 keeps streaming after session/cancel
  FAKE_ACP_FAIL           =1 answers the first prompt with a JSON-RPC error
  FAKE_ACP_NEVER          =1 never answers prompts (timeout / cancel tests)
"""

import json
import os
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPLY = os.environ.get("FAKE_ACP_REPLY", "The focused window is runner.rs.")
CHUNKS = max(1, int(os.environ.get("FAKE_ACP_CHUNKS", "3")))
DELAY = float(os.environ.get("FAKE_ACP_DELAY", "0.05"))
LOG = Path(os.environ.get("FAKE_ACP_LOG", str(HERE / "results" / f"fake-acp-{int(time.time())}.jsonl")))
IGNORE_CANCEL = os.environ.get("FAKE_ACP_IGNORE_CANCEL") == "1"
FAIL = os.environ.get("FAKE_ACP_FAIL") == "1"
NEVER = os.environ.get("FAKE_ACP_NEVER") == "1"

LOG.parent.mkdir(parents=True, exist_ok=True)
_lock = threading.Lock()
_pending = {}
_cancelled = set()
_seen = {}
_count = {"prompts": 0}


def record(direction, msg):
    with _lock:
        with LOG.open("a") as f:
            f.write(json.dumps({
                "at": round(time.time(), 4),
                "direction": direction,
                "msg": msg,
            }) + "\n")


def send(msg):
    record("out", msg)
    with _lock:
        sys.stdout.write(json.dumps(msg) + "\n")
        sys.stdout.flush()


def result(mid, value=None):
    send({"jsonrpc": "2.0", "id": mid, "result": value if value is not None else {}})


def error(mid, code, message):
    send({"jsonrpc": "2.0", "id": mid,
          "error": {"code": code, "message": message}})


def update(session, text):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": session,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text},
            },
        },
    })


def stream(mid, session):
    """Emit a scripted reply, then answer the prompt request."""
    size = max(1, (len(REPLY) + CHUNKS - 1) // CHUNKS)
    pieces = [REPLY[i:i + size] for i in range(0, len(REPLY), size)]
    if NEVER:
        return
    if FAIL:
        time.sleep(DELAY)
        error(mid, -32000, "scripted failure")
        return
    for piece in pieces:
        time.sleep(DELAY)
        if mid in _cancelled and not IGNORE_CANCEL:
            return  # session/cancel already answered the prompt
        update(session, piece)
    result(mid, {"stopReason": "end_turn"})


def handle(msg):
    method = msg.get("method")
    mid = msg.get("id")
    params = msg.get("params") or {}
    _seen[method] = _seen.get(method, 0) + 1

    if mid is None:
        return True  # notification; recorded, no reply
    if method == "initialize":
        result(mid, {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": False},
            "agentInfo": {"name": "fake-acp", "version": "0.1"},
        })
    elif method == "session/new":
        result(mid, {"sessionId": "fake-session-1"})
    elif method in ("_goose/unstable/session/system-prompt/set",
                    "_goose/unstable/session/system-prompt_get"):
        result(mid, {})
    elif method == "session/prompt":
        _count["prompts"] += 1
        session = params.get("sessionId")
        _pending[mid] = session
        threading.Thread(target=stream, args=(mid, session), daemon=True).start()
    elif method == "session/cancel":
        result(mid, {})
        for pid, _ in list(_pending.items()):
            _cancelled.add(pid)
            if not IGNORE_CANCEL:
                error(pid, -32800, "cancelled")
    elif method == "fake/exit":
        result(mid, {})
        return False
    else:
        error(mid, -32601, f"unsupported: {method}")
    return True


def main():
    record("meta", {"event": "start", "argv": sys.argv[1:]})
    alive = True
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        record("in", msg)
        alive = handle(msg)
        if not alive:
            break
    record("meta", {"event": "stop", "seen": _seen, "prompts": _count["prompts"]})


if __name__ == "__main__":
    main()
