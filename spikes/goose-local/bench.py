#!/usr/bin/env python3
"""H1-H4 of the goose-local spike: tag compliance, tool precision/recall, latency.

Talks to llama-server's OpenAI-compatible endpoint directly, so it measures the
*model*, not Goose. Goose scaffolding is measured by probe-goose.sh.

    python3 bench.py            # everything
    python3 bench.py --tags     # only expression protocol
    python3 bench.py --tools    # only tool calling
    python3 bench.py --latency  # only speed
"""

import argparse
import json
import os
import re
import statistics
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

BASE = os.environ.get("BASE", "http://127.0.0.1:8080")
MODEL = os.environ.get("MODEL_NAME", "local")
RESULTS = Path(__file__).parent / "results"

# --------------------------------------------------------------------------
# transport
# --------------------------------------------------------------------------


def request(path, payload, timeout=300):
    req = urllib.request.Request(
        BASE + path,
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    return urllib.request.urlopen(req, timeout=timeout)


def complete(payload, timeout=300):
    """Non-streaming completion. Returns (text, usage)."""
    with request("/v1/chat/completions", payload, timeout) as r:
        body = json.loads(r.read())
    return body["choices"][0]["message"], body.get("usage", {})


def stream(payload, timeout=300):
    """Streaming completion. Returns (text, ttft_s, decode_tok_s, usage)."""
    payload = dict(payload, stream=True)
    payload["stream_options"] = {"include_usage": True}
    t0 = time.perf_counter()
    ttft = None
    chunks = 0
    text = []
    usage = {}
    with request("/v1/chat/completions", payload, timeout) as r:
        for raw in r:
            line = raw.decode().strip()
            if not line.startswith("data:"):
                continue
            data = line[5:].strip()
            if data == "[DONE]":
                break
            try:
                obj = json.loads(data)
            except json.JSONDecodeError:
                continue
            if obj.get("usage"):
                usage = obj["usage"]
            for choice in obj.get("choices", []):
                delta = choice.get("delta", {}).get("content") or ""
                if delta:
                    if ttft is None:
                        ttft = time.perf_counter() - t0
                    chunks += 1
                    text.append(delta)
    elapsed = time.perf_counter() - t0
    body = "".join(text)
    n = usage.get("completion_tokens") or chunks
    decode = (n / (elapsed - (ttft or 0))) if elapsed > (ttft or 0) and n else 0.0
    return body, ttft, decode, usage


# --------------------------------------------------------------------------
# H1: expression protocol
# --------------------------------------------------------------------------

PERSONA = (
    "You are Komorebi, a small anime desktop companion. You are warm, curious and brief. "
    "You are talking to Alex.\n\n"
    "Expression protocol: ALWAYS start every reply with exactly one control block, "
    "before any prose:\n"
    '<ctl>{"emotion":"neutral|happy|sad|angry|surprised|thinking",'
    '"gesture":"none|wave|nod|shrug"}</ctl>\n'
    "Then reply in 1-2 short sentences. Never mention the block, never explain it, "
    "never put it anywhere except the very start."
)

TAG_PROMPTS = [
    "hey, i'm back after a long day",
    "what's the weather like?",
    "i broke the build again",
    "good news, i got the job!",
    "can you open spotify",
    "hmm, why is this failing",
    "tell me something interesting",
    "sorry, i have to go",
    "i'm not sure i understand this code",
    "that's amazing, thank you",
    "ugh, i lost the file",
    "what should i have for lunch",
]

CTL_RE = re.compile(r"^\s*<ctl>\s*(\{.*?\})\s*</ctl>", re.S)
EMOTIONS = {"neutral", "happy", "sad", "angry", "surprised", "thinking"}
GESTURES = {"none", "wave", "nod", "shrug"}


def run_tags(n):
    rows = []
    for i, prompt in enumerate(TAG_PROMPTS[:n]):
        payload = {
            "model": MODEL,
            "messages": [
                {"role": "system", "content": PERSONA},
                {"role": "user", "content": prompt},
            ],
            "temperature": 0.7,
            "max_tokens": 160,
        }
        try:
            msg, usage = complete(payload)
        except Exception as e:  # noqa: BLE001
            rows.append((prompt, False, f"request failed: {e}"))
            continue
        text = msg.get("content") or ""
        m = CTL_RE.match(text)
        if not m:
            rows.append((prompt, False, "no <ctl> block at start"))
            continue
        try:
            obj = json.loads(m.group(1))
        except json.JSONDecodeError as e:
            rows.append((prompt, False, f"bad json: {e}"))
            continue
        if obj.get("emotion") not in EMOTIONS:
            rows.append((prompt, False, f"bad emotion {obj.get('emotion')!r}"))
            continue
        if obj.get("gesture") not in GESTURES:
            rows.append((prompt, False, f"bad gesture {obj.get('gesture')!r}"))
            continue
        rows.append((prompt, True, json.dumps(obj)))
    return rows


# --------------------------------------------------------------------------
# H2/H3: tool calling
# --------------------------------------------------------------------------

TOOLS = [
    {
        "type": "function",
        "function": {
            "name": "get_active_window",
            "description": "Get the app name and window title the user is currently looking at.",
            "parameters": {"type": "object", "properties": {}},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "open_app",
            "description": "Open an application by name on the user's desktop.",
            "parameters": {
                "type": "object",
                "properties": {"name": {"type": "string", "description": "app name, e.g. spotify"}},
                "required": ["name"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "take_screenshot",
            "description": "Capture the user's screen and return it as an image for you to look at.",
            "parameters": {"type": "object", "properties": {}},
        },
    },
    {
        "type": "function",
        "function": {
            "name": "remember",
            "description": "Store a durable fact about the user in long-term memory.",
            "parameters": {
                "type": "object",
                "properties": {"text": {"type": "string"}},
                "required": ["text"],
            },
        },
    },
]

TOOL_CASES = [
    ("what am i working on right now?", "get_active_window"),
    ("open spotify for me", "open_app"),
    ("remember that my wifi password is on the fridge", "remember"),
    ("take a screenshot, does this dialog look wrong?", "take_screenshot"),
    ("how do i center a div in css?", None),
    ("tell me a joke", None),
    ("what is 17 times 23?", None),
]

SYSTEM_TOOLS = (
    "You are Komorebi, a desktop companion with hands. Use a tool when the user asks you "
    "to do something on their machine or asks about their screen. Do not use tools for "
    "questions you can answer yourself. Keep replies to one or two sentences."
)


def run_tools():
    rows = []
    for prompt, expect in TOOL_CASES:
        payload = {
            "model": MODEL,
            "messages": [
                {"role": "system", "content": SYSTEM_TOOLS},
                {"role": "user", "content": prompt},
            ],
            "tools": TOOLS,
            "tool_choice": "auto",
            "temperature": 0.0,
            "max_tokens": 200,
        }
        t0 = time.perf_counter()
        try:
            msg, usage = complete(payload)
        except Exception as e:  # noqa: BLE001
            rows.append((prompt, expect, None, None, f"request failed: {e}"))
            continue
        elapsed = time.perf_counter() - t0
        calls = msg.get("tool_calls") or []
        got = calls[0]["function"]["name"] if calls else None
        args = calls[0]["function"].get("arguments") if calls else None
        if expect is None:
            ok = got is None
        else:
            ok = got == expect
        rows.append((prompt, expect, got, args, elapsed, ok))
    return rows


# --------------------------------------------------------------------------
# H4: latency
# --------------------------------------------------------------------------

LATENCY_PROMPT = "what am i working on right now?"
LATENCY_TOOLS = 0


def run_latency(reps=3):
    out = []
    for _ in range(reps):
        payload = {
            "model": MODEL,
            "messages": [
                {"role": "system", "content": PERSONA},
                {"role": "user", "content": LATENCY_PROMPT},
            ],
            "temperature": 0.3,
            "max_tokens": 120,
        }
        text, ttft, decode, usage = stream(payload)
        out.append({"ttft": ttft, "decode": decode, "usage": usage, "chars": len(text)})
    return out


# --------------------------------------------------------------------------
# report
# --------------------------------------------------------------------------


def human(text):
    return text if len(text) <= 44 else text[:41] + "..."


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--tags", action="store_true")
    ap.add_argument("--tools", action="store_true")
    ap.add_argument("--latency", action="store_true")
    ap.add_argument("--n", type=int, default=12)
    args = ap.parse_args()
    everything = not (args.tags or args.tools or args.latency)

    RESULTS.mkdir(exist_ok=True)
    record = {"model": MODEL, "base": BASE, "timestamp": time.time()}

    try:
        with urllib.request.urlopen(BASE + "/health", timeout=5) as r:
            json.loads(r.read())
    except Exception as e:  # noqa: BLE001
        print(f"llama-server not reachable at {BASE}: {e}", file=sys.stderr)
        print("start it with ./serve.sh", file=sys.stderr)
        return 2

    if everything or args.tags:
        print("\n== H1: expression protocol ==")
        rows = run_tags(args.n)
        for prompt, ok, detail in rows:
            print(f"  {'ok  ' if ok else 'FAIL'} {human(prompt):46} {detail[:60]}")
        good = sum(1 for _, ok, _ in rows if ok)
        print(f"  compliance: {good}/{len(rows)}")
        record["tags"] = {"good": good, "total": len(rows), "rows": rows}

    if everything or args.tools:
        print("\n== H2/H3: tool calling ==")
        rows = run_tools()
        for prompt, expect, got, args_, elapsed, ok in rows:
            want = expect or "(no tool)"
            print(f"  {'ok  ' if ok else 'FAIL'} {human(prompt):44} want={want:16} got={got or '-'}")
            if got and args_:
                print(f"       args: {args_}")
        should = [r for r in rows if r[1] is not None]
        shouldnt = [r for r in rows if r[1] is None]
        recall = sum(1 for r in should if r[5])
        precision = sum(1 for r in shouldnt if r[5])
        print(f"  recall {recall}/{len(should)}   quiet {precision}/{len(shouldnt)}")
        record["tools"] = {
            "recall": [recall, len(should)],
            "quiet": [precision, len(shouldnt)],
            "rows": [list(r) for r in rows],
        }

    if everything or args.latency:
        print("\n== H4: latency ==")
        runs = run_latency()
        ttfts = [r["ttft"] for r in runs if r["ttft"]]
        decs = [r["decode"] for r in runs if r["decode"]]
        if ttfts:
            print(f"  TTFT   median {statistics.median(ttfts):.2f}s   {['%.2f' % t for t in ttfts]}")
        if decs:
            print(f"  decode median {statistics.median(decs):.1f} tok/s   {['%.1f' % d for d in decs]}")
            print(f"  a 40-token spoken reply takes ~{40 / statistics.median(decs):.1f}s after TTFT")
        record["latency"] = runs

    path = RESULTS / f"bench-{int(time.time())}.json"
    path.write_text(json.dumps(record, indent=2))
    print(f"\nraw results: {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
