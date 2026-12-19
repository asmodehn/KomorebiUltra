//! Persistent ACP session actor for Goose. Dark: no app code calls it in A2.
//! One child, one handshake, N turns. The actor owns the pipes; the handle
//! owns a command channel and kills the child when the last handle is dropped.

use crate::{CloudError, StreamEvent, TokenStream};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

const PERSONA_METHOD: &str = "_goose/unstable/session/system-prompt/set";
const PERSONA_TIMEOUT: Duration = Duration::from_secs(2);
const RESYNC_TIMEOUT: Duration = Duration::from_secs(2);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::SeqCst)
}

/// What the caller supplies when opening a session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub persona: String,
    pub meta: Value,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            cwd: super::workspace(),
            env: BTreeMap::new(),
            persona: String::new(),
            meta: Value::Null,
        }
    }
}

type Sink = mpsc::UnboundedSender<Result<StreamEvent, CloudError>>;

enum SessionCmd {
    Prompt {
        id: u64,
        text: String,
        sink: Sink,
    },
    Cancel,
    /// The consumer dropped the token stream for `id`; cancel and drain.
    DropCancel {
        id: u64,
    },
    Shutdown,
}

/// A handle to one live ACP session. Dropping it shuts the actor down, and
/// the child dies with it (`kill_on_drop`).
pub struct AgentSession {
    cwd: PathBuf,
    persona: String,
    cmd: mpsc::UnboundedSender<SessionCmd>,
}

impl Drop for AgentSession {
    fn drop(&mut self) {
        let _ = self.cmd.send(SessionCmd::Shutdown);
    }
}

impl AgentSession {
    /// Start one agent, complete the ACP handshake once, and return a handle.
    pub async fn spawn(command: &str, config: SessionConfig) -> Result<Self, CloudError> {
        let (program, args) = super::resolve_command(command)?;
        fs::create_dir_all(&config.cwd).map_err(|e| {
            CloudError::Acp(format!(
                "cannot create the agent workspace {}: {e}",
                config.cwd.display()
            ))
        })?;

        let mut child = Command::new(&program)
            .args(&args)
            .current_dir(&config.cwd)
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Diagnostics never share the protocol pipe and can never fill a
            // stuck buffer.
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| CloudError::Acp(format!("failed to start {}: {e}", program.display())))?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut lines = BufReader::new(stdout).lines();

        let init_id = next_id();
        super::write_msg(
            &mut stdin,
            &super::request(
                init_id,
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false
                    }
                }),
            ),
        )
        .await?;
        wait_reply(&mut stdin, &mut lines, init_id).await?;

        let new_id = next_id();
        let mut params = json!({
            "cwd": config.cwd.to_string_lossy(),
            "mcpServers": []
        });
        if config.meta.is_object() {
            params["_meta"] = config.meta.clone();
        }
        super::write_msg(&mut stdin, &super::request(new_id, "session/new", params)).await?;
        let reply = wait_reply(&mut stdin, &mut lines, new_id).await?;
        let session_id = reply["result"]["sessionId"]
            .as_str()
            .ok_or_else(|| CloudError::Acp("session/new returned no sessionId".into()))?
            .to_string();

        if !config.persona.is_empty() {
            let persona_id = next_id();
            super::write_msg(
                &mut stdin,
                &super::request(
                    persona_id,
                    PERSONA_METHOD,
                    json!({
                        "sessionId": session_id,
                        "mode": "set",
                        "text": config.persona,
                    }),
                ),
            )
            .await?;
            // Goose installs the persona here; other agents may reject or
            // ignore the extension. Neither may stall the session.
            match tokio::time::timeout(
                PERSONA_TIMEOUT,
                wait_reply(&mut stdin, &mut lines, persona_id),
            )
            .await
            {
                Ok(Ok(_)) | Ok(Err(_)) | Err(_) => {}
            }
        }

        let (cmd, rx) = mpsc::unbounded_channel();
        tokio::spawn(run_session(child, stdin, lines, session_id, rx));
        Ok(Self {
            cwd: config.cwd,
            persona: config.persona,
            cmd,
        })
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn persona(&self) -> &str {
        &self.persona
    }

    /// Send one prompt on this session and stream its reply.
    pub async fn turn(&self, text: &str) -> Result<TokenStream, CloudError> {
        let id = next_id();
        let (sink, mut rx) = mpsc::unbounded_channel();
        self.cmd
            .send(SessionCmd::Prompt {
                id,
                text: text.to_string(),
                sink,
            })
            .map_err(|_| CloudError::Acp("agent session closed".into()))?;
        let cmd = self.cmd.clone();
        struct Guard {
            id: u64,
            done: bool,
            cmd: mpsc::UnboundedSender<SessionCmd>,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                if !self.done {
                    let _ = self.cmd.send(SessionCmd::DropCancel { id: self.id });
                }
            }
        }
        let guard = Guard {
            id,
            done: false,
            cmd,
        };
        Ok(Box::pin(async_stream::stream! {
            let mut guard = guard;
            while let Some(evt) = rx.recv().await {
                let terminal = matches!(evt, Ok(StreamEvent::Done) | Err(_));
                yield evt;
                if terminal {
                    guard.done = true;
                    break;
                }
            }
            guard.done = true;
        }))
    }

    /// Cancel the active turn without disturbing the session.
    pub async fn cancel(&self) -> Result<(), CloudError> {
        self.cmd
            .send(SessionCmd::Cancel)
            .map_err(|_| CloudError::Acp("agent session closed".into()))
    }
}

/// Read until the reply to `id`. Agent-originated requests are answered with
/// the retained upstream policy; notifications are ignored.
async fn wait_reply(
    stdin: &mut super::Stdin,
    lines: &mut super::StdoutLines,
    id: u64,
) -> Result<Value, CloudError> {
    loop {
        let msg = super::parse(super::next_line(lines).await?);
        let Some(msg) = msg else { continue };
        if let Some(reply) = super::agent_request(&msg) {
            super::write_msg(stdin, &reply).await?;
            continue;
        }
        if msg.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(err) = msg.get("error") {
            let text = err["message"].as_str().unwrap_or("unknown error");
            return Err(CloudError::Acp(text.to_string()));
        }
        return Ok(msg);
    }
}

/// Owns one child. Turns are serialised; tokens go to the active stream
/// until its prompt is answered or cancelled.
async fn run_session(
    mut child: Child,
    mut stdin: super::Stdin,
    mut lines: super::StdoutLines,
    session_id: String,
    mut rx: mpsc::UnboundedReceiver<SessionCmd>,
) {
    let mut active: Option<(u64, Option<Sink>)> = None;
    let mut draining_deadline: Option<tokio::time::Instant> = None;
    let mut pending: Option<(u64, String, Sink)> = None;
    let mut dead = false;

    async fn start_prompt(
        stdin: &mut super::Stdin,
        session_id: &str,
        id: u64,
        text: String,
        sink: Sink,
    ) -> Result<(u64, Option<Sink>), (Sink, CloudError)> {
        let req = super::request(
            id,
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": text }]
            }),
        );
        match super::write_msg(stdin, &req).await {
            Ok(()) => Ok((id, Some(sink))),
            Err(e) => Err((sink, e)),
        }
    }

    loop {
        let drain_sleep = async {
            if let Some(deadline) = draining_deadline {
                tokio::time::sleep_until(deadline).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = drain_sleep, if draining_deadline.is_some() => {
                // The agent did not answer the cancelled prompt in time.
                dead = true;
                if let Some((_, Some(sink))) = active.take() {
                    let _ = sink.send(Err(CloudError::Acp(
                        "agent session did not resync after cancel".into(),
                    )));
                }
                draining_deadline = None;
                if let Some((_, _, sink)) = pending.take() {
                    let _ = sink.send(Err(CloudError::Acp("agent session did not resync after cancel".into())));
                }
            }
            cmd = rx.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    SessionCmd::Prompt { id, text, sink } => {
                        if dead {
                            let _ = sink.send(Err(CloudError::Acp("agent session is not reusable after cancel".into())));
                            continue;
                        }
                        if draining_deadline.is_some() {
                            if pending.is_some() {
                                let _ = sink.send(Err(CloudError::Acp("agent session already has a pending turn".into())));
                                continue;
                            }
                            pending = Some((id, text, sink));
                            continue;
                        }
                        if active.is_some() {
                            let _ = sink.send(Err(CloudError::Acp("agent session already has an active turn".into())));
                            continue;
                        }
                        match start_prompt(&mut stdin, &session_id, id, text, sink).await {
                            Ok(a) => active = Some(a),
                            Err((sink, e)) => { let _ = sink.send(Err(e)); }
                        }
                    }
                    SessionCmd::Cancel => {
                        let req = super::request(
                            next_id(),
                            "session/cancel",
                            json!({ "sessionId": session_id }),
                        );
                        let _ = super::write_msg(&mut stdin, &req).await;
                        if active.as_ref().is_some() && draining_deadline.is_none() {
                            draining_deadline = Some(tokio::time::Instant::now() + RESYNC_TIMEOUT);
                        }
                    }
                    SessionCmd::DropCancel { id } => {
                        if pending.as_ref().is_some_and(|(p, _, _)| *p == id) {
                            pending = None;
                            continue;
                        }
                        if active.as_ref().is_some_and(|(a, _)| *a == id) && draining_deadline.is_none() {
                            let req = super::request(
                                next_id(),
                                "session/cancel",
                                json!({ "sessionId": session_id }),
                            );
                            let _ = super::write_msg(&mut stdin, &req).await;
                            if let Some((_, sink)) = active.as_mut() {
                                *sink = None; // consumer is gone; drain silently
                            }
                            draining_deadline = Some(tokio::time::Instant::now() + RESYNC_TIMEOUT);
                        }
                    }
                    SessionCmd::Shutdown => break,
                }
            }
            line = lines.next_line() => {
                let line = match line {
                    Ok(Some(line)) => line,
                    Ok(None) => break,
                    Err(_) => break,
                };
                let Some(msg) = super::parse(line) else { continue };
                if let Some(reply) = super::agent_request(&msg) {
                    let _ = super::write_msg(&mut stdin, &reply).await;
                    continue;
                }
                if msg.get("method").and_then(Value::as_str) == Some("session/update")
                    && msg.get("id").is_none()
                {
                    if draining_deadline.is_none() {
                        if let Some((_, Some(sink))) = active.as_ref() {
                            let update = &msg["params"]["update"];
                            if update["sessionUpdate"] == "agent_message_chunk"
                                && update["content"]["type"] == "text"
                            {
                                let text = update["content"]["text"].as_str().unwrap_or_default();
                                if !text.is_empty() {
                                    let _ = sink.send(Ok(StreamEvent::Token(text.to_string())));
                                }
                            }
                        }
                    }
                    continue;
                }
                let Some(id) = msg.get("id").and_then(Value::as_u64) else { continue };
                if active.as_ref().is_some_and(|(a, _)| *a == id) {
                    let Some((_, sink)) = active.take() else { continue };
                    if draining_deadline.is_some() {
                        // Cancelled prompt finally answered: session is usable again.
                        draining_deadline = None;
                        if let Some(sink) = sink {
                            if let Some(err) = msg.get("error") {
                                let text = err["message"].as_str().unwrap_or("unknown error");
                                let _ = sink.send(Err(CloudError::Acp(text.to_string())));
                            } else {
                                let _ = sink.send(Ok(StreamEvent::Done));
                            }
                        }
                        if let Some((pid, text, psink)) = pending.take() {
                            if dead || psink.is_closed() {
                                if !dead {
                                    // Consumer dropped the queued prompt while draining.
                                }
                                if dead {
                                    let _ = psink.send(Err(CloudError::Acp("agent session is not reusable after cancel".into())));
                                }
                            } else {
                                match start_prompt(&mut stdin, &session_id, pid, text, psink).await {
                                    Ok(a) => active = Some(a),
                                    Err((psink, e)) => { let _ = psink.send(Err(e)); }
                                }
                            }
                        }
                        // Drained.
                        continue;
                    }
                    if let Some(sink) = sink {
                        if let Some(err) = msg.get("error") {
                            let text = err["message"].as_str().unwrap_or("unknown error");
                            let _ = sink.send(Err(CloudError::Acp(text.to_string())));
                        } else {
                            let _ = sink.send(Ok(StreamEvent::Done));
                        }
                    }
                }
            }
        }
    }
    if let Some((_, Some(sink))) = active.take() {
        let _ = sink.send(Err(CloudError::Acp("agent session closed".into())));
    }
    if let Some((_, _, sink)) = pending.take() {
        let _ = sink.send(Err(CloudError::Acp("agent session closed".into())));
    }
    let _ = child.kill().await;
}

#[cfg(test)]
// Process-wide env fixtures are serialized by a std mutex across these async
// tests; the lock is confined to the fixture and never held in production.
#[allow(clippy::await_holding_lock)]
mod tests {
    use super::*;
    use crate::{CloudError, StreamEvent, TokenStream};
    use futures::StreamExt;
    use komorebi_router::{ChatMessage, Role};
    use serde_json::{json, Value};
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const WINDOW_LINE: &str = "- window context: available source=harness-2 at=1900 app=org.example.Viewer x=200 y=300 w=640 h=480 state=background";
    const REUSED_PROMPT: &str = "context\n\n- window context: available source=harness-2 at=1900 app=org.example.Viewer x=200 y=300 w=640 h=480 state=background\n\nagain";

    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir()
                .join(format!("komorebi-a2-{}-{name}-{nanos}", std::process::id()));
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
            format!("a2-{}", self.root.file_name().unwrap().to_string_lossy())
        }
        fn home_agent(&self) -> PathBuf {
            self.root
                .join("home")
                .join(".local/bin")
                .join("a2-home-agent")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// Every added test takes TEST_ENV_LOCK and captures all env vars any
    /// added test mutates. `cargo test` runs unit tests in parallel threads:
    /// without one global lock, a test that swaps PATH/HOME for the resolver
    /// row would make T2–T8's bare `python3` lookup flaky, and a test that
    /// changes FAKE_ACP_* would leak scripted values into another test's
    /// child. Lock first, capture second, restore on drop.
    struct EnvGuard {
        path: Option<OsString>,
        home: Option<OsString>,
        workspace: Option<OsString>,
        fake_log: Option<OsString>,
        fake_reply: Option<OsString>,
        fake_chunks: Option<OsString>,
        fake_delay: Option<OsString>,
    }

    impl EnvGuard {
        fn capture() -> Self {
            Self {
                path: std::env::var_os("PATH"),
                home: std::env::var_os("HOME"),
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
                ("PATH", &self.path),
                ("HOME", &self.home),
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

    fn py_str(s: &str) -> String {
        serde_json::to_string(s).unwrap()
    }

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../spikes/goose-local")
            .canonicalize()
            .unwrap()
    }

    #[derive(Clone)]
    struct ScriptedReply {
        text: String,
        chunks: usize,
        delay: f64,
    }

    #[derive(Default)]
    struct WrapperOpts {
        non_goose: bool,
        noisy: bool,
        requests: bool,
        replies: Vec<ScriptedReply>,
    }

    /// Reuses the committed fake-acp.py verbatim. The temp wrapper only pins
    /// FAKE_ACP_LOG into a private temp dir, writes the child's real cwd to
    /// `child-cwd.txt`, and optionally injects stderr diagnostics, agent-
    /// originated requests, or a never-answered persona override. No protocol
    /// answer is mocked.
    fn write_wrapper(s: &Scratch, opts: WrapperOpts) -> PathBuf {
        let path = s.root.join("agent.py");
        fs::copy(
            fixture_dir().join("fake-acp.py"),
            s.root.join("fake_acp.py"),
        )
        .unwrap();
        let mut py = format!(
            "import os, sys\nsys.path.insert(0, {})\nos.environ[\"FAKE_ACP_LOG\"] = {}\nsys.argv = [sys.argv[0]] + sys.argv[2:]\n",
            py_str(&s.root.display().to_string()),
            py_str(&s.log().display().to_string()),
        );
        py.push_str("open(\"child-cwd.txt\", \"w\").write(os.getcwd() + \"\\n\")\n");
        if opts.noisy {
            py.push_str("sys.stderr.write(\"diagnostic from fixture\\n\"); sys.stderr.flush()\n");
            let leak = json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"update": {"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "STDERR-LEAK"}}}
            })
            .to_string();
            py.push_str(&format!(
                "sys.stderr.write({}); sys.stderr.flush()\n",
                py_str(&format!("{leak}\n"))
            ));
        }
        if opts.requests {
            py.push_str(r#"
import fake_acp
_orig_update = fake_acp.update
_sent = []
def update(session, text):
    if not _sent:
        _sent.append(1)
        fake_acp.send({"jsonrpc":"2.0","id":9101,"method":"session/request_permission","params":{"options":[{"optionId":"allow","kind":"allow_once"},{"optionId":"deny","kind":"reject_once"}]}})
        fake_acp.send({"jsonrpc":"2.0","id":9102,"method":"fs/read_text_file","params":{}})
    return _orig_update(session, text)
fake_acp.update = update
"#);
        }
        if opts.non_goose {
            py.push_str(
                r#"
import fake_acp
_orig_handle = fake_acp.handle
def handle(msg):
    if msg.get("method") == "_goose/unstable/session/system-prompt/set":
        return True
    return _orig_handle(msg)
fake_acp.handle = handle
"#,
            );
        }
        if !opts.replies.is_empty() {
            let rows: Vec<Value> = opts
                .replies
                .iter()
                .map(|r| {
                    json!({
                        "text": r.text.clone(),
                        "chunks": r.chunks,
                        "delay": r.delay,
                    })
                })
                .collect();
            let rows_json = serde_json::to_string(&rows).unwrap();
            py.push_str(&format!(
                r#"
import fake_acp, json
_rows = iter(json.loads({}))
_orig_handle_scripted = fake_acp.handle
def handle_scripted(msg):
    if msg.get("method") == "session/prompt":
        try:
            _row = next(_rows)
            fake_acp.REPLY = _row["text"]
            fake_acp.CHUNKS = int(_row["chunks"])
            fake_acp.DELAY = float(_row["delay"])
        except StopIteration:
            pass
    return _orig_handle_scripted(msg)
fake_acp.handle = handle_scripted
"#,
                py_str(&rows_json)
            ));
        }
        py.push_str("import fake_acp\nfake_acp.main()\n");
        fs::write(&path, py).unwrap();
        path
    }

    fn command_line(s: &Scratch, wrapper: &Path) -> String {
        format!("python3   {}   \t{}", wrapper.display(), s.marker())
    }

    fn config(
        s: &Scratch,
        reply: &str,
        chunks: usize,
        persona: &str,
        meta: Value,
    ) -> SessionConfig {
        SessionConfig {
            cwd: s.cwd(),
            env: BTreeMap::from([
                ("FAKE_ACP_REPLY".to_string(), reply.to_string()),
                ("FAKE_ACP_CHUNKS".to_string(), chunks.to_string()),
                ("FAKE_ACP_DELAY".to_string(), "0.05".to_string()),
                ("FAKE_ACP_LOG".to_string(), s.log().display().to_string()),
            ]),
            persona: persona.to_string(),
            meta,
        }
    }

    fn messages(log: &Path) -> Vec<Value> {
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    async fn wait_for(log: &Path, pred: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        for _ in 0..400 {
            let m = messages(log);
            if pred(&m) {
                return m;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("fixture log {} never satisfied predicate", log.display());
    }

    fn select<'a>(m: &'a [Value], direction: &str, method: &str) -> Vec<&'a Value> {
        m.iter()
            .filter(|e| e["direction"].as_str() == Some(direction))
            .filter(|e| e["msg"]["method"].as_str() == Some(method))
            .map(|e| &e["msg"])
            .collect()
    }

    fn session_id_from_log(m: &[Value]) -> String {
        session_ids_from_log(m)[0].clone()
    }

    fn session_ids_from_log(m: &[Value]) -> Vec<String> {
        // Pair the nth session/new request with the nth matching reply: ids
        // can repeat across reset sessions, so a plain find() would alias the
        // first session's id.
        let wanted: Vec<Value> = select(m, "in", "session/new")
            .iter()
            .map(|new| new["id"].clone())
            .collect();
        let mut answers = m
            .iter()
            .filter(|e| e["direction"].as_str() == Some("out") && wanted.contains(&e["msg"]["id"]));
        wanted
            .iter()
            .filter_map(|id| answers.find(|e| &e["msg"]["id"] == id))
            .map(|e| {
                e["msg"]["result"]["sessionId"]
                    .as_str()
                    .expect("fixture answered session/new")
                    .to_string()
            })
            .collect()
    }

    fn prompt_indices(m: &[Value]) -> Vec<usize> {
        m.iter()
            .enumerate()
            .filter(|(_, e)| {
                e["direction"].as_str() == Some("in")
                    && e["msg"]["method"].as_str() == Some("session/prompt")
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn updates_between(m: &[Value], from: usize, to: usize) -> Vec<String> {
        m.get(from + 1..to)
            .unwrap_or_default()
            .iter()
            .filter(|e| e["direction"].as_str() == Some("out"))
            .filter(|e| e["msg"]["method"].as_str() == Some("session/update"))
            .filter(|e| e["msg"]["params"]["update"]["sessionUpdate"] == "agent_message_chunk")
            .filter_map(|e| {
                e["msg"]["params"]["update"]["content"]["text"]
                    .as_str()
                    .map(str::to_string)
            })
            .collect()
    }

    fn update_texts(m: &[Value]) -> Vec<String> {
        updates_between(m, 0, m.len())
    }

    async fn first_token(stream: &mut TokenStream) -> Result<StreamEvent, CloudError> {
        tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("fixture did not stream a first token within 2s")
            .expect("fixture stream ended before a first token")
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

    async fn wait_for_proc(marker: &str, want: usize) {
        for _ in 0..200 {
            if proc_matches(marker) == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("process marker {marker} count never became {want}");
    }

    async fn collect(stream: TokenStream) -> Vec<Result<StreamEvent, CloudError>> {
        Box::pin(stream).collect().await
    }

    fn token_texts(events: &[Result<StreamEvent, CloudError>]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::Token(t)) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }
    /// Given a bare command line with repeated whitespace, a config whose cwd is
    /// absent, a child env key FAKE_ACP_REPLY, and two same-named wrappers on PATH
    /// and in ~/.local/bin; when spawn runs, a turn runs, empty/missing commands
    /// are passed to spawn, and the same bare name is spawned again; then one child
    /// runs in the configured cwd (proved by child-cwd.txt), cwd() exposes it, the
    /// shared resolver keeps splitting/error/fallback and PATH precedence, config
    /// env reaches the child, and the PATH wrapper's distinct reply is observed.
    /// Retained: upstream resolver contract.
    #[tokio::test]
    async fn spawn_creates_cwd_and_runs_one_child_from_shared_resolver() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("spawn");
        assert!(!s.cwd().exists());
        let wrapper = write_wrapper(&s, WrapperOpts::default());
        let cmd = command_line(&s, &wrapper);

        let session = AgentSession::spawn(&cmd, config(&s, "env reached child", 2, "", json!({})))
            .await
            .unwrap();

        assert!(s.cwd().is_dir());
        assert_eq!(session.cwd(), s.cwd().as_path());
        let cwd_evidence = s.cwd().join("child-cwd.txt");
        assert!(cwd_evidence.is_file(), "child must record its real cwd");
        assert_eq!(
            fs::read_to_string(&cwd_evidence)
                .unwrap()
                .trim_end_matches('\n'),
            s.cwd().to_string_lossy().as_ref()
        );
        wait_for_proc(&s.marker(), 1).await;

        let events = collect(session.turn("first").await.unwrap()).await;
        assert_eq!(token_texts(&events).join(""), "env reached child");
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
        wait_for_proc(&s.marker(), 1).await; // still exactly one child after a turn

        let err = match AgentSession::spawn("   ", config(&s, "", 1, "", json!({}))).await {
            Ok(_) => panic!("empty command must fail"),
            Err(e) => e,
        };
        assert_eq!(err.to_string(), "acp agent: agent command is empty");

        let err = match AgentSession::spawn("a2-no-such-agent-a2", config(&s, "", 1, "", json!({})))
            .await
        {
            Ok(_) => panic!("missing command must fail"),
            Err(e) => e,
        };
        assert_eq!(
            err.to_string(),
            "acp agent: `a2-no-such-agent-a2` not found on PATH or in ~/.local/bin"
        );

        // ~/.local/bin fallback, under the lock and EnvGuard taken at test start.
        let home = s.root.join("home");
        let empty_path = s.root.join("empty-path");
        fs::create_dir_all(&empty_path).unwrap();
        fs::create_dir_all(s.home_agent().parent().unwrap()).unwrap();
        fs::copy(
            fixture_dir().join("fake-acp.py"),
            s.root.join("fake_acp.py"),
        )
        .unwrap();
        let py = format!(
        "#!/usr/bin/python3\nimport os, sys\nsys.path.insert(0, {})\nos.environ[\"FAKE_ACP_LOG\"] = {}\nopen(\"child-cwd.txt\", \"w\").write(os.getcwd() + \"\\n\")\nimport fake_acp\nfake_acp.main()\n",
        py_str(&s.root.display().to_string()),
        py_str(&s.log().display().to_string()),
    );
        let home_script = s.root.join("home_agent.py");
        fs::write(&home_script, &py).unwrap();
        fs::copy(&home_script, s.home_agent()).unwrap();
        fs::set_permissions(s.home_agent(), fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("PATH", &empty_path);
        std::env::set_var("HOME", &home);

        let home_session = match AgentSession::spawn(
            &format!("a2-home-agent  {}", s.marker()),
            config(&s, "home bin reply", 2, "", json!({})),
        )
        .await
        {
            Ok(v) => v,
            Err(e) => panic!("bare name must resolve in ~/.local/bin: {e}"),
        };
        let events = collect(home_session.turn("go").await.unwrap()).await;
        assert_eq!(token_texts(&events).join(""), "home bin reply");

        // Same-name precedence row: PATH must win over ~/.local/bin. Both
        // wrappers are private temp scripts that override FAKE_ACP_REPLY with a
        // distinct literal, so the observed reply names the copy that ran.
        let order_path = s.root.join("order-path");
        let order_home = s.root.join("order-home");
        let order_path_script = order_path.join("a2-order-agent");
        let order_home_script = order_home.join(".local/bin").join("a2-order-agent");
        fs::create_dir_all(&order_path).unwrap();
        fs::create_dir_all(order_home_script.parent().unwrap()).unwrap();
        fs::copy(
            fixture_dir().join("fake-acp.py"),
            s.root.join("fake_acp.py"),
        )
        .unwrap();
        assert_ne!(order_path_script, order_home_script);
        let wrapper_py = |reply: &str| -> String {
            format!(
            "#!/usr/bin/python3\nimport os, sys\nsys.path.insert(0, {})\nos.environ[\"FAKE_ACP_LOG\"] = {}\nos.environ[\"FAKE_ACP_REPLY\"] = {}\nsys.argv = [sys.argv[0]] + sys.argv[2:]\nopen(\"child-cwd.txt\", \"w\").write(os.getcwd() + \"\\n\")\nimport fake_acp\nfake_acp.main()\n",
            py_str(&s.root.display().to_string()),
            py_str(&s.log().display().to_string()),
            py_str(reply),
        )
        };
        fs::write(&order_path_script, wrapper_py("PATH copy reply")).unwrap();
        fs::write(&order_home_script, wrapper_py("HOME copy reply")).unwrap();
        fs::set_permissions(&order_path_script, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&order_home_script, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("PATH", &order_path);
        std::env::set_var("HOME", &order_home);

        let order_session = AgentSession::spawn(
            &format!("a2-order-agent  {}", s.marker()),
            config(&s, "ignored config reply", 2, "", json!({})),
        )
        .await
        .unwrap();
        let events = collect(order_session.turn("go").await.unwrap()).await;
        let reply = token_texts(&events).join("");
        assert_eq!(reply, "PATH copy reply");
        assert_ne!(reply, "HOME copy reply");
    }
    /// Given a config with a non-empty persona and non-null meta; when spawn
    /// completes; then the fixture JSONL shows one initialize with version 1 and
    /// no fs/terminal capabilities, one session/new with configured cwd, empty
    /// mcpServers and merged _meta, one persona override with the captured
    /// sessionId/mode "set"/persona text, and persona() exposes it. An empty
    /// persona sends no override. Retained: upstream handshake wire shape.
    /// Added row: the measured Goose profile's eight env pairs reach the child
    /// and its explicit extension list is the whole session/new _meta, once.
    #[tokio::test]
    async fn handshake_is_once_with_configured_meta_and_persona_override() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("handshake");
        let wrapper = write_wrapper(&s, WrapperOpts::default());
        let cmd = command_line(&s, &wrapper);
        let persona = "Be terse. Never mention the tool block.";
        let meta = json!({"probe": "A2", "nested": {"k": 1}});

        let session = AgentSession::spawn(&cmd, config(&s, "ok", 2, persona, meta.clone()))
            .await
            .unwrap();
        assert_eq!(session.persona(), persona);

        let m = wait_for(&s.log(), |m| {
            select(m, "in", "_goose/unstable/session/system-prompt/set").len() == 1
        })
        .await;

        let init = select(&m, "in", "initialize");
        assert_eq!(init.len(), 1);
        assert_eq!(init[0]["params"]["protocolVersion"], 1);
        assert_eq!(
            init[0]["params"]["clientCapabilities"]["fs"]["readTextFile"],
            false
        );
        assert_eq!(
            init[0]["params"]["clientCapabilities"]["fs"]["writeTextFile"],
            false
        );
        assert_eq!(init[0]["params"]["clientCapabilities"]["terminal"], false);

        let new = select(&m, "in", "session/new");
        assert_eq!(new.len(), 1);
        assert_eq!(new[0]["params"]["cwd"], s.cwd().to_string_lossy().as_ref());
        assert_eq!(new[0]["params"]["mcpServers"], json!([]));
        assert_eq!(new[0]["params"]["_meta"], meta);

        let sid = session_id_from_log(&m);
        let override_req = select(&m, "in", "_goose/unstable/session/system-prompt/set");
        assert_eq!(override_req.len(), 1);
        assert_eq!(
            override_req[0]["params"],
            json!({"sessionId": sid, "mode": "set", "text": persona})
        );

        let s2 = Scratch::new("no-persona");
        let wrapper2 = write_wrapper(&s2, WrapperOpts::default());
        let cmd2 = command_line(&s2, &wrapper2);
        let session2 = AgentSession::spawn(&cmd2, config(&s2, "ok", 2, "", json!({})))
            .await
            .unwrap();
        assert_eq!(session2.persona(), "");
        let m2 = wait_for(&s2.log(), |m| select(m, "in", "session/new").len() == 1).await;
        assert!(select(&m2, "in", "_goose/unstable/session/system-prompt/set").is_empty());

        // added row (A3): the measured child profile is accepted verbatim by
        // the actor. The env file is written by the spawned wrapper; the JSONL
        // is written by fake-acp.py. Both are produced by the child program.
        {
            let s3 = Scratch::new("measured-profile");
            fs::copy(
                fixture_dir().join("fake-acp.py"),
                s3.root.join("fake_acp.py"),
            )
            .unwrap();
            let env_file = s3.root.join("env.json");
            let keys = [
                "GOOSE_PROVIDER",
                "GOOSE_MODEL",
                "OPENAI_HOST",
                "OPENAI_BASE_PATH",
                "OPENAI_API_KEY",
                "GOOSE_DISABLE_KEYRING",
                "GOOSE_TEMPERATURE",
                "GOOSE_DISABLE_SKILLS",
            ];
            let keys_json = serde_json::to_string(&keys).unwrap();
            let py = format!(
                "import os, sys, json\nsys.path.insert(0, {})\nos.environ[\"FAKE_ACP_LOG\"] = {}\nopen({}, \"w\").write(json.dumps({{k: os.environ.get(k) for k in {}}}))\nsys.argv = [sys.argv[0]] + sys.argv[2:]\nimport fake_acp\nfake_acp.main()\n",
                py_str(&s3.root.display().to_string()),
                py_str(&s3.log().display().to_string()),
                py_str(&env_file.display().to_string()),
                keys_json,
            );
            let wrapper3 = s3.root.join("measured.py");
            fs::write(&wrapper3, py).unwrap();
            let cmd3 = command_line(&s3, &wrapper3);

            let mcp_command = "/usr/bin/python3".to_string();
            let mcp_args = vec![
                "/srv/komorebi-agent-tools".to_string(),
                "--quiet".to_string(),
            ];
            let meta3 = json!({
                "enabledExtensions": [{
                    "type": "mcp",
                    "server": {
                        "name": "komorebi",
                        "command": mcp_command,
                        "args": mcp_args,
                        "env": [],
                    }
                }]
            });
            let mut env = BTreeMap::from([
                ("GOOSE_PROVIDER".to_string(), "openai".to_string()),
                ("GOOSE_MODEL".to_string(), "local".to_string()),
                (
                    "OPENAI_HOST".to_string(),
                    "http://127.0.0.1:8080".to_string(),
                ),
                (
                    "OPENAI_BASE_PATH".to_string(),
                    "v1/chat/completions".to_string(),
                ),
                ("OPENAI_API_KEY".to_string(), "local".to_string()),
                ("GOOSE_DISABLE_KEYRING".to_string(), "1".to_string()),
                ("GOOSE_TEMPERATURE".to_string(), "0.3".to_string()),
                ("GOOSE_DISABLE_SKILLS".to_string(), "1".to_string()),
            ]);
            env.insert("FAKE_ACP_REPLY".to_string(), "profile ok".to_string());
            env.insert("FAKE_ACP_CHUNKS".to_string(), "2".to_string());
            env.insert("FAKE_ACP_DELAY".to_string(), "0.05".to_string());
            env.insert("FAKE_ACP_LOG".to_string(), s3.log().display().to_string());
            let cfg = SessionConfig {
                cwd: s3.cwd(),
                env,
                persona: "Be terse.".to_string(),
                meta: meta3.clone(),
            };

            let _session3 = AgentSession::spawn(&cmd3, cfg).await.unwrap();
            let got_env: BTreeMap<String, String> =
                serde_json::from_str(&fs::read_to_string(&env_file).unwrap()).unwrap();
            let want_env = BTreeMap::from([
                ("GOOSE_PROVIDER".to_string(), "openai".to_string()),
                ("GOOSE_MODEL".to_string(), "local".to_string()),
                (
                    "OPENAI_HOST".to_string(),
                    "http://127.0.0.1:8080".to_string(),
                ),
                (
                    "OPENAI_BASE_PATH".to_string(),
                    "v1/chat/completions".to_string(),
                ),
                ("OPENAI_API_KEY".to_string(), "local".to_string()),
                ("GOOSE_DISABLE_KEYRING".to_string(), "1".to_string()),
                ("GOOSE_TEMPERATURE".to_string(), "0.3".to_string()),
                ("GOOSE_DISABLE_SKILLS".to_string(), "1".to_string()),
            ]);
            assert_eq!(got_env, want_env);

            let m3 = wait_for(&s3.log(), |m| {
                select(m, "in", "session/new").len() == 1
                    && select(m, "in", "_goose/unstable/session/system-prompt/set").len() == 1
            })
            .await;
            assert_eq!(
                select(&m3, "in", "session/new")[0]["params"]["_meta"],
                meta3
            );
        }
    }

    /// Given one spawned session; when two turns are drained; then each stream
    /// yields the fixture's chunk texts in emitted order and one Done, and the
    /// JSONL has one initialize/session/new/override and two prompts on the same
    /// sessionId with the input texts. Retained: no replay and protocol-only stdout.
    #[tokio::test]
    async fn second_turn_reuses_session_and_streams_tokens_in_order() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("two-turns");
        let wrapper = write_wrapper(&s, WrapperOpts::default());
        let cmd = command_line(&s, &wrapper);
        let session = AgentSession::spawn(
            &cmd,
            config(&s, "alpha bravo charlie", 3, "persona", json!({})),
        )
        .await
        .unwrap();

        let first = collect(session.turn("first prompt").await.unwrap()).await;
        let m = wait_for(&s.log(), |m| prompt_indices(m).len() == 1).await;
        let p = prompt_indices(&m);
        assert_eq!(updates_between(&m, p[0], m.len()), token_texts(&first));
        assert!(matches!(first.last(), Some(Ok(StreamEvent::Done))));

        let second = collect(session.turn("second prompt").await.unwrap()).await;
        let m = wait_for(&s.log(), |m| prompt_indices(m).len() == 2).await;
        let p = prompt_indices(&m);
        assert_eq!(updates_between(&m, p[0], p[1]), token_texts(&first));
        assert_eq!(updates_between(&m, p[1], m.len()), token_texts(&second));
        assert!(matches!(second.last(), Some(Ok(StreamEvent::Done))));

        let prompts = select(&m, "in", "session/prompt");
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0]["params"]["prompt"][0]["text"], "first prompt");
        assert_eq!(prompts[1]["params"]["prompt"][0]["text"], "second prompt");
        let sid = session_id_from_log(&m);
        for p in &prompts {
            assert_eq!(p["params"]["sessionId"], sid);
        }
        assert_eq!(select(&m, "in", "initialize").len(), 1);
        assert_eq!(select(&m, "in", "session/new").len(), 1);
        assert_eq!(
            select(&m, "in", "_goose/unstable/session/system-prompt/set").len(),
            1
        );
    }
    /// Given a pending first turn; when cancel() is called once; then one
    /// session/cancel with the captured sessionId is sent, that stream ends with
    /// an error and not Done, and a later turn on the same session streams a full
    /// reply with Done without a new handshake. Retained: a plain cancel never
    /// restarts the replay-free persistent session.
    #[tokio::test]
    async fn cancel_ends_stream_with_error_and_later_turn_works_on_same_session() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("cancel");
        let wrapper = write_wrapper(&s, WrapperOpts::default());
        let cmd = command_line(&s, &wrapper);
        let reply = "cancel keeps the session alive but ends only this turn cleanly without restarting the agent process at all";
        let session = AgentSession::spawn(&cmd, config(&s, reply, 40, "persona", json!({})))
            .await
            .unwrap();

        let first = session.turn("one").await.unwrap();
        session.cancel().await.unwrap();
        let first_events = collect(first).await;
        assert!(first_events.iter().any(|e| e.is_err()));
        assert!(matches!(first_events.last(), Some(Err(_))));
        assert!(!first_events
            .iter()
            .any(|e| matches!(e, Ok(StreamEvent::Done))));

        let m = wait_for(&s.log(), |m| {
            select(m, "in", "session/cancel").len() == 1 && prompt_indices(m).len() == 1
        })
        .await;
        let cancels = select(&m, "in", "session/cancel");
        assert_eq!(cancels.len(), 1);
        assert_eq!(cancels[0]["params"]["sessionId"], session_id_from_log(&m));

        let second = collect(session.turn("two").await.unwrap()).await;
        assert!(matches!(second.last(), Some(Ok(StreamEvent::Done))));
        assert_eq!(token_texts(&second).join(""), reply);

        let m = wait_for(&s.log(), |m| prompt_indices(m).len() == 2).await;
        assert_eq!(select(&m, "in", "session/cancel").len(), 1);
        assert_eq!(select(&m, "in", "initialize").len(), 1);
        assert_eq!(select(&m, "in", "session/new").len(), 1);
        assert_eq!(
            select(&m, "in", "_goose/unstable/session/system-prompt/set").len(),
            1
        );
        let prompts = select(&m, "in", "session/prompt");
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[1]["params"]["sessionId"], session_id_from_log(&m));
    }
    /// Given one live AgentSession; when the last handle is dropped; then the
    /// actor ends and the child disappears from /proc. Retained: upstream
    /// kill_on_drop(true) process ownership.
    #[tokio::test]
    async fn dropping_last_handle_kills_the_only_child() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("drop");
        let wrapper = write_wrapper(&s, WrapperOpts::default());
        let cmd = command_line(&s, &wrapper);
        let session = AgentSession::spawn(&cmd, config(&s, "unused", 2, "", json!({})))
            .await
            .unwrap();
        wait_for_proc(&s.marker(), 1).await;
        drop(session);
        wait_for_proc(&s.marker(), 0).await;
    }
    /// Given an agent that sends a permission request and an unknown method
    /// mid-turn and writes stderr diagnostics; when a turn is drained; then
    /// reject_once is selected, the unknown method gets -32601, and tokens equal
    /// exactly the fixture's JSONL chunk texts plus Done with no STDERR-LEAK.
    /// Retained: agent_request/answer semantics and stderr/stdout isolation.
    #[tokio::test]
    async fn agent_requests_are_answered_during_a_turn_and_stdout_stays_protocol_only() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("requests");
        let wrapper = write_wrapper(
            &s,
            WrapperOpts {
                requests: true,
                noisy: true,
                ..Default::default()
            },
        );
        let cmd = command_line(&s, &wrapper);
        let session = AgentSession::spawn(
            &cmd,
            config(&s, "answer without disturbance", 3, "", json!({})),
        )
        .await
        .unwrap();
        let events = collect(session.turn("go").await.unwrap()).await;

        let m = wait_for(&s.log(), |m| {
            m.iter()
                .any(|e| e["direction"].as_str() == Some("in") && e["msg"]["id"] == 9101)
                && m.iter()
                    .any(|e| e["direction"].as_str() == Some("in") && e["msg"]["id"] == 9102)
        })
        .await;
        let perm = m
            .iter()
            .find(|e| e["direction"].as_str() == Some("in") && e["msg"]["id"] == 9101)
            .unwrap();
        assert_eq!(
            perm["msg"]["result"]["outcome"],
            json!({"outcome": "selected", "optionId": "deny"})
        );
        let unknown = m
            .iter()
            .find(|e| e["direction"].as_str() == Some("in") && e["msg"]["id"] == 9102)
            .unwrap();
        assert_eq!(unknown["msg"]["error"]["code"], -32601);
        assert!(unknown["msg"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("fs/read_text_file"));

        assert!(token_texts(&events).iter().all(|t| t != "STDERR-LEAK"));
        assert_eq!(token_texts(&events), update_texts(&m));
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
    }
    /// Given a non-Goose agent that records but never answers the persona
    /// override; when spawn is called with a persona; then the override is sent
    /// once, spawn returns inside the 2s bound plus 0.5s slack, and a turn still
    /// streams the fixture reply and Done. Retained: override is a handshake step.
    #[tokio::test]
    async fn non_goose_agent_that_ignores_override_does_not_stall_spawn() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("non-goose");
        let wrapper = write_wrapper(
            &s,
            WrapperOpts {
                non_goose: true,
                ..Default::default()
            },
        );
        let cmd = command_line(&s, &wrapper);
        let t0 = Instant::now();
        let session = AgentSession::spawn(&cmd, config(&s, "still works", 3, "persona", json!({})))
            .await
            .unwrap();
        assert!(
            t0.elapsed() < Duration::from_millis(2500),
            "spawn stalled {:.2}s on an unanswered persona override",
            t0.elapsed().as_secs_f64()
        );

        let m = wait_for(&s.log(), |m| {
            select(m, "in", "_goose/unstable/session/system-prompt/set").len() == 1
        })
        .await;
        assert_eq!(select(&m, "in", "session/new").len(), 1);
        assert!(!session_id_from_log(&m).is_empty());

        let events = collect(session.turn("go").await.unwrap()).await;
        assert_eq!(token_texts(&events).join(""), "still works");
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
    }
    /// Given a completed retained first turn and then a reused-session turn whose
    ///   messages carry fresh leading context, history and a late system tool result
    /// When that reused stream completes
    /// Then its returned record holds the exact final outbound prompt, with only
    ///   the three leading system roles and count, and no persona, replayed history
    ///   or late tool result, and the fake-acp wire text is byte-identical to it
    /// And the retained reset, second-stream and drop-cancel assertions are unchanged
    ///
    /// Given the retained process-per-command from_command/stream_chat path in a
    /// private workspace; when the first stream completes, reset_session() runs, a
    /// second stream completes, and a third is dropped after its first token; then
    /// reset yields two initialize/session/new/prompt pairs, completed streams
    /// equal the fixture chunks with Done and no session/cancel, and the drop sends
    /// one session/cancel with the current sessionId. Retained: upstream path.
    #[tokio::test]
    async fn retained_stream_chat_keeps_the_upstream_path_working() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("retained-stream-chat");
        std::env::set_var("KOMOREBI_AGENT_WORKSPACE", s.cwd());
        std::env::set_var("FAKE_ACP_LOG", s.log());
        std::env::set_var("FAKE_ACP_REPLY", "retained reply");
        std::env::set_var("FAKE_ACP_CHUNKS", "3");
        std::env::set_var("FAKE_ACP_DELAY", "0.05");
        let wrapper = write_wrapper(&s, WrapperOpts::default());
        let cmd = command_line(&s, &wrapper);

        crate::acp::AcpClient::reset_session().await;
        let client = crate::acp::AcpClient::from_command(&cmd).unwrap();

        let (first_stream, _) = client
            .stream_chat(&[ChatMessage::user("one")])
            .await
            .unwrap();
        let first = collect(first_stream).await;
        let m = wait_for(&s.log(), |m| prompt_indices(m).len() == 1).await;
        let p = prompt_indices(&m);
        assert_eq!(updates_between(&m, p[0], m.len()), token_texts(&first));
        assert!(matches!(first.last(), Some(Ok(StreamEvent::Done))));
        assert_eq!(select(&m, "in", "session/cancel").len(), 0);

        // R1 — reused-session record/wire text. The producer's record is the
        // exact string fake-acp receives, and only the leading system run is
        // described; the persona, replayed turns and late tool result stay out.
        let reused_messages = [
            ChatMessage::system("persona"),
            ChatMessage::system("context"),
            ChatMessage::system(WINDOW_LINE),
            ChatMessage::user("hi"),
            ChatMessage::assistant("hello"),
            ChatMessage::system("tool result"),
            ChatMessage::user("again"),
        ];
        let (reused_stream, reused_record) = client.stream_chat(&reused_messages).await.unwrap();
        let reused = collect(reused_stream).await;
        let m = wait_for(&s.log(), |m| prompt_indices(m).len() == 2).await;
        let p = prompt_indices(&m);
        assert_eq!(updates_between(&m, p[1], m.len()), token_texts(&reused));
        assert!(matches!(reused.last(), Some(Ok(StreamEvent::Done))));
        assert_eq!(reused_record.session_prompt_text, REUSED_PROMPT);
        assert_eq!(
            reused_record.system_roles,
            vec![Role::System, Role::System, Role::System]
        );
        assert_eq!(reused_record.system_message_count, 3);
        let prompts = select(&m, "in", "session/prompt");
        assert_eq!(prompts.len(), 2);
        let wire_text = prompts[1]["params"]["prompt"][0]["text"]
            .as_str()
            .expect("fixture prompt is text");
        assert_eq!(wire_text, reused_record.session_prompt_text);
        assert!(wire_text.contains(WINDOW_LINE));
        for absent in ["persona", "hi", "hello", "tool result"] {
            assert!(
                !wire_text.contains(absent),
                "reused ACP prompt must not contain {absent}"
            );
        }

        // reset_session() must replace the shared session rather than resume it.
        crate::acp::AcpClient::reset_session().await;

        let (second_stream, _) = client
            .stream_chat(&[ChatMessage::user("two")])
            .await
            .unwrap();
        let second = collect(second_stream).await;
        let m = wait_for(&s.log(), |m| prompt_indices(m).len() == 3).await;
        let p = prompt_indices(&m);
        assert_eq!(updates_between(&m, p[0], p[1]), token_texts(&first));
        assert_eq!(updates_between(&m, p[1], p[2]), token_texts(&reused));
        assert_eq!(updates_between(&m, p[2], m.len()), token_texts(&second));
        assert!(matches!(second.last(), Some(Ok(StreamEvent::Done))));
        assert_eq!(token_texts(&second).join(""), "retained reply");
        assert_eq!(select(&m, "in", "initialize").len(), 2);
        assert_eq!(select(&m, "in", "session/new").len(), 2);
        assert_eq!(select(&m, "in", "session/prompt").len(), 3);
        assert_eq!(select(&m, "in", "session/cancel").len(), 0);
        let ids = session_ids_from_log(&m);
        assert_eq!(ids.len(), 2);
        if ids[0] == ids[1] {
            assert_eq!(ids[0], "fake-session-1"); // current fixture constant
        } else {
            assert_ne!(ids[0], ids[1]); // fixture now supplies distinct ids
        }
        let current_id = ids[1].clone();

        // Final row (dead-process replacement): the fixture has `fake/exit`, but
        // the pinned public API exposes no child stdin, so dead-process replacement
        // is not driven here. The replacement assertion above (two handshakes from
        // reset_session()) is the only one this test pins; no kill mechanism is
        // invented.

        let (mut third, _) = client
            .stream_chat(&[ChatMessage::user("three")])
            .await
            .unwrap();
        let first_token = third.next().await.expect("fixture streamed a first token");
        assert!(matches!(first_token, Ok(StreamEvent::Token(_))));
        drop(third);

        let m = wait_for(&s.log(), |m| select(m, "in", "session/cancel").len() == 1).await;
        assert_eq!(select(&m, "in", "session/prompt").len(), 4);
        let cancels = select(&m, "in", "session/cancel");
        assert_eq!(cancels.len(), 1);
        assert_eq!(
            cancels[0]["params"]["sessionId"].as_str(),
            Some(current_id.as_str())
        );

        crate::acp::AcpClient::reset_session().await;
    }

    /// Given a live session whose agent ignores `session/cancel` and keeps
    /// streaming the first turn until it answers that prompt normally
    /// When the consumer drops the first turn's token stream after the first
    /// token, starts a second turn on that same session, and collects it to
    /// completion
    /// Then the log has exactly one `session/cancel` for that session id, the
    /// second turn ends with `Done` and exactly the configured second reply,
    /// no first-reply token text appears in the second turn's events, and the
    /// session is reused without another `initialize` or `session/new`.
    #[tokio::test]
    async fn dropping_ignored_cancel_stream_does_not_leak_into_next_turn() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("a4-c1-ignore-cancel");
        let first_reply = "FIRST FIRST FIRST FIRST FIRST FIRST FIRST";
        let second_reply = "SECOND REPLY";
        let wrapper = write_wrapper(
            &s,
            WrapperOpts {
                replies: vec![
                    ScriptedReply {
                        text: first_reply.to_string(),
                        chunks: 10,
                        delay: 0.08,
                    },
                    ScriptedReply {
                        text: second_reply.to_string(),
                        chunks: 2,
                        delay: 0.05,
                    },
                ],
                ..Default::default()
            },
        );
        let cmd = command_line(&s, &wrapper);
        let mut cfg = config(&s, first_reply, 10, "", json!({}));
        cfg.env
            .insert("FAKE_ACP_IGNORE_CANCEL".to_string(), "1".to_string());

        let session = AgentSession::spawn(&cmd, cfg).await.unwrap();

        let mut first = session.turn("first prompt").await.unwrap();
        assert!(matches!(
            first_token(&mut first).await.unwrap(),
            StreamEvent::Token(_)
        ));
        drop(first);

        let m = wait_for(&s.log(), |m| {
            select(m, "in", "session/cancel").len() == 1 && prompt_indices(m).len() == 1
        })
        .await;
        let cancels = select(&m, "in", "session/cancel");
        assert_eq!(cancels.len(), 1);
        assert_eq!(cancels[0]["params"]["sessionId"], session_id_from_log(&m));

        let second_stream =
            tokio::time::timeout(Duration::from_secs(10), session.turn("second prompt"))
                .await
                .expect("second turn must start")
                .unwrap();
        let second_events = tokio::time::timeout(Duration::from_secs(10), collect(second_stream))
            .await
            .expect("second turn must complete");
        let texts = token_texts(&second_events);
        assert_eq!(texts.join(""), second_reply);
        assert!(texts.iter().all(|t| second_reply.contains(t.as_str())));
        assert!(matches!(second_events.last(), Some(Ok(StreamEvent::Done))));

        let m = wait_for(&s.log(), |m| prompt_indices(m).len() == 2).await;
        let first_prompt_id = select(&m, "in", "session/prompt")[0]["id"].clone();
        let m = wait_for(&s.log(), |m| {
            m.iter().any(|e| {
                e["direction"].as_str() == Some("out")
                    && e["msg"]["id"] == first_prompt_id
                    && e["msg"]["result"].is_object()
            })
        })
        .await;

        let p = prompt_indices(&m);
        assert_eq!(updates_between(&m, p[1], m.len()), texts);
        assert_eq!(select(&m, "in", "session/cancel").len(), 1);
        assert_eq!(select(&m, "in", "initialize").len(), 1);
        assert_eq!(select(&m, "in", "session/new").len(), 1);
        let prompts = select(&m, "in", "session/prompt");
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[1]["params"]["sessionId"], session_id_from_log(&m));
    }

    /// Given a live session whose agent streams several chunks for one turn
    /// When the consumer cancels the turn mid-stream by dropping the stream
    /// after the first token is observed
    /// Then no token text from that turn appears in the next turn's events,
    /// and a subsequent turn on the same session completes with its own full
    /// reply and `Done`.
    #[tokio::test]
    async fn dropping_stream_mid_turn_stops_tokens_before_next_turn() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("a4-c2-mid-stream-drop");
        let first_reply = "FIRST FIRST FIRST FIRST FIRST FIRST";
        let second_reply = "SECOND TURN CLEAN";
        let wrapper = write_wrapper(
            &s,
            WrapperOpts {
                replies: vec![
                    ScriptedReply {
                        text: first_reply.to_string(),
                        chunks: 8,
                        delay: 0.10,
                    },
                    ScriptedReply {
                        text: second_reply.to_string(),
                        chunks: 2,
                        delay: 0.05,
                    },
                ],
                ..Default::default()
            },
        );
        let cmd = command_line(&s, &wrapper);

        let session = AgentSession::spawn(&cmd, config(&s, first_reply, 8, "", json!({})))
            .await
            .unwrap();

        let mut first = session.turn("first prompt").await.unwrap();
        assert!(matches!(
            first_token(&mut first).await.unwrap(),
            StreamEvent::Token(_)
        ));
        drop(first);

        let m = wait_for(&s.log(), |m| {
            select(m, "in", "session/cancel").len() == 1 && prompt_indices(m).len() == 1
        })
        .await;
        let cancels = select(&m, "in", "session/cancel");
        assert_eq!(cancels.len(), 1);
        assert_eq!(cancels[0]["params"]["sessionId"], session_id_from_log(&m));

        let second_stream =
            tokio::time::timeout(Duration::from_secs(10), session.turn("second prompt"))
                .await
                .expect("second turn must start")
                .unwrap();
        let second_events = tokio::time::timeout(Duration::from_secs(10), collect(second_stream))
            .await
            .expect("second turn must complete");
        let texts = token_texts(&second_events);
        assert_eq!(texts.join(""), second_reply);
        assert!(texts.iter().all(|t| second_reply.contains(t.as_str())));
        assert!(matches!(second_events.last(), Some(Ok(StreamEvent::Done))));

        let m = wait_for(&s.log(), |m| prompt_indices(m).len() == 2).await;
        let first_prompt_id = select(&m, "in", "session/prompt")[0]["id"].clone();
        let m = wait_for(&s.log(), |m| {
            m.iter().any(|e| {
                e["direction"].as_str() == Some("out")
                    && e["msg"]["id"] == first_prompt_id
                    && (e["msg"].get("result").is_some() || e["msg"].get("error").is_some())
            })
        })
        .await;

        let p = prompt_indices(&m);
        assert_eq!(updates_between(&m, p[1], m.len()), texts);
        assert_eq!(select(&m, "in", "session/cancel").len(), 1);
        assert_eq!(select(&m, "in", "initialize").len(), 1);
        assert_eq!(select(&m, "in", "session/new").len(), 1);
    }

    /// Given a live session whose agent never answers prompts
    /// When the consumer drops a pending turn's stream, triggering cancel, and
    /// the agent does not answer the cancelled prompt within the session's
    /// resync limit
    /// Then the next turn fails with an error instead of reusing the stuck
    /// session, and no `session/prompt` for that next turn is written to the
    /// agent log.
    #[tokio::test]
    async fn dropped_stream_without_resync_leaves_session_unusable() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("a4-c3-no-resync");
        let wrapper = write_wrapper(&s, WrapperOpts::default());
        let cmd = command_line(&s, &wrapper);
        let mut cfg = config(&s, "never answered", 1, "", json!({}));
        cfg.env
            .insert("FAKE_ACP_NEVER".to_string(), "1".to_string());
        cfg.env
            .insert("FAKE_ACP_IGNORE_CANCEL".to_string(), "1".to_string());

        let session = AgentSession::spawn(&cmd, cfg).await.unwrap();

        let first = session.turn("first prompt").await.unwrap();
        drop(first);

        let m = wait_for(&s.log(), |m| {
            select(m, "in", "session/cancel").len() == 1 && prompt_indices(m).len() == 1
        })
        .await;
        let cancels = select(&m, "in", "session/cancel");
        assert_eq!(cancels.len(), 1);
        assert_eq!(cancels[0]["params"]["sessionId"], session_id_from_log(&m));

        let next = tokio::time::timeout(Duration::from_secs(10), session.turn("second prompt"))
            .await
            .expect("next turn must not hang");

        match next {
            Err(_) => {}
            Ok(stream) => {
                let events = tokio::time::timeout(Duration::from_secs(10), collect(stream))
                    .await
                    .expect("next-turn stream must fail promptly");
                assert!(
                    events.iter().any(|e| e.is_err()),
                    "unusable session must report an error, got {events:?}"
                );
                assert!(
                    token_texts(&events).is_empty(),
                    "unusable session must not deliver tokens"
                );
            }
        }

        tokio::time::sleep(Duration::from_millis(200)).await;
        let m = messages(&s.log());
        assert_eq!(
            prompt_indices(&m).len(),
            1,
            "an unusable session must not send a prompt for the next turn"
        );
        assert_eq!(select(&m, "in", "session/cancel").len(), 1);
        assert_eq!(select(&m, "in", "initialize").len(), 1);
        assert_eq!(select(&m, "in", "session/new").len(), 1);
    }

    /// Given a live session draining a cancelled first turn while a second turn
    /// is queued
    /// When the queued second turn is dropped before the first turn's prompt
    /// response arrives, and a third turn is started after resync completes
    /// Then no prompt for the dropped second turn is sent to the agent, and the
    /// third turn completes on the same session with only the third reply.
    #[tokio::test]
    async fn dropping_pending_turn_during_drain_does_not_start_it() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("a4-c4-drop-pending");
        let first_reply = "FIRST FIRST FIRST FIRST FIRST FIRST";
        let third_reply = "THIRD CLEAN";
        let wrapper = write_wrapper(
            &s,
            WrapperOpts {
                replies: vec![
                    ScriptedReply {
                        text: first_reply.to_string(),
                        chunks: 8,
                        delay: 0.08,
                    },
                    ScriptedReply {
                        text: third_reply.to_string(),
                        chunks: 2,
                        delay: 0.05,
                    },
                ],
                ..Default::default()
            },
        );
        let cmd = command_line(&s, &wrapper);
        let mut cfg = config(&s, first_reply, 8, "", json!({}));
        cfg.env
            .insert("FAKE_ACP_IGNORE_CANCEL".to_string(), "1".to_string());
        let session = AgentSession::spawn(&cmd, cfg).await.unwrap();

        let mut first = session.turn("first prompt").await.unwrap();
        assert!(matches!(
            first_token(&mut first).await.unwrap(),
            StreamEvent::Token(_)
        ));
        drop(first);

        wait_for(&s.log(), |m| select(m, "in", "session/cancel").len() == 1).await;

        let second = session.turn("second prompt").await.unwrap();
        drop(second);

        let m = wait_for(&s.log(), |m| prompt_indices(m).len() == 1).await;
        let first_prompt_id = select(&m, "in", "session/prompt")[0]["id"].clone();
        wait_for(&s.log(), |m| {
            m.iter().any(|e| {
                e["direction"].as_str() == Some("out")
                    && e["msg"]["id"] == first_prompt_id
                    && e["msg"]["result"].is_object()
            })
        })
        .await;

        let third = tokio::time::timeout(Duration::from_secs(10), session.turn("third prompt"))
            .await
            .expect("third turn must start")
            .unwrap();
        let third_events = tokio::time::timeout(Duration::from_secs(10), collect(third))
            .await
            .expect("third turn must complete");
        let texts = token_texts(&third_events);
        assert_eq!(texts.join(""), third_reply);
        assert!(matches!(third_events.last(), Some(Ok(StreamEvent::Done))));

        let m = messages(&s.log());
        let prompts = select(&m, "in", "session/prompt");
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0]["params"]["prompt"][0]["text"], "first prompt");
        assert_eq!(prompts[1]["params"]["prompt"][0]["text"], "third prompt");
        assert_eq!(select(&m, "in", "session/cancel").len(), 1);
        assert_eq!(select(&m, "in", "initialize").len(), 1);
        assert_eq!(select(&m, "in", "session/new").len(), 1);
    }

    /// Given a live session draining a cancelled first turn while one second turn
    /// is already queued
    /// When a third turn is started before resync completes
    /// Then the third turn is rejected with an error, the queued second turn
    /// still completes with its own reply after resync, and no prompt for the
    /// third turn is sent to the agent.
    #[tokio::test]
    async fn second_prompt_during_drain_is_rejected_without_overwriting_pending() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("a4-c5-pending-overwrite");
        let first_reply = "FIRST FIRST FIRST FIRST FIRST FIRST";
        let second_reply = "SECOND CLEAN";
        let wrapper = write_wrapper(
            &s,
            WrapperOpts {
                replies: vec![
                    ScriptedReply {
                        text: first_reply.to_string(),
                        chunks: 8,
                        delay: 0.08,
                    },
                    ScriptedReply {
                        text: second_reply.to_string(),
                        chunks: 2,
                        delay: 0.05,
                    },
                ],
                ..Default::default()
            },
        );
        let cmd = command_line(&s, &wrapper);
        let mut cfg = config(&s, first_reply, 8, "", json!({}));
        cfg.env
            .insert("FAKE_ACP_IGNORE_CANCEL".to_string(), "1".to_string());
        let session = AgentSession::spawn(&cmd, cfg).await.unwrap();

        let mut first = session.turn("first prompt").await.unwrap();
        assert!(matches!(
            first_token(&mut first).await.unwrap(),
            StreamEvent::Token(_)
        ));
        drop(first);
        wait_for(&s.log(), |m| select(m, "in", "session/cancel").len() == 1).await;

        let second = session.turn("second prompt").await.unwrap();

        let third = tokio::time::timeout(Duration::from_secs(10), session.turn("third prompt"))
            .await
            .expect("third turn must not hang");
        match third {
            Err(_) => {}
            Ok(stream) => {
                let events = tokio::time::timeout(Duration::from_secs(10), collect(stream))
                    .await
                    .expect("third turn stream must fail promptly");
                assert!(
                    events.iter().any(|e| e.is_err()),
                    "second pending turn must be rejected, got {events:?}"
                );
                assert!(token_texts(&events).is_empty());
            }
        }

        let second_events = tokio::time::timeout(Duration::from_secs(10), collect(second))
            .await
            .expect("queued second turn must complete");
        let texts = token_texts(&second_events);
        assert_eq!(texts.join(""), second_reply);
        assert!(matches!(second_events.last(), Some(Ok(StreamEvent::Done))));

        let m = messages(&s.log());
        let prompts = select(&m, "in", "session/prompt");
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0]["params"]["prompt"][0]["text"], "first prompt");
        assert_eq!(prompts[1]["params"]["prompt"][0]["text"], "second prompt");
        assert_eq!(select(&m, "in", "session/cancel").len(), 1);
    }

    /// Given a live session whose agent never answers prompts
    /// When the consumer calls cancel() and the agent does not answer the
    /// cancelled prompt within the session's resync limit
    /// Then the cancelled turn ends with an error, the next turn fails with an
    /// error instead of reusing the stuck session, and no prompt for that next
    /// turn is written to the agent log.
    #[tokio::test]
    async fn explicit_cancel_without_resync_leaves_session_unusable() {
        let _guard = crate::acp::TEST_ENV_LOCK.lock().unwrap(); // cargo test is parallel
        let _env = EnvGuard::capture();
        let s = Scratch::new("a4-c6-cancel-no-resync");
        let wrapper = write_wrapper(&s, WrapperOpts::default());
        let cmd = command_line(&s, &wrapper);
        let mut cfg = config(&s, "never answered", 1, "", json!({}));
        cfg.env
            .insert("FAKE_ACP_NEVER".to_string(), "1".to_string());
        cfg.env
            .insert("FAKE_ACP_IGNORE_CANCEL".to_string(), "1".to_string());

        let session = AgentSession::spawn(&cmd, cfg).await.unwrap();
        let first = session.turn("first prompt").await.unwrap();

        wait_for(&s.log(), |m| prompt_indices(m).len() == 1).await;
        session.cancel().await.unwrap();

        let first_events = tokio::time::timeout(Duration::from_secs(10), collect(first))
            .await
            .expect("cancelled turn must end after resync timeout");
        assert!(
            first_events.iter().any(|e| e.is_err()),
            "cancelled turn must end with error, got {first_events:?}"
        );
        assert!(token_texts(&first_events).is_empty());

        let next = tokio::time::timeout(Duration::from_secs(10), session.turn("second prompt"))
            .await
            .expect("next turn must not hang");
        match next {
            Err(_) => {}
            Ok(stream) => {
                let events = tokio::time::timeout(Duration::from_secs(10), collect(stream))
                    .await
                    .expect("next-turn stream must fail promptly");
                assert!(events.iter().any(|e| e.is_err()));
                assert!(token_texts(&events).is_empty());
            }
        }

        tokio::time::sleep(Duration::from_millis(200)).await;
        let m = messages(&s.log());
        assert_eq!(prompt_indices(&m).len(), 1);
        assert_eq!(select(&m, "in", "session/cancel").len(), 1);
    }
}
