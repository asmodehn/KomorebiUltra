//! G3 latency gate: real Goose, real local model, through the exact
//! `AgentSession` path the app uses. Gated on `G3_GOOSE` so normal test runs
//! never need a model server or a patched Goose binary.
//!
//! Run (with llama-server already listening on :8080):
//!
//! ```text
//! cd src-tauri
//! G3_GOOSE=/home/alexv/src/goose/target/release/goose \
//! cargo +1.99.0 test -p komorebi-cloud --test g3_warm -- --nocapture
//! ```

use futures::StreamExt;
use komorebi_cloud::{AgentSession, CloudError, SessionConfig, StreamEvent, TokenStream};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn repo_file(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(rel)
}

const G3_TARGET: Duration = Duration::from_secs(2);

/// The measured spike profile, in the A2 config shape. No process is started.
fn g3_session_config(persona: &str, cwd: PathBuf, mcp: &Path, host: &str) -> SessionConfig {
    SessionConfig {
        cwd,
        env: BTreeMap::from([
            ("GOOSE_PROVIDER".to_string(), "openai".to_string()),
            ("GOOSE_MODEL".to_string(), "local".to_string()),
            ("GOOSE_TEMPERATURE".to_string(), "0.3".to_string()),
            ("GOOSE_DISABLE_SKILLS".to_string(), "1".to_string()),
            ("GOOSE_DISABLE_KEYRING".to_string(), "1".to_string()),
            ("OPENAI_HOST".to_string(), host.to_string()),
            (
                "OPENAI_BASE_PATH".to_string(),
                "v1/chat/completions".to_string(),
            ),
            ("OPENAI_API_KEY".to_string(), "local".to_string()),
        ]),
        persona: persona.to_string(),
        meta: json!({
            "enabledExtensions": [{
                "type": "mcp",
                "server": {
                    "name": "komorebi",
                    "command": "/usr/bin/python3",
                    "args": [mcp.to_string_lossy()],
                    "env": []
                }
            }]
        }),
    }
}

/// One turn's recorded timings. `first` is measured at the first token, not
/// at the end, so a token-heavy tool round trip cannot hide in the total.
struct TurnTiming {
    first: Duration,
    total: Duration,
    text: String,
}

/// Time one already-started stream. The caller owns the starting instant and
/// the clock, so the measurement is deterministic under test and includes
/// the async prompt submission in the real recording run.
async fn measure_turn(
    now: impl Fn() -> Instant,
    started: Instant,
    mut stream: TokenStream,
) -> Result<TurnTiming, CloudError> {
    let mut first: Option<Duration> = None;
    let mut text = String::new();
    while let Some(event) = stream.next().await {
        match event? {
            StreamEvent::Token(t) => {
                if first.is_none() {
                    first = Some(now() - started);
                }
                text.push_str(&t);
            }
            StreamEvent::Done => break,
        }
    }
    Ok(TurnTiming {
        first: first.unwrap_or_else(|| now() - started),
        total: now() - started,
        text,
    })
}

/// The 2 s target is strict: exactly 2 s is a MISS, and a MISS only prints.
fn g3_verdict(first: Duration, target: Duration) -> &'static str {
    if first < target {
        "PASS"
    } else {
        "MISS"
    }
}

/// G3 recording gate (dark by default).
///
/// Given `G3_GOOSE` unset, when this test runs in the ordinary
/// `cargo +1.99.0 test -p komorebi-cloud` suite, then it returns before any
/// spawn: no model server, Goose binary or desktop window is required. Given
/// `G3_GOOSE` naming an existing file (plus optional `G3_CWD` / `G3_HOST`),
/// when it runs with `--nocapture`, then it reads the versioned persona and
/// fake-MCP fixture from the repo, spawns exactly one Goose child through
/// `AgentSession::spawn`, drives two turns on that one session with timers
/// started immediately before each `AgentSession::turn(prompt).await`, prints
/// both timings and the exact `G3 result: ... — PASS|MISS < 2 s target` line,
/// requires both replies non-empty, and passes on a MISS.
///
/// Retained from the old G3 card: one child / two turns / non-empty replies,
/// persona and cwd round-trip, default host `:8080`, default cwd
/// `/tmp/opencode/komorebi-session`, and "MISS prints and passes" (the 2.83 s
/// / 2.72 s MISS stays an open C1/C2 product question). Retained from A2/A3:
/// one handshake, no second model process, no GUI input.
///
/// Mutation killed: removing the env early-return (default suite then tries
/// to spawn), reading a persona/MCP path
/// other than the versioned fixtures, hard-coding cwd/host instead of the env
/// overrides.
///
/// Old vs new:
///
/// | Row | Old (`feat/goose-agent`) | New (this file) |
/// | --- | --- | --- |
/// | Gate | same env early-return, kept | kept verbatim |
/// | Config | inline `SessionConfig { meta: Some(json!({...})), env: Vec<_> }` (7 pairs, no keyring key) | `g3_session_config(&persona, cwd, &mcp, &host)` -> `meta: Value`, `env: BTreeMap` (8 pairs) |
/// | Turn | sync `agent.turn(prompt)`, `start` after it | `let started = Instant::now(); let stream = agent.turn(prompt).await?;` then `measure_turn(Instant::now, started, stream).await` |
/// | Verdict | inline `if first2 < Duration::from_secs(2)` | `g3_verdict(first2, G3_TARGET)`; MISS still only printed |
/// | Output | two `eprintln!` rows + result line | same rows + result line from the helper |
#[tokio::test]
async fn g3_records_two_turns_on_one_goose_session() {
    let Ok(program) = std::env::var("G3_GOOSE") else {
        eprintln!("skip: set G3_GOOSE to the goose binary path for the G3 gate");
        return;
    };
    assert!(
        PathBuf::from(&program).is_file(),
        "G3_GOOSE is not a file: {program}"
    );

    let spike = repo_file("spikes/goose-local");
    let persona = std::fs::read_to_string(spike.join("prompts/override.txt"))
        .expect("versioned persona override.txt must be readable");
    let mcp = spike.join("fake-mcp.py");
    assert!(mcp.is_file(), "MCP fixture missing: {}", mcp.display());

    let cwd = PathBuf::from(
        std::env::var("G3_CWD").unwrap_or_else(|_| "/tmp/opencode/komorebi-session".into()),
    );
    let host = std::env::var("G3_HOST").unwrap_or_else(|_| "http://127.0.0.1:8080".into());

    let config = g3_session_config(&persona, cwd.clone(), &mcp, &host);
    assert_eq!(config.persona, persona);
    assert_eq!(config.cwd, cwd);

    let agent = AgentSession::spawn(&format!("{program} acp"), config)
        .await
        .expect("Goose should start");
    assert_eq!(agent.persona(), persona);
    assert_eq!(agent.cwd(), cwd.as_path());

    async fn record(agent: &AgentSession, prompt: &str) -> TurnTiming {
        let started = Instant::now();
        let stream = agent.turn(prompt).await.expect("turn should be accepted");
        measure_turn(Instant::now, started, stream)
            .await
            .expect("turn should not fail")
    }

    let turn1 = record(&agent, "hi").await;
    let turn2 = record(&agent, "tell me a joke").await;

    eprintln!(
        "G3 goose warm: turn1 first={:?} total={:?} text={:?}",
        turn1.first, turn1.total, turn1.text
    );
    eprintln!(
        "G3 goose warm: turn2 first={:?} total={:?} text={:?}",
        turn2.first, turn2.total, turn2.text
    );
    assert!(
        !turn1.text.is_empty() && !turn2.text.is_empty(),
        "both turns must reply"
    );
    eprintln!(
        "G3 result: turn-2 first token {:?} — {} < 2 s target",
        turn2.first,
        g3_verdict(turn2.first, G3_TARGET)
    );
    // A MISS is printed, not asserted: the 2 s target is a gate to evaluate.
}

mod g3_helper_tests {
    use super::*;

    fn script(items: Vec<Result<StreamEvent, CloudError>>) -> TokenStream {
        Box::pin(futures::stream::iter(items))
    }

    /// Given caller-supplied persona/cwd/mcp/host literals (host deliberately
    /// not the default `:8080`), when `g3_session_config` builds the child
    /// config, then persona and cwd are verbatim and the rest is exactly the
    /// measured profile: provider `openai`, model `local`, temperature `0.3`,
    /// skills and keyring disabled (`1`), `OPENAI_BASE_PATH=v1/chat/completions`,
    /// `OPENAI_API_KEY=local`, the given host, and one `enabledExtensions`
    /// entry of `type: "mcp"` with server `{name, command, args, env}` and no
    /// `type: "stdio"` or `mcpServers` anywhere.
    ///
    /// Retained: the app's eight-pair env profile in `engines.rs::session_config`
    /// and the old test's zero-builtins MCP-only extension must stay consistent;
    /// a second extension or an `mcpServers` key would change what the 3B sees.
    ///
    /// Mutation killed: hard-coding the default host, dropping
    /// `GOOSE_DISABLE_KEYRING`, changing temperature/model/provider/base path,
    /// emitting a `Vec` env or `Option<Value>` meta (compile-time API drift),
    /// adding a stdio extension / `mcpServers`, using `mcp` as the command
    /// instead of the single arg, or altering persona/cwd.
    ///
    /// Old vs new:
    ///
    /// | Row | Old | New |
    /// | --- | --- | --- |
    /// | Config type | inline `meta: Some(json!({...})), env: Vec<_>` | helper returns `meta: Value`, `env: BTreeMap` |
    /// | Env | 7 pairs (no `GOOSE_DISABLE_KEYRING`) | 8 exact pairs asserted by `assert_eq!` |
    /// | Host | hardcoded `OPENAI_HOST` literal `:8080` | given `host` passed through |
    /// | Extension | one mcp entry in inline meta | same shape, asserted as exact `json!` value |
    #[test]
    fn g3_session_config_is_the_measured_spike_profile() {
        let persona = "persona payload: keep me verbatim\nsecond line";
        let cwd = PathBuf::from("/tmp/g3-config-cwd");
        let mcp = PathBuf::from("/srv/komorebi/fake-mcp.py");
        let mcp_arg = mcp.to_string_lossy().into_owned();
        let host = "http://127.0.0.1:9999";

        let cfg = g3_session_config(persona, cwd.clone(), &mcp, host);

        assert_eq!(cfg.persona, persona);
        assert_eq!(cfg.cwd, cwd);
        assert_eq!(
            cfg.env,
            BTreeMap::from([
                ("GOOSE_PROVIDER".to_string(), "openai".to_string()),
                ("GOOSE_MODEL".to_string(), "local".to_string()),
                ("OPENAI_HOST".to_string(), host.to_string()),
                (
                    "OPENAI_BASE_PATH".to_string(),
                    "v1/chat/completions".to_string()
                ),
                ("OPENAI_API_KEY".to_string(), "local".to_string()),
                ("GOOSE_DISABLE_KEYRING".to_string(), "1".to_string()),
                ("GOOSE_TEMPERATURE".to_string(), "0.3".to_string()),
                ("GOOSE_DISABLE_SKILLS".to_string(), "1".to_string()),
            ])
        );
        assert_eq!(
            cfg.meta,
            json!({
                "enabledExtensions": [{
                    "type": "mcp",
                    "server": {
                        "name": "komorebi",
                        "command": "/usr/bin/python3",
                        "args": [mcp_arg],
                        "env": []
                    }
                }]
            })
        );
    }

    /// Given `started = base`, a scripted clock whose zero point is 7 ms ahead
    /// of `base` (counter starts at 7), and a stream that advances it by 10 ms
    /// before yielding each item, when `measure_turn` consumes
    /// `[Token("alpha"), Token(" beta"), Done, Token("MUST NOT APPEAR")]`,
    /// then `first == 17ms` (the read at the first token), `total == 37ms`
    /// (the read after `Done`), `text == "alpha beta"`, and the token after
    /// `Done` is never polled.
    ///
    /// Retained: the old inline timer's notion of "first token" and "total",
    /// and ordered concatenation of token payloads; no real time is used, so
    /// the assertion is deterministic rather than "it looked right".
    ///
    /// Mutation killed: calling `Instant::now()` instead of the injected
    /// `now()`, replacing the caller's `started` with `let started = now();`
    /// at helper entry (that mutant reads 7 ms at entry and would report
    /// 10 ms / 30 ms, not 17 ms / 37 ms), overwriting `first` on later tokens,
    /// reading past `Done`, appending `Done` or non-token payloads to `text`,
    /// or reversing token order.
    ///
    /// Old vs new:
    ///
    /// | Row | Old | New |
    /// | --- | --- | --- |
    /// | Clock | real `start.elapsed()` inline | injected `now()` + caller `started` |
    /// | First | first `StreamEvent::Token` after sync turn | first token of the passed `TokenStream` |
    /// | Stop | end of `while let` | `StreamEvent::Done` ends consumption |
    /// | Text | `String::push_str` on `Token` only | same, asserted as `"alpha beta"` |
    #[tokio::test]
    async fn measure_turn_uses_caller_clock_stops_at_done_and_keeps_token_order() {
        let base = Instant::now();
        let millis = Arc::new(AtomicU64::new(7));
        let now = {
            let millis = millis.clone();
            move || base + Duration::from_millis(millis.load(Ordering::SeqCst))
        };
        let step = millis.clone();
        let stream: TokenStream = Box::pin(
            script(vec![
                Ok(StreamEvent::Token("alpha".into())),
                Ok(StreamEvent::Token(" beta".into())),
                Ok(StreamEvent::Done),
                Ok(StreamEvent::Token("MUST NOT APPEAR".into())),
            ])
            .inspect(move |_| {
                step.fetch_add(10, Ordering::SeqCst);
            }),
        );

        let timing = measure_turn(now, base, stream)
            .await
            .expect("stream succeeds");

        assert_eq!(timing.first, Duration::from_millis(17));
        assert_eq!(timing.total, Duration::from_millis(37));
        assert_eq!(timing.text, "alpha beta");
    }

    /// Given a scripted stream that yields one `Token("partial")` and then
    /// `Err(CloudError::Acp("boom"))`, when `measure_turn` consumes it, then it
    /// returns that exact error variant and payload to the caller; the trailing
    /// `Token("never")` cannot be turned into a successful partial timing.
    ///
    /// Retained: the old test's `expect("turn should not fail")` is replaced by
    /// explicit propagation, not a panic or a swallowed error; token ordering
    /// and `Done` semantics are covered by the sibling test.
    ///
    /// Mutation killed: swallowing the `Err` and returning `Ok(TurnTiming)`,
    /// converting it to a different `CloudError` variant, or consuming the rest
    /// of the stream and reporting a "successful" reply.
    ///
    /// Old vs new:
    ///
    /// | Row | Old | New |
    /// | --- | --- | --- |
    /// | Error handling | `event.expect("turn should not fail")` panics | `Result<TurnTiming, CloudError>` returned |
    /// | Payload | no scripted error in the old test | `Acp("boom")` asserted verbatim |
    /// | Partial text | unavailable on panic | unavailable because `Err` is returned |
    #[tokio::test]
    async fn measure_turn_returns_the_stream_error_to_the_caller() {
        let base = Instant::now();
        let stream = script(vec![
            Ok(StreamEvent::Token("partial".into())),
            Err(CloudError::Acp("boom".into())),
            Ok(StreamEvent::Token("never".into())),
        ]);

        match measure_turn(Instant::now, base, stream).await {
            Err(CloudError::Acp(msg)) => assert_eq!(msg, "boom"),
            Ok(_) => panic!("stream Err must be returned, not turned into a timing"),
            Err(other) => panic!("stream Err must be propagated unchanged, got {other:?}"),
        }
    }

    /// Given the spec's 2 s literal and custom target literals, when
    /// `g3_verdict` is called below, at and above each target, then it returns
    /// `"PASS"` only for `first < target` and `"MISS"` at exactly the target
    /// and above; `G3_TARGET` itself equals the 2 s literal.
    ///
    /// Retained: the old inline `if first2 < Duration::from_secs(2)` threshold;
    /// the new constant is the single source for the recorded run's line, and
    /// a MISS still only prints.
    ///
    /// Mutation killed: using `<=` at the boundary, inverting the result,
    /// hard-coding 2 s instead of reading the `target` argument, or changing
    /// `G3_TARGET`.
    ///
    /// Old vs new:
    ///
    /// | Row | Old | New |
    /// | --- | --- | --- |
    /// | Threshold | local `Duration::from_secs(2)` inside the test | `G3_TARGET`, asserted equal to the literal |
    /// | Callable | none (inline `if`) | `g3_verdict(first, target)` |
    /// | Boundary | `<` only in the old code | `<` pinned at 1999/2000/2001 ms and at a custom 1 s target |
    #[test]
    fn g3_verdict_is_strict_at_the_target() {
        assert_eq!(G3_TARGET, Duration::from_secs(2));
        assert_eq!(g3_verdict(Duration::from_millis(1999), G3_TARGET), "PASS");
        assert_eq!(g3_verdict(Duration::from_secs(2), G3_TARGET), "MISS");
        assert_eq!(g3_verdict(Duration::from_millis(2001), G3_TARGET), "MISS");
        assert_eq!(
            g3_verdict(Duration::from_millis(999), Duration::from_secs(1)),
            "PASS"
        );
        assert_eq!(
            g3_verdict(Duration::from_secs(1), Duration::from_secs(1)),
            "MISS"
        );
    }
}
