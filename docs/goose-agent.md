# Komorebi × Goose — local-only agent integration

* **Status:** Proposed
* **Date:** 2026-11-15
* **Branch:** `feat/goose-agent` (from `origin/feat/overlay-mode` @ `ba1a183`)
* **Spike:** [`spikes/goose-local/`](../spikes/goose-local/README.md)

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
| `<ctl>` control block parses 12/12 | **12/12** | ≥ 10/12 |
| Correct tool, correct args | **4/4** | ≥ 3/4 |
| Stays quiet when no tool fits | **3/3** | ≥ 2/3 |
| TTFT, short prompt | **0.06 s** | ≤ 1.5 s |
| Decode | **19.9 tok/s** | ≥ 18 |
| Speech-length reply (~40 tok) | **~2.0 s** | — |
| Goose turn, warm prompt | **1.8 s** | < 20 s |
| Goose turn, cold prompt | **41–75 s** | **fail** |

Three findings shape the plan:

* **Text control works.** A 3B reliably emits a JSON control block first and
  then a short spoken reply. `<mood:X>` can be retired.
* **Prefill, not decode, is the cost.** Goose's system prompt is ~3.2k tokens;
  at 43–45 tok/s prefill that is ~72 s cold and 1.8 s warm. Everything after the
  stable prefix must be append-only.
* **A crowded tool surface breaks a 3B.** Goose's default 14 tools made the
  model call `load` and `read_image` instead of the four tools it was given.
  With the same four tools over the raw API it was 7/7.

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

### D3 — `<ctl>` replaces `<mood:…>`

The first line of every reply is a JSON control block, stripped before TTS and
display:

```json
{"emotion":"thinking","gesture":"nod","speak":true}
```

A heuristic fallback (`emotion.ts`) keeps behaviour sane if the model omits it.
The block is emitted *first* so the host can start the face before the text
stream finishes.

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
about. OCR is the fallback for canvases; a VLM is used only when a targeted
question ("read any error text verbatim") cannot be answered from the tree.

### D5 — Skills stay above the agent

Volume, clipboard, media, timers: a deterministic pre-pass in Komorebi, before
any model call. They are not tools the agent can choose to misuse, and they work
with no model loaded.

## Topology

```
                    ┌──────────────── Komorebi (Tauri) ────────────────┐
 mic ──► whisper ──►│ intent gate ──► trigger arbiter ──► turn queue   │
 screen ──► a11y ──►│        │                │                         │
                    │        └──► skills ─────┘                         │
                    │                     │ text + <ctl>               │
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

Today `AcpClient::from_command` spawns a fresh process **per turn** and kills it
on drop (`acp.rs:89`). That throws away the prompt cache, which the spike shows
is the difference between 1.8 s and 72 s. Replace it with:

1. **One child, one session, for the life of the window.** `initialize` once,
   `session/new` once, `session/prompt` per turn.
2. **No builtins.** `goose acp` defaults to the `developer` builtin
   (`AcpBuiltinSelection::from_requested([]) → defaults: ["developer"]`). The
   way to get exactly zero builtins is to send the session's extension list
   explicitly on `session/new`: a non-empty `goose_extensions` is treated as
   "the whole session" (`server.rs:620`) and starts no defaults. Komorebi sends
   only its own MCP server.
3. **Persona via a recipe, not a user message.** A recipe's `instructions`
   become a named system-prompt part (`ops_recipe.rs:137`). That is stable for
   the whole session, so it costs prefill once. Re-sending persona in the user
   message would invalidate the prefix on every turn.
4. **Warm at startup.** One throwaway prompt as soon as the app is idle, so the
   first real turn is warm.

### Prompt-cache discipline

Order is fixed, most stable first:

```
Goose base system prompt
+ recipe instructions (persona, <ctl>, house rules)     ← stable
+ tool schemas (komorebi MCP only)                      ← stable
+ turn-context block (time, window, idle)               ← appended per turn
+ user message / observation                            ← appended per turn
```

Anything volatile — RAG hits, screen text, `sysctx` — goes **after** the stable
prefix, inside the turn context. `sysctx.rs` currently "prepends to every
prompt"; that has to move or every turn is a cold turn.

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
| `get_screen_text` | the semantic text map above |
| `open_app` | ok / error |
| `set_expression` | the `<ctl>` escape hatch for mid-turn changes |
| `look_at_screen(question)` | optional, later: VLM description as text |

Deliberately absent: `shell`, `write`, `edit`, `read_image`, `load`,
`extensionmanager`. A desktop companion that can run shell commands is a
different product with a different threat model.

## What gets deleted

The integration removes the parts of Komorebi that were a worse version of what
Goose now does. Line counts are from the current tree.

| Path | Lines | Disposition |
|---|---|---|
| `src-tauri/crates/llm/` (`lib.rs` + `llama.rs`) | 429 | **delete.** In-process `llama.cpp` duplicated by `:8080`. |
| `src-tauri/src/chat/tool_loop.rs` | 128 | **delete.** `<tool_call>` parsing and retry loop; the agent owns its loop. |
| `src-tauri/src/chat/runner.rs` | 439 → ~150 | **shrink.** Routing, weather, RAG, history stay; the branch matrix goes. |
| `src-tauri/src/chat/engines.rs` | 164 → ~60 | **shrink.** Keep `stream_acp`; drop `stream_local`/`stream_cloud` model-provider paths. |
| `src-tauri/src/chat/prompts.rs` | 77 → ~25 | **shrink.** Persona + mood rules move to the recipe; keep the turn-context renderer. |
| `src-tauri/crates/cloud/src/lib.rs` | 767 → ~250 | **split.** Keep OpenRouter (escape hatch) + skill classifier; drop the `LlmEngine`/`TokenStream` plumbing that only existed for the two deleted engines. |
| `src-tauri/crates/cloud/src/acp.rs` | 499 → ~250 | **rewrite.** Per-turn subprocess → persistent session. Net −250. |
| `src-tauri/src/tools.rs` | 237 → ~170 | **trim.** Drop the `screen_vision` tool arm and the `<tool_call>` protocol. |
| `src-tauri/src/chat/vision.rs` | 121 | **move** to `crates/vision` as a front feature; no longer a chat branch. |
| `src-tauri/src/local_classifier.rs` | 62 | **rewrite** onto the `:8080` HTTP client (was `komorebi_llm`). |
| `src-tauri/src/emotion.ts` | — | **extend** `<mood:X>` parser to `<ctl>` + heuristic fallback. |

Net: ~1 500 lines removed, and the dependency graph loses its heaviest native
crate.

Kept on purpose: `proactive.rs` (the tick loop, rewired to the arbiter),
`skill_picker.rs`, `speak.rs`, `turn_log.rs`, `rag.rs`, `sysctx.rs` (moved into
turn context).

## Phases

1. **Boundary** — persistent ACP client, `session/new` with only the Komorebi
   MCP server, recipe-carried persona, warm-up turn. Success: two consecutive
   turns, second one under 2 s.
2. **Cortex** — delete `crates/llm`, `tool_loop`, the per-turn engines; move
   persona to the recipe; `<ctl>` parsing in `emotion.ts`.
3. **Senses** — text screen map (`get_screen_text`), trigger arbiter A+B, route
   proactive ticks through it; gate calls `:8080`.
4. **Initiative** — barge-in cancel, cooldowns/quiet hours, spoken
   acknowledgement for on-demand looking.
5. **Vision (optional)** — `:8081` VLM sidecar + `look_at_screen(question)`.

Phases 1–2 are the risky ones; 3–4 are where the companion starts feeling
alive.

## Open questions

* Can a recipe fully suppress Goose's base system prompt, or only append to it?
  If it can only append, ~3.2k prefill is unavoidable and warm-up is mandatory.
* Does `session/new` with explicit `goose_extensions` still honour
  `mcp_servers` in the same request, or must the MCP server be expressed as a
  `GooseExtension::Mcp`? (Code path suggests the latter.)
* Accessibility tree quality per app on Linux (AT-SPI): VS Code and Firefox are
  good; Electron apps vary. Measure before committing to a11y-only.
* Does the iGPU Vulkan build close the prefill gap? Rebuild in progress; if
  prefill goes 43 → 150+ tok/s, the cold-start constraint mostly disappears.
