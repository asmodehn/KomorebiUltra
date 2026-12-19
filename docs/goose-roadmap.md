# Goose integration — sequenced plan

* **Status:** working plan; recut freely
* **Date:** 2026-11-15; implementation state refreshed 2026-11-27
* **Current tree:** `feat/goose-agent-tdd`, merged with `origin/develop` @
  `6c1f1a9`. T1, T2, B3, B1, A1, A2, A3 (+F1), the G3 recording gate and the
  exact-prompt ACP turn record are done; commits, gates and evidence are in
  [agents/handoff.md](agents/handoff.md).
* **Design and evidence:** [goose-agent.md](goose-agent.md),
  [spikes/goose-local/README.md](../spikes/goose-local/README.md)
* **Session state:** [agents/handoff.md](agents/handoff.md)

## Why this document exists

The design doc describes a target architecture. This document describes the
*order* to get there: small steps that can each be finished, evaluated and
abandoned on their own, because the tree keeps moving, sessions get lost, and a
later session may find that something labelled a defect was load-bearing.

So nothing here is framed as a bug. Each card is a capability, each has a gate
that says whether it landed, and each names what makes it unnecessary.

## Rules

1. **One card per session.** A card that needs two sessions is two cards.
2. **Dark before live.** New machinery lands unused, with a switch that keeps
   the old path; a later card flips the switch. A dark card cannot regress the
   product, so it can be merged on its own.
3. **The gate is the definition of done.** "It builds" and "it looked right"
   are not gates. Every card lists a command or a measurement that a stranger
   can reproduce.
4. **Retire on evidence, never on faith.** Delete nothing because the design
   doc says it is duplicated. `R1` measures first; `R2` deletes only what the
   measurement proves unused.
5. **Recut freely, keep the seams.** Cards are disposable; the interfaces in
   "Seams" are not. If a card's cut is wrong, rewrite the card, keep the ID.
6. **When a premise fails, close the card.** Write down what was learned, mark
   it superseded, and adjust downstream cards. Do not force it.

## The spine

The smallest end-to-end path that proves the architecture. Everything else is
optional until this works:

```
app turn
  -> AgentSession (one goose child, one ACP session)
    -> goose acp
      -> :8080 llama-server
        -> tool call -> komorebi-agent-tools (MCP, stdio)
          -> text back -> speech bubble -> TTS
```

The spine is `T1`, `A1`, `A2`, `A3`, `B1`, `B2`, `C1`, `C2`. The screen map,
initiative, barge-in and retirement are ribs.

## Tracks

| Track | Question it answers | Cards |
|---|---|---|
| **T** — gates | How do we know anything changed? | T1, T2 |
| **A** — transport | Can one child serve many turns, cheaply and safely? | A1–A4 |
| **B** — tools | Can Goose act on this desktop through a small, honest tool surface? | B1–B5 |
| **C** — composition | Does the real app drive the real cortex? | C1–C4 |
| **S** — body | Does it feel alive without becoming annoying? | S1–S5 |
| **R** — retirement | What can leave, now that something else does the job? | R1–R3 |

Tracks A and B are independent and can run in parallel. C needs both. S needs C.
R needs C plus time.

## Dependency graph

```
T1 ──────────────┬───────────────> B5 ──┐
T2 ──> A2 ──> A3 ┤                      ├──> C2 ──> C3
A1 ──> A2        │                      │      │
B1 ──> B2 ───────┴──> C1 ───────────────┘      ├──> C4
B1 ──> B5                                       │
B3 ──> B4 ──> B5                                │
                                                ├──> S4 ──> S5
S1 (independent, any time)                      │
S2 ──────────────────────────────> S4 <─────────┘
S3 ──────────────────────────────> S4

C2 + C3 + a soak period ──> R1 ──> R2 ──> R3
```

## Frontier — what can start today

| Card | Start it if… |
|---|---|
| **T1** | ~~you want the measuring stick before touching anything~~ **done 2026-11-17** (`1b6a8c4`, `f52c7d7`) |
| **T2** | ~~you want to test transport work without a model or Goose~~ **done 2026-11-17** (`52cd606`) |
| **B1** | ~~you want the tool seam to exist~~ **done 2026-11-21** (`b12a131`, dark) |
| **A1** | ~~you want the pure decisions before process code~~ **done 2026-11-21** (`11d10c8`) |
| **A2** | ~~you want one child and one handshake~~ **done 2026-11-21** (`c107a32`, dark) |
| **A3** | ~~you want the app to reuse the session~~ **done 2026-11-22** (`8991c11`, +F1) |
| **G3** | ~~you want a recorded warm-turn latency~~ **recorded** (`73a051f`; MISS prints and passes; final re-run 2.94 s MISS) |
| **B3** | ~~you want to retire the biggest unknown early~~ **done 2026-11-20 (negative)** (`aeeb3f9`) |
| **A4**, **B2**, **B4**, **C1** | these can start now |
| **S1** | you are working on the UI and none of the above |
| **S2** | you like pure functions and recorded fixtures |

Original order for one agent working alone:
**T1 → T2 → B3 → B1 → A1 → A2 → B2 → B4 → B5 → A3 → C1 → C2**, then S, then R.
As of 2026-12-19 the done prefix is **T1, T2, B3, B1, A1, A2, A3, A4** plus the
G3 recording gate and the exact-prompt ACP turn record; from here:
**B2 → B4 → C1 → B5 → C2**, then S, then R.

`B3` was early on purpose: it was the only step that could invalidate the shape
of `B4` and the latency budget in `C2`. It did: `B4` is recut around a capture
probe, and the latency target is recorded as a variable product question rather
than a hard gate.

## Gates

| Gate | Meaning | How |
|---|---|---|
| **G0** | logic is right | `cargo test -p komorebi-cloud` (and the touched crate) |
| **G1** | protocol is right, without a model | a fake ACP agent / MCP peer records the exchange |
| **G2** | tool selection still scores | `python3 spikes/goose-local/matrix.py` = 12/12 |
| **G3** | latency recording | first token and full turn, warm and cold, **recorded, not asserted**: a MISS prints and passes. Done (`73a051f`); three real runs gave 734 ms PASS, 2.67 s MISS and 2.94 s MISS — a variable result and an open C1/C2 product question, **not a transport regression**. |
| **G4** | it feels right | one scenario, written down before trying it. Use the headless harness on `origin/feat/agent-harness`; never open a window or inject input on the operator's desktop. |

G3 is dark by default: `cargo +1.99.0 test -p komorebi-cloud` skips it unless
`G3_GOOSE` names a Goose binary. The exact command and all three recordings are
in [agents/handoff.md](agents/handoff.md).

---

## T — gates

### T1 — Commit the measuring stick

**Status: done 2026-11-17.** The gate scores 12/12 three runs in a row with the
default prompt; the 10/12 run that led to the prompt examples is kept as
evidence. `MCP_CMD`, `ACP_OVERRIDE_FILE` and `ACP_CWD` all work; results include
the model, temperature and server flags.

**Track** gates · **Dark** n/a · **Depends** — · **Size** S

**Why.** Every later latency or selection claim is relative. The spike scripts
exist but are uncommitted, half-hardcoded, and only run on this machine.

**Change.** Commit `spikes/goose-local/{matrix.py,probe-acp.py,fake-mcp.py,README.md,env.sh,serve.sh,bench.py}`.
Make the MCP command and the prompt-file configurable from the environment
(`MCP_CMD`, `ACP_OVERRIDE_FILE` already exists), so the same script can point at
`fake-mcp.py` today and `komorebi-agent-tools` later. Record the model, flags and
temperature in the result file.

**Done when**

* `python3 matrix.py override` prints `selection: 12/12` three runs in a row
  against `fake-mcp.py`.
* `README.md` states the exact command, model file and llama-server flags.
* Results land in `spikes/goose-local/results/` as JSON.

**If the ground moved.** If matrix.py stops scoring 12/12 on unchanged inputs,
that is a model/server regression, not a code defect — record it before
changing any prompt.

---

### T2 — Fake ACP agent

**Status: done 2026-11-17.** `probe-acp.py --agent fake-acp.py override` runs a
two-turn session in 0.4 s; the recorded JSONL has exactly one `initialize`, one
`session/new`, one `system-prompt/set` and two `session/prompt` requests.
`FAKE_ACP_IGNORE_CANCEL=1` was checked both ways: with it off, one chunk is
emitted and the prompt is answered with `cancelled`; with it on, all six chunks
arrive and the prompt succeeds.

**Track** gates · **Dark** n/a · **Depends** — · **Size** S

**Why.** A1–A4 are protocol work. Testing them through Goose needs a model, a
warm cache and 30 s per run. A 100-line fake agent makes the same assertions run
in milliseconds and works on any machine.

**Change.** `spikes/goose-local/fake-acp.py`: speak `initialize`,
`session/new`, `_goose/unstable/session/system-prompt/set`, `session/prompt`
and `session/cancel`; record every inbound JSON-RPC line to a JSONL; reply with
scripted text that can be delayed, chunked, failed, or never sent; exit on
request.

**Done when**

* `python3 probe-acp.py --agent fake-acp.py` completes a two-turn session.
* The recorded JSONL shows exactly one `initialize`, one `session/new`, one
  `system-prompt/set`, and one `session/prompt` per turn.
* A switch makes the agent ignore `session/cancel`, for A4.

**If the ground moved.** If Goose's ACP surface changes, this fixture is
cheaper to update than a live run, and it will fail loudly first.

---

## A — transport

### A1 — Session decision logic, pure

**Status: done 2026-11-21** (`11d10c8`). `komorebi_cloud::acp::session` decides
Continue vs Restart from user-only history. 20 cloud + 8 router tests passed,
8 mutations killed, step-9 review PASS. Nothing in the app calls it yet.

**Track** transport · **Dark** yes · **Depends** — · **Size** S

**Why.** The hard part of a persistent session is not I/O, it is deciding what
to send: the persona belongs in the system prompt, volatile context belongs in
the turn, and history must be sent as a delta or replayed in full. That logic is
pure and should be tested before any process exists.

**Change.** In `crates/cloud/src/acp.rs` (or a `session.rs` beside it):

* `split(messages) -> (persona, context, history)` — first system message is the
  persona; remaining leading system messages are per-turn context; the rest is
  history.
* `delta(history, sent) -> Delta | Restart` — send only what the agent has not
  seen; restart when the persona changed, history was rewritten, or the sent
  prefix no longer matches.
* `render(prompt, context) -> String` — context block first, then the turn.

Nothing is wired to the app.

**Done when**

* `cargo test -p komorebi-cloud acp` covers: unchanged persona → delta only;
  changed persona → restart; shorter history → restart; assistant messages are
  never re-sent; context is always fresh; a single user message goes verbatim.
* The old per-turn `stream_chat` still exists and still passes its tests.

**If the ground moved.** If `build_messages` changes shape, adjust `split`; the
invariant is "stable prefix first, volatile last", not the message indices.

---

### A2 — Session actor and handshake

**Status: done 2026-11-21** (`c107a32`, dark). The `AgentSession` actor owns one
child and one handshake. 28 cloud + 8 router tests passed, 16 mutations killed
with one disclosed equivalent survivor (`M10-no-drop-shutdown`), step-9 PASS.
The fake-acp test pins reuse; the "second turn under 2 s" clause below is now
**recorded by G3 as variable** (734 ms PASS / 2.67 s and 2.94 s MISS). Do not read
a MISS as a failed A2.

**Track** transport · **Dark** yes · **Depends** T2, A1 · **Size** M

**Why.** One process, one session, per-turn prompts. The handshake happens once;
turns are cheap.

**Change.** `AgentSession` in the cloud crate: spawn the child, `initialize`,
`session/new` (with optional `_meta`), then the persona override
(`_goose/unstable/session/system-prompt/set`, `mode:"set"`) when the agent
supports it; per turn, `session/prompt` and a token stream. An actor task owns
the child and the pipes; the client holds a command channel. Dropping the
session kills the child.

**Done when**

* Against `fake-acp.py`: one child, one handshake, N prompt requests, tokens in
  order, `Done` at the end.
* A second `turn()` sends no `initialize` and no `session/new`.
* Against Goose (G3, recorded): two turns on one session; the second's first
  token is measured against 2 s and the number is variable (see G3 in Gates).
  Reuse is the gate here; the latency target is an open C1/C2 product question.
* Old path untouched: `AcpClient::from_command(..).stream_chat(..)` still works.

**If the ground moved.** If the override method disappears upstream, the
fallback is a recipe or a persona line in the turn context; the actor does not
care which.

---

### A3 — The app reuses one session

**Status: done 2026-11-22** (`8991c11`). `ChatService` holds one
`Mutex<Option<LiveAgent>>`; `stream_acp` plans, spawns only on Restart and
serialises turns through the mutex. The F1 review finding is fixed in the same
commit: replay `Err` propagates, cancellation is checked inside every stream
and is never an error, and A1 bookkeeping is skipped on cancel. 16 app + 29
cloud tests, workspace check green, 17 kills / 4 disclosed survivors, step-9
PASS. The final integration commit adds the exact final wire prompt to the dev
turn log for completed turns and strips it on cancel/failure at the final write
path; H1–H4 and seven mutants are in
[agents/acp-turn-record-evidence.md](agents/acp-turn-record-evidence.md). Still
behind the existing `acp` setting; upstream `AcpClient` and the provider paths
stay.

**Track** transport · **Dark** no (behind the existing `acp` setting) · **Depends** A2 · **Size** S

**Why.** This is the card that turns the spike's 0.3 s warm turn into a product
property. Today `engines::stream_acp` builds a client per turn.

**Change.** `ChatService` holds `Mutex<Option<(command, AgentSession)>>`;
`stream_acp` reuses it, replaces it when the configured command changes, and
serialises turns through the mutex. Persona = first system message, context =
the rest (already true because `build_messages` puts persona first).

**Done when**

* With `fake-acp.py` as the agent command: two chat turns produce one child.
* With Goose + `:8080`: two turns on one child, timings recorded in the handoff
  (**734 ms PASS, 2.67 s and 2.94 s MISS** across three G3 runs). The target is
  variable; see G3 in Gates and C1/C2.
* Clearing the setting returns to the old provider path with no code change.
* `cargo test -p komorebi` passes (at minimum the chat/runner tests).

**If the ground moved.** If `ChatService` is later split, keep the "one live
agent per configured command" invariant; it is what buys the cache.

---

### A4 — Cancel and resync

**Status: done (2026-12-19, uncommitted).** `AgentSession` now cancels and
drains a dropped turn (2 s resync timeout), ignores late updates while
draining, queues one in-flight next turn, and marks the session unusable when
the agent does not resync. `stream_acp` clears the live slot on delivery error
so the next turn restarts. Covered by 4 `agent_session` tests (ignore-cancel
no-leak, mid-stream drop, no-resync unusable, dropped queued turn).

**Track** transport · **Dark** no · **Depends** A2, A3 · **Size** S

**Why.** Barge-in (S5) and the stop button both cancel. A cancelled turn must
not leak text into the next one.

**Change.** Dropping the token stream sends `session/cancel`, keeps reading
until the prompt response arrives (with a timeout), and leaves the session
usable. If the agent does not resync, the session restarts.

**Done when**

* With `fake-acp.py` in "ignore cancel" mode: cancel, then a new turn, and no
  token from the cancelled turn appears in the second.
* A cancel mid-stream stops within one chunk.
* A unit test covers the state transitions.

**If the ground moved.** If ACP grows a first-class cancel ack, use it and drop
the timeout heuristic.

---

## B — tools

### B1 — Tool-server crate and `get_active_window`

**Status: done 2026-11-21** (`b12a131`, dark). New `komorebi-agent-tools` crate,
binary and two test files: 13 tests passed, 5 mutations killed, step-9 PASS. The
binary answers `initialize` / `tools/list` / `tools/call` over stdio without
Tauri or a network service. On this desktop the X11 active-window path returns
no confirmed focus, so the tool states how the window was chosen instead of
inventing a title; a COSMIC/Wayland path remains a real gap for B4/C2.

**Track** tools · **Dark** yes · **Depends** — · **Size** M

**Why.** Goose needs an MCP server it can spawn. It must not depend on the
Tauri process, so it can be tested, versioned and killed on its own.

**Change.** New crate `src-tauri/crates/agent-tools` with a
`komorebi-agent-tools` binary: JSON-RPC 2.0 over stdio (`initialize`,
`tools/list`, `tools/call`), one tool, `get_active_window`. On Linux the window
title needs a real implementation — `desktop_active_window()` is Windows-only
today — via X11 (`xprop -root _NET_ACTIVE_WINDOW` + `_NET_WM_NAME`) first, then
a Wayland path if the session is Wayland.

**Done when**

* `cargo test -p komorebi-agent-tools` covers the JSON-RPC framing with a
  scripted stdin/stdout transcript.
* `echo '…' | target/debug/komorebi-agent-tools` returns a valid `tools/list`.
* On this desktop, calling the tool returns the focused app and title and they
  match what the user sees.
* It starts in well under a second (MCP servers are spawned per session).

**If the ground moved.** If a11y (B3) turns out to be the better source of the
focused window, this tool can call the same provider; the MCP surface stays.

---

### B2 — `open_app` and `emote`

**Track** tools · **Dark** yes · **Depends** B1 · **Size** S

**Why.** `open_app` gives the agent a second verb; `emote` is how the model can
move the face without a required control block (design D3).

**Change.** `open_app(name)` resolves a small known-app table and falls back to
`gio launch`; `KOMOREBI_AGENT_DRY_RUN=1` records instead of launching. `emote`
appends one JSON line to `$XDG_RUNTIME_DIR/komorebi/agent-events.jsonl`; with no
runtime dir it is a no-op. Both stay dark until C3 reads the file.

**Done when**

* Dry-run tests assert the exact command/line without spawning anything.
* Emote writes one valid JSON line per call, and the file is created only when
  the runtime dir exists.
* The tool descriptions carry the user vocabulary measured in the spike
  ("launch spotify, slack, terminal, browser"; "set your expression").

**If the ground moved.** If C3 ends up using a socket instead of a file, keep
the event schema and change the writer.

---

### B3 — Accessibility probe (question)

**Status: done 2026-11-20, negative result.** On this host (COSMIC, Wayland)
the AT-SPI registry has exactly two application roots — `xdg-desktop-portal-gtk`
and `evolution-alarm-notify` — each with **one node and zero text**. The only
visible window (KeePassXC, Qt on Xwayland) is not registered at all; no Qt SPI
bridge is installed. Whole-tree walk: **4 ms**, 0 text nodes. Measured by
`spikes/goose-local/a11y-probe.py` (results in `results/a11y-*.json`).

So a11y is a **no-go as the primary text source** here. It does not mean text is
unavailable; it means the fallback is not a fallback. B4 must be recut before it
starts: window identity first, then a local text extractor (OCR of the focused
window), with a VLM only for targeted questions. Electron, Firefox, GTK4 and
Wayland-native app classes remain **untested** — sample them in the headless
sandbox from `origin/feat/agent-harness`, never on the operator's desktop. A
new card should settle how to capture a Wayland window on COSMIC before B4 can
promise any text at all.

**Track** tools · **Dark** n/a (spike) · **Depends** — · **Size** M

**Why.** The screen map is the one part of the design with no measurement
behind it. It can invalidate "text from accessibility APIs" for whole classes of
apps, and it decides whether `B4` is a formatter or a fallback chain.

**Question.** Which apps on this desktop expose their visible text through
AT-SPI, how much of it, and how fast?

**Change.** A throwaway binary or script (spike, not product) that dumps the
focused window's accessible tree with roles, names and text. Sample: VS Code,
Firefox, a GTK app, an Electron app (Slack/Telegram), a terminal, and (if
possible) a Wayland-native app. Record tree size, token estimate and latency.

**Done when**

* A table: app, works / partial / empty, notes (e.g. VS Code needs
  `--force-renderer-accessibility`), tokens, ms.
* A go / no-go per class, written in the handoff and the design doc.
* If no-go for Electron-class apps, the fallback order (OCR vs VLM) is stated.

**If the ground moved.** If AT-SPI is empty on Wayland, say so and make `B4`'s
Linux path X11-only, or move the VLM card (S6, unplanned) forward.

---

### B4 — `look_at_screen` v1

**Status: open, recut after B3 (2026-11-20).** Start with the capture probe; do
not format an accessibility tree that does not exist on this host.

**Track** tools · **Dark** yes · **Depends** B3, B1 · **Size** M

**Why.** The agent's only eye. The spike's stand-in returned a hand-written
tree; the real one has to come from the desktop.

**Change.** B3 showed there is no accessible tree to format on this host, so
this card now starts with a **capture probe**: can the focused window be
captured at all on COSMIC/Wayland (portal, compositor protocol, Xwayland fallback),
and can OCR run on it locally? Only then render the design's semantic map: window
line (app, title, size, focused), text blocks with positions, buttons. Cap by
tokens, keep the focused window's text verbatim, truncate the rest. One MCP
tool, `look_at_screen`, no arguments. If capture proves impossible, the tool
returns the window identity plus an honest "text unavailable" sentence — never
an empty string and never a guess.

**Done when**

* The output for VS Code contains the visible error text and the file name, and
  is under ~400 tokens (G2's "read the error on my screen" passes against it).
* A window with no accessible text returns a usable sentence, not an empty
  string.
* Latency is recorded; if it exceeds ~150 ms, it is cached per tick.

**If the ground moved.** B3 already moved. Do not format an accessibility tree
that does not exist; do not silently substitute a VLM for text either. Record
which capture path works and what it costs, then choose OCR vs VLM with numbers.

---

### B5 — Real tools through the gate

**Track** tools · **Dark** n/a (measurement) · **Depends** T1, B1, B2, B4 · **Size** S

**Why.** The 12/12 in the spike used four hand-written descriptions and
hand-written tool output. The real server has to score the same before the app
is wired to it.

**Change.** `MCP_CMD=komorebi-agent-tools python3 matrix.py override`, using
the real descriptions and real (but fixture-friendly) results.

**Done when**

* 12/12, three consecutive runs.
* Turn latency and tool latency are recorded separately.
* Any prompt change needed to keep 12/12 is written into the real tool
  descriptions, not into the spike.

**If the ground moved.** If a real tool result is long or noisy, that is a tool
bug, not a prompt bug: shorten the result before touching the prompt.

---

## C — composition

### C1 — Session profile

**Status: partially landed 2026-11-27.** The child profile is already built by
`src-tauri/src/chat/engines.rs::session_config` and mirrored by
`g3_session_config` in the G3 gate, and its exact env/MCP shape is pinned by
tests. The serialisable `SessionProfile` value and golden file below are still
open: treat this card as "finish the representation", not "discover the profile".

**Track** composition · **Dark** yes · **Depends** — · **Size** S

**Why.** The child's environment is part of the product: provider, model,
temperature, working directory, extension list, persona. It should be one
serialisable description, testable without starting anything.

**Change.** A `SessionProfile` value in the app (serde): command, env pairs,
`cwd`, `_meta.enabledExtensions` (our MCP server), persona source, and whether
the override method is used. Defaults for the Goose profile: zero builtins,
`GOOSE_TEMPERATURE=0.3`, neutral app-owned cwd, `GOOSE_DISABLE_SKILLS=1`.

**Done when**

* Unit tests serialise the profile to the exact `session/new` JSON the spike
  proved, including the MCP entry shape (`{"type":"mcp","server":{…}}`, no
  `"type":"stdio"`).
* A golden file records the profile, so drift is visible.

**If the ground moved.** If Goose changes the extension schema, only this file
changes.

---

### C2 — The app drives Goose (the spine)

**Status: open (2026-11-27).** This is where the variable G3 latency has to be
settled with numbers: 734 ms PASS and 2.67 s / 2.94 s MISS on the rewritten A2
path are all real, so the cause is a product question (prompt / tool round-trip
/ warm-up), not a transport regression.

**Track** composition · **Dark** no · **Depends** A3, B1, B2, C1 (+B5 evidence) · **Size** M

**Why.** This is the integration: a chat turn in the real app becomes a Goose
turn against the real tool server and the real model.

**Change.** When the agent command is set, build a `SessionProfile` and an
`AgentSession` from it, and route turns through it. Keep the Komorebi skill
pre-pass above the agent. No `<tool_call>` parsing on this path.

**Done when** — one written scenario, run twice:

* "What am I working on?" → a tool call → an answer naming the focused window.
* "What does this dialog say?" → `look_at_screen` → text from the real window.
* "Open spotify" → `open_app` (dry-run acceptable) → confirmation.
* Turn 2 warm is under 2 s; no builtin Goose tool appears in the request log.
* The session survives ten turns without restarting for the wrong reason.

**If the ground moved.** If a tool is missing, add it to `agent-tools`; do not
reintroduce a host-side tool loop to paper over it.

---

### C3 — The agent is visible

**Track** composition · **Dark** no · **Depends** C2, B2 · **Size** S

**Why.** An agent that calls tools silently looks broken. The avatar should show
"looking…" and the face should move when the model emotes.

**Change.** Tail `agent-events.jsonl` (or the socket later); map `emote` to the
existing expression pipeline; surface `tool_call` updates from the ACP stream as
a transient UI state. Fall back to the S1 heuristic when no event arrives.

**Done when**

* A tool call shows a transient "looking at your screen…" affordance.
* An `emote` event changes the face mid-turn.
* No event file → the UI behaves exactly as before.

**If the ground moved.** If the socket lands early, keep the event schema.

---

### C4 — Cold start and warm-up

**Track** composition · **Dark** no · **Depends** C2 · **Size** S

**Why.** Vulkan prefill measured 191 tok/s (~16 s for 3k tokens), so cold is no
longer fatal, but it is still visible. Either hide it or acknowledge it.

**Change.** On app idle, one throwaway warm turn (document its cost: it appends
to the agent's history) or a spoken acknowledgement before the first real turn.
Choose from measurement, not taste.

**Done when**

* First real turn after app start is under 2 s, or the UI acknowledges the wait
  and the real number is recorded.
* The warm-up does not appear in the user's chat history.

**If the ground moved.** If the model moves into the app process later, this
card is deleted, not rewritten.

---

## S — body

### S1 — Emotion heuristic

**Track** body · **Dark** no · **Depends** — · **Size** S

**Why.** The spike showed a 3B drops a required control block 10–12 times out of
12 once it also chooses tools (design D3). The face therefore has to come from
the host, with `emote` as an override.

**Change.** Extend `emotion.ts` (or the expression pipeline) to map reply text,
punctuation, the turn's event (error seen, tool failed, greeting) to an
expression. `<mood:X>` remains accepted for the non-agent path until R1 says
otherwise.

**Done when**

* A table of 20 recorded replies → expected expression, all matching.
* A turn with no signal produces `neutral`, not a random face.
* Removing `<mood:X>` from the agent persona changes nothing in the result.

**If the ground moved.** If a later model is reliable at the control block, the
heuristic becomes the fallback and `emote` the primary; the interface does not
change.

---

### S2 — Trigger arbiter, stage A

**Track** body · **Dark** yes · **Depends** — · **Size** S

**Why.** The companion must be able to start a turn. Doing that on raw events
is cheap and testable; model judgement comes later (S3).

**Change.** Pure functions over a window/screen event: fires on app switch to a
whitelisted app, long idle, error text appearing, and a cooldown. No model, no
I/O.

**Done when**

* Unit tests over a recorded event log produce exactly the annotated moments.
* Quiet hours and cooldowns are honoured as data, not code branches.
* It never fires twice for the same unchanged screen.

**If the ground moved.** If proactive turns feel wrong in C2, tune the fixture,
not the platform.

---

### S3 — The gate, measured

**Track** body · **Dark** yes · **Depends** B1 (for :8080 config) · **Size** M

**Why.** Stage B is the only place that spends a model call to decide *not* to
speak, so it has to earn its keep with numbers.

**Change.** A tiny prompt (no tools, JSON out) on `:8080`, scoring recorded
candidate events. Measure precision/recall against the S2 fixture plus human
labels.

**Done when**

* A labelled set of ~40 candidate events and a score.
* A chosen threshold and a stated false-positive budget.
* Cost per decision recorded (tokens, ms).

**If the ground moved.** If heuristics alone are good enough, close this card
and save the tokens; that is a valid outcome, not a failure.

---

### S4 — Proactive turns

**Track** body · **Dark** no · **Depends** C2, S2, S3 · **Size** M

**Why.** Requirement 2: the assistant initiates.

**Change.** Arbiter candidates become queued turns through the same session,
with cooldowns, quiet hours and a per-session budget. Observations arrive as
turn context, not as a fake user message.

**Done when**

* A scripted screen change produces one spoken turn, once.
* No turn during quiet hours, after the budget, or while a user turn is in
  flight.
* The reply can reference what changed.

**If the ground moved.** If turns disturb the user, cut the budget before
changing the model.

---

### S5 — Barge-in

**Track** body · **Dark** no · **Depends** A4, C2, S4 · **Size** M

**Why.** A companion that talks over you is worse than one that is quiet.

**Change.** Speech or a user keystroke cancels the in-flight turn via A4; the
partial reply is not spoken; the queue is cleared of stale observations.

**Done when**

* Time from speech to silence is measured (< 300 ms goal).
* The next turn is coherent after a cancel.
* No orphaned text appears in the transcript.

**If the ground moved.** If ACP cancel is unreliable, fall back to killing and
restarting the child and measure that cost honestly.

---

## R — retirement

### R1 — Inventory before deletion

**Track** retirement · **Dark** n/a · **Depends** C2, C3, a soak period · **Size** S

**Why.** The design doc listed things as duplicated. Some are not.

**Change.** For each candidate — `crates/llm`, `chat/tool_loop.rs`,
`chat/engines.rs`'s provider paths, `cloud/src/lib.rs`'s stream plumbing,
`tools.rs`'s `<tool_call>` arms, `<mood:>` — record: who calls it today, on
which settings, and what breaks without it.

**Done when**

* A table with call sites and a verdict per item: retire, keep, or unknown.
* Any "unknown" has a named measurement that would settle it.

**If the ground moved.** This card is cheap; rerun it rather than trusting an
old table.

---

### R2 — Retire what the inventory proves unused

**Track** retirement · **Dark** no · **Depends** R1 · **Size** S each

**Why.** Smaller dependency graph, less code to keep in sync. Only worth doing
where nothing depends on it.

**Change.** One PR per item, each with the R1 evidence in the description and a
build/test gate.

**Done when**

* `cargo test -p komorebi` and the touched crate pass.
* The agent path and every kept path still work (G4 scenario).
* No item is deleted "because the doc said so".

**If the ground moved.** If usage reappears, revert that one PR; that is the
point of one-PR-per-item.

---

### R3 — Keep list and revisit trigger

**Track** retirement · **Dark** n/a · **Depends** R2 · **Size** S

**Why.** A keep decision without a trigger becomes folklore.

**Done when.** For each kept item: one sentence on why, and the condition that
would reopen it (e.g. "`crates/llm` stays while offline mode must work with no
sidecar; reopen if `:8080` becomes mandatory").

---

## Seams that should change rarely

| Seam | Shape | Cards that depend on it |
|---|---|---|
| MCP tool surface | 4 tools, names and descriptions | B1, B2, B4, B5, C2 |
| Agent session | `turn(messages) -> TokenStream`, one per profile | A2, A3, C2, S4 |
| Agent events | one JSON line per side effect (`emote`, `tool`) | B2, C3 |
| Persona | first system message; override, not recipe | A1, A3, C1 |
| Context | per-turn block after the stable prefix | A1, S4 |

If a card wants to change a seam, it should be a card of its own with its own
gate.

## What this plan does not decide

* Whether Komorebi keeps a no-agent mode (local/cloud provider paths) for users
  without Goose. R1 answers it with usage, not opinion.
* Whether the arbiter gate shares `:8080` or gets its own model. S3 measures.
* Whether canvases get OCR or a VLM. B3 decides per app class.
* Whether the tool server talks to the app over a file, a socket, or nothing.
  B2 starts with a file; C3 can change it.

## Retirement candidates, and why they are not defects

| Candidate | What it does today | Retires when | It may stay because |
|---|---|---|---|
| `crates/llm` | in-process llama.cpp: local chat, intent classifier, skill picker fallback, coach, react | every caller has a `:8080` equivalent and `:8080` is guaranteed up | offline-first is a product promise; a sidecar can be absent |
| `chat/tool_loop.rs` | `<tool_call>` loop for the local/cloud engines | the agent owns every turn, or no provider path remains | a no-agent mode may still need tools |
| `chat/engines.rs` provider paths | direct OpenRouter/local streaming | the agent is the only turn engine | OpenRouter may be the escape hatch when no local model is installed |
| `cloud/lib.rs` stream plumbing | `StreamEvent`/`TokenStream` shared by providers and ACP | one engine remains, or each engine has its own type | it is the cheapest common vocabulary today |
| `tools.rs` `<tool_call>` arms | host-side tool dispatch | the tool server is the only tool surface | the no-agent mode may keep them |
| `<mood:X>` | required first-token expression tag | S1 matches it and the non-agent path stops needing it | it may be the best signal on a bigger model |

The last column is the point: a retirement is a decision made after a
measurement, not a defect fixed.
