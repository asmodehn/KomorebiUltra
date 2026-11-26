//! Focus tests authored from the B1 spec by a fresh context; transcribed verbatim.
//! Both tests use private X displays only — never the operator's session.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread::sleep;
use std::time::Duration;

const UNCONFIRMED: &[&str] = &[
    "no active window",
    "cannot confirm",
    "could not confirm",
    "not confirmed",
    "unconfirmed",
    "no focused window",
    "unknown focus",
    "fallback",
];
const BASIS: &[&str] = &[
    "chosen",
    "selected",
    "picked",
    "using",
    "based on",
    "inferred",
    "assumed",
    "fell back",
    "only window",
    "single window",
    "visible window",
    "input focus",
    "top process",
    "most recent",
];
const SCREEN_MARKERS: &[&str] = &["pane \"Editor\"", "error[E0308]", "button \"Run\""];

/// A private X server with exactly one titled window. Every expected value
/// comes from programs this fixture runs; the fixture never names a source
/// contract the subject must use.
struct PrivateX {
    display: String,
    xvfb: Child,
    xmessage: Child,
    wid: String,
    title: String,
    app: String,
}

fn out(command: &mut Command) -> String {
    String::from_utf8_lossy(&command.output().expect("instrument runs").stdout)
        .trim()
        .to_string()
}

fn quoted(input: &str) -> Option<String> {
    input.split('"').nth(1).map(str::to_string)
}

impl PrivateX {
    fn new(number: u32, title: &str, publish_active: bool) -> Self {
        let socket = format!("/tmp/.X11-unix/X{number}");
        assert!(
            !Path::new(&socket).exists(),
            "display :{number} is not free"
        );
        let display = format!(":{number}");
        let xvfb = Command::new("Xvfb")
            .arg(&display)
            .args(["-screen", "0", "1280x720x24"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("Xvfb starts");
        for _ in 0..60 {
            if Path::new(&socket).exists() {
                break;
            }
            sleep(Duration::from_millis(100));
        }
        assert!(Path::new(&socket).exists(), "Xvfb socket appeared");

        let xmessage = Command::new("xmessage")
            .env("DISPLAY", &display)
            .args(["-title", title, "ready"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("xmessage starts");

        // Own both children immediately so any later fixture assertion still
        // tears the private display down on panic.
        let mut fixture = Self {
            display,
            xvfb,
            xmessage,
            wid: String::new(),
            title: title.to_string(),
            app: String::new(),
        };

        for _ in 0..60 {
            fixture.wid = out(Command::new("xdotool")
                .env("DISPLAY", &fixture.display)
                .args(["search", "--name", title]));
            if !fixture.wid.is_empty() {
                break;
            }
            sleep(Duration::from_millis(100));
        }
        assert!(!fixture.wid.is_empty(), "window id observed");
        let wid = fixture.wid.lines().next().unwrap().to_string();
        fixture.wid = wid.clone();
        let _ = out(Command::new("xdotool")
            .env("DISPLAY", &fixture.display)
            .args(["windowfocus", "--sync", &wid]));
        if publish_active {
            let _ = out(Command::new("xprop")
                .env("DISPLAY", &fixture.display)
                .args([
                    "-root",
                    "-f",
                    "_NET_ACTIVE_WINDOW",
                    "32x",
                    "-set",
                    "_NET_ACTIVE_WINDOW",
                    &wid,
                ]));
        } else {
            let _ = out(Command::new("xprop")
                .env("DISPLAY", &fixture.display)
                .args(["-id", &wid, "-f", "WM_NAME", "8s", "-set", "WM_NAME", title]));
        }
        let _ = out(Command::new("xprop")
            .env("DISPLAY", &fixture.display)
            .args([
                "-id",
                &wid,
                "-f",
                "_NET_WM_NAME",
                "8u",
                "-set",
                "_NET_WM_NAME",
                title,
            ]));
        sleep(Duration::from_millis(100));

        let (app, observed_title) = fixture.agree(publish_active);
        assert_eq!(
            observed_title, title,
            "independent instruments must agree on title"
        );
        fixture.app = app;
        fixture
    }

    /// Independent observers, all required to agree before the subject runs.
    fn agree(&self, publish_active: bool) -> (String, String) {
        let focus_name = out(Command::new("xdotool")
            .env("DISPLAY", &self.display)
            .args(["getwindowfocus", "getwindowname"]));
        let wm_name = quoted(&out(Command::new("xprop")
            .env("DISPLAY", &self.display)
            .args(["-id", &self.wid, "WM_NAME"])))
        .unwrap_or_default();
        let net_name = quoted(&out(Command::new("xprop")
            .env("DISPLAY", &self.display)
            .args(["-id", &self.wid, "_NET_WM_NAME"])))
        .unwrap_or_default();
        let class = out(Command::new("xprop")
            .env("DISPLAY", &self.display)
            .args(["-id", &self.wid, "WM_CLASS"]));
        let app = quoted(&class).unwrap_or_default();
        let active = out(Command::new("xprop")
            .env("DISPLAY", &self.display)
            .args(["-root", "_NET_ACTIVE_WINDOW"]));
        let children = out(Command::new("xwininfo")
            .env("DISPLAY", &self.display)
            .args(["-root", "-children"]));
        let hex = format!(
            "0x{:x}",
            self.wid.parse::<u64>().expect("numeric window id")
        );
        let toplevels = children.lines().filter(|l| l.contains(&hex)).count();
        assert_eq!(
            focus_name, wm_name,
            "focus instrument disagrees with WM_NAME"
        );
        assert_eq!(wm_name, net_name, "WM_NAME disagrees with _NET_WM_NAME");
        assert!(!app.is_empty(), "WM_CLASS has no app token");
        assert_eq!(toplevels, 1, "desktop must have exactly one window");
        if publish_active {
            assert!(
                active.contains(&self.wid) || active.contains(&hex),
                "active-window property missing: {active}"
            );
        } else {
            assert!(
                active.contains("no such atom") || active.contains("0x0"),
                "clause requires no published active window: {active}"
            );
        }
        (app, net_name)
    }
}

impl Drop for PrivateX {
    fn drop(&mut self) {
        let _ = self.xmessage.kill();
        let _ = self.xvfb.kill();
        let socket = format!("/tmp/.X11-unix/X{}", &self.display[1..]);
        let _ = std::fs::remove_file(socket);
    }
}

fn call_focused_window(display: &str, id: u32) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_komorebi-agent-tools"));
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("DISPLAY", display)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("OPENROUTER_API_KEY");
    for (key, _) in std::env::vars() {
        if key.starts_with("KOMOREBI_") {
            cmd.env_remove(&key);
        }
    }
    let mut child = cmd.spawn().expect("binary starts");
    let mut stdin = child.stdin.take().expect("stdin is piped");
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_active_window","arguments":{{}}}}}}"#
    )
    .expect("write to stdin");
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
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("2 s deadline exceeded"),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    assert_eq!(out.len(), 1, "one reply line: {out:?}");
    let reply: Value = serde_json::from_str(&out[0]).expect("protocol JSON only");
    assert_eq!(reply["jsonrpc"], "2.0");
    reply
}

fn text_of(reply: &Value) -> String {
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Given a private desktop with exactly one window that every available focus
/// instrument reports as the same focused window, its title a literal INPUT
/// and its app name and title observed independently by programs the test runs.
/// When `tools/call` is sent for the focused-window tool.
/// Then the text reports that observed application and window title as a
/// confirmed focus, with no disclosure of an unconfirmed selection and no
/// screen text.
/// Why: spec clause 3 positive case, the out-of-scope clause, and the retained
/// result shape. The fixture creates a desktop state, not a source contract:
/// it never names which signal supplied the focus.
#[test]
fn tools_call_reports_confirmed_focus_observed_by_independent_instruments() {
    let fixture = PrivateX::new(91, "komorebi-focus-fixture", true);
    let reply = call_focused_window(&fixture.display, 301);
    let text = text_of(&reply);
    assert_eq!(reply["id"], 301);
    assert_eq!(reply["result"]["content"][0]["type"], "text");
    let lower = text.to_lowercase();
    assert!(lower.contains(&fixture.title.to_lowercase()), "{text}");
    assert!(lower.contains(&fixture.app.to_lowercase()), "{text}");
    for marker in UNCONFIRMED
        .iter()
        .chain(BASIS.iter())
        .chain(SCREEN_MARKERS.iter())
    {
        assert!(
            !lower.contains(marker),
            "confirmed reply must not hedge: {marker} in {text}"
        );
    }
    assert_eq!(reply["result"]["isError"], false);
    assert!(reply.get("error").is_none());
}

/// Given a private desktop with one window and no published active-window
/// property, whose application and title are observed independently by
/// programs the test runs.
/// When `tools/call` is sent for the focused-window tool.
/// Then the text reports that observed application and title, and contains
/// both a marker that focus is unconfirmed and a phrase naming the basis on
/// which the window was chosen, with no screen-invented text.
/// Why: spec clause 3 fallback; the out-of-scope clause. No assertion claims
/// a particular selection source.
#[test]
fn tools_call_discloses_selection_when_no_active_window_property_is_published() {
    let fixture = PrivateX::new(92, "komorebi-fallback-fixture", false);
    let reply = call_focused_window(&fixture.display, 401);
    let text = text_of(&reply);
    let lower = text.to_lowercase();
    assert!(!text.is_empty());
    assert!(lower.contains(&fixture.title.to_lowercase()), "{text}");
    assert!(lower.contains(&fixture.app.to_lowercase()), "{text}");
    assert!(
        UNCONFIRMED.iter().any(|m| lower.contains(m)),
        "must mark focus as unconfirmed: {text}"
    );
    assert!(
        BASIS.iter().any(|m| lower.contains(m)),
        "must name the basis of selection: {text}"
    );
    for marker in SCREEN_MARKERS {
        assert!(!lower.contains(marker), "no invented screen text: {text}");
    }
    assert!(reply.get("error").is_none());
}
