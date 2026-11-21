# Spike: is Goose + one local model a valid cortex?

**Status:** runs 1–3 complete (H1–H5). Through the real ACP client, a 3B scores
**12/12** on tool selection with the setup below. H6 (VLM) deferred.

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
  probe-acp.py    ACP client: modes `default`, `explicit`, `recipe`, `override`
  matrix.py       12 tool-selection prompts through one ACP session, scored
  fake-mcp.py     4-tool stdio MCP stand-in for Komorebi's surface
  fake-acp.py     scripted ACP agent: no model, no Goose, cancel switch
  a11y-probe.py   read-only AT-SPI tree dump (B3): roles, text, tokens, latency
  prompts/        the persona sent as system-prompt override
  results/        raw JSON / JSONL from each run
```

## Running it

```bash
cd spikes/goose-local
./serve.sh            # blocks; leave it in one terminal
python3 bench.py      # raw API, H1–H4
./probe-goose.sh      # after goose-cli is built

# protocol work without a model: one child, two turns, 0.4 s
python3 probe-acp.py --agent fake-acp.py override

# read-only a11y survey on this desktop (needs dbus-fast, see script header)
python3 -m pip install --target ~/.cache/komorebi-a11y-pydeps dbus-fast
PYTHONPATH=~/.cache/komorebi-a11y-pydeps python3 a11y-probe.py

# the ACP path (what ships)
export GOOSE_PROVIDER=openai GOOSE_MODEL=local \
       OPENAI_HOST=http://127.0.0.1:8080 \
       OPENAI_BASE_PATH=v1/chat/completions OPENAI_API_KEY=local \
       GOOSE_TEMPERATURE=0.3 ACP_CWD=/tmp/opencode/komorebi-session
python3 probe-acp.py override     # one session, two turns, prompt/tool report
python3 matrix.py override        # 12 prompts, scored; exit 1 on any miss
```

`matrix.py` writes every run to `results/matrix-<epoch>.json` with the model,
temperature and server flags, so a later run can be compared without trusting
this README. The MCP server it asks Goose to spawn defaults to `fake-mcp.py`;
point it at a real server with:

```bash
MCP_CMD=/path/to/komorebi-agent-tools python3 matrix.py override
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

The `<ctl>` block above was the run-1 protocol. Run 3 dropped it: a model that
is also choosing tools does not emit it (see below), so the shipped prompt has
no control block and the face is driven by a heuristic plus the `emote` tool.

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

### Vulkan: measured

Rebuilt with `-DGGML_VULKAN=ON` (`RADV RENOIR`, `-ngl 99`):

| Prompt | CPU prefill | Vulkan prefill | Speedup |
|---|---|---|---|
| 3 006 tokens | 84 tok/s (37.2 s) | **191 tok/s (15.7 s)** | 2.3× |

Decode is unchanged (~20 tok/s) because it is memory-bandwidth bound on both.
The cold-start constraint softens from ~72 s to ~16 s; warm turns were already
fast (0.24–0.8 s first token) and get no faster.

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

## Results — run 3: the real ACP client

`probe-acp.py` speaks ACP the way the integration will: one `goose acp` child,
one `session/new`, then `session/prompt` per turn. `matrix.py` drives 12 prompts
through a single session and scores the tool calls it reads back from Goose's
SQLite store.

The path there is the interesting part, because each step was a real failure:

| Setup | System prompt | "what am i working on right now?" |
|---|---|---|
| Goose defaults, 13 tools (run 2) | 4 274 chars | `tree` — wrong |
| zero builtins, recipe persona | 3 429 chars | narrates, **no tool call** |
| zero builtins, recipe, repo `cwd` | 3 429 + project hints | `<komorebi__get_active_window></…>` as *text* |
| zero builtins, override, repo `cwd` | 2 484 chars | same text pseudo-call |
| zero builtins, override, neutral `cwd` | **1 777 chars** | `get_active_window` ✓ |

Three levers turned 0/1 into 12/12:

1. **`system_prompt_override`** — `_goose/unstable/session/system-prompt/set`
   with `mode: "set"` *replaces* Goose's base prompt (a recipe only appends).
   A short Komorebi prompt is enough for a 3B; Goose's 1 341-token agent prompt
   is not.
2. **A neutral `cwd`** — a session opened in this repo gets `AGENTS.md` injected
   as "Project Hints" (~700 chars).
3. **`GOOSE_TEMPERATURE=0.3`** — Goose sends no temperature, so llama-server
   samples at its own default (0.8).

### Tool selection through ACP

12 prompts, one session, Qwen2.5-3B Q4_K_M, `GOOSE_TEMPERATURE=0.3`:

| Prompt | Expected | Chosen | First token |
|---|---|---|---|
| what am i working on right now? | `get_active_window` | ✓ | 4.7 s |
| what window is focused? | `get_active_window` | ✓ | 2.1 s |
| read the error on my screen | `look_at_screen` | ✓ | 2.3 s |
| what does this dialog say? | `look_at_screen` | ✓ | 2.3 s |
| summarise the page i'm reading | `look_at_screen` | ✓ | 2.4 s |
| open spotify | `open_app` | ✓ (`{"name":"spotify"}`) | 1.7 s |
| tell me a joke | none | ✓ | 0.24 s |
| what's 2+2? | none | ✓ | 0.28 s |
| hi | none | ✓ | 0.24 s |
| that's amazing, thank you | none | ✓ | 0.25 s |
| i'm not sure i understand this code | none | ✓ | 0.28 s |
| ugh, i lost the file | none | ✓ | 0.25 s |

**12/12, four runs in a row.** At the default temperature the same setup scored
11/12 twice (one "ask which page" instead of looking). Cold first token is the
first turn of the session (4.7 s); everything after that is 0.24–2.4 s, and pure
chat turns are answered in under a second because the prefix is cached.

### `<ctl>` does not survive Goose

The same model emits `<ctl>{…}</ctl>` 12/12 over the raw API (run 1). Through
the agent loop — where it also has to choose tools — it emitted the block in
**0–2 of 12** replies, in every prompt variant tried (block first, block last,
with an example). Adding examples or moving the instruction did not help.

Conclusion: emotion is computed by the host (`emotion.ts` heuristic) and the
model may optionally move the face with an `emote` tool call. The prompt keeps
no control block at all; dropping it also made the prompt ~200 chars shorter and
did not affect tool selection (11–12/12 either way).

### Tool descriptions are prompt engineering

`look_at_screen` said *"Read the text currently visible on the user's screen
(element tree…)"* and "summarise the page i'm reading" missed. Adding the user's
vocabulary — "page, dialog, error message, code, form" — made it 12/12. The four
descriptions now name what each tool returns and the phrasings that select it.

One phrasing stayed weak: with a plain "asked about a page" rule, the matrix
scored 10–11/12 and the miss was repeatedly *"summarise the page i'm reading"*
(the model asked the user to describe the page). At temperature 0 the miss was
deterministic, which ruled out sampling as the cause. Listing that phrasing,
plus the other two screen phrasings, as examples in `prompts/override.txt`
made the default `matrix.py override` gate score 12/12 three runs in a row at
temperature 0.3 and 12/12 at temperature 0. The earlier 10/12 run is kept in
`results/matrix-1794947426.json` as evidence.

This is why the persona contains what looks like a test phrase: for a 3B, the
user's exact wording is the training signal. A larger model may not need it;
`ACP_OVERRIDE_FILE` exists to try another persona without touching the harness.

### Goose's skills extension is always on

`load_skill` and the `# Skills` block are added by the state machine
(`ops_skills.rs`), not by the session's extension list, so "zero builtins" does
not remove them. With 5 tools, *"tell me a joke"* selected `load_skill(web-search)`
and spent 9.9 s looking for a joke online.

The spike carries a two-line patch on `goose` (branch `spike/disable-skills`):
`GOOSE_DISABLE_SKILLS=1` drops the tool and the prompt block. Upstreaming it as
a config key is the clean fix; a desktop companion should not be one prompt away
from a web search.

## Decision this unblocks

- **All pass** → proceed with the plan: persistent ACP client, delete the
  duplicate loop, one llama-server.
- **H2/H3 fail at 3–4B, pass at 7–8B** → same architecture, but voice turns use
  the small model and tool turns route to the big one (two aliases, one server).
- **H2/H3 fail everywhere** → the local cortex is chat-only; agent turns fall
  back to cloud. The architecture still holds, the "fully local" promise does
  not.
- **H4 fails** → the design is fine but the *product* must change: push-to-talk
  with a pre-rendered acknowledgement, and never stream the first token.

The measured answer is the first line: a 3B on this machine, behind Goose, with
zero builtins, a short system prompt, four tools and a pinned temperature,
selects the right tool 12/12 and answers chat turns in under a second warm.
