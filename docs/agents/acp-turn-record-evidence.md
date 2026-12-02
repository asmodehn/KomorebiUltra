# ACP exact-prompt turn record — TDD evidence

* **Date:** 2026-11-27
* **Branch:** `feat/goose-agent-tdd`, merged with `origin/develop` @ `6c1f1a9`
* **Scope:** the app-side A3 turn record that puts the exact final wire prompt
  into the developer turn log, plus the late-cancel guard on the final write
  path and the retained ACP rows folded during the merge.
* **Raw artifacts:** `/tmp/opencode/goose-tdd/evidence/` (spec-derived oracles,
  JSONL wire/turn logs, mutation outputs, CI logs). They are outside the repo
  and may be cleaned; this file is the durable summary.

## Sequence

1. **Spec.** Four by-hand rows were specified before implementation: H1 (a
   completed reused-session turn records the exact final outbound prompt and
   only the leading system roles); H2 (an ordinary cancel during delivery
   leaves no ACP review metadata); H3 (a failed turn leaves no ACP review
   metadata); H4 (a cancel observed after delivery but before `Done` still
   leaves no metadata).
2. **Fresh test author.** A fresh-context author wrote H1–H3 oracles from the
   spec only. A second fresh-context author wrote H4 after review found the
   late-cancel window. Oracles are `/tmp/opencode/goose-tdd/h{1,2,3,4}-oracle.py`.
3. **Gate and transcription.** The unit gate was pinned green first; the folded
   retained rows R1–R7 were transcribed verbatim into the existing tests in
   `engines.rs`, `turn_log.rs`, `acp.rs` and `acp/agent_session.rs`;
   `acp/session.rs` was reformatted only. No self-authored test is new: the ACP
   record helper is production code and the oracles stay outside the tree.
4. **Red first.** H1 was red before the record call with
   `KeyError: 'session_prompt_text'`. H4 was characterized red with a temporary
   debug-only 400 ms sleep between the ACP reply and `Done`: the finished line
   was `cancelled: true` and still carried all three ACP metadata fields.
5. **Implementation.** `engines.rs` captures `prompts.last()` and records an
   `AcpTurnRecord` only after a completed, non-cancelled A3 turn.
   `turn_log.rs::observe` reads the cancel flag once, writes `cancelled`, and
   strips the three ACP fields from the finished object on the final write path.
6. **Consolidation.** H1–H4 are named by-hand checks (the production path needs
   an `AppHandle` and real ACP subprocess); the unit rows in the tree carry the
   pure seam. Mutation scripts, source snapshots and the temporary sleep were
   kept outside the repo and removed after use.
7. **Independent review.** The first step-9 review APPROVED the H1–H3 change
   except for one finding: the late-cancel race. H4 was added and fixed; the
   second review APPROVED with no findings. A third review APPROVED the
   lint/format-only CI repairs with no findings.

## By-hand checks

| Check | Result | Artifacts |
|---|---|---|
| H1 completed reused turn | `H1 NEW PASS: finished ACP line carries the exact final prompt` | `h1-new.txt`, `h1-turn.jsonl`, `h1-acp.jsonl` |
| H2 cancel during delivery | `H2 NEW PASS: cancelled ACP line still has no session-prompt metadata` | `h2-new.txt`, `h2-turn.jsonl`, `h2-acp.jsonl` |
| H3 failed turn | `H3 NEW PASS: failed ACP line still has no session-prompt metadata` | `h3-new.txt`, `h3-turn.jsonl`, `h3-acp.jsonl` |
| H4 late cancel, before fix | `H4 OLD PASS: late-cancel ACP line still has session-prompt metadata` | `h4-old.txt`, `h4-old-turn.jsonl`, `h4-old-acp.jsonl` |
| H4 late cancel, after fix | `H4 NEW PASS: late-cancel ACP line has no session-prompt metadata` | `h4-new.txt`, `h4-new-turn.jsonl`, `h4-new-acp.jsonl` |

All checks ran through `scripts/agent-sandbox.sh` on a private sway socket with
`KOMOREBI_AGENT_DIR` frames and the fake ACP agent. Nothing was opened on the
operator's desktop and no real Goose child or model was used for these rows.

## Mutation proof

`engines.rs` mutants were checked against the 28-test unit gate (all compile and
stay green — that gate does not cover this production seam) and then against
the discriminating by-hand row. The source was restored after every mutant.

| Mutant | Discriminating check | Outcome |
|---|---|---|
| `no_record` | H1 | **KILLED** — `KeyError: 'session_prompt_text'` |
| `first_turn_text` | H1 | **KILLED** — record held the persona/first-turn text, not the final wire prompt |
| `record_before_cancel` | H2 | **KILLED** — cancelled line carried all three metadata fields |
| `record_before_failure` | H3 | **SURVIVED** — `turn_log`'s Error path drops ACP metadata even when the producer attached it; observationally equivalent at the finished-line boundary |
| `corrupt_roles` | H1 | **KILLED** — roles/count became `["system"]` / `1` |
| `no_strip` (H4) | H4 | **KILLED** — late-cancel line still had all three fields |
| `strip_always` (H4) | H1 | **KILLED** — completed line lost `session_prompt_text` |

The survivor is disclosed, not hidden. Reports: `mutation-summary.txt`,
`mutation-byhand.txt`, `mut-*-byhand.txt`, `h4-mutation-summary.txt`. Source
hashes after mutation restore and before formatting:
`engines.rs` `b7039484…`, `turn_log.rs` `5298f969…`, `runner.rs` `8aefad6f…`.
After workspace formatting, `engines.rs` is `53321173…`; the other two are
unchanged. No temporary sleep, mutant patch or mutation harness is in the repo.

## CI floor

* Frontend, Node 22 via mise: `pnpm install --frozen-lockfile`, `pnpm typecheck`,
  `pnpm build` — all exit 0 (`ci-frontend.txt`).
* Rust, toolchain 1.99.0: `fmt --check`, `clippy --workspace --all-targets
  -- -D warnings`, `test --workspace`, `check -p komorebi-llm --features
  local-llm`, `check -p komorebi-voice --features stt` — all exit 0
  (`ci-final-2.txt`). Workspace tally: **114 passed / 0 failed**.
* G3 with `G3_GOOSE` set and one already-running local model process:
  5 passed, second-turn first token `2.937490425s` — MISS, which prints and
  passes (`g3-final.txt`). The MISS is variable, not a transport regression.

A green suite is a floor, not proof of absence. The by-hand rows and mutation
results above are what discriminate this change.
