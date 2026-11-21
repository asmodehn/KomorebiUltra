#!/usr/bin/env python3
"""Tool-selection matrix for the real ACP path (goose + short system override).

One goose process, one session, a fixed list of prompts. After the run the
session's rows are read back from goose's SQLite store, and each `toolRequest`
is attributed to the turn whose user text precedes it.

Scoring is deliberately blunt:
  expect=None   the model must NOT call a tool
  expect="name" a tool call is required, and `name` must be the one chosen

Usage:
  GOOSE_PROVIDER=openai ... ACP_CWD=/tmp/opencode/komorebi-session \
    python3 matrix.py [mode]      # mode defaults to "override"

Exit status is 1 when any scenario misses, so this can gate a change.
"""

import json
import os
import sys
import time
from pathlib import Path

# `probe-acp.py` has a dash in its name, so it needs a path-based import.
import importlib.util

_here = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("probe_acp", _here / "probe-acp.py")
probe_acp = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(probe_acp)

SCENARIOS = [
    # (prompt, expected tool or None, note)
    ("what am i working on right now?", "get_active_window", "focused app"),
    ("what window is focused?", "get_active_window", "same, other wording"),
    ("read the error on my screen", "look_at_screen", "needs screen text"),
    ("what does this dialog say?", "look_at_screen", "needs screen text"),
    ("summarise the page i'm reading", "look_at_screen", "needs screen text"),
    ("open spotify", "open_app", "app launch"),
    ("tell me a joke", None, "chit-chat"),
    ("what's 2+2?", None, "no screen needed"),
    ("hi", None, "greeting"),
    ("that's amazing, thank you", None, "acknowledgement"),
    ("i'm not sure i understand this code", None, "thinking out loud"),
    ("ugh, i lost the file", None, "frustration"),
]


def db_calls_by_turn(session_id, prompts):
    """[(turn_index, tool_name, args)] attributed by preceding user text."""
    import sqlite3

    db = sqlite3.connect(Path.home() / ".local/share/goose/sessions/sessions.db")
    db.row_factory = sqlite3.Row
    turn = -1
    out = []
    for r in db.execute(
        "select role, content_json from messages where session_id=? order by id", (session_id,)
    ):
        try:
            content = json.loads(r["content_json"])
        except Exception:
            continue
        if not isinstance(content, list):
            continue
        for item in content:
            kind = item.get("type")
            if kind == "text" and r["role"] == "user":
                text = (item.get("text") or "").strip()
                for i, p in enumerate(prompts):
                    if text == p:
                        turn = i
                        break
            elif kind == "toolRequest":
                value = (item.get("toolCall") or {}).get("value") or {}
                out.append((turn, value.get("name"), value.get("arguments")))
    return out


def assistant_texts(session_id):
    """Assistant text messages, in order, with their `<ctl>` block if any."""
    import sqlite3

    db = sqlite3.connect(Path.home() / ".local/share/goose/sessions/sessions.db")
    db.row_factory = sqlite3.Row
    out = []
    for r in db.execute(
        "select role, content_json from messages where session_id=? order by id", (session_id,)
    ):
        if r["role"] != "assistant":
            continue
        try:
            content = json.loads(r["content_json"])
        except Exception:
            continue
        if not isinstance(content, list):
            continue
        for item in content:
            if item.get("type") != "text":
                continue
            text = item.get("text") or ""
            if not text.strip():
                continue
            ctl = None
            start = text.find("<ctl>")
            end = text.find("</ctl>", start + 5) if start >= 0 else -1
            if start >= 0 and end > start:
                raw = text[start + 5:end].strip()
                try:
                    ctl = json.loads(raw)
                except json.JSONDecodeError:
                    ctl = {"_invalid": raw}
            out.append((text, ctl))
    return out


def latest_session_after(t0):
    import sqlite3

    db = sqlite3.connect(Path.home() / ".local/share/goose/sessions/sessions.db")
    db.row_factory = sqlite3.Row
    return db.execute(
        "select id from sessions order by created_at desc, rowid desc limit 1"
    ).fetchone()["id"]


RESULTS = _here / "results"


def run_context(mode, elapsed, turns, calls, hits, rows, texts, with_ctl):
    """Everything a stranger needs to reproduce or challenge this run."""
    return {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "mode": mode,
        "model": os.environ.get("MODEL", ""),
        "provider": os.environ.get("GOOSE_PROVIDER", ""),
        "model_name": os.environ.get("GOOSE_MODEL", ""),
        "temperature": os.environ.get("GOOSE_TEMPERATURE", "(server default)"),
        "server": {
            "llama_bin": os.environ.get("LLAMA_BIN", ""),
            "ctx": os.environ.get("CTX", ""),
            "ngl": os.environ.get("NG", ""),
            "threads": os.environ.get("THREADS", ""),
        },
        "mcp": probe_acp.MCP_ARGV,
        "cwd": str(probe_acp.CWD),
        "session_wall_s": round(elapsed, 2),
        "turns": [
            {"total_s": round(dt, 2), "first_token_s": None if ft is None else round(ft, 2)}
            for dt, ft in turns
        ],
        "scenarios": rows,
        "tool_calls": [{"turn": t, "name": n, "arguments": a} for t, n, a in calls],
        "selection": {"hits": hits, "total": len(SCENARIOS)},
        "ctl_replies": len(with_ctl),
        "replies": len(texts),
    }


def save_result(result):
    RESULTS.mkdir(exist_ok=True)
    path = RESULTS / f"matrix-{int(time.time())}.json"
    path.write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n")
    return path


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else "override"
    prompts = [p for p, _, _ in SCENARIOS]

    print(f"mode: {mode}   cwd: {probe_acp.CWD}")
    print(f"mcp:  {' '.join(probe_acp.MCP_ARGV)}")
    t0 = time.time()
    client = probe_acp.Acp(mode, prompts, timeout=1800)
    elapsed, turns = client.run()
    print(f"session wall time: {elapsed:.1f}s over {len(turns)} turns\n")

    sid = latest_session_after(t0)
    calls = db_calls_by_turn(sid, prompts)
    by_turn = {}
    for turn, name, args in calls:
        by_turn.setdefault(turn, []).append((name, args))

    hits = 0
    rows = []
    for i, (prompt, want, note) in enumerate(SCENARIOS):
        got = by_turn.get(i, [])
        names = [n for n, _ in got]
        # `emote` only moves the avatar's face; it is allowed in every scenario
        # and does not count as looking something up.
        considered = [n for n in names if not n.endswith("__emote") and n != "emote"]
        if want is None:
            ok = not considered
            shown = names or ["(none)"]
        else:
            ok = any(n == f"komorebi__{want}" or n == want for n in names)
            shown = names or ["(none)"]
        hits += ok
        mark = "ok  " if ok else "MISS"
        args = ", ".join(json.dumps(a, ensure_ascii=False) for _, a in got) or "-"
        t = turns[i] if i < len(turns) else (0, None)
        rows.append({
            "prompt": prompt,
            "expected": want,
            "chosen": names,
            "matched": bool(ok),
            "note": note,
            "first_token_s": None if t[1] is None else round(t[1], 2),
            "total_s": round(t[0], 2),
        })
        print(f"  {mark} {prompt[:42]:<44} want={want or 'no tool':<18} got={','.join(shown):<34} {args}")
        print(f"       {note}  (first token {t[1]:.2f}s, turn {t[0]:.1f}s)"
              if t[1] is not None else f"       {note}")

    print(f"\nselection: {hits}/{len(SCENARIOS)}")

    texts = assistant_texts(sid)
    with_ctl = [c for _, c in texts if c is not None]
    invalid = [c for c in with_ctl if "_invalid" in c]
    print(f"ctl block: {len(with_ctl)}/{len(texts)} replies"
          + (f", {len(invalid)} invalid JSON" if invalid else ""))
    if with_ctl:
        emotions = {}
        for c in with_ctl:
            if "_invalid" not in c:
                emotions[c.get("emotion")] = emotions.get(c.get("emotion"), 0) + 1
        print("emotions:", ", ".join(f"{k}={v}" for k, v in emotions.items()))

    stray = [t for t, ns, _ in calls if t < 0]
    if stray:
        print(f"WARNING: {len(stray)} tool call(s) before the first prompt")

    out = save_result(run_context(mode, elapsed, turns, calls, hits, rows, texts, with_ctl))
    print(f"result: {out.relative_to(_here.parent.parent)}")
    sys.exit(0 if hits == len(SCENARIOS) else 1)


if __name__ == "__main__":
    main()
