#!/usr/bin/env python3
"""Minimal MCP stdio server standing in for Komorebi's tool surface.

Exposes the four tools the real integration would expose, so H5 measures
tool *selection* with a realistic, small schema instead of the `developer`
builtin's very large one.

    goose run --no-session -t "..." --with-extension "python3 fake-mcp.py"
"""

import json
import sys

SCREEN_MAP = """window: "runner.rs - komorebi - Visual Studio Code" (code) 1920x1080 [focused]
pane "Editor" (240,0 1200x860)
  text "let route = if smart {"          (line 41)
  text "    pick_skill_intent(&app..)"   (line 42)
  text "} else { run_with_tools(..) }"   (line 43)
panel "Problems" (240,860 1200x60)
  text "error[E0308]: mismatched types"  (1)
button "Run" (1180,20 60x28)
"""

TOOLS = [
    {
        "name": "get_active_window",
        "description": "Get the focused window: app name, window title and idle seconds. Use when the user asks what they are working on, or which app/window is focused.",
        "inputSchema": {"type": "object", "properties": {}},
    },
    {
        "name": "open_app",
        "description": "Launch an app on the user's desktop by name (e.g. spotify, slack, terminal, browser).",
        "inputSchema": {
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
        },
    },
    {
        "name": "look_at_screen",
        "description": "Read the text visible on the user's screen as a semantic element tree: window, panes, text, buttons. Use for anything about the screen: the page they are reading, a dialog, an error message, code, a form.",
        "inputSchema": {"type": "object", "properties": {}},
    },
    {
        "name": "emote",
        "description": "Set the avatar's facial expression and gesture to match how you feel about the reply.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "emotion": {
                    "type": "string",
                    "enum": ["neutral", "happy", "sad", "angry", "surprised", "thinking"],
                },
                "gesture": {"type": "string", "enum": ["none", "wave", "nod", "shrug"]},
            },
            "required": ["emotion"],
        },
    },
]


def send(mid, result=None, error=None):
    msg = {"jsonrpc": "2.0", "id": mid}
    if error is not None:
        msg["error"] = error
    else:
        msg["result"] = result
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def call_tool(name, args):
    if name == "get_active_window":
        return 'app: code\ntitle: "runner.rs - komorebi - Visual Studio Code"\nidle_seconds: 4'
    if name == "open_app":
        return f"opened {args.get('name', '?')}"
    if name == "look_at_screen":
        return SCREEN_MAP
    if name == "emote":
        return f"avatar set to {args.get('emotion', 'neutral')}/{args.get('gesture', 'none')}"
    return None


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        method = msg.get("method")
        mid = msg.get("id")

        if method == "initialize":
            pv = (msg.get("params") or {}).get("protocolVersion", "2024-11-05")
            send(mid, {"protocolVersion": pv, "capabilities": {"tools": {}},
                       "serverInfo": {"name": "komorebi-fake", "version": "0.1"}})
        elif method in ("notifications/initialized", "notifications/cancelled"):
            pass
        elif method == "tools/list":
            send(mid, {"tools": TOOLS})
        elif method == "tools/call":
            params = msg.get("params") or {}
            out = call_tool(params.get("name"), params.get("arguments") or {})
            if out is None:
                send(mid, {"content": [{"type": "text", "text": "unknown tool"}],
                           "isError": True})
            else:
                send(mid, {"content": [{"type": "text", "text": out}], "isError": False})
        elif method == "ping":
            send(mid, {})
        elif method in ("resources/list",):
            send(mid, {"resources": []})
        elif method in ("prompts/list",):
            send(mid, {"prompts": []})
        elif mid is not None:
            send(mid, error={"code": -32601, "message": f"method not found: {method}"})


if __name__ == "__main__":
    main()
