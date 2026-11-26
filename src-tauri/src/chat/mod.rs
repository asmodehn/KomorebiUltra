//! Chat orchestration: takes a user prompt, classifies it, streams tokens
//! from the chosen engine back to the frontend via Tauri events.
//!
//! Events emitted (all namespaced `chat:*`, serialized as `ChatEventOut`):
//! - `chat:started` — `{ route: "local" | "cloud" | "skill" | "acp", id: String }`
//! - `chat:token`   — `{ id, text }`
//! - `chat:done`    — `{ id, full_text }`
//! - `chat:error`   — `{ id, message }`
//!
//! Module map:
//! - [`events`]       — outbound event protocol + emitter helper.
//! - [`prompts`]      — system prompts (persona, mood-tag, tool protocol).
//! - [`rag`]          — RAG context assembly from the workspace index.
//! - [`tool_loop`]    — `<tool_call>` parsing & retry loop for the LLM.
//! - [`skill_picker`] — embedding → cloud → local → keyword skill resolution.
//! - [`engines`]      — local/cloud providers + the ACP agent engine.
//! - [`vision`]       — image+text generation pipeline.
//! - [`speak`]        — fire-and-forget TTS + text sanitization.
//! - [`turn_log`]     — opt-in raw turn log for reviewing replies.
//! - [`runner`]       — `run_generation` orchestrator.

#![allow(unused_imports)]

mod engines;
mod events;
mod prompts;
mod rag;
mod runner;
mod skill_picker;
pub(crate) mod speak;
mod tool_loop;
mod turn_log;
mod vision;

use komorebi_cloud::{AgentSession, Session};
use komorebi_router::ChatMessage;
use komorebi_skills::SkillRegistry;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Wry};
use tokio::sync::Mutex;

// ---------------------------------------------------------------------------
// Public re-exports — the surface the rest of the crate consumes.
// ---------------------------------------------------------------------------

pub use events::ChatEventOut;
pub use vision::downscale_for_vision;

pub(crate) use engines::build_local_engine_public;

// ---------------------------------------------------------------------------
// ChatService — shared orchestrator state held in Tauri's managed state.
// ---------------------------------------------------------------------------

/// One live ACP agent. The command is kept so changing the setting replaces
/// the child; `decisions` is the A1 prefix bookkeeping (persona + sent turns).
pub(super) struct LiveAgent {
    pub(super) command: String,
    pub(super) session: AgentSession,
    pub(super) decisions: Session,
}

/// Shared orchestrator state held in Tauri's managed state.
pub struct ChatService {
    /// One live agent process, locked for the whole turn so prompts cannot
    /// interleave. `None` until the first ACP turn; `clear()` drops it.
    pub(super) agent: Mutex<Option<LiveAgent>>,
    /// History of the current conversation. For MVP this is in-memory only;
    /// SQLite persistence lands alongside RAG in Phase 3.
    pub(super) history: Mutex<Vec<ChatMessage>>,
    /// Cooperative cancellation flag for the in-flight generation.
    pub(super) cancel: AtomicBool,
    /// Built-in system skills (volume, clipboard, screenshot, open).
    pub(super) skills: SkillRegistry,
}

impl Default for ChatService {
    fn default() -> Self {
        Self {
            agent: Mutex::new(None),
            history: Mutex::new(Vec::new()),
            cancel: AtomicBool::new(false),
            skills: SkillRegistry::with_defaults(),
        }
    }
}

impl ChatService {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn clear(&self) {
        self.history.lock().await.clear();
        turn_log::reset();
        // A persistent ACP session keeps its own context. Discard it with
        // the history, or the next turn would remember discarded turns.
        // Dropping the handle kills the child; the next turn starts fresh.
        self.agent.lock().await.take();
        komorebi_cloud::AcpClient::reset_session().await;
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------
// Spawn entry points — the only public entry points for chat generation.
// ---------------------------------------------------------------------------

/// Entry point invoked by the Tauri command. Spawns the generation on the
/// async runtime and returns an id the frontend can correlate events with.
pub fn spawn_generation(app: AppHandle<Wry>, id: String, prompt: String) {
    turn_log::begin(&app, &id, &prompt, false);
    tauri::async_runtime::spawn(async move {
        if let Err(e) = runner::run_generation(app.clone(), id.clone(), prompt).await {
            events::emit(&app, ChatEventOut::Error { id, message: e });
        }
    });
}

/// Vision entry point: same event protocol as `spawn_generation`, but the
/// user message includes a PNG. Always routes through OpenRouter's vision
/// endpoint (currently the only vision-capable backend wired up). The
/// reply is stored in chat history alongside a synthetic user message
/// noting that an image was attached so subsequent text-only turns can
/// reference what was discussed.
pub fn spawn_vision_generation(
    app: AppHandle<Wry>,
    id: String,
    prompt: String,
    png_bytes: Vec<u8>,
) {
    turn_log::begin(&app, &id, &prompt, true);
    tauri::async_runtime::spawn(async move {
        if let Err(e) =
            vision::run_vision_generation(app.clone(), id.clone(), prompt, png_bytes).await
        {
            events::emit(&app, ChatEventOut::Error { id, message: e });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use komorebi_cloud::{AcpClient, AgentSession, Session, SessionConfig};
    use komorebi_router::ChatMessage;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "komorebi-a3-clear-{}-{name}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&root).unwrap();
            Self { root }
        }
        fn cwd(&self) -> PathBuf {
            self.root.join("cwd")
        }
        fn log(&self) -> PathBuf {
            self.root.join("agent.jsonl")
        }
        fn marker(&self) -> String {
            format!("a3-{}", self.root.file_name().unwrap().to_string_lossy())
        }
        fn fixture(&self) -> PathBuf {
            // This crate's manifest dir is src-tauri, so the spike is one up.
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../spikes/goose-local")
                .canonicalize()
                .unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn py_str(s: &str) -> String {
        serde_json::to_string(s).unwrap()
    }

    /// The upstream-reset row changes process env vars; restore every one of
    /// them even if an assertion panics so the rest of the app test binary is
    /// unaffected.
    struct EnvGuard {
        workspace: Option<OsString>,
        fake_log: Option<OsString>,
        fake_reply: Option<OsString>,
        fake_chunks: Option<OsString>,
        fake_delay: Option<OsString>,
    }

    impl EnvGuard {
        fn capture() -> Self {
            Self {
                workspace: std::env::var_os("KOMOREBI_AGENT_WORKSPACE"),
                fake_log: std::env::var_os("FAKE_ACP_LOG"),
                fake_reply: std::env::var_os("FAKE_ACP_REPLY"),
                fake_chunks: std::env::var_os("FAKE_ACP_CHUNKS"),
                fake_delay: std::env::var_os("FAKE_ACP_DELAY"),
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, old) in [
                ("KOMOREBI_AGENT_WORKSPACE", &self.workspace),
                ("FAKE_ACP_LOG", &self.fake_log),
                ("FAKE_ACP_REPLY", &self.fake_reply),
                ("FAKE_ACP_CHUNKS", &self.fake_chunks),
                ("FAKE_ACP_DELAY", &self.fake_delay),
            ] {
                match old {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    fn write_wrapper(s: &Scratch) -> PathBuf {
        fs::copy(s.fixture().join("fake-acp.py"), s.root.join("fake_acp.py")).unwrap();
        let path = s.root.join("agent.py");
        let py = format!(
            "import os, sys\nsys.path.insert(0, {})\nos.environ[\"FAKE_ACP_LOG\"] = {}\nsys.argv = [sys.argv[0]] + sys.argv[2:]\nimport fake_acp\nfake_acp.main()\n",
            py_str(&s.root.display().to_string()),
            py_str(&s.log().display().to_string()),
        );
        fs::write(&path, py).unwrap();
        path
    }

    fn command_line(s: &Scratch, wrapper: &Path) -> String {
        format!("python3   {}   \t{}", wrapper.display(), s.marker())
    }

    fn config(s: &Scratch) -> SessionConfig {
        SessionConfig {
            cwd: s.cwd(),
            env: BTreeMap::from([
                ("FAKE_ACP_REPLY".to_string(), "discarded reply".to_string()),
                ("FAKE_ACP_CHUNKS".to_string(), "2".to_string()),
                ("FAKE_ACP_DELAY".to_string(), "0.05".to_string()),
                ("FAKE_ACP_LOG".to_string(), s.log().display().to_string()),
            ]),
            persona: String::new(),
            meta: json!({}),
        }
    }

    fn proc_matches(marker: &str) -> usize {
        fs::read_dir("/proc")
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .chars()
                            .all(|c| c.is_ascii_digit())
                    })
                    .filter(|e| {
                        String::from_utf8_lossy(
                            &fs::read(e.path().join("cmdline")).unwrap_or_default(),
                        )
                        .replace('\0', " ")
                        .contains(marker)
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    async fn wait_proc(marker: &str, want: usize) {
        for _ in 0..200 {
            if proc_matches(marker) == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("process marker {marker} never became {want}");
    }

    fn log_messages(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    async fn wait_for_prompts(path: &Path, want: usize) -> Vec<Value> {
        for _ in 0..400 {
            let m = log_messages(path);
            if m.iter()
                .filter(|e| e["direction"].as_str() == Some("in"))
                .filter(|e| e["msg"]["method"].as_str() == Some("session/prompt"))
                .count()
                == want
            {
                return m;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!(
            "fixture log {} never recorded {want} prompts",
            path.display()
        );
    }

    fn count_in(m: &[Value], method: &str) -> usize {
        m.iter()
            .filter(|e| e["direction"].as_str() == Some("in"))
            .filter(|e| e["msg"]["method"].as_str() == Some(method))
            .count()
    }

    /// Given a default `ChatService` and one live ACP child installed in its
    /// agent slot with a user turn in history; and given one already-drained
    /// upstream ACP turn recorded in its own fake-acp.py JSONL; when `clear()`
    /// is called and a second upstream turn is drained; then the slot starts
    /// empty, clearing empties history, drops the live agent and its child
    /// disappears from /proc, and the fixture log grows from one to two
    /// `initialize`/`session/new`/`session/prompt` handshakes. Retained clause:
    /// clearing chat resets the upstream ACP client's shared session as well
    /// as dropping the new A3 live child; the next turn must not resume the
    /// session that held the discarded conversation. Mutation killed: deleting
    /// `komorebi_cloud::AcpClient::reset_session().await;` from
    /// `ChatService::clear()` — without it the second stream would reuse the
    /// old child and the JSONL would still show exactly one handshake.
    #[tokio::test]
    async fn default_service_has_no_live_agent_and_clear_drops_it() {
        let service = ChatService::default();
        assert!(service.agent.lock().await.is_none());
        assert!(service.history.lock().await.is_empty());

        let s = Scratch::new("clear");
        let wrapper = write_wrapper(&s);
        let cmd = command_line(&s, &wrapper);
        let session = AgentSession::spawn(&cmd, config(&s)).await.unwrap();
        wait_proc(&s.marker(), 1).await;

        service
            .history
            .lock()
            .await
            .push(ChatMessage::user("to be forgotten"));
        *service.agent.lock().await = Some(LiveAgent {
            command: cmd.clone(),
            session,
            decisions: Session::new(""),
        });
        assert!(service.agent.lock().await.is_some());

        // added row (A3): clear_resets_the_upstream_acp_session. Every
        // expected number below is counted from fake-acp.py's JSONL, not read
        // from any function under test.
        {
            let _env = EnvGuard::capture();
            let u = Scratch::new("clear-upstream-reset");
            std::env::set_var("KOMOREBI_AGENT_WORKSPACE", u.cwd());
            std::env::set_var("FAKE_ACP_LOG", u.log());
            std::env::set_var("FAKE_ACP_REPLY", "upstream reply");
            std::env::set_var("FAKE_ACP_CHUNKS", "2");
            std::env::set_var("FAKE_ACP_DELAY", "0.05");
            let upstream_wrapper = write_wrapper(&u);
            let upstream_cmd = command_line(&u, &upstream_wrapper);

            // Start from a clean shared slot; the fixture log is private.
            AcpClient::reset_session().await;
            let client = AcpClient::from_command(&upstream_cmd).unwrap();

            let (first_stream, _) = client
                .stream_chat(&[ChatMessage::user("before clear")])
                .await
                .unwrap();
            let _first: Vec<_> = first_stream.collect().await;
            let first_log = wait_for_prompts(&u.log(), 1).await;
            assert_eq!(count_in(&first_log, "initialize"), 1);
            assert_eq!(count_in(&first_log, "session/new"), 1);
            assert_eq!(count_in(&first_log, "session/prompt"), 1);

            service.clear().await;

            let (second_stream, _) = client
                .stream_chat(&[ChatMessage::user("after clear")])
                .await
                .unwrap();
            let _second: Vec<_> = second_stream.collect().await;
            let second_log = wait_for_prompts(&u.log(), 2).await;
            assert_eq!(count_in(&second_log, "initialize"), 2);
            assert_eq!(count_in(&second_log, "session/new"), 2);
            assert_eq!(count_in(&second_log, "session/prompt"), 2);

            // Leave no shared session for subsequent tests in this binary.
            AcpClient::reset_session().await;
        }

        assert!(service.agent.lock().await.is_none());
        assert!(service.history.lock().await.is_empty());
        wait_proc(&s.marker(), 0).await;
    }
}
