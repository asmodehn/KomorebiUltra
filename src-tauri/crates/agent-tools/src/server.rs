//! JSON-RPC 2.0 over stdio — the subset Goose's MCP client needs.
//!
//! `handle(line) -> Option<response>` stays pure enough for scripted
//! transcripts: stdout carries only protocol JSON, diagnostics go to stderr.

use crate::window::{focused_window, FocusedWindow};
use serde_json::{json, Value};

const TOOL_NAME: &str = "get_active_window";
const DESCRIPTION: &str = "Get the focused window: app name, window title and idle seconds. Use when the user asks what they are working on, or which app/window is focused.";

/// The text the model sees. Keep it short: it sits in the prompt cache.
pub fn render(w: &FocusedWindow) -> String {
    if w.basis == "confirmed focus" {
        format!("Focused app: {}; window title: {}.", w.app, w.title)
    } else {
        format!(
            "Cannot confirm the active window; {}; app: {}; window title: {}.",
            w.basis, w.app, w.title
        )
    }
}

fn tools() -> Value {
    json!([{
        "name": TOOL_NAME,
        "description": DESCRIPTION,
        "inputSchema": {"type": "object", "properties": {}},
    }])
}

fn text_result(text: String, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error,
    })
}

fn call(name: Option<&str>) -> Value {
    match name {
        Some(TOOL_NAME) => match focused_window() {
            Some(w) => text_result(render(&w), false),
            None => text_result(
                "no focused window could be confirmed on this display".into(),
                false,
            ),
        },
        Some(other) => text_result(format!("unknown tool: {other}"), true),
        None => text_result("missing tool name".into(), true),
    }
}

fn error(id: &Value, code: i64, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message},
    })
    .to_string()
}

/// One inbound line in, one outbound line out (`None` for notifications).
pub fn handle(line: &str) -> Option<String> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => return Some(error(&Value::Null, -32700, "parse error")),
    };
    let id = msg.get("id")?; // notification
    let method = match msg.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => return Some(error(id, -32700, "invalid request")),
    };

    let result = match method {
        "initialize" => {
            let version = msg
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "komorebi-agent-tools", "version": "0.1.0"},
            })
        }
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let name = msg
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str);
            call(name)
        }
        "ping" => json!({}),
        "resources/list" => json!({ "resources": [] }),
        "prompts/list" => json!({ "prompts": [] }),
        _ => return Some(error(id, -32601, &format!("method not found: {method}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(line: &str) -> Value {
        serde_json::from_str(&handle(line).expect("expected a reply")).unwrap()
    }

    #[test]
    fn initialize_keeps_protocol_version() {
        let r = reply(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"probe-v9"}}"#,
        );
        assert_eq!(r["result"]["protocolVersion"], "probe-v9");
        assert_eq!(r["result"]["serverInfo"]["name"], "komorebi-agent-tools");
        assert!(r["result"]["capabilities"]["tools"].is_object());
    }

    #[test]
    fn tools_list_has_exactly_one_tool() {
        let r = reply(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let tools = r["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], TOOL_NAME);
        assert_eq!(tools[0]["description"], DESCRIPTION);
    }

    #[test]
    fn unknown_tool_is_a_result_error() {
        let r = reply(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"nope"}}"#);
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown tool"));
    }

    #[test]
    fn notifications_are_silent() {
        assert_eq!(
            handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            None
        );
    }

    #[test]
    fn malformed_line_is_a_parse_error() {
        assert_eq!(reply("not json")["error"]["code"], -32700);
    }

    #[test]
    fn confirmed_and_fallback_renderings_disclose_honestly() {
        let confirmed = FocusedWindow {
            app: "code".into(),
            title: "main.rs".into(),
            basis: "confirmed focus",
        };
        assert!(!render(&confirmed).to_lowercase().contains("unconfirmed"));
        let fallback = FocusedWindow {
            app: "code".into(),
            title: "main.rs".into(),
            basis: "using input focus (unconfirmed)",
        };
        let text = render(&fallback).to_lowercase();
        assert!(text.contains("cannot confirm"));
        assert!(text.contains("using"));
    }
}
