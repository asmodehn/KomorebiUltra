# Session handoff

* **Updated:** 2026-11-15, evening
* **Branch:** `feat/goose-agent` (from `origin/feat/overlay-mode` @ `ba1a183`)
* **Read first:** [goose-agent.md](../goose-agent.md) (design),
  [goose-roadmap.md](../goose-roadmap.md) (sequenced plan)

If this session is lost, these three files plus the git log are enough to
continue. The roadmap is authoritative for what to do next; this file is
authoritative for what is already true.

## What this session was for

Answer one question with measurements: can a local 3–4B model, driven by Goose's
agent loop, be the single cortex of a voice-first desktop companion on this
machine? Then start the integration.

The answer is yes, within a narrow setup. The integration has not started yet.
The sequenced plan for it is `docs/goose-roadmap.md`.

## Where the work is

| Area | State |
|---|---|
| Spike (measurements, harness) | **done**, committed (`6e42306`) |
| Roadmap **T1** (re-runnable gate) | **done**: 12/12 three runs in a row; MCP command and prompt file configurable; every run saved as JSON |
| Roadmap **T2** (fake ACP agent) | **done**: two-turn session in 0.4 s, handshake counted in JSONL, cancel switch verified |
| Roadmap **B3** (a11y probe) | **done, negative**: AT-SPI is empty on this host; 0 text nodes in 4 ms. B4 needs a recut, see below |
| Design doc | **written**, updated with no-skills numbers and the prompt fix |
| Sequenced plan | **written** (`docs/goose-roadmap.md`) |
| Goose skills patch | **built and measured** on a scratch branch of the fork |
| Persistent ACP session | **not started** (roadmap A1–A4) |
| Tool server (MCP) | **not started** (roadmap B1–B5) |
| App wiring | **not started** (roadmap C1–C4) |

The branch has merged `origin/feat/overlay-mode` up to `199ea1f`, so the Live2D
mount retry is in this tree. The overlay branch is still unfinished; leave it
alone unless a card needs it.

## What is measured and true

Qwen2.5-3B-Instruct Q4_K_M on this box (Ryzen 7 5800H, Radeon iGPU), llama.cpp
with Vulkan, `-ngl 99`, context 8192. Goose 1.59.0 built from the fork with the
skills patch.

| Fact | Value |
|---|---|
| Tool selection through real ACP, 12 prompts | **12/12**, four runs at temp 0.3 |
| Tool selection at llama-server default temp (0.8) | 11/12 (one "ask which page") |
| Tools offered with zero builtins | 4 (`emote`, `get_active_window`, `look_at_screen`, `open_app`) |
| System prompt with override + no skills | **1 549 chars** |
| Tool schema | **1 425 chars** |
| Warm turn, same session | 0.24–0.33 s first token, ~1 s total |
| Turn 1 of a new process | 3.6–4.9 s first token |
| `<ctl>` compliance through Goose | 0–2 of 12 replies (raw API: 12/12) |
| Prefill, CPU | 84 tok/s (37.2 s for 3 006 tokens) |
| Prefill, Vulkan | **191 tok/s (15.7 s)** |
| Decode | ~20 tok/s, unchanged by Vulkan |
| `GOOSE_DISABLE_SKILLS=1` | 4 tools, no `# Skills`, 12/12 twice |

## Decisions made this session

* **ACP subprocess, not embedding.** Crates are unpublished alpha, MSRV mismatch
  (Goose 1.94.1 vs Komorebi 1.90.0), and custom tools need MCP either way.
* **The ACP boundary is text only.** Audio, pixels and the face stay in
  Komorebi.
* **Emotion is host-side.** `<ctl>` is dropped from the prompt entirely; the
  model may move the face with an optional `emote` tool; a heuristic is the
  baseline.
* **Persona via `system_prompt_override`, not a recipe.** `mode:"set"` replaces
  Goose's base prompt; a recipe only appends and that is what breaks a 3B.
* **Zero builtins via an explicit extension list.** A non-empty
  `_meta.enabledExtensions` is treated as the whole session; `mcpServers` is not
  merged there, so our server must be a `GooseExtension::Mcp`.
* **Neutral session `cwd`.** A repo cwd injects `AGENTS.md` as "Project Hints".
* **Pin `GOOSE_TEMPERATURE=0.3`.** Goose sends no temperature; llama-server
  defaults to 0.8 and selection gets flaky.
* **Tool descriptions are prompt engineering.** Adding the user's vocabulary
  ("page, dialog, error message, code, form") moved 11/12 → 12/12.
* **Disable Goose skills.** `load_skill` and `# Skills` are injected by the
  state machine, not the extension list. Two-line patch:
  `GOOSE_DISABLE_SKILLS=1`.
* **Persistent session, delta history.** One child and one session for the
  window's life; send only the new messages; restart and replay only when the
  persona changes or history is rewritten.

## Working tree

The T1 commit contains `docs/goose-roadmap.md`, `docs/agents/handoff.md`,
`docs/goose-agent.md`, the `spikes/goose-local/` harness and five JSON results
(the last three are the passing gate; one 10/12 run is kept as evidence).

`src-tauri/Cargo.lock` is **not ours**: re-resolved by `cargo check`
(gtk-layer-shell, windows 0.62). Leave it out of integration commits.

The persona is versioned at `spikes/goose-local/prompts/override.txt`.
`ACP_OVERRIDE_FILE` still points at an alternative for experiments; the old
`/tmp/opencode/prompts/` copy is gone with `/tmp` cleanup. Do not depend on it.

## Other branches on the fork (checked 2026-11-17)

| Branch | Tip | What it is |
|---|---|---|
| `origin/main` | `c19b88f` | unchanged; do not branch from it |
| `origin/develop` | `d3f794a` | adds `KOMOREBI_TURN_LOG`: one JSON line per finished turn (question, reply, route, first-token latency, error). In our tree via overlay-mode. Useful for G3. |
| `origin/feat/acp-agent` | `d5205b6` | merged into develop at `9ad6c29`: settings field for the ACP command, per-turn `stream_acp`, skills answered above the engine. In our tree. |
| `origin/feat/overlay-mode` | `199ea1f` | + Live2D mount retry; merged into this branch |
| `origin/feat/agent-harness` | `8760485` | **new**: dev-only frame capture (`KOMOREBI_AGENT_DIR`, `KOMOREBI_HEADLESS`) and a headless sway sandbox (`scripts/agent-sandbox.sh`). Not merged here. |

The harness branch changes the rules for GUI work: **do not open the window on
the operator's desktop or inject input into their session**. Its `AGENTS.md`
says to use agent frames and the private sway sandbox; `status` warns when the
seat has no pointer/keyboard capabilities. Use it for C3/G4 when that card
starts. Its AGENTS.md links three docs that are not on the branch
(`agent-frames.md`, `sandbox.md`, `docs/overlay.md`) — read the script and commit
messages instead.

## External state (this machine)

| Thing | Path / value |
|---|---|
| Goose binary (with skills patch) | `/home/alexv/src/goose/target/release/goose` |
| Goose fork | `/home/alexv/src/goose`, upstream `aaif-goose/goose`, branch `spike/disable-skills` |
| Skills patch | `crates/goose/src/agents/state_machine/ops_skills.rs`: a `skills_disabled()` env check gating `inference_tools` and `prompt_parts` |
| llama.cpp build | `/home/alexv/src/llama.cpp/build/bin/llama-server` (`-DGGML_VULKAN=ON`) |
| Model | `/home/alexv/models/` (Qwen2.5-3B-Instruct Q4_K_M) |
| Goose sessions DB | `~/.local/share/goose/sessions/sessions.db` (SQLite; no `sqlite3` CLI, use Python) |
| Goose request logs | `~/.local/state/goose/logs/llm_request.*.jsonl` (exact system prompt, tools, `tool_choice`) |
| Neutral session dir | `/tmp/opencode/komorebi-session` |
| Repo | `/home/alexv/src/komorebi` (this) |

The goose patch is a question for upstream: a config key
(`extensions.skills.enabled: false` or similar) would be the clean fix. Until
then the integration ships the patch or points at a patched binary.

## Commands that work

```bash
# model server (Vulkan)
/home/alexv/src/llama.cpp/build/bin/llama-server \
  -m /home/alexv/models/<model>.gguf -ngl 99 -c 8192 --port 8080

# the gate: 12 prompts through one ACP session
cd spikes/goose-local
ACP_CWD=/tmp/opencode/komorebi-session \
GOOSE_TEMPERATURE=0.3 GOOSE_PROVIDER=openai GOOSE_MODEL=local \
OPENAI_HOST=http://127.0.0.1:8080 \
OPENAI_BASE_PATH=v1/chat/completions OPENAI_API_KEY=local \
python3 matrix.py override

# one session, two turns, sees tools/prompt/latency
python3 probe-acp.py override
```

`matrix.py` exits 1 on any miss. `probe-acp.py` falls back to
`spikes/goose-local/fake-mcp.py` unless `ACP_OVERRIDE_FILE` changes the prompt.

## Traps

* Kill the server with `pkill -x llama-server`; `pkill -f llama-server` matches
  the shell itself.
* Tauri/Node builds need `PATH=/usr/bin:$PATH` (asdf shims shadow node).
* Goose's `McpServer` v1 `Stdio` is `#[serde(untagged)]` and requires `env`
  (no default): `{"name","command","args","env":[]}`. `"type":"stdio"` is
  invalid.
* Goose tool calls in the session DB are nested:
  `item.toolCall.value.name`, not `toolCall.name`.
* The recipe path puts instructions under `# Additional Instructions`; only the
  override replaces the base prompt.
* `session/new` `_meta` keys: `enabledExtensions`, `recipeDeeplink`, `recipeId`.
* Goose sends no `temperature`; set `GOOSE_TEMPERATURE`.
* A session opened in this repo gets `AGENTS.md` injected (~700 chars). Use an
  empty app-owned dir.

## B3 result: a11y is not a text source here

`spikes/goose-local/a11y-probe.py` (run with
`PYTHONPATH=~/.cache/komorebi-a11y-pydeps`, where `dbus-fast` was installed with
`pip install --target`; nothing was installed system-wide) connects to
`/run/user/1000/at-spi/bus_1` and walks the whole tree. On COSMIC/Wayland
(2026-11-20):

* registry has two app roots: `xdg-desktop-portal-gtk`, `evolution-alarm-notify`;
  each has 1 node, 0 children, 0 text;
* the only visible window (`asmodehn.kdbx [Locked] - KeePassXC`, Xwayland) is
  **not on the bus** — no Qt SPI bridge is installed;
* whole walk: 4 ms, 0 text nodes.

Consequence: B4's first question is no longer "how to format the tree" but
"how do we capture the focused window on COSMIC, and can OCR read it?". Do not
open sample apps on the operator's desktop; use the headless harness when
sampling Electron/Firefox/GTK4/terminal classes. Electron, Firefox, GTK4 and
native COSMIC apps are **untested**, not proven bad.

## Next moves

Follow `docs/goose-roadmap.md`. T1 is done; the frontier in the recommended
order is now:

1. **B1** — `agent-tools` MCP crate + `get_active_window`. On this desktop the
   X11 path returns no active window (`_NET_ACTIVE_WINDOW` = 0x0); a COSMIC /
   Wayland path has to be found. `desktop_active_window()` is Windows-only.
2. **A1** — session decision logic, pure and unit-tested.
3. **A2** — session actor + handshake, dark.
4. **B4** — recut first: capture probe, then OCR, then the text map.
5. **B2** — `open_app` and `emote` tools.

Do not start with deletions. `R1` exists to stop that.
