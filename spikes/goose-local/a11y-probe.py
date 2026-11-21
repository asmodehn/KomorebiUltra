#!/usr/bin/env python3
"""B3 probe: what does AT-SPI actually expose on this desktop?

Read-only. Walks the accessibility tree from the registry root, records roles,
names, text and extents, and times every application. Also lists X windows with
`wmctrl -l` so "no accessible tree" can be compared with "no window".

Needs dbus-fast, installed outside the repo (nothing system-wide):
    python3 -m pip install --target ~/.cache/komorebi-a11y-pydeps dbus-fast
    PYTHONPATH=~/.cache/komorebi-a11y-pydeps python3 a11y-probe.py

Nothing here is product code. The result is a go/no-go table for B4's screen
map, not a fallback implementation.
"""

import asyncio
import glob
import json
import os
import subprocess
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT_BUS = "org.a11y.atspi.Registry"
ROOT_PATH = "/org/a11y/atspi/accessible/root"
MAX_NODES = int(os.environ.get("A11Y_MAX_NODES", "2000"))
CALL_TIMEOUT = float(os.environ.get("A11Y_CALL_TIMEOUT", "0.4"))


async def call(interface, method, *args):
    return await asyncio.wait_for(
        getattr(interface, "call_" + method)(*args), timeout=CALL_TIMEOUT
    )


async def prop(interface, name):
    return await asyncio.wait_for(
        getattr(interface, "get_" + name)(), timeout=CALL_TIMEOUT
    )


class Walker:
    def __init__(self, bus):
        self.bus = bus
        self.cache = {}
        self.nodes = 0
        self.text_nodes = 0
        self.text_chars = 0
        self.samples = []
        self.errors = {}
        self.started = time.monotonic()

    async def iface(self, bus_name, path, name):
        key = (bus_name, path, name)
        if key not in self.cache:
            try:
                intro = await asyncio.wait_for(
                    self.bus.introspect(bus_name, path), timeout=CALL_TIMEOUT
                )
                obj = self.bus.get_proxy_object(bus_name, path, intro)
                self.cache[key] = obj.get_interface(name)
            except Exception as e:
                self.errors.setdefault(type(e).__name__, str(e)[:160])
                self.cache[key] = None
        return self.cache[key]

    async def walk(self, bus_name, path, depth=0, parent_role=""):
        if self.nodes >= MAX_NODES or depth > 40:
            return
        a = await self.iface(bus_name, path, "org.a11y.atspi.Accessible")
        if a is None:
            return
        self.nodes += 1
        try:
            role = await call(a, "get_role_name")
            name = await prop(a, "name")
        except Exception as e:
            self.errors.setdefault(type(e).__name__, str(e)[:160])
            return

        text = ""
        t = await self.iface(bus_name, path, "org.a11y.atspi.Text")
        if t is not None:
            # The spec has used both `GetString` and `String`; try either.
            for method in ("get_string", "string"):
                if hasattr(t, "call_" + method):
                    try:
                        args = (0, -1) if method == "get_string" else (0, -1)
                        text = await call(t, method, *args)
                        break
                    except Exception as e:
                        self.errors.setdefault("text:" + method, str(e)[:160])
        if text:
            self.text_nodes += 1
            self.text_chars += len(text)
        if len(self.samples) < 60 and (text or depth < 3):
            self.samples.append({
                "depth": depth,
                "role": role,
                "name": name[:120],
                "text": text[:160],
                "under": parent_role,
            })

        kids = []
        try:
            kids = await call(a, "get_children")
        except Exception as e:
            self.errors.setdefault("children", str(e)[:160])
        for child_bus, child_path in kids:
            await self.walk(child_bus, child_path, depth + 1, role)


async def dump_tree(bus):
    """Returns one summary per AT-SPI application."""
    root_intro = await bus.introspect(ROOT_BUS, ROOT_PATH)
    root = bus.get_proxy_object(ROOT_BUS, ROOT_PATH, root_intro).get_interface(
        "org.a11y.atspi.Accessible"
    )
    apps = await asyncio.wait_for(root.call_get_children(), timeout=CALL_TIMEOUT)
    out = []
    for bus_name, path in apps:
        w = Walker(bus)
        t0 = time.monotonic()
        await w.walk(bus_name, path)
        a = await w.iface(bus_name, path, "org.a11y.atspi.Accessible")
        name = ""
        if a is not None:
            try:
                name = await prop(a, "name")
            except Exception:
                pass
        out.append({
            "app": name or bus_name,
            "bus": bus_name,
            "nodes": w.nodes,
            "text_nodes": w.text_nodes,
            "text_chars": w.text_chars,
            "token_estimate": round(w.text_chars / 4),
            "latency_ms": round((time.monotonic() - t0) * 1000),
            "errors": w.errors,
            "samples": w.samples,
        })
    return out


def x_windows():
    try:
        out = subprocess.check_output(["wmctrl", "-l"], text=True, timeout=3)
        return [line.strip() for line in out.splitlines() if line.strip()]
    except Exception as e:
        return [f"(wmctrl failed: {e})"]


async def main():
    a11y_busses = sorted(glob.glob("/run/user/*/at-spi/bus_*"))
    if not a11y_busses:
        raise SystemExit("no /run/user/*/at-spi/bus_* — accessibility bus is down")
    address = "unix:path=" + a11y_busses[0]
    from dbus_fast.aio import MessageBus

    t0 = time.monotonic()
    bus = await MessageBus(bus_address=address).connect()
    apps = await dump_tree(bus)
    bus.disconnect()

    result = {
        "at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "bus": address,
        "walk_ms": round((time.monotonic() - t0) * 1000),
        "max_nodes": MAX_NODES,
        "apps": apps,
        "x_windows": x_windows(),
    }
    out = HERE / "results" / f"a11y-{int(time.time())}.json"
    out.write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n")

    print(f"a11y bus: {address}   walk {result['walk_ms']} ms")
    print("X windows:", len(result["x_windows"]))
    for w in result["x_windows"]:
        print("  ", w)
    print("\nAT-SPI applications:", len(apps))
    for a in apps:
        print(f"  {a['app'][:34]:36} nodes={a['nodes']:<5} text_nodes={a['text_nodes']:<4} "
              f"chars={a['text_chars']:<6} ~tok={a['token_estimate']:<5} {a['latency_ms']} ms")
        for s in a["samples"][:6]:
            print(f"      {s['depth']} {s['role'][:14]:15} {s['name'][:44]:46} {s['text'][:40]!r}")
        if a["errors"]:
            print("      errors:", a["errors"])
    print(f"\nresult: {out}")
    return result


if __name__ == "__main__":
    asyncio.run(main())
