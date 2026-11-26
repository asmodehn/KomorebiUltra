//! Test set authored from the B1 spec by a fresh context; transcribed verbatim.
//! The step-6 pin run (OLD assertions) used `tests/pin_old.rs`, since deleted.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Spawn the binary with no Tauri app and no network service, write every
/// transcript line, close stdin, and read every stdout line with a 2 s deadline.
fn transcript(lines: &[&str]) -> Vec<Value> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_komorebi-agent-tools"));
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("OPENROUTER_API_KEY");
    for (key, _) in std::env::vars() {
        if key.starts_with("KOMOREBI_") {
            cmd.env_remove(&key);
        }
    }
    let mut child = cmd.spawn().expect("binary starts");
    let mut stdin = child.stdin.take().expect("stdin is piped");
    for line in lines {
        writeln!(stdin, "{line}").expect("write to stdin");
    }
    stdin.flush().expect("flush stdin");
    drop(stdin);

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(child.stdout.take().expect("stdout is piped")).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
        let _ = child.wait();
    });
    let mut out = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(line) => out.push(line),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("2 s deadline exceeded while reading stdout")
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    for line in &out {
        let value: Value = serde_json::from_str(line).expect("stdout carries only protocol JSON");
        assert_eq!(value["jsonrpc"], "2.0", "protocol JSON only: {line}");
    }
    out.into_iter()
        .map(|line| serde_json::from_str(&line).expect("protocol JSON"))
        .collect()
}

/// Given a standalone stdio JSON-RPC child with no Tauri app and no network
/// service, two initialize requests carrying different protocol-version
/// strings, a `notifications/initialized` line with no id between them, and
/// the recorded initialize result fields from `fake-mcp.py`.
/// When the three lines are written to stdin and stdout is read to EOF.
/// Then exactly two replies come back: each echoes its request id and
/// contains that request's protocol version, a server identity with a
/// version string, and a `capabilities` object with a `tools` entry; the
/// notification produces no output; stdout carries only protocol JSON.
/// Why: spec clause 1 and retained fields of the recorded contract.
#[test]
fn initialize_echoes_version_once_and_notifications_are_silent() {
    let out = transcript(&[
        r#"{"jsonrpc":"2.0","id":101,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":103,"method":"initialize","params":{"protocolVersion":"probe-v9"}}"#,
    ]);
    assert_eq!(out.len(), 2, "notification must be silent: {out:?}");
    assert_eq!(out[0]["id"], 101);
    assert_eq!(out[1]["id"], 103);
    assert_eq!(out[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(out[1]["result"]["protocolVersion"], "probe-v9");
    let name = out[0]["result"]["serverInfo"]["name"]
        .as_str()
        .expect("serverInfo.name");
    assert!(!name.is_empty());
    // Retained from the recorded program (fake-mcp.py:98-99).
    assert!(out[0]["result"]["capabilities"]["tools"].is_object());
    assert!(!out[0]["result"]["serverInfo"]["version"]
        .as_str()
        .unwrap_or_default()
        .is_empty());
}

/// Given a standalone stdio JSON-RPC child with no Tauri app or network service.
/// When a `tools/list` request is written.
/// Then the result contains exactly one tool — the measured `get_active_window`
/// name and description — with an input schema requiring no arguments and no
/// app-launching, screen-reading or face tool alongside it.
/// Why: spec clause 2, the out-of-scope clause, and "tool descriptions are
/// part of the prompt and were measured to matter".
#[test]
fn tools_list_is_the_measured_one_tool_contract() {
    let out = transcript(&[r#"{"jsonrpc":"2.0","id":201,"method":"tools/list","params":{}}"#]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["id"], 201);
    let tools = out[0]["result"]["tools"].as_array().expect("tools list");
    assert_eq!(tools.len(), 1, "{tools:?}");
    assert_eq!(tools[0]["name"], "get_active_window");
    assert_eq!(
        tools[0]["description"],
        "Get the focused window: app name, window title and idle seconds. \
         Use when the user asks what they are working on, or which app/window is focused."
    );
    assert!(tools[0]["description"]
        .as_str()
        .unwrap()
        .contains("what they are working on"));
    assert!(tools[0]["description"]
        .as_str()
        .unwrap()
        .contains("which app/window is focused"));
    assert_eq!(
        tools[0]["inputSchema"],
        serde_json::json!({"type": "object", "properties": {}})
    );
    assert!(tools[0]["inputSchema"].get("required").is_none());
    for absent in ["open_app", "look_at_screen", "emote"] {
        assert!(
            !tools.iter().any(|t| t["name"] == absent),
            "{absent} must stay out"
        );
    }
}

/// Given a standalone stdio JSON-RPC child and a transcript whose rows carry
/// empty-result methods, empty-list methods, an unknown method, an unknown
/// tool name, two malformed lines and a notification.
/// When all rows are written and stdout is read.
/// Then ping's result is empty, the list methods return empty lists, an
/// unknown tool name yields a result with `isError` true and text `unknown
/// tool`, unknown methods get -32601, malformed and unparseable lines get
/// -32700, notifications produce no output, and every reply echoes its
/// request id exactly — including a string id — on protocol-JSON-only stdout.
/// Why: spec clauses 4 and 5, including the retained baseline behaviours.
#[test]
fn protocol_matrix_error_codes_ids_and_stdout_purity() {
    let out = transcript(&[
        r#"{"jsonrpc":"2.0","id":501,"method":"ping","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":"str-502","method":"resources/list"}"#,
        r#"{"jsonrpc":"2.0","id":503,"method":"prompts/list"}"#,
        r#"{"jsonrpc":"2.0","id":504,"method":"no/such/method"}"#,
        r#"{"jsonrpc":"2.0","id":505,"method":"tools/call","params":{"name":"no_such_tool","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":506,"method":"ping",}"#,
        r#"{"jsonrpc":"2.0","id":507}"#,
        "not json at all",
        r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#,
    ]);
    assert_eq!(out.len(), 8, "notification must be silent: {out:?}");
    assert_eq!(out[0]["id"], 501);
    assert_eq!(out[0]["result"], serde_json::json!({}));
    assert_eq!(out[1]["id"], "str-502");
    assert_eq!(out[1]["result"]["resources"], serde_json::json!([]));
    assert_eq!(out[2]["id"], 503);
    assert_eq!(out[2]["result"]["prompts"], serde_json::json!([]));
    assert_eq!(out[3]["id"], 504);
    assert_eq!(out[3]["error"]["code"], -32601);
    assert_eq!(out[4]["id"], 505);
    assert_eq!(out[4]["result"]["isError"], true);
    assert!(out[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("unknown tool"));
    assert_eq!(out[5]["error"]["code"], -32700);
    assert_eq!(out[6]["error"]["code"], -32700);
    assert_eq!(out[7]["error"]["code"], -32700);
}
