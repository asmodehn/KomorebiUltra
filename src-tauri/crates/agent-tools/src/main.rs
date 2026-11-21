//! Standalone stdio MCP server for Komorebi's agent tools.

use std::io::{self, BufRead, Write};

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { continue };
        if let Some(reply) = komorebi_agent_tools::handle(&line) {
            let _ = writeln!(out, "{reply}");
            let _ = out.flush();
        }
    }
}
