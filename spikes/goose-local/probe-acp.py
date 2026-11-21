#!/usr/bin/env python3
"""Probe: can an ACP client get a *zero-builtin* session?

`goose acp` starts the `developer` builtin by default (shell, edit, write,
tree, read_image, ...). The integration needs none of that: Komorebi exposes
only its own four tools. Sending `_meta.enabledExtensions` on `session/new`
is documented in the code as "the whole session", so an explicit list should
start nothing else.

Modes:
  default   no `enabledExtensions` — 13 tools, the state we measured in run 2
  explicit  only the komorebi MCP server — expect 4 tools, smaller prompt
  explicit+mcpServers
            same, plus the server in `mcpServers`, to see whether that field
            is merged or ignored in this branch

After each turn, the newest goose `llm_request.*.jsonl` is read back to report
the exact tool list and prompt size that reached the model.
"""

import json
import os
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
GOOSE = os.environ.get("GOOSE", "/home/alexv/src/goose/target/release/goose")
PY = "/usr/bin/python3"
# `--agent PATH` swaps Goose for a scripted fixture (T2). The rest of the CLI is
# unchanged, so `probe-acp.py --agent fake-acp.py override` exercises the exact
# handshake the real ACP path uses.
ARGV = sys.argv[1:]
_agents = [i for i, a in enumerate(ARGV) if a == "--agent"]
AGENT_ARGV = [GOOSE, "acp"]
if _agents:
    i = _agents[0]
    if i + 1 >= len(ARGV):
        raise SystemExit("--agent needs a path")
    agent = ARGV[i + 1]
    AGENT_ARGV = [PY, agent] if agent.endswith(".py") else [agent]
    ARGV = ARGV[:i] + ARGV[i + 2:]

# The MCP server Goose should spawn. Defaults to the Python stand-in; set
# MCP_CMD to point the same script at the real server, e.g.
#   MCP_CMD=/path/to/komorebi-agent-tools python3 matrix.py override
import shlex

_mcp_cmd = os.environ.get("MCP_CMD")
MCP_ARGV = shlex.split(_mcp_cmd) if _mcp_cmd else [PY, str(HERE / "fake-mcp.py")]
LOGS = Path.home() / ".local/state/goose/logs"
# Session working directory. Defaults to the spike dir, but a *neutral* empty
# dir is better for prompt-size experiments: goose injects the project's
# AGENTS.md/CLAUDE.md as "Project Hints" when cwd is a repo.
CWD = Path(os.environ.get("ACP_CWD", str(HERE)))
# /tmp gets cleaned; an app-owned session dir must be able to recreate itself.
CWD.mkdir(parents=True, exist_ok=True)

TOOLS = [
    "get_active_window",
    "open_app",
    "look_at_screen",
    "emote",
]


def rpc(mid, method, params):
    return {"jsonrpc": "2.0", "id": mid, "method": method, "params": params}


INSTRUCTIONS = """\
You are Komorebi, a small companion who lives on the user's desktop.
Speak in 1-2 short spoken sentences, in the user's language.

Before you answer any question about what the user is doing, what is open, or
what is on their screen, you MUST call a tool first:
- komorebi__get_active_window for the focused app and title
- komorebi__look_at_screen for the text visible on screen
Never guess about the screen. If a tool fails, say so briefly.

Start every reply with exactly one control block, before any prose:
<ctl>{"emotion":"neutral|happy|sad|angry|surprised|thinking","gesture":"none|wave|nod|shrug"}</ctl>
Then the spoken reply. Never mention the block.
"""


OVERRIDE_PROMPT = (HERE / "prompts" / "override.txt").read_text()

# A variant prompt can be dropped in a file to compare wording without editing
# this script: ACP_OVERRIDE_FILE=/tmp/opencode/prompt-b.txt
_override_file = os.environ.get("ACP_OVERRIDE_FILE")
if _override_file:
    OVERRIDE_PROMPT = Path(_override_file).read_text()


def recipe_deeplink():
    import base64
    recipe = {
        "version": "1.0.0",
        "title": "komorebi",
        "description": "Komorebi desktop companion session",
        "instructions": INSTRUCTIONS,
    }
    raw = json.dumps(recipe).encode()
    return base64.urlsafe_b64encode(raw).decode().rstrip("=")


def mcp_entry():
    # v1 `McpServer` marks the Stdio variant `#[serde(untagged)]`, so the
    # transport is inferred from the fields: no `"type": "stdio"`.
    return {
        "type": "mcp",
        "server": {
            "name": "komorebi",
            "command": MCP_ARGV[0],
            "args": MCP_ARGV[1:],
            "env": [],
        },
    }


class Acp:
    def __init__(self, mode, prompts, timeout=240):
        self.mode = mode
        self.prompts = prompts if isinstance(prompts, list) else [prompts]
        self.timeout = timeout
        self.text = []
        self.session = None
        self.proc = None
        self.stderr = []
        # one entry per turn: (elapsed, first_token)
        self.turns = []
        self._t0 = None
        self._first = None
        self._next_id = 3

    def session_new(self):
        params = {"cwd": str(CWD), "mcpServers": []}
        modes = ("explicit", "explicit+mcpServers", "recipe", "override", "override+recipe")
        if self.mode in modes:
            params["_meta"] = {"enabledExtensions": [mcp_entry()]}
            if self.mode in ("recipe", "override+recipe"):
                params["_meta"]["recipeDeeplink"] = recipe_deeplink()
            if self.mode == "explicit+mcpServers":
                params["mcpServers"] = [
                    {
                        "type": "stdio",
                        "name": "komorebi-mcpfield",
                        "command": PY,
                        "args": [MCP],
                    }
                ]
        return params

    def answer(self, mid, method, params):
        if method == "session/request_permission":
            opts = (params or {}).get("options") or []
            reject = next(
                (o.get("optionId") for o in opts if o.get("kind") == "reject_once"),
                None,
            )
            outcome = (
                {"outcome": "selected", "optionId": reject}
                if reject
                else {"outcome": "cancelled"}
            )
            return {"jsonrpc": "2.0", "id": mid, "result": outcome}
        sys.stderr.write(f"[agent request] {method}\n")
        return {
            "jsonrpc": "2.0",
            "id": mid,
            "error": {"code": -32601, "message": f"unsupported: {method}"},
        }

    def run(self):
        t0 = time.time()
        self._t0 = t0
        self.proc = subprocess.Popen(
            AGENT_ARGV,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
            cwd=str(CWD),
        )
        self.write(rpc(1, "initialize", {
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": {"readTextFile": False, "writeTextFile": False},
                "terminal": False,
            },
        }))
        deadline = t0 + self.timeout
        done = False
        turn_idx = 0
        prompt_ids = set()
        config_id = None
        self._turn_start = t0

        def send_prompt(idx):
            pid = self._next_id
            self._next_id += 1
            prompt_ids.add(pid)
            self._turn_start = time.time()
            self._first = None
            self.write(rpc(pid, "session/prompt", {
                "sessionId": self.session,
                "prompt": [{"type": "text", "text": self.prompts[idx]}],
            }))
            return pid

        def send_override():
            """Replace goose's base system prompt with the short Komorebi one."""
            cid = self._next_id
            self._next_id += 1
            self.write(rpc(cid, "_goose/unstable/session/system-prompt/set", {
                "sessionId": self.session,
                "mode": "set",
                "text": OVERRIDE_PROMPT,
            }))
            return cid

        while time.time() < deadline and not done:
            line = self.proc.stdout.readline()
            if not line:
                break
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            method, mid = msg.get("method"), msg.get("id")
            if method and mid is not None:
                self.write(self.answer(mid, method, msg.get("params")))
                continue
            if method:
                if method == "session/update":
                    u = msg["params"]["update"]
                    if (
                        u.get("sessionUpdate") == "agent_message_chunk"
                        and (u.get("content") or {}).get("type") == "text"
                    ):
                        chunk = u["content"].get("text", "")
                        if chunk and self._first is None:
                            self._first = time.time() - self._turn_start
                        self.text.append(chunk)
                continue
            if msg.get("error"):
                print(f"   error: {json.dumps(msg['error'])[:400]}")
                break
            if mid == 1:
                self.write(rpc(2, "session/new", self.session_new()))
            elif mid == 2:
                self.session = msg["result"].get("sessionId")
                if not self.session:
                    print("   no sessionId")
                    break
                if self.mode.startswith("override"):
                    config_id = send_override()
                else:
                    send_prompt(turn_idx)
            elif config_id is not None and mid == config_id:
                config_id = None
                send_prompt(turn_idx)
            elif mid in prompt_ids:
                self.turns.append((time.time() - self._turn_start, self._first))
                turn_idx += 1
                if turn_idx < len(self.prompts):
                    send_prompt(turn_idx)
                else:
                    done = True
        elapsed = time.time() - t0
        try:
            self.proc.terminate()
        except Exception:
            pass
        rest = ""
        try:
            self.proc.wait(timeout=5)
            rest = self.proc.stderr.read()
        except Exception:
            self.proc.kill()
        self.stderr = [l for l in rest.splitlines() if l.strip()][-5:]
        return elapsed, self.turns

    def write(self, msg):
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()


def tool_calls_since(t0):
    """Tool calls recorded by the newest goose session (created after `t0`)."""
    db = sqlite3.connect(Path.home() / ".local/share/goose/sessions/sessions.db")
    db.row_factory = sqlite3.Row
    row = db.execute(
        "select id, created_at from sessions order by created_at desc, rowid desc limit 1"
    ).fetchone()
    if not row:
        return None, []
    calls = []
    for r in db.execute(
        "select role, content_json from messages where session_id=? order by id", (row["id"],)
    ):
        try:
            content = json.loads(r["content_json"])
        except Exception:
            continue
        if not isinstance(content, list):
            continue
        for item in content:
            if item.get("type") != "toolRequest":
                continue
            call = item.get("toolCall") or {}
            value = call.get("value") or {}
            calls.append((value.get("name"), value.get("arguments")))
    return row["id"], calls


def newest_log(since):
    """Newest llm_request log written after `since`."""
    files = sorted(LOGS.glob("llm_request.*.jsonl"), key=lambda p: p.stat().st_mtime)
    for f in reversed(files):
        if f.stat().st_mtime >= since - 1:
            return f
    return None


def inspect_log(path):
    if not path:
        return None
    req = None
    for line in path.read_text(errors="replace").splitlines():
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        inp = obj.get("input") or {}
        if inp.get("messages"):
            req = inp
    if not req:
        return None
    tools = []
    for t in req.get("tools") or []:
        name = (t.get("function") or {}).get("name")
        if name:
            tools.append(name)
    system = " ".join(
        m["content"] for m in req["messages"]
        if m.get("role") == "system" and isinstance(m.get("content"), str)
    )
    total = 0
    for m in req["messages"]:
        c = m.get("content")
        total += len(c) if isinstance(c, str) else len(json.dumps(c))
    return {
        "tools": tools,
        "system_chars": len(system),
        "message_chars": total,
        "messages": len(req["messages"]),
        "tool_schema_chars": len(json.dumps(req.get("tools") or [])),
    }


def main():
    prompts = [
        "what am i working on right now? answer in one sentence.",
        "and what's a good name for a cat? one short sentence.",
    ]
    modes = ARGV or ["default", "explicit", "recipe", "override"]
    for mode in modes:
        print(f"\n== {mode} ==")
        t0 = time.time()
        client = Acp(mode, prompts)
        elapsed, turns = client.run()
        reply = "".join(client.text).strip()
        print(f"   reply: {reply[:200]!r}")
        for i, (dt, ttft) in enumerate(turns, 1):
            ft = f"{ttft:.2f}s" if ttft is not None else "n/a"
            print(f"   turn {i}: first token {ft}   total {dt:.1f}s")
        if AGENT_ARGV != [GOOSE, "acp"]:
            print("   fixture agent: no Goose session or llm_request log to inspect")
            continue
        sid, calls = tool_calls_since(t0)
        if sid:
            summary = [f"{n}({json.dumps(a, ensure_ascii=False)})" for n, a in calls]
            print(f"   tool calls: {', '.join(summary) if summary else 'none'}")
        if client.stderr:
            for l in client.stderr:
                print(f"   stderr: {l[:140]}")
        info = inspect_log(newest_log(t0))
        if not info:
            print("   (no llm_request log found)")
            continue
        names = info["tools"]
        print(f"   tools ({len(names)}): {', '.join(names)}")
        unexpected = [n for n in names if not n.startswith("komorebi__")]
        print(f"   non-komorebi tools: {len(unexpected)}")
        print(
            f"   prompt: {info['messages']} msgs, system {info['system_chars']} chars, "
            f"tool schema {info['tool_schema_chars']} chars, "
            f"total {info['message_chars']} chars"
        )
        for want in TOOLS:
            if f"komorebi__{want}" in names:
                break
        else:
            print("   WARNING: komorebi tools missing from the request")


if __name__ == "__main__":
    main()
