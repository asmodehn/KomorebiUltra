# Spike: is Goose + one local model a valid cortex?

**Status:** run 1 complete (H1–H5). H6 (VLM) deferred.

This is a throwaway experiment, not the integration. It exists to answer one
question before we delete ~1500 lines of Komorebi's chat code:

> Can a local 3–4B model, driven by Goose's agent loop, serve as the single
> cortex for a voice-first desktop companion on this machine?

## What is *not* being tested

| Already known | Why |
|---|---|
| ACP plumbing (client ↔ agent over stdio) | `feat/acp-agent` already does it (`crates/cloud/src/acp.rs`) |
| Tauri / React / Live2D / Piper / Whisper | unchanged by the architecture |
| One llama-server shared by two clients | trivial, and it is built into the design |

The unknown is **model capability + latency**, because that is the only thing
that can invalidate the design. Everything else is plumbing we have already
written or can write.

## Hypotheses and pass criteria

On a Ryzen 7 5800H, CPU inference of a 3B Q4 (Vulkan is a bonus we measure
later; both are memory-bandwidth bound on this box):

| # | Hypothesis | Pass | Fail means |
|---|---|---|---|
| H1 | The model follows the expression protocol | ≥ 10/12 valid `<ctl>{…}</ctl>` | keep `<mood:X>` tags, or move expression to the host |
| H2 | The model calls tools when it should | ≥ 3/4 correct tool name | the agent needs an 8B, or cloud for tool turns |
| H3 | It stays quiet when no tool is needed | ≥ 2/3 no tool call | too chatty; every hello would cost 2 s |
| H4 | Voice turn is responsive | TTFT ≤ 1.5 s, ≥ 18 tok/s | spoken replies must stay very short |
| H5 | Goose's loop works against the server | a 3-step tool turn completes, < 20 s | Goose scaffolding is what makes H2/H3 pass — measure before judging |

H2/H3 together are the interesting pair: recall without precision means the
avatar constantly interrupts itself to take screenshots.

## Layout

```
spikes/goose-local/
  env.sh          shared paths/ports
  serve.sh        start llama-server, wait for /health
  bench.py        H1–H4: tag compliance, tool precision/recall, TTFT, tok/s
  probe-goose.sh  H5: same prompts through `goose run`
  results/        raw JSON from each run
```

## Running it

```bash
cd spikes/goose-local
./serve.sh            # blocks; leave it in one terminal
python3 bench.py      # in another
./probe-goose.sh      # after goose-cli is built
```

`serve.sh` defaults to CPU (`-ngl 0`) so the spike needs no sudo. Once
`libvulkan-dev glslc spirv-tools spirv-headers glslang-tools` are installed,
`NG=99 ./serve.sh` gives the GPU number to compare against.

## Prompts (kept short — this is a companion, not an IDE)

Expression protocol used by the spike, matching Komorebi's existing persona
paragraph but with one JSON block instead of a bare tag:

```
ALWAYS start every reply with exactly one control block, before any prose:
<ctl>{"emotion":"neutral|happy|sad|angry|surprised|thinking","gesture":"none|wave|nod|shrug"}</ctl>
Then reply in 1–2 short sentences. Never mention the block.
```

Tool scenarios mirror what Komorebi actually does today (`get_active_window`,
`open_app`, `screenshot`, `remember`), plus three that must **not** trigger a
tool.

## Results — run 1 (Qwen2.5-3B-Instruct Q4_K_M, CPU, 8 threads, ctx 8192)

| Metric | Measured | Target | Verdict |
|---|---|---|---|
| `<ctl>` compliance | **12/12** | ≥ 10/12 | pass |
| tool recall (4 cases) | **4/4**, args correct | ≥ 3/4 | pass |
| stays quiet (3 cases) | **3/3** | ≥ 2/3 | pass |
| TTFT (short prompt) | **0.06 s** median | ≤ 1.5 s | pass |
| decode | **19.9 tok/s** | ≥ 18 | pass |
| 40-token spoken reply | **~2.0 s** | — | pass |
| Goose turn, cold prompt | **41–75 s** | < 20 s | **fail** |
| Goose turn, warm prompt | **1.8 s** | < 20 s | pass |

### The one real problem: prompt prefill, not the model

Goose ships a ~**3.2k-token** system prompt before the user even speaks (14 tools:
`shell`, `edit`, `write`, `tree`, `read_image`, `delegate`, extension-manager,
skills, plus the injected ones). On this CPU, uncached prefill runs at
**43–45 tok/s** → a cold 3.2k prefix costs **~72 s**. llama-server's LCP prompt
cache brings the next turn down to **1.8 s** (only the new suffix is evaluated),
but the first turn of a cold session is unusable for voice.

Consequences for the design:

1. **Warm the prompt at app start** (one dummy turn), or accept a long first turn.
2. **Never put volatile context before the stable prefix.** Persona, RAG hits and
   screen text must go in the *user message*, not prepended to the system prompt,
   or every turn is cold again.
3. **Shrink the tool surface.** 14 tools is ~2.5k of the prompt and confuses a 3B:
   with Goose's default surface it picked `load` and `read_image` instead of
   `komorebi__get_active_window`; with the same 4 tools over the raw API it was 7/7.
   The integration must run Goose with only Komorebi's tools (and *no* `shell`/`write`).
4. **Vulkan matters for prefill, not decode.** Decode is already bandwidth-bound at
   20 tok/s; prefill is compute-bound at 43 tok/s and is where the iGPU helps most.

### Tool naming

`--with-extension "python3 ./fake-mcp.py"` names the extension `python3`, so tools
arrive as `python3__get_active_window`. Use the `name:command` form
(`komorebi:python3 ./fake-mcp.py`) for `komorebi__*`.

### Run 2: the same 4 tools, still crowded (`probe-goose-mcp.sh`)

`fake-mcp.py` exposes exactly the four tools the integration would ship, named
`komorebi__*`. Goose still merges its defaults on top (13 tools total):

| Prompt | Tool chosen | Correct? |
|---|---|---|
| "what am i working on right now?" | `tree` | **no** — answered from the file tree |
| "read my screen, give the exact error" | `komorebi__look_at_screen` | yes |
| "what's a good name for a cat?" | none | yes |

So adding a well-named, well-described MCP server is **not** enough: the
`developer` builtin is still in the list and a 3B will reach for `tree` when the
question sounds like "what am I working on". The integration must start Goose
with *no* builtins at all.

There is an ACP-side lever for this. `goose acp` defaults to the `developer`
builtin (`AcpBuiltinSelection::from_requested([])` → `defaults: ["developer"]`),
but a non-empty `goose_extensions` list on `session/new` is treated as the whole
session (`server.rs:620`) and starts no defaults. Komorebi sends only its own
MCP server, so the cortex sees ~1k tokens of schema instead of ~3.2k.

Two caveats found in that code path:

* Recipe `instructions` become a named system-prompt part
  (`ops_recipe.rs:137`) — the cache-safe way to carry persona and `<ctl>`.
* In the explicit-`goose_extensions` branch, `mcp_servers` is **not** merged, so
  the Komorebi server has to be expressed as a `GooseExtension::Mcp` rather than
  passed in `mcp_servers`. Worth a 10-line experiment.

## Decision this unblocks

- **All pass** → proceed with the plan: ACP client, delete the duplicate loop,
  one llama-server.
- **H2/H3 fail at 3–4B, pass at 7–8B** → same architecture, but voice turns use
  the small model and tool turns route to the big one (two aliases, one server).
- **H2/H3 fail everywhere** → the local cortex is chat-only; agent turns fall
  back to cloud. The architecture still holds, the "fully local" promise does
  not.
- **H4 fails** → the design is fine but the *product* must change: push-to-talk
  with a pre-rendered acknowledgement, and never stream the first token.
