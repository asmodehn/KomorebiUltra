//! Reply engines: OpenRouter, the local llama.cpp model, and ACP agents.
//!
//! `stream_local` and `stream_cloud` are **model providers**: Komorebi owns
//! the turn around them (routing, tool loop, RAG). `stream_acp` is a **turn
//! engine**: the agent runs its own loop, so the runner must not wrap it in
//! [`super::tool_loop`].

use super::events::{emit, ChatEventOut};
use super::ChatService;
use crate::settings;
use futures::StreamExt;
use komorebi_cloud::{
    outbound, render, split, AcpTurnRecord, AgentSession, CloudError, OpenRouterClient, Plan,
    Session, SessionConfig, StreamEvent, TokenStream,
};
use komorebi_router::ChatMessage;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Wry};

/// What the app must do for one ACP turn. Pure: no process and no I/O.
#[derive(Debug, PartialEq)]
pub(super) enum AcpAction {
    /// The live child is still valid; send these rendered prompts in order.
    Continue(Vec<String>),
    /// A fresh child is required; spawn it with `persona`, then send these.
    Restart {
        persona: String,
        prompts: Vec<String>,
    },
}

/// The app-owned inputs of the Goose child profile. Pure data, no process.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct AgentProfile {
    pub(super) command: String,
    pub(super) persona: String,
    pub(super) cwd: PathBuf,
    pub(super) mcp_command: String,
    pub(super) mcp_args: Vec<String>,
    pub(super) provider: String,
    pub(super) model: String,
    pub(super) endpoint: String,
}

/// Render user turns as prompts: current context first, then each turn.
/// [`outbound`] drops assistant replies and tool-result system messages, so
/// a replay never duplicates what the agent already said itself.
fn render_prompts(turns: &[ChatMessage], context: &[ChatMessage]) -> Vec<String> {
    outbound(turns)
        .iter()
        .map(|m| render(&m.content, context))
        .collect()
}

/// Build the dev record for an A3 turn. The persona is installed on the
/// session once, so the wire prompt never includes its text; only the leading
/// system roles are reported to reviewers. `final_prompt` is the exact string
/// handed to the agent, which a replay can render differently from the
/// first-turn text the shared renderer would produce.
fn acp_turn_record(messages: &[ChatMessage], final_prompt: &str) -> AcpTurnRecord {
    let mut record = AcpTurnRecord::from_messages(messages, false);
    record.session_prompt_text = final_prompt.to_string();
    record
}

/// The decision for one turn, with no process attached. `live` is the
/// configured command and the A1 decision state of the current child, if any.
/// A command or persona change, or a rewritten history, forces a restart —
/// except when there is no user turn to deliver: that turn never starts a
/// process (agent-initiated turns are a later card).
pub(super) fn acp_plan(
    messages: &[ChatMessage],
    command: &str,
    live: Option<(&str, &Session)>,
) -> AcpAction {
    let view = split(messages);
    let action = match live {
        Some((live_command, decisions)) if live_command == command => {
            match decisions.plan(messages) {
                Plan::Continue { new, context } => {
                    AcpAction::Continue(render_prompts(&new, &context))
                }
                Plan::Restart {
                    persona,
                    replay,
                    context,
                } => AcpAction::Restart {
                    persona,
                    prompts: render_prompts(&replay, &context),
                },
            }
        }
        _ => AcpAction::Restart {
            persona: view.persona.to_string(),
            prompts: render_prompts(view.history, view.context),
        },
    };
    match action {
        AcpAction::Restart { prompts, .. } if prompts.is_empty() => {
            // Nothing to deliver: no turn, and therefore no child process.
            AcpAction::Continue(Vec::new())
        }
        other => other,
    }
}

/// Where Goose finds our MCP tool server. Prefer the binary next to the
/// running app (the workspace builds both); fall back to `PATH` resolution
/// performed by the agent when running from an installed layout.
fn mcp_server_command() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("komorebi-agent-tools")))
        .filter(|path| path.is_file())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "komorebi-agent-tools".to_string())
}

/// Assemble the Goose child profile from app settings and the turn's persona.
/// Provider, model and endpoint name the one local llama.cpp process; the
/// remaining values are the measured prompt/cache settings.
fn agent_profile(app: &AppHandle<Wry>, command: &str, persona: &str) -> AgentProfile {
    AgentProfile {
        command: command.to_string(),
        persona: persona.to_string(),
        cwd: settings::get_agent_workspace(app)
            .map(PathBuf::from)
            .unwrap_or_else(|| SessionConfig::default().cwd),
        mcp_command: mcp_server_command(),
        mcp_args: Vec::new(),
        provider: "openai".to_string(),
        model: "local".to_string(),
        endpoint: "http://127.0.0.1:8080".to_string(),
    }
}

/// Build the child configuration the spike measured: one local model, zero
/// builtins, and the Komorebi MCP server as the whole extension list.
pub(super) fn session_config(profile: &AgentProfile) -> SessionConfig {
    SessionConfig {
        cwd: profile.cwd.clone(),
        persona: profile.persona.clone(),
        env: std::collections::BTreeMap::from([
            ("GOOSE_PROVIDER".to_string(), profile.provider.clone()),
            ("GOOSE_MODEL".to_string(), profile.model.clone()),
            ("OPENAI_HOST".to_string(), profile.endpoint.clone()),
            (
                "OPENAI_BASE_PATH".to_string(),
                "v1/chat/completions".to_string(),
            ),
            ("OPENAI_API_KEY".to_string(), "local".to_string()),
            ("GOOSE_DISABLE_KEYRING".to_string(), "1".to_string()),
            ("GOOSE_TEMPERATURE".to_string(), "0.3".to_string()),
            ("GOOSE_DISABLE_SKILLS".to_string(), "1".to_string()),
        ]),
        meta: serde_json::json!({
            "enabledExtensions": [{
                "type": "mcp",
                "server": {
                    "name": "komorebi",
                    "command": profile.mcp_command,
                    "args": profile.mcp_args,
                    "env": [],
                }
            }]
        }),
    }
}

/// Build the bundled llama.cpp engine from the user's settings. Returns
/// the [`StubEngine`](komorebi_llm::StubEngine) when the model path is
/// not configured or the `local-llm` Cargo feature is off — in either
/// case calls into the engine return [`LlmError::NotAvailable`] which
/// the caller turns into a graceful degradation.
fn build_local_engine(app: &AppHandle<Wry>) -> Arc<dyn komorebi_llm::LlmEngine> {
    build_local_engine_at(app, settings::get_local_model_path(app))
}

/// Public re-export of [`build_local_engine`] for sibling modules
/// (currently `coach::run_text`). Sharing one builder keeps GPU-layer
/// and model-path resolution in one place.
pub(crate) fn build_local_engine_public(app: &AppHandle<Wry>) -> Arc<dyn komorebi_llm::LlmEngine> {
    build_local_engine(app)
}

/// Build a llama.cpp engine pinned to a specific GGUF path. Used by the
/// classifier path so the user can pin a smaller, faster model
/// (e.g. Llama-3.2-3B) while keeping a heavier chat model loaded.
pub(super) fn build_local_engine_at(
    app: &AppHandle<Wry>,
    model_path: Option<String>,
) -> Arc<dyn komorebi_llm::LlmEngine> {
    use komorebi_llm::{default_engine, LlmConfig};
    let mut cfg = LlmConfig::default();
    if let Some(p) = model_path {
        cfg.model_path = Some(std::path::PathBuf::from(p));
    }
    if let Some(n) = settings::get_gpu_layers(app) {
        cfg.n_gpu_layers = Some(n as i32);
    }
    default_engine(cfg)
}

pub(super) async fn stream_cloud(
    app: &AppHandle<Wry>,
    service: &ChatService,
    id: &str,
    messages: &[ChatMessage],
) -> Result<String, String> {
    let api_key = settings::get_openrouter_key(app)
        .ok_or_else(|| "OpenRouter API key is not set. Open settings and add one.".to_string())?;
    let model = settings::get_openrouter_model(app);
    let client = OpenRouterClient::new(api_key).map_err(|e| e.to_string())?;
    let stream = client
        .stream_chat(&model, messages)
        .await
        .map_err(|e| e.to_string())?;
    drain(app, service, id, stream).await
}

/// One agent turn. The agent owns its loop and its tools, so this is never
/// called from [`super::tool_loop`]: there is no Komorebi `<tool_call>` in
/// the stream to parse or execute.
pub(super) async fn stream_acp(
    app: &AppHandle<Wry>,
    service: &ChatService,
    id: &str,
    messages: &[ChatMessage],
    command: &str,
) -> Result<String, String> {
    // One lock for the whole turn: two concurrent generators cannot send
    // their prompts to the same child in an interleaved order.
    let mut slot = service.agent.lock().await;
    let action = acp_plan(
        messages,
        command,
        slot.as_ref()
            .map(|live| (live.command.as_str(), &live.decisions)),
    );

    let persona = match &action {
        AcpAction::Restart { persona, .. } => persona.clone(),
        AcpAction::Continue(_) => String::new(),
    };
    if matches!(action, AcpAction::Restart { .. }) {
        let profile = agent_profile(app, command, &persona);
        let session = AgentSession::spawn(command, session_config(&profile))
            .await
            .map_err(|e| e.to_string())?;
        // Dropping the old handle kills its child. A fresh decision state
        // has no sent turns; the replay prompts rebuild the context.
        *slot = Some(super::LiveAgent {
            command: command.to_string(),
            session,
            decisions: Session::new(persona),
        });
    }

    let prompts = match &action {
        AcpAction::Continue(p) | AcpAction::Restart { prompts: p, .. } => p.clone(),
    };
    if prompts.is_empty() {
        return Ok(String::new());
    }
    let final_prompt = prompts.last().expect("a non-empty turn has a final prompt");

    let live = slot.as_mut().expect("a session exists after the plan");
    let session = &live.session;
    let text = match deliver_prompts(
        |prompt: &str| {
            let session = &*session;
            let prompt = prompt.to_string();
            async move { session.turn(&prompt).await }
        },
        &prompts,
        || service.cancel.load(Ordering::SeqCst),
        |token| {
            emit(
                app,
                ChatEventOut::Token {
                    id: id.into(),
                    text: token,
                },
            )
        },
    )
    .await
    {
        Ok(t) => t,
        Err(e) => {
            *slot = None;
            return Err(e);
        }
    };

    // Cancellation is not an error, but a cancelled turn was not delivered:
    // leave the recorded user-only prefix unchanged. Failure above already
    // returned early, so only a completed turn reaches this commit.
    if service.cancel.load(Ordering::SeqCst) {
        return Ok(String::new());
    }
    // Only a completed turn is worth reviewing: a failure returned above and
    // cancellation returned here both leave the record absent.
    super::turn_log::record_acp(id, &acp_turn_record(messages, final_prompt));
    live.decisions.commit(messages);
    Ok(text)
}

/// Deliver one turn's ordered prompts to a session and stream only the last
/// reply into `emit`. Owns no session, history or decision state: the caller
/// supplies `start` (one token stream per prompt), the cooperative `cancelled`
/// flag and the bubble emitter. A replay `Err` fails the turn; a cancellation
/// stops it without an error, so the caller can skip A1 bookkeeping.
pub(super) async fn deliver_prompts<F, Fut, C, E>(
    mut start: F,
    prompts: &[String],
    cancelled: C,
    mut emit: E,
) -> Result<String, String>
where
    F: FnMut(&str) -> Fut,
    Fut: Future<Output = Result<TokenStream, CloudError>>,
    C: Fn() -> bool,
    E: FnMut(String),
{
    let mut final_text = String::new();
    for (index, prompt) in prompts.iter().enumerate() {
        if cancelled() {
            return Ok(String::new());
        }
        let is_final = index + 1 == prompts.len();
        let mut stream = start(prompt.as_str()).await.map_err(|e| e.to_string())?;
        let mut acc = String::new();
        while let Some(evt) = stream.next().await {
            if cancelled() {
                return Ok(String::new());
            }
            match evt {
                Ok(StreamEvent::Token(t)) if is_final => {
                    acc.push_str(&t);
                    emit(t);
                }
                Ok(StreamEvent::Token(_)) | Ok(StreamEvent::Done) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        if is_final {
            final_text = acc;
        }
    }
    Ok(final_text)
}

/// Forward a provider/agent stream to the bubble, accumulating the reply.
/// `stream_cloud` and `stream_acp` end here; `stream_local` has its own
/// event type and its own cancel handling.
async fn drain(
    app: &AppHandle<Wry>,
    service: &ChatService,
    id: &str,
    mut stream: TokenStream,
) -> Result<String, String> {
    let mut acc = String::new();
    while let Some(evt) = stream.next().await {
        if service.cancel.load(Ordering::SeqCst) {
            break;
        }
        match evt {
            Ok(StreamEvent::Token(t)) => {
                acc.push_str(&t);
                emit(
                    app,
                    ChatEventOut::Token {
                        id: id.into(),
                        text: t,
                    },
                );
            }
            Ok(StreamEvent::Done) => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(acc)
}

pub(super) async fn stream_local(
    app: &AppHandle<Wry>,
    _service: &ChatService,
    id: &str,
    messages: &[ChatMessage],
) -> Result<String, String> {
    use komorebi_llm::{LlmError, LlmEvent};

    let engine = build_local_engine(app);
    match engine.stream_chat(messages).await {
        Ok(mut stream) => {
            let mut acc = String::new();
            while let Some(evt) = stream.next().await {
                match evt {
                    Ok(LlmEvent::Token(t)) => {
                        acc.push_str(&t);
                        emit(
                            app,
                            ChatEventOut::Token {
                                id: id.into(),
                                text: t,
                            },
                        );
                    }
                    Ok(LlmEvent::Done) => break,
                    Err(e) => return Err(e.to_string()),
                }
            }
            Ok(acc)
        }
        Err(LlmError::NotAvailable) => {
            // Graceful fallback: tell the user how to proceed.
            let msg = "Local model isn't wired up yet in this build. \
                       Switch to Cloud mode in settings (Auto will still fall back to Cloud for heavy queries).";
            emit(
                app,
                ChatEventOut::Token {
                    id: id.into(),
                    text: msg.into(),
                },
            );
            Ok(msg.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use komorebi_cloud::CloudError;
    use komorebi_cloud::Session;
    use komorebi_router::ChatMessage;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::future::Ready;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    const WINDOW_LINE: &str = "- window context: available source=harness-2 at=1900 app=org.example.Viewer x=200 y=300 w=640 h=480 state=background";

    /// Given a committed reused ACP session and a later turn carrying fresh
    ///   context, leading systems, history and a late system tool result
    /// When `acp_plan` is called for that turn
    /// Then it continues the session with only the final rendered prompt,
    ///   excluding persona, replayed history and the late system message
    ///
    /// Given a conversation with a leading persona, volatile system context,
    /// assistant replies and a mid-history system tool result, and given a
    /// recorded live `(command, Session)`; when `acp_plan` is called for a
    /// first turn, a continued turn, a no-new-user turn, and for each restart
    /// trigger; then Continue carries only unsent user turns, Restart carries
    /// the full user-only replay with the new persona, and every carried
    /// prompt is freshly rendered with that call's current context. A turn
    /// with no user prompts carries no prompts; with no live child it must
    /// also request no restart, so no process can be started. Retained:
    /// assistant and system messages are never prompts; context is volatile,
    /// never stored.
    #[test]
    fn acp_plan_reuse_restart_and_silent_turns() {
        let cmd = "python3 fake-acp.py";

        let m1 = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("ctx one  \n"),
            ChatMessage::system("ctx two"),
            ChatMessage::user("u1"),
            ChatMessage::assistant("a1"),
            ChatMessage::system("tool result"),
            ChatMessage::user("u2"),
        ];
        assert_eq!(
            acp_plan(&m1, cmd, None),
            AcpAction::Restart {
                persona: "persona".into(),
                prompts: vec![
                    "ctx one\n\nctx two\n\nu1".into(),
                    "ctx one\n\nctx two\n\nu2".into(),
                ],
            }
        );

        let mut s = Session::new("persona");
        s.commit(&m1); // sent = [u1, u2]

        let m2 = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("fresh ctx"),
            ChatMessage::user("u1"),
            ChatMessage::assistant("a1 changed"),
            ChatMessage::system("tool result changed"),
            ChatMessage::user("u2"),
            ChatMessage::user("u3"),
        ];
        assert_eq!(
            acp_plan(&m2, cmd, Some((cmd, &s))),
            AcpAction::Continue(vec!["fresh ctx\n\nu3".into()])
        );

        let m3 = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("newer ctx"),
            ChatMessage::user("u1"),
            ChatMessage::assistant("x"),
            ChatMessage::user("u2"),
        ];
        assert_eq!(
            acp_plan(&m3, cmd, Some((cmd, &s))),
            AcpAction::Continue(vec![])
        );

        assert_eq!(
            acp_plan(&m2, "python3 other.py", Some((cmd, &s))),
            AcpAction::Restart {
                persona: "persona".into(),
                prompts: vec![
                    "fresh ctx\n\nu1".into(),
                    "fresh ctx\n\nu2".into(),
                    "fresh ctx\n\nu3".into(),
                ],
            }
        );

        let m4 = vec![
            ChatMessage::system("new persona"),
            ChatMessage::system("fresh ctx"),
            ChatMessage::user("u1"),
            ChatMessage::assistant("a1 changed"),
            ChatMessage::system("tool result changed"),
            ChatMessage::user("u2"),
            ChatMessage::user("u3"),
        ];
        assert_eq!(
            acp_plan(&m4, cmd, Some((cmd, &s))),
            AcpAction::Restart {
                persona: "new persona".into(),
                prompts: vec![
                    "fresh ctx\n\nu1".into(),
                    "fresh ctx\n\nu2".into(),
                    "fresh ctx\n\nu3".into(),
                ],
            }
        );

        let m5 = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("ctx"),
            ChatMessage::user("u1"),
        ];
        assert_eq!(
            acp_plan(&m5, cmd, Some((cmd, &s))),
            AcpAction::Restart {
                persona: "persona".into(),
                prompts: vec!["ctx\n\nu1".into()],
            }
        );

        let m6 = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("ctx"),
            ChatMessage::user("u1"),
            ChatMessage::user("u2-rewritten"),
        ];
        assert_eq!(
            acp_plan(&m6, cmd, Some((cmd, &s))),
            AcpAction::Restart {
                persona: "persona".into(),
                prompts: vec!["ctx\n\nu1".into(), "ctx\n\nu2-rewritten".into()],
            }
        );

        let m7 = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("ctx"),
            ChatMessage::assistant("only a reply"),
        ];
        assert_eq!(
            acp_plan(&m7, cmd, Some((cmd, &s))),
            AcpAction::Continue(vec![])
        );
        match acp_plan(&m7, cmd, None) {
            AcpAction::Continue(prompts) => assert!(prompts.is_empty()),
            AcpAction::Restart { .. } => {
                panic!("a turn with no user prompts must not start a child")
            }
        }

        // R3 row: a reused session with a late system tool result sends only
        // the final user turn, rendered with fresh leading context.
        let first_turn = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("context"),
            ChatMessage::system(WINDOW_LINE),
            ChatMessage::user("hi"),
            ChatMessage::assistant("hello"),
            ChatMessage::system("tool result"),
        ];
        let reused_messages = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("context"),
            ChatMessage::system(WINDOW_LINE),
            ChatMessage::user("hi"),
            ChatMessage::assistant("hello"),
            ChatMessage::system("tool result"),
            ChatMessage::user("again"),
        ];
        let mut reused = Session::new("persona");
        reused.commit(&first_turn);
        assert_eq!(
            acp_plan(&reused_messages, cmd, Some((cmd, &reused))),
            AcpAction::Continue(vec![format!("context\n\n{WINDOW_LINE}\n\nagain")])
        );
    }

    /// Given an `AgentProfile` carrying the measured Goose command profile;
    /// when `session_config` builds the child configuration; then its env is
    /// exactly the eight measured pairs, its session/new `_meta` is the whole
    /// explicit Komorebi MCP extension list in the measured shape with no
    /// stdio transport marker, and cwd/persona come from the profile. The
    /// profile type derives Debug, Clone and PartialEq. Retained: the profile
    /// is data only — no process is started by this test.
    #[test]
    fn session_config_pins_the_measured_goose_child_profile() {
        let profile = AgentProfile {
            command: "python3 /work/agent.py".into(),
            persona: "Be terse.".into(),
            cwd: PathBuf::from("/tmp/opencode/komorebi-session"),
            mcp_command: "/usr/bin/python3".into(),
            mcp_args: vec!["/srv/komorebi-agent-tools".into(), "--quiet".into()],
            provider: "openai".into(),
            model: "local".into(),
            endpoint: "http://127.0.0.1:8080".into(),
        };

        let cfg = session_config(&profile);
        assert_eq!(cfg.cwd, profile.cwd);
        assert_eq!(cfg.persona, profile.persona);
        assert_eq!(
            cfg.env,
            BTreeMap::from([
                ("GOOSE_PROVIDER".to_string(), "openai".to_string()),
                ("GOOSE_MODEL".to_string(), "local".to_string()),
                (
                    "OPENAI_HOST".to_string(),
                    "http://127.0.0.1:8080".to_string()
                ),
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
                        "args": ["/srv/komorebi-agent-tools", "--quiet"],
                        "env": [],
                    }
                }]
            })
        );
        assert!(cfg.meta["enabledExtensions"][0]["server"]
            .get("type")
            .is_none());
        assert!(!cfg.meta.to_string().contains("stdio"));

        let same = profile.clone();
        assert_eq!(profile, same);
        let mut different = profile.clone();
        different.model = "other".into();
        assert_ne!(profile, different);
        assert!(format!("{:?}", profile).contains("mcp_command"));
    }

    /// One prompt's scripted items. All payloads are literals supplied by the
    /// test; nothing is read from the implementation under test.
    type Script = Vec<Result<StreamEvent, CloudError>>;

    fn stream_from(script: Script) -> TokenStream {
        Box::pin(futures::stream::iter(script))
    }

    /// Records which prompts were started and which tokens reached `emit`.
    #[derive(Default)]
    struct DeliveryRecorder {
        started: Arc<Mutex<Vec<String>>>,
        emitted: Arc<Mutex<Vec<String>>>,
    }

    impl DeliveryRecorder {
        fn started(&self) -> Vec<String> {
            self.started.lock().unwrap().clone()
        }

        fn emitted(&self) -> Vec<String> {
            self.emitted.lock().unwrap().clone()
        }

        /// `start` records the prompt and hands out the next script. Exhausting
        /// the scripts panics, so an extra prompt cannot pass silently.
        fn start(
            &self,
            scripts: Vec<Script>,
        ) -> impl FnMut(&str) -> Ready<Result<TokenStream, CloudError>> {
            let started = self.started.clone();
            let scripts = Arc::new(Mutex::new(scripts.into_iter()));
            move |prompt: &str| {
                started.lock().unwrap().push(prompt.to_string());
                let script = scripts
                    .lock()
                    .unwrap()
                    .next()
                    .unwrap_or_else(|| panic!("unexpected start of prompt {prompt:?}"));
                std::future::ready(Ok::<TokenStream, CloudError>(stream_from(script)))
            }
        }

        /// Same recording behaviour as `start`, but the first scripted stream
        /// flips `flag` as its first item is produced: delivery has already
        /// begun and that stream is being consumed when cancellation becomes
        /// observable. An entry-only cancel check therefore sees `false`.
        fn start_with_cancel_flip(
            &self,
            scripts: Vec<Script>,
            flag: Arc<AtomicBool>,
        ) -> impl FnMut(&str) -> Ready<Result<TokenStream, CloudError>> {
            let started = self.started.clone();
            let scripts = Arc::new(Mutex::new(scripts.into_iter()));
            let flip_once = Arc::new(Mutex::new(Some(flag)));
            move |prompt: &str| {
                started.lock().unwrap().push(prompt.to_string());
                let script = scripts
                    .lock()
                    .unwrap()
                    .next()
                    .unwrap_or_else(|| panic!("unexpected start of prompt {prompt:?}"));
                let stream: TokenStream = match flip_once.lock().unwrap().take() {
                    Some(flag) => Box::pin(futures::stream::iter(script).inspect(move |_event| {
                        flag.store(true, Ordering::SeqCst);
                    })),
                    None => stream_from(script),
                };
                std::future::ready(Ok::<TokenStream, CloudError>(stream))
            }
        }

        fn emit(&self) -> impl FnMut(String) {
            let emitted = self.emitted.clone();
            move |token: String| emitted.lock().unwrap().push(token)
        }

        /// Records the token first, then flips the cancel flag: the token is
        /// emitted before cancellation is observable, so the row can assert
        /// that pre-flip emission survives and post-flip emission does not.
        fn emit_then_flip(&self, flag: Arc<AtomicBool>) -> impl FnMut(String) {
            let emitted = self.emitted.clone();
            move |token: String| {
                emitted.lock().unwrap().push(token);
                flag.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Given a replay prompt followed by the exact reused-session final prompt,
    ///   and a cancel flag that flips while the final stream produces its
    ///   first token
    /// When delivery runs
    /// Then cancellation is not an error, the pre-flip token is still emitted,
    ///   later tokens are dropped, replay tokens never leak, and both prompts
    ///   were started in order
    /// Retained: replay errors still fail delivery and only final tokens reach
    ///   the bubble.
    ///
    /// Delivery gate for the A3 F1 finding. Given an ordered prompt list and
    /// scripted in-memory streams, when `deliver_prompts` runs with a recorded
    /// `start`, a scripted cancel flag and a recording `emit`, then:
    ///
    /// R1 — Given prompts ["replay", "final"], a first stream
    ///   [Token("replay leaked"), Err(Acp("replay boom"))] and a second stream
    ///   that would succeed; when delivery runs uncancelled; then it returns
    ///   Err carrying "replay boom", only "replay" was started and `emit` saw
    ///   nothing, so the caller leaves the recorded user-only prefix
    ///   unchanged. Mutation killed: swallowing `Err` in non-final streams
    ///   (`while quiet.next().await.is_some() {}`) and continuing. OLD: A3 loop
    ///   swallows the error, starts "final", emits "final answer", returns Ok.
    ///   NEW: Err, one start, zero emits.
    ///   Retained: this function has no session handle and cannot restart the
    ///   child; the caller owns it.
    ///
    /// R2 — Given the same two prompts and a cancel flag that starts false and
    ///   flips to true as the first item of the non-final stream is produced;
    ///   when delivery runs; then it returns Ok("") (cancellation is not an
    ///   error), "final" is never started and `emit` is empty. The caller, not
    ///   this function, checks the same flag before recording A1 decisions.
    ///   Mutation killed: replay streams that do not consult the cancel flag,
    ///   and an entry-only cancellation check (the flag is false at entry).
    ///   OLD: replay drain ignores cancel, starts "final"; old drain then
    ///   returns Ok("") so only the start/emit assertions catch it. NEW:
    ///   Ok(""), no later start, no token. Retained: no later prompt starts,
    ///   no token is emitted, and the caller owns the session.
    ///
    /// R3 — Given three prompts with two replay streams carrying tokens
    ///   "r1-a", "r1-b", "r2-a" and a final stream "f-a", "f-b"; when all
    ///   succeed uncancelled; then the return is "f-af-b", all three prompts
    ///   were started in order, and `emit` saw exactly ["f-a", "f-b"].
    ///   Mutation killed: emitting replay tokens, returning replay text, or
    ///   skipping a replay prompt. OLD: A3 already passes. NEW: must not
    ///   regress. Retained: non-final replies are consumed silently; only the
    ///   final reply reaches the bubble, in order.
    ///
    /// R4 — Given ["replay", "final"], a silent replay stream and a final
    ///   stream [Token("partial "), Err(Acp("final boom")), Token("never
    ///   emitted")]; when delivery runs uncancelled; then it returns Err
    ///   carrying "final boom", both prompts were started, and `emit` saw
    ///   exactly ["partial "] — the partial text was emitted but is not
    ///   returned. Mutation killed: returning accumulated final text after an
    ///   error, or leaking replay tokens. OLD: A3 passes. NEW: must not
    ///   regress.
    ///
    /// R5 — Given one prompt ["final"] whose stream yields the empty token
    ///   "", then "dropped", then "never"; when `emit` flips the cancel flag
    ///   after recording that first token; then delivery returns Ok(""), the
    ///   pre-flip token is still present in `emit`, and neither "dropped" nor
    ///   "never" reaches `emit`. The empty literal is deliberate: it makes
    ///   "pre-flip emission survives" non-vacuous while keeping the required
    ///   Ok("") return, without assuming whether the implementation zeroes
    ///   accumulated text on cancel. Mutation killed: ignoring cancel on the
    ///   final stream, an entry-only check, or turning cancel into an error.
    ///   OLD: A3's drain checks per event and passes. NEW: must not regress.
    ///   Retained: cancellation on a single-prompt stream is not an error.
    ///
    /// R6 — Given one prompt ["only"] with tokens "s1", "s2"; when delivered
    ///   uncancelled; then exactly "only" is started, the return is "s1s2"
    ///   and `emit` saw ["s1", "s2"] (cancellation on that same single stream
    ///   is row R5). Mutation killed: treating index 0 as replay, which emits
    ///   nothing and returns Ok(""). OLD: A3 passes. NEW: must not regress.
    ///
    /// R7 — Given prompts ["replay", REUSED_PROMPT] and a cancel flag that
    ///   flips as the final stream's first token is emitted; when delivery
    ///   runs; then it returns Ok(""), both prompts were started in order,
    ///   and `emit` saw exactly [""] — the pre-flip token survives, the
    ///   replay token is still silent, and no later token is emitted.
    ///   Mutation killed: ignoring cancel on the final stream, an entry-only
    ///   check, or turning cancel into an error.
    #[tokio::test]
    async fn deliver_prompts_replay_errors_cancellation_and_final_text() {
        // R1 — replay stream error stops the turn.
        {
            let rec = DeliveryRecorder::default();
            let prompts = vec!["replay".to_string(), "final".to_string()];
            let start = rec.start(vec![
                vec![
                    Ok(StreamEvent::Token("replay leaked".into())),
                    Err(CloudError::Acp("replay boom".into())),
                ],
                vec![
                    Ok(StreamEvent::Token("final answer".into())),
                    Ok(StreamEvent::Done),
                ],
            ]);
            let emit = rec.emit();
            let result = deliver_prompts(start, &prompts, || false, emit).await;
            match result {
                Err(msg) => assert!(
                    msg.contains("replay boom"),
                    "error must carry the replay failure literal, got {msg:?}"
                ),
                Ok(text) => panic!("replay stream error must fail delivery, got {text:?}"),
            }
            assert_eq!(rec.started(), vec!["replay".to_string()]);
            assert!(rec.emitted().is_empty(), "no replay token may reach emit");
        }

        // R2 — cancellation during the non-final stream is Ok(""), not Err.
        {
            let rec = DeliveryRecorder::default();
            let prompts = vec!["replay".to_string(), "final".to_string()];
            let flag = Arc::new(AtomicBool::new(false));
            let start = rec.start_with_cancel_flip(
                vec![
                    vec![
                        Ok(StreamEvent::Token("silent a".into())),
                        Ok(StreamEvent::Token("silent b".into())),
                        Ok(StreamEvent::Done),
                    ],
                    vec![
                        Ok(StreamEvent::Token("final answer".into())),
                        Ok(StreamEvent::Done),
                    ],
                ],
                flag.clone(),
            );
            let cancelled = {
                let flag = flag.clone();
                move || flag.load(Ordering::SeqCst)
            };
            let emit = rec.emit();
            let result = deliver_prompts(start, &prompts, cancelled, emit).await;
            assert_eq!(
                result.expect("cancellation is not an error"),
                "".to_string()
            );
            assert!(
                !rec.started().iter().any(|p| p == "final"),
                "no later prompt may start after cancellation: {:?}",
                rec.started()
            );
            assert!(rec.emitted().is_empty(), "no token may be emitted");
            assert!(
                flag.load(Ordering::SeqCst),
                "fixture must flip cancellation while the replay stream is consumed"
            );
        }

        // R3 — all prompts succeed: only the final reply is visible.
        {
            let rec = DeliveryRecorder::default();
            let prompts = vec![
                "replay one".to_string(),
                "replay two".to_string(),
                "final".to_string(),
            ];
            let start = rec.start(vec![
                vec![
                    Ok(StreamEvent::Token("r1-a".into())),
                    Ok(StreamEvent::Token("r1-b".into())),
                    Ok(StreamEvent::Done),
                ],
                vec![Ok(StreamEvent::Token("r2-a".into())), Ok(StreamEvent::Done)],
                vec![
                    Ok(StreamEvent::Token("f-a".into())),
                    Ok(StreamEvent::Token("f-b".into())),
                    Ok(StreamEvent::Done),
                ],
            ]);
            let emit = rec.emit();
            let result = deliver_prompts(start, &prompts, || false, emit).await;
            assert_eq!(
                result.expect("no cancellation in this row"),
                "f-af-b".to_string()
            );
            assert_eq!(rec.started(), prompts);
            assert_eq!(rec.emitted(), vec!["f-a".to_string(), "f-b".to_string()]);
        }

        // R4 — final stream error: partial text emitted, not returned.
        {
            let rec = DeliveryRecorder::default();
            let prompts = vec!["replay".to_string(), "final".to_string()];
            let start = rec.start(vec![
                vec![
                    Ok(StreamEvent::Token("replay must stay silent".into())),
                    Ok(StreamEvent::Done),
                ],
                vec![
                    Ok(StreamEvent::Token("partial ".into())),
                    Err(CloudError::Acp("final boom".into())),
                    Ok(StreamEvent::Token("never emitted".into())),
                ],
            ]);
            let emit = rec.emit();
            let result = deliver_prompts(start, &prompts, || false, emit).await;
            match result {
                Err(msg) => assert!(
                    msg.contains("final boom"),
                    "error must carry the final failure literal, got {msg:?}"
                ),
                Ok(text) => panic!("final stream error must not return partial text: {text:?}"),
            }
            assert_eq!(
                rec.started(),
                vec!["replay".to_string(), "final".to_string()]
            );
            assert_eq!(rec.emitted(), vec!["partial ".to_string()]);
        }

        // R5 — cancellation flips mid-final-stream, after the first token.
        {
            let rec = DeliveryRecorder::default();
            let prompts = vec!["final".to_string()];
            let flag = Arc::new(AtomicBool::new(false));
            let start = rec.start(vec![vec![
                Ok(StreamEvent::Token("".into())),
                Ok(StreamEvent::Token("dropped".into())),
                Ok(StreamEvent::Token("never".into())),
                Ok(StreamEvent::Done),
            ]]);
            let cancelled = {
                let flag = flag.clone();
                move || flag.load(Ordering::SeqCst)
            };
            let emit = rec.emit_then_flip(flag.clone());
            let result = deliver_prompts(start, &prompts, cancelled, emit).await;
            assert_eq!(
                result.expect("cancellation is not an error"),
                "".to_string()
            );
            assert_eq!(
                rec.emitted(),
                vec!["".to_string()],
                "the token emitted before the flip must remain emitted"
            );
            assert!(
                !rec.emitted().iter().any(|t| t == "dropped"),
                "no token may be emitted after cancellation"
            );
            assert!(
                flag.load(Ordering::SeqCst),
                "fixture must flip cancellation during the final stream"
            );
        }

        // R6 — retained single-prompt turn.
        {
            let rec = DeliveryRecorder::default();
            let prompts = vec!["only".to_string()];
            let start = rec.start(vec![vec![
                Ok(StreamEvent::Token("s1".into())),
                Ok(StreamEvent::Token("s2".into())),
                Ok(StreamEvent::Done),
            ]]);
            let emit = rec.emit();
            let result = deliver_prompts(start, &prompts, || false, emit).await;
            assert_eq!(
                result.expect("single prompt must be delivered"),
                "s1s2".to_string()
            );
            assert_eq!(rec.started(), vec!["only".to_string()]);
            assert_eq!(rec.emitted(), vec!["s1".to_string(), "s2".to_string()]);
        }

        // R7 — cancellation on the final reused-session prompt.
        {
            let rec = DeliveryRecorder::default();
            let final_prompt = format!("context\n\n{WINDOW_LINE}\n\nagain");
            let prompts = vec!["replay".to_string(), final_prompt.clone()];
            let flag = Arc::new(AtomicBool::new(false));
            let start = rec.start(vec![
                vec![
                    Ok(StreamEvent::Token("replay leaked".into())),
                    Ok(StreamEvent::Done),
                ],
                vec![
                    Ok(StreamEvent::Token("".into())),
                    Ok(StreamEvent::Token("dropped".into())),
                    Ok(StreamEvent::Token("never".into())),
                    Ok(StreamEvent::Done),
                ],
            ]);
            let cancelled = {
                let flag = flag.clone();
                move || flag.load(Ordering::SeqCst)
            };
            let emit = rec.emit_then_flip(flag.clone());
            let result = deliver_prompts(start, &prompts, cancelled, emit).await;
            assert_eq!(
                result.expect("cancellation is not an error"),
                "".to_string()
            );
            assert_eq!(rec.started(), prompts);
            assert_eq!(
                rec.emitted(),
                vec!["".to_string()],
                "the token emitted before the flip must remain emitted"
            );
            assert!(
                !rec.emitted().iter().any(|t| t == "replay leaked"),
                "no replay token may reach emit"
            );
            assert!(
                !rec.emitted().iter().any(|t| t == "dropped"),
                "no token may be emitted after cancellation"
            );
            assert!(
                flag.load(Ordering::SeqCst),
                "fixture must flip cancellation during the final stream"
            );
        }
    }
}
