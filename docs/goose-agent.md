# Komorebi × Goose — local-only agent integration

* **Status:** design settled; work is sequenced in
  [goose-roadmap.md](goose-roadmap.md), state in
  [agents/handoff.md](agents/handoff.md)
* **Date:** 2026-11-15; implementation note refreshed 2026-11-27
* **Branch:** `feat/goose-agent-tdd` (merged with `origin/develop` @ `6c1f1a9`).
  B1, A1, A2, A3+F1, the G3 recording gate and the exact-prompt ACP turn record
  are in this tree; the old `feat/goose-agent` tip `22d12f6` is not.
* **Spike:** [`spikes/goose-local/`](../spikes/goose-local/README.md)

This document says *what* the target looks like and why. The roadmap says *when*
and *how each step is tested*. Where they disagree, the measurement in the spike
README wins.

## What has landed so far (2026-11-27)

The design below is unchanged in intent; these are the places where the tree
now implements it:

| Design section | Implementation | Status |
|---|---|---|
| Session lifecycle, one child | `crates/cloud/src/acp/agent_session.rs` (`AgentSession`, A2) and `ChatService`'s `Mutex<Option<LiveAgent>>` (A3) | dark, behind the existing `acp` setting; upstream `AcpClient` retained |
| Prompt-cache decisions | `crates/cloud/src/acp/session.rs` (A1, pure) | dark |
| Persona, zero builtins, child env | `src/chat/engines.rs::session_config`, pinned by A3 and G3 tests | dark |
| MCP tool seam | `crates/agent-tools` (B1) | dark; `get_active_window` only, Wayland focus path still open |
| Latency gate | `crates/cloud/tests/g3_warm.rs` (G3) | recorded; MISS prints and passes |
| F1 correction | `deliver_prompts` in `engines.rs` | replay `Err` propagates; cancel is non-error and checked mid-stream |
| Exact-prompt dev record | `acp_turn_record` in `engines.rs` and the final-write guard in `turn_log.rs` | completed reused turns record the exact wire prompt; cancel and failure strip the metadata; evidence in [agents/acp-turn-record-evidence.md](agents/acp-turn-record-evidence.md) |

Not yet implemented: A4 resync, B2/B4/B5 tools, C1's serialisable profile,
C2–C4 composition, the S body cards, and R1–R3 retirement. Retire nothing
before R1's measurement.

## Goal

Komorebi stays the **body**: senses, voice, face, and the policy that decides
when the body acts. Goose becomes the **cortex**: the multi-step agent that
plans, calls tools and writes the reply. One local model process serves both,
and nothing leaves the machine.

Three requirements drive every decision below:

1. No Ollama, no cloud fallback, no second copy of the weights in the host
   process.
2. Komorebi must be able to **start** a turn — by voice, unprompted, or because
   of what is on screen.
3. "Looking" means windows and the text inside them. Not pixels of games.

## What the spike measured

Qwen2.5-3B-Instruct Q4_K_M, CPU (8 threads), `llama-server`, 8k ctx.

| Hypothesis | Result | Target |
|---|---|---|
| `<ctl>` control block parses 12/12 | **12/12** (raw API) | ≥ 10/12 |
| Correct tool, correct args | **4/4** | ≥ 3/4 |
| Stays quiet when no tool fits | **3/3** | ≥ 2/3 |
| TTFT, short prompt | **0.06 s** | ≤ 1.5 s |
| Decode | **19.9 tok/s** | ≥ 18 |
| Speech-length reply (~40 tok) | **~2.0 s** | — |
| Goose turn, warm prompt | **1.8 s** | < 20 s |
| Goose turn, cold prompt | **41–75 s** | **fail** |

Then the same questions through the **real ACP client** (`probe-acp.py`,
`matrix.py`), which is what actually ships:

| Metric | Goose defaults | Zero builtins | + short override | + skills off |
|---|---|---|---|---|
| Tools offered | 14 | 5 | 4 (5 with `load_skill`) | **4** |
| System prompt | 4 274 chars | 2 768 chars | 1 777 chars | **1 549 chars** |
| Tool schema | 8 688 chars | 1 889 chars | 1 889 chars | **1 425 chars** |
| Tool selection, 12 realistic prompts | — | — | 11–12 / 12 | **12 / 12**, 3 runs |
| Warm turn | — | 0.78 s first token | 0.24–0.33 s first token | 0.24–2.4 s |

The G3 gate (`crates/cloud/tests/g3_warm.rs`) records the warm second turn on
the rewritten A2 path instead of asserting a single number: three real runs
gave **734 ms PASS**, **2.67 s MISS** and **2.94 s MISS** against the strict
`< 2 s` target. A MISS prints and passes. The variance is an open C1/C2
product question (prompt / tool round-trip / warm-up), not a transport
regression; all recordings are in the handoff.

Five findings shape the plan:

* **Text control works over the raw API, but not through Goose.** On a bare
  prompt a 3B emits the JSON block 12/12. Through Goose's agent loop it emits it
  **0–2 times in 12 replies**: once the model is also choosing tools it drops the
  block. Emotion must therefore be a host heuristic (with `emote` as an optional
  model tool), not a required output format.
* **Prefill, not decode, is the cost.** Goose's system prompt is ~3.2k tokens;
  at 43–45 tok/s prefill that is ~72 s cold and 1.8 s warm. Everything after the
  stable prefix must be append-only.
* **A crowded tool surface breaks a 3B.** Goose's default 14 tools made the
  model call `load` and `read_image` instead of the four tools it was given.
  With the same four tools over the raw API it was 7/7.
* **Prompt *length*, not just tool count, breaks tool calling.** With Goose's
  1 341-token system prompt and 5 tools, the model narrates ("I'll check the
  active window…") and emits **no** call. The same tools with a 533–704-token
  prompt produce the right call. `tool_choice:"required"` also forces it, which
  proves the capability is there. A `system_prompt_override` restores it:
  *"what am I working on?"* → `get_active_window`, every run.
* **Both temperature and wording matter.** With llama-server's default (0.8)
  the matrix scored 11/12 twice; pinning `GOOSE_TEMPERATURE=0.3` helped, but one
  phrasing still missed intermittently. At temperature 0 the miss became
  deterministic, which showed it was a prompt gap, not sampling: the model asked
  the user to describe the page instead of looking. Adding the three screen
  phrasings as examples to the persona made the gate 12/12 three runs in a row
  at 0.3 and once at 0. Pin the temperature *and* write the phrasing down.

## Decisions

### D1 — ACP subprocess, not a library link

Embedding `goose-agent` would require publishing-coordinate crates
(`0.1.0-alpha.13`), Goose's MSRV 1.94.1 against Komorebi's 1.90.0, and an MCP
server anyway for custom tools (`ExtensionConfig` only has `Stdio` and
`StreamableHttp`). A child process speaking ACP gives the same capability with
none of the version coupling.

### D2 — The ACP boundary carries text only

| Modality | Converter | Owner |
|---|---|---|
| audio in | Whisper (whisper.cpp) | Komorebi |
| audio out | Piper | Komorebi |
| pixels in | VLM (`llama-server --mmproj`) | Komorebi |
| face out | Live2D | Komorebi |
| **text ⇄ agent** | **ACP** | **boundary** |

Consequences: no base64 image payloads (≈1 600 tokens per look), no dependence
on Goose's `supports_vision` heuristic (which silently **drops** images for an
unrecognised local model, `openai.rs:538`), and the privacy decision about *what
may be looked at* stays in the component that knows what is on screen.

### D3 — Emotion is host-side, not a required model output

A 3B emits a JSON control block reliably only while it has nothing else to do.
As soon as the same reply also has to pick a tool, it drops the block (measured:
0–2 of 12 replies). Making it mandatory would burn tokens, fail often, and hide
failures behind a parser.

So the face is driven by, in order:

1. **`emote`** — an optional model tool, called when the model feels like it
   (`{"emotion":"happy","gesture":"wave"}`). Never required.
2. **A heuristic** (`emotion.ts`) over the reply text, speech prosody and the
   turn's event (error detected → `thinking`; user laughed → `happy`).

That removes `<mood:X>` and `<ctl>` from the protocol entirely, keeps the
model's output as plain speech, and means a reply is never withheld from TTS
while the host waits for a control line. If a later model is good at it, the
tool is the natural place to put it back.

### D4 — Vision lives in Komorebi

A screen observation is a **semantic text map** from the accessibility APIs, not
ASCII art and not a screenshot caption:

```
window: "runner.rs — komorebi — Visual Studio Code" (code) 1920x1080 [focused]
pane "Editor" (240,0 1200x860)
  text "let route = if smart {"        (line 41)
panel "Problems" (240,860 1200x60)
  text "error[E0308]: mismatched types" (1)
button "Run" (1180,20 60x28)
```

100–300 tokens, diffable between ticks, and enough for the agent to reason
about.

**Measured on this host (2026-11-20): that tree does not exist.** The AT-SPI
registry has two application roots with one node and zero text each; the only
visible window (KeePassXC, Qt/Xwayland) is not registered because no Qt SPI
bridge is installed. A full walk takes 4 ms and finds 0 text nodes. So a11y
cannot be the primary text source in the shipped design. The order is now:

1. **Window identity** — app and title from the platform (B1).
2. **Local OCR** of the focused window's capture, for visible text.
3. **VLM**, on demand and text-returning, only for a targeted question that OCR
   cannot answer.

How to capture a Wayland window on COSMIC is itself unverified; B4 starts with
that question. B1 has landed the MCP seam and `get_active_window` (X11-first;
on this desktop it cannot confirm a single focused window, so the tool says how
it chose rather than inventing a title). The semantic map above remains the
*output shape*, not a promise about where the text comes from.

### D5 — Skills stay above the agent

Volume, clipboard, media, timers: a deterministic pre-pass in Komorebi, before
any model call. They are not tools the agent can choose to misuse, and they work
with no model loaded.

Goose's own skills extension (filesystem `SKILL.md` discovery, `load_skill`) is
the opposite: it is injected into every session by the state machine and, in the
spike, a 3B answered *"tell me a joke"* by loading `web-search` and looking for
one online. It is disabled for the child process; the host pre-pass is the only
skill mechanism the companion has.

This is measured, not assumed. With the two-line `GOOSE_DISABLE_SKILLS=1` patch
in `ops_skills.rs`: 4 tools (all Komorebi's), no `# Skills` block, system prompt
**1 549 chars**, tool schema **1 425 chars**, 12/12 selection twice and zero
`<ctl>` blocks. The clean fix is an upstream config key; until then the
integration points at a patched binary.

## Topology

```
                    ┌──────────────── Komorebi (Tauri) ────────────────┐
 mic ──► whisper ──►│ intent gate ──► trigger arbiter ──► turn queue   │
 screen ──► a11y ──►│        │                │                         │
                    │        └──► skills ─────┘                         │
                    │                     │ text only                  │
                    │            ACP client (one long-lived child)      │
                    │                     │                            │
                    │        ┌────────────┴────────────┐               │
                    │        │                         │               │
                    └────────┼─────────────────────────┼───────────────┘
                             ▼                         ▼
                    goose acp (cortex)          :8081 llama-server --mmproj
                             │  OpenAI HTTP              (VLM, on demand)
                             ▼
                    :8080 llama-server (chat)
```

* `:8080` is the single chat model. Goose and the small gate share the alias, so
  the weights are loaded once.
* `:8081` is started on demand and stopped after ~10 idle minutes. Cold start
  ~2–4 s hides behind a spoken acknowledgement.
* Both are supervised sidecars, like Piper — not `llama.cpp` linked into the
  Tauri binary.

## Session lifecycle

The upstream `AcpClient::from_command` keeps its shared process keyed by command
and is deliberately retained as the comparison path. A2/A3 add the designed
lifecycle below as a second, dark path: `AgentSession` owns one child and one
`session/new` handshake, and `ChatService` holds one live agent behind the
existing `acp` setting. The spike is the reason — throwing away the prompt cache
is the difference between 1.8 s and 72 s. The intended shape is:

1. **One child, one session, for the life of the window.** `initialize` once,
   `session/new` once, `session/prompt` per turn.
2. **No builtins.** `goose acp` defaults to the `developer` builtin
   (`AcpBuiltinSelection::from_requested([]) → defaults: ["developer"]`). The
   way to get exactly zero builtins is to send the session's extension list
   explicitly on `session/new`: a non-empty `goose_extensions` is treated as
   "the whole session" (`server.rs:620`) and starts no defaults. Komorebi sends
   only its own MCP server. Measured: 14 tools → 5.
3. **Persona via `system_prompt_override`, not a recipe.** After `session/new`,
   send `_goose/unstable/session/system-prompt/set` with `mode: "set"`. This
   *replaces* Goose's base prompt instead of appending to it: system prompt
   2 768 → 1 777 chars, and it is the difference between the model narrating a
   tool call and making one. A recipe (`_meta.recipeDeeplink`) also works and is
   what the spike used first, but it appends ("# Additional Instructions") on
   top of the base prompt, which is the thing that breaks a 3B.
4. **Neutral working directory.** Goose injects the project's `AGENTS.md` /
   `CLAUDE.md` as "Project Hints" when `cwd` is a repository (~700 chars in this
   repo). The session `cwd` must be an app-owned empty directory.
5. **Pin temperature.** `GOOSE_TEMPERATURE=0.3` in the child's environment.
   Goose sends no `temperature` unless told to, so llama-server samples at its
   own default (0.8) and tool selection becomes flaky (11/12 vs 12/12).
6. **Warm at startup.** One throwaway prompt as soon as the app is idle, so the
   first real turn is warm.
7. **Disable Goose's skills platform extension.** `load_skill` and the
   `# Skills` block are injected unconditionally by the state machine
   (`ops_skills.rs`), not by the extension list, so they survive "zero builtins".
   It costs ~450 chars of prompt and one wrong tool. The spike carries a
   two-line patch (`GOOSE_DISABLE_SKILLS=1`) to drop both; upstreaming it as a
   config key is the clean fix.
8. **Cancellation is not an error.** A3's F1 finding: `deliver_prompts` returns
   `Ok("")` on a mid-stream cancel and `stream_acp` skips A1 bookkeeping, so a
   stopped replay produces no `chat:error` and no delivered turn. Full resync
   (cancel ack/timeout, session reuse) is A4.

### Prompt-cache discipline

Order is fixed, most stable first:

```
Komorebi system prompt (override, replaces Goose's base)   ← stable
+ tool schemas (komorebi MCP only)                          ← stable
+ turn-context block (time, window, idle)                   ← appended per turn
+ user message / observation                                ← appended per turn
```

Anything volatile — RAG hits, screen text, `sysctx` — goes **after** the stable
prefix, inside the turn context. `sysctx.rs` currently "prepends to every
prompt"; that has to move or every turn is a cold turn.

The override is what makes this ordering possible: with Goose's base prompt
still in front, the stable prefix is ~1 300 tokens of instructions that have
nothing to do with a desktop companion, and the model's attention is spread
across them.

## Trigger arbiter

Who decides to speak? Three stages, cheapest first:

| Stage | Cost | Fires on |
|---|---|---|
| A. heuristics (Rust) | ~0 ms | window change, idle > N, error text appeared, app whitelist |
| B. gate (3B, no tools, ~150 tok, JSON out) | ~1–5 s, background | stage-A candidate events only |
| C. agent turn (tools + persona) | 1.8 s warm | user input, or stage B says act |

Rules:

* **Barge-in wins.** New speech or a user keystroke cancels the in-flight agent
  turn via ACP `session/cancel`; the partial reply is not spoken.
* **Cooldowns and quiet hours** are host policy, not model discretion. A model
  that can decide to stay silent will occasionally decide wrong at 3 a.m.
* **Never spend a C turn to decide not to speak.** That is a 3.2k-token prompt
  for a "no".
* The gate is the only place that needs a *cheap* model call, and it shares
  `:8080` so it hits the same prompt cache as a bonus.

## Tool surface

Exactly what the cortex gets:

| Tool | Returns |
|---|---|
| `get_active_window` | app, title, idle seconds |
| `look_at_screen` | the semantic text map above |
| `open_app` | ok / error |
| `emote` | sets the face mid-turn; never required |
| `look_at_screen(question)` | optional, later: VLM description as text |

Deliberately absent: `shell`, `write`, `edit`, `read_image`, `load`,
`extensionmanager`, `load_skill`. A desktop companion that can run shell
commands is a different product with a different threat model.

Tool *descriptions* are part of the prompt and were measured to matter. The
same four tools scored 11/12 until `look_at_screen`'s description grew the words
"page", "dialog", "error message", "code", "form"; then 12/12. They should be
written for a small model: what it returns, and the user phrasings that select
it.

## What gets deleted

Nothing yet — and in particular nothing on `feat/goose-agent-tdd`. A1–A3 added
new modules without deleting the upstream `AcpClient`, its shared session or the
provider paths. Deletion is the last track, not the first: several of the modules
below are still used by code that has no `:8080` equivalent, and a later session
may find that what looks like duplication is load-bearing.

The candidates, their current callers, and the evidence that would retire each
one are in [goose-roadmap.md, track R](goose-roadmap.md#r--retirement). No file
is removed until R1 has measured who calls it and R2 can name that evidence in
the change.

## How the work is sequenced

See [goose-roadmap.md](goose-roadmap.md) for the cards, gates (G0–G4), dependency
graph and frontier. In short:

* **T** builds the measuring stick, **A** the persistent session, **B** the MCP
  tool surface, **C** the real app on that surface, **S** the initiative/body,
  and **R** retirement.
* Every new mechanism lands **dark** first, behind a switch that leaves the old
  path working; a later card flips the switch.
* The original spine was
  `T1 → T2 → B3 → B1 → A1 → A2 → B2 → B4 → B5 → A3 → C1 → C2`. As of 2026-11-27
  the done prefix is `T1 → T2 → B3 → B1 → A1 → A2 → A3` plus the G3 recording
  gate and the exact-prompt ACP turn record; from there:
  `A4 → B2 → B4 → C1 → B5 → C2`.
* `B3` (accessibility probe) was deliberately early: it could invalidate the
  shape of `B4` and the latency budget in `C2`. It did; both were recut.

## Open questions

* Whereas a recipe appended to Goose's base prompt, `system_prompt_override`
  replaces it. What is lost? The base prompt carries the turn-context
  explanation and response guidelines; the override's 1 777 chars are followed
  only by `# Skills` and `# Extensions` sections (both droppable). No regression
  was observed, but a 7B may want a paragraph about turn-context.
* Skills are injected by the state machine, not the extension list. Waiting on
  an upstream config key (`GOOSE_DISABLE_SKILLS` patch is two lines).
* Accessibility tree quality per app on Linux (AT-SPI) is a closed negative on
  this host for the primary text source (B3: 0 text nodes in 4 ms); other app
  classes remain untested. B4 must establish a capture path before promising
  any text.
* Warm-turn latency is variable (734 ms PASS / 2.67 s and 2.94 s MISS in G3). Whether the
  slow runs come from the prompt, a tool round-trip, warm-up or server
  contention is open and belongs to C1/C2, not to the transport cards.
* Vulkan closed most of the prefill gap: **191 tok/s** with `-ngl 99` vs 84 on
  CPU for a 3 030-token prompt (15.7 s vs 37.2 s), while decode stays at ~20
  tok/s. Cold start is now ~16 s, not ~72 s, so warm-up is a nicety rather than
  a requirement.
