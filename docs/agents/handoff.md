# Session handoff

* **Updated:** 2026-11-27
* **Branch:** `feat/goose-agent-tdd` (tracking `origin/develop` @ `6c1f1a9`,
  merged with `7607922`)
* **Read first:** [goose-agent.md](../goose-agent.md) (design),
  [goose-roadmap.md](../goose-roadmap.md) (sequenced plan),
  [acp-turn-record-evidence.md](acp-turn-record-evidence.md) (final TDD evidence)

If this session is lost, these files plus the git log are enough to continue.
The roadmap is authoritative for what to do next; this file is authoritative
for what is already true.

## What this redo is for

Redo the local-only Komorebi × Goose integration from `origin/develop`, one
card per commit, with full `tdd-context-split` evidence for every commit. The
original spike's answer still stands: one local 3B behind Goose's ACP loop can
be the single cortex of a voice-first companion, within a narrow setup. The
integration is no longer "not started": **B1, A1, A2, A3 (with the F1 finding),
the G3 recording gate, and the exact-prompt ACP turn record have landed**, all
dark. The merge with `origin/develop` is in; the frontend and Rust matrices are
green; the final integration commit holds the reconciled tree and consolidated
evidence.

This is a **new branch**, not a continuation of `feat/goose-agent`. That branch's
old tip `22d12f6` must not be pushed. Nothing on `feat/goose-agent-tdd` has been
pushed either; do not push it.

## Provenance and working agreements

| | |
|---|---|
| Base | `origin/develop` @ `6c1f1a9` (`feat(tools): declare MCP schemas from body commands`), merged by `7607922`. Its ACP/one-session work and the upstream `AcpClient`, shared session and tests are deliberately retained. |
| Toolchain | `cargo +1.99.0` from `src-tauri` (default stable is too old). |
| Test method | For every commit: written spec → fresh-context test author → step-4 gate → verbatim transcription → red-first → implementation → step-8 consolidation → row-by-row mutation proof → independent step-9 review. Gate/RETURN cycles are kept in the artifacts; a green suite alone is not evidence of absence. |
| Authorship | All card tests so far were written by a fresh-context test author from a spec; none were self-authored. **Self-authored tests are allowed when useful** — but they must go through the same step-8 consolidation and cleanup as any other test. The G3 helper *bodies* (`g3_session_config`, `measure_turn`, `g3_verdict`) were written by the implementer, but those are implementation, not tests. |
| Mutations | Mutation operators/scripts are **scaffolding for developing tests** and stay outside the repo (`/tmp/opencode/goose-tdd/`). **No mutation test or harness is ever committed.** Reports and by-hand oracles are summarised in [acp-turn-record-evidence.md](acp-turn-record-evidence.md); the raw logs stay in `/tmp` and may be cleaned. |
| `tdd-context-split` | Keep it a symlink. Do not replace it with a copied skill. |
| Coverage | Coverage tooling is unavailable here; mutation proof is row-by-row, with survivors disclosed rather than hidden. |
| Frontend (2026-11-27) | Resolved. With Node 22 via mise (`PATH="$(mise bin-paths | paste -sd:):$PATH"`), `pnpm install --force` downloaded `@rolldown/binding-linux-x64-gnu@1.0.2`; `pnpm install --frozen-lockfile`, `pnpm typecheck` and `pnpm build` now exit 0. `.mise.toml` pins the local Node; `pnpm-workspace.yaml` records the pnpm build policy. |
| GUI | Do not open the app on the operator's desktop, including to verify a card myself. The sanctioned path is the private sway harness: `scripts/agent-sandbox.sh up && KOMOREBI_AGENT_DIR=<dir> scripts/agent-sandbox.sh app 180`. All H1–H4 and the final frame capture used it. |
| Sandbox | Ask before running the upstream sandbox: it unpacks `.deb` files. |
| Privilege | `sudo` needs a password; ask the user to run privileged commands. Never route around a guardrail. |

Raw evidence artifacts live in `/tmp/opencode/goose-tdd/` (oracles, wire logs,
mutation reports, CI and G3 recordings). They are in `/tmp` and may be cleaned;
the durable summary for the final card is
[acp-turn-record-evidence.md](acp-turn-record-evidence.md).

## What has landed (newest first)

| Commit | Card | Gate (from `src-tauri`) | Mutation proof | Review |
|---|---|---|---|---|
| final integration commit | **ACP exact-prompt record** (A3 dev log + late-cancel guard) | H1–H4 by-hand PASS through the private sway harness; full frontend + Rust CI green, **114 passed / 0 failed**; G3 5 passed with one local model process | **6 killed, 1 disclosed equivalent survivor** (`acp-turn-record-evidence.md`) | step-9 PASS (after H4 fix) |
| `73a051f` | **G3** latency recording | `cargo +1.99.0 test -p komorebi-cloud` → **29 lib + 5 g3 integration passed**; skip clean with `G3_GOOSE` unset; real runs with it set | **19 killed, 0 survivors** (`mutations/G3-mutation-report.txt`) | step-9 PASS |
| `8991c11` | **A3 + F1** one persistent child in the app | `cargo +1.99.0 test -p komorebi --lib` → **16 passed**; `cargo +1.99.0 test -p komorebi-cloud` → **29 passed**; `cargo +1.99.0 check --locked --workspace` green; red-first: exactly three app failures, then a compile-red for F1 (`deliver_prompts` did not exist) | **17 killed (incl. 1 compile-kill), 4 disclosed survivors** (`mutations/A3-F1-mutation-report.txt`) | step-9 PASS |
| `c107a32` | **A2** persistent ACP session actor | `cargo +1.99.0 test -p komorebi-cloud acp` → **28 passed** (router 8 passed) | **16 killed, 1 survivor** — `M10-no-drop-shutdown` is equivalent at this seam: drop sends shutdown but no observable output is awaited | step-9 PASS |
| `11d10c8` | **A1** pure session decisions | `cargo +1.99.0 test -p komorebi-cloud acp` → **20 passed** (router 8 passed) | **8 killed** | step-9 PASS |
| `b12a131` | **B1** standalone focused-window MCP server | `cargo +1.99.0 test -p komorebi-agent-tools` → **13 passed**; the binary answers a scripted stdio transcript without Tauri or a network service | **5 killed** | step-9 PASS |

Spikes committed before the cards: `1b6a8c4` (local viability), `f52c7d7`
(re-runnable gate / T1), `52cd606` (scripted ACP agent / T2), `aeeb3f9` (B3
negative result), `c497f1c` (Cargo.lock refresh). The B3 result stands and is
not reopened.

Stale artifacts: `A3-diff.patch` and `mutations/A3-mutation-report.txt` are
**pre-F1**. Use `A3-final.diff.patch` and `A3-F1-mutation-report.txt`.
`A3-F1-spec-v3.md` and `A3-F1-testset-v3.md` are the authoritative F1 pair;
`G3-spec.md` and `G3-testset-v3.md` the G3 pair.

## Decisions that are now code

* **ACP subprocess, not embedded Goose crates.** Unpublished alpha coordinates,
  MSRV mismatch, and custom tools need MCP either way. Goose stays outside
  Komorebi over text-only ACP; STT/TTS/vision/face stay host-side. The agent may
  only "look" through a text-returning tool.
* **Persona via `_goose/unstable/session/system-prompt/set`, `mode:"set"`.** A
  recipe appends to Goose's base prompt and that is what breaks a 3B.
* **Zero builtins via a non-empty `_meta.enabledExtensions`.** `mcpServers` is
  not merged there, so the Komorebi server must be `GooseExtension::Mcp`
  (`{"type":"mcp","server":{name,command,args,env}}` — no `"type":"stdio"`).
* **App-owned session `cwd`.** A repo cwd injects `AGENTS.md` as "Project Hints".
* **Pin `GOOSE_TEMPERATURE=0.3`; disable Goose skills with the patched
  `GOOSE_DISABLE_SKILLS=1`.** Tool descriptions are prompt engineering: the
  exact screen phrasings were added to the persona because 3B selection was
  not deterministic without them.
* **One child, one session; persona is stable, context is volatile.** A1 decides
  Continue/Restart from user-only history; A2 owns the child and handshake; A3
  serialises turns through one `Mutex<Option<LiveAgent>>` in `ChatService`.
* **F1: cancellation is never an error.** `deliver_prompts` returns `Ok("")` on
  cancel and `stream_acp` checks the same flag before committing A1 decisions,
  so pressing stop during a replay emits no `chat:error` and records no
  delivered turn.
* **Retirement stays last and evidence-gated.** R1/R2/R3 are not started.
  Upstream `AcpClient`, the shared session and the provider paths remain; do
  not delete Komorebi code that duplicates Goose until a measurement proves it
  unused.

## The F1 finding and its fix

Found by the independent A3 review, so it is recorded separately from the card:

* **Replay errors were swallowed.** The old loop consumed earlier prompts'
  replies with `while quiet.next().await.is_some() {}`, discarding `Err`. Now
  every stream goes through `deliver_prompts`, which propagates `Err` with
  `map_err(|e| e.to_string())` — a replay `boom` fails the turn.
* **Cancellation was checked only at prompt entry.** It is now checked inside
  the event loop, on replay streams too; R2 flips the flag *after* the first
  token of a non-final stream and asserts `Ok("")`, no later prompt and no
  token. R5 flips it during the final stream and asserts tokens before the flip
  are emitted and none after.
* **Disclosed F1 survivors:** `F06` is equivalent (`final_text.push_str(acc)`
  vs assignment, since only the final prompt fills `acc`); `F09` is equivalent
  within the pinned checkpoint granularity (pre-start check redundant with
  per-event checks); `F10`/`F11` are `stream_acp` A1-commit timing, outside the
  AppHandle-free `deliver_prompts` seam and not pinnable without a GUI harness.
  Clause 7 is explicitly unpinnable and disclosed, not claimed as tested.

## ACP exact-prompt turn record

The app now records the **exact final wire prompt** of a completed, non-cancelled
A3 turn, not the first-turn/rendered-history text. `engines.rs` captures
`prompts.last()`, attaches an `AcpTurnRecord` after a successful delivery, and
reports only the leading system roles/count. `turn_log.rs::observe` strips the
three review fields on the final write path when cancel is observed, closing a
late-cancel window found by independent review. Failures and ordinary cancels
still leave no ACP metadata.

Four by-hand checks (H1 completed, H2 cancel during delivery, H3 failure,
H4 late cancel) and seven mutants were run through the private sway harness;
one mutation survivor (`record_before_failure`) is disclosed because the Error
path drops the fields anyway. Full evidence and hashes are in
[acp-turn-record-evidence.md](acp-turn-record-evidence.md).

## G3 is a recording gate, not a latency pass/fail

`crates/cloud/tests/g3_warm.rs` is env-gated: with `G3_GOOSE` unset it skips
(no model server, Goose binary or window needed). With it set it drives **one**
Goose child through the rewritten A2 path, two turns, versioned persona and
zero builtins, and prints first-token and total latencies. `G3_TARGET` is the
single source of the strict `< 2 s` threshold; a **MISS prints and passes**.

Three recorded runs with one llama-server on `:8080` (nothing restarted, no
second model process, no GUI):

| Run | Turn 1 first / total | Turn 2 first / total | Verdict |
|---|---|---|---|
| 1 | 991 ms / 1.04 s (empty reply) | **734 ms** / 1.88 s | PASS |
| 2 | 2.75 s / 3.26 s | **2.67 s** / 5.17 s | MISS |
| 3 (final gate) | 8.609 s / 9.146 s | **2.937 s** / 4.776 s | MISS |

So the MISS is **variable, not a transport regression**. It is an open C1/C2
product question (prompt/tool round-trip and warm-up), not a failed gate. A
recorded MISS must never be rewritten as a failure to make a card look green.
Review-only properties (call-site timer placement, the exact printed line,
MISS-passes, one child / no second model / no GUI) are honestly labelled as
such; they are not claimed as mutation-killed.

## Fixed child profile (pinned by A3/G3 tests)

| Key | Value |
|---|---|
| `GOOSE_PROVIDER` / `GOOSE_MODEL` | `openai` / `local` |
| `OPENAI_HOST` | `http://127.0.0.1:8080` (`G3_HOST` overrides in the gate) |
| `OPENAI_BASE_PATH` / `OPENAI_API_KEY` | `v1/chat/completions` / `local` |
| `GOOSE_TEMPERATURE` | `0.3` |
| `GOOSE_DISABLE_KEYRING` / `GOOSE_DISABLE_SKILLS` | `1` / `1` |

`meta` is exactly `{"enabledExtensions":[{"type":"mcp","server":{"name":"komorebi","command":"<command>","args":["<args>…"],"env":[]}}]}`.
Persona and `cwd` are copied verbatim from the caller. `SessionConfig` is
`Debug + Clone`, not `Serialize`; C1's serialisable `SessionProfile` and golden
file are still open, although the profile is already constructed and pinned by
`session_config` in `engines.rs` and `g3_session_config` in the gate.

## Measured facts the plan still rests on

Qwen2.5-3B-Instruct Q4_K_M, Ryzen 7 5800H / Radeon iGPU, llama.cpp Vulkan
`-ngl 99`, ctx 8192; Goose fork patched with `GOOSE_DISABLE_SKILLS=1`.

| Fact | Value |
|---|---|
| Tool selection through real ACP, 12 prompts | **12/12**, three consecutive runs at temp 0.3 |
| Tools with zero builtins | 4 (`emote`, `get_active_window`, `look_at_screen`, `open_app`) |
| System prompt / tool schema with override + no skills | **1 549 / 1 425 chars** |
| Warm same-session turn | 0.24–0.33 s first token (spike); G3: 0.73–2.94 s, variable |
| Turn 1 of a new process | 3.6–4.9 s first token (spike) |
| `<ctl>` compliance through Goose | 0–2 of 12 → emotion is host-side |
| Prefill CPU / Vulkan | 84 / **191 tok/s** (37.2 s / 15.7 s for ~3k tokens) |
| Decode | ~20 tok/s, unchanged by Vulkan |
| B3 / AT-SPI | 2 app roots, 1 node each, 0 text; whole walk 4 ms → no a11y text source here |

## External state (this machine)

| Thing | Path / value |
|---|---|
| Goose binary (skills patch) | `/home/alexv/src/goose/target/release/goose` |
| Goose fork | `/home/alexv/src/goose`, fork `aaif-goose/goose`, branch `spike/disable-skills` |
| Skills patch | `crates/goose/src/agents/state_machine/ops_skills.rs`: `skills_disabled()` gates `inference_tools` and `prompt_parts` |
| llama.cpp / model | `/home/alexv/src/llama.cpp/build/bin/llama-server` (`-DGGML_VULKAN=ON`); `/home/alexv/models/` Qwen2.5-3B Q4_K_M |
| Model server | **running** on `127.0.0.1:8080`; started once with `spikes/goose-local/serve.sh` after it was found absent, and not restarted since (do not kill it) |
| Goose sessions DB / request logs | `~/.local/share/goose/sessions/sessions.db`; `~/.local/state/goose/logs/llm_request.*.jsonl` |
| Neutral session dir | `/tmp/opencode/komorebi-session` |
| Repo | `/home/alexv/Projects/komorebi` (this) |

The Goose patch is an upstream question (a `skills.enabled` config key); until
then the integration points at a patched binary.

## Commands that work

```bash
cd /home/alexv/Projects/komorebi

# frontend, from the repo root (Node 22 via mise)
export PATH="$(mise bin-paths | paste -sd:):$PATH"
pnpm install --frozen-lockfile
pnpm typecheck
pnpm build

# Rust CI matrix, from src-tauri (default stable is too old)
cd src-tauri
cargo +1.99.0 fmt --all -- --check
cargo +1.99.0 clippy --workspace --all-targets -- -D warnings
G3_GOOSE=/home/alexv/src/goose/target/release/goose cargo +1.99.0 test --workspace
cargo +1.99.0 check -p komorebi-llm --features local-llm
cargo +1.99.0 check -p komorebi-voice --features stt

# G3 alone, with the single llama-server already on :8080
G3_GOOSE=/home/alexv/src/goose/target/release/goose \
  cargo +1.99.0 test -p komorebi-cloud --test g3_warm -- --nocapture

# the 12-prompt selection gate (spike harness)
cd ../../spikes/goose-local
ACP_CWD=/tmp/opencode/komorebi-session \
GOOSE_TEMPERATURE=0.3 GOOSE_PROVIDER=openai GOOSE_MODEL=local \
OPENAI_HOST=http://127.0.0.1:8080 \
OPENAI_BASE_PATH=v1/chat/completions OPENAI_API_KEY=local \
python3 matrix.py override
```

## Traps / do-not list

* `cargo +1.99.0`; Tauri/Node builds need `PATH="$(mise bin-paths | paste -sd:):$PATH"`
  to get Node 22 and the Rolldown native binding.
* Do not kill/restart llama-server for G3, do not start a second model process,
  and do not open the app window or inject desktop input.
* Goose `McpServer` v1 `Stdio` is `#[serde(untagged)]` and requires `env`:
  `{"name","command","args","env":[]}`. `"type":"stdio"` is invalid.
* Goose tool calls in the session DB are nested: `item.toolCall.value.name`,
  not `toolCall.name`.
* A recipe puts instructions under `# Additional Instructions`; only the
  override replaces the base prompt. `session/new` `_meta` keys are
  `enabledExtensions`, `recipeDeeplink`, `recipeId`.
* Goose sends no `temperature`; set `GOOSE_TEMPERATURE`. A repo cwd injects
  `AGENTS.md` (~700 chars); use the empty app-owned dir.
* `src-tauri/Cargo.lock` is refreshed on this branch (`c497f1c`); keep lockfile
  changes intentional.
* No coverage tooling; disclose survivors instead of claiming absence.
* `sudo` needs a password; ask the user rather than working around it.

## Frontier / next moves

Follow `docs/goose-roadmap.md`. T1, T2, B3, B1, A1, A2, A3 and G3 are done;
the recommended order from here is:

1. **A4** — cancel and resync. F1 made cancel non-error at the seam; A4 is the
   full transport state machine (cancel ack/timeout, no leaked text).
2. **B2** — `open_app` and `emote` on the B1 server, dry-run tests, no spawn.
3. **B4** — recut first: capture probe for COSMIC/Wayland, then local OCR, then
   the text map. Do not format an a11y tree that B3 proved absent.
4. **C1** — formalise the already-pinned child profile as a serialisable
   `SessionProfile` with a golden file.
5. **B5** → **C2** — real tools through the 12/12 gate, then the real app spine;
   this is where the variable G3 latency must be settled with numbers.
6. **S** (body, initiative, barge-in) after C2.

**R1 → R2 → R3 remain last**, evidence-gated. Do not start with deletions.
