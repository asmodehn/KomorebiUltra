//! Focused-window detection, independent of the Tauri process.
//!
//! X11 first (Xwayland exposes ordinary windows there too). When the desktop
//! does not publish `_NET_ACTIVE_WINDOW`, fall back to the X input focus and
//! label the answer as unconfirmed. Nothing here guesses at *text*; that is a
//! later card's job.

use std::process::Command;

/// A window observed on the desktop, with the honesty level of the observation.
#[derive(Debug, Clone, PartialEq)]
pub struct FocusedWindow {
    pub app: String,
    pub title: String,
    /// `confirmed` when a single active-window property was published;
    /// otherwise a phrase that discloses the basis of the selection.
    pub basis: &'static str,
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Pull `"quoted strings"` out of an xprop line, ignoring escaped quotes.
fn quoted(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut inside = false;
    let mut escape = false;
    for ch in text.chars() {
        if escape {
            cur.push(ch);
            escape = false;
        } else if ch == '\\' && inside {
            escape = true;
        } else if ch == '"' {
            if inside {
                out.push(std::mem::take(&mut cur));
            }
            inside = !inside;
        } else if inside {
            cur.push(ch);
        }
    }
    out
}

/// `_NET_ACTIVE_WINDOW(CARDINAL) = 2097188` or
/// `_NET_ACTIVE_WINDOW(WINDOW): window id # 0x00600006` -> a usable `0x…` id.
fn window_id(text: &str) -> Option<String> {
    let token = text.split_whitespace().last()?;
    if token == "0" || token == "0x0" {
        return None;
    }
    if let Some(hex) = token.strip_prefix("0x") {
        return Some(format!("0x{hex}"));
    }
    let n: u64 = token.parse().ok()?;
    if n == 0 {
        return None;
    }
    Some(format!("0x{n:x}"))
}

/// Read `WM_CLASS` (app) and `_NET_WM_NAME`/`WM_NAME` (title) for one window.
fn props(id: &str) -> Option<(String, String)> {
    let text = run("xprop", &["-id", id, "WM_CLASS", "_NET_WM_NAME", "WM_NAME"])?;
    let mut app = None;
    let mut title = None;
    for line in text.lines() {
        let strings = quoted(line);
        let Some(first) = strings.first() else {
            continue;
        };
        if line.starts_with("WM_CLASS") {
            app = Some(first.clone());
        } else if (line.starts_with("_NET_WM_NAME") || line.starts_with("WM_NAME"))
            && title.is_none()
        {
            title = Some(first.clone());
        }
    }
    Some((app?, title?))
}

/// Best-effort focused window. The returned `basis` says how it was chosen.
pub fn focused_window() -> Option<FocusedWindow> {
    if let Some(root) = run("xprop", &["-root", "_NET_ACTIVE_WINDOW"]) {
        if let Some(id) = window_id(&root) {
            if let Some((app, title)) = props(&id) {
                return Some(FocusedWindow {
                    app,
                    title,
                    basis: "confirmed focus",
                });
            }
        }
    }

    // No active-window property: the X input focus is still useful context,
    // but the answer must disclose that focus could not be confirmed.
    if let Some(focus) = run("xdotool", &["getwindowfocus"]) {
        if let Some(id) = window_id(&focus) {
            if let Some((app, title)) = props(&id) {
                return Some(FocusedWindow {
                    app,
                    title,
                    basis: "using input focus (unconfirmed)",
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_active_window_formats() {
        assert_eq!(
            window_id("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x00600006"),
            Some("0x00600006".into())
        );
        assert_eq!(
            window_id("_NET_ACTIVE_WINDOW(CARDINAL) = 2097188"),
            Some("0x200024".into())
        );
        assert_eq!(window_id("_NET_ACTIVE_WINDOW(CARDINAL) = 0x0"), None);
        assert_eq!(
            window_id("_NET_ACTIVE_WINDOW:  no such atom on any window."),
            None
        );
    }

    #[test]
    fn parses_props() {
        let text = "WM_CLASS(STRING) = \"xmessage\", \"Xmessage\"\n\
                    _NET_WM_NAME(UTF8_STRING) = \"komorebi-focus-fixture\"\n";
        let mut app = None;
        let mut title = None;
        for line in text.lines() {
            let strings = quoted(line);
            let Some(first) = strings.first() else {
                continue;
            };
            if line.starts_with("WM_CLASS") {
                app = Some(first.clone());
            } else if (line.starts_with("_NET_WM_NAME") || line.starts_with("WM_NAME"))
                && title.is_none()
            {
                title = Some(first.clone());
            }
        }
        assert_eq!(app.as_deref(), Some("xmessage"));
        assert_eq!(title.as_deref(), Some("komorebi-focus-fixture"));
    }
}
