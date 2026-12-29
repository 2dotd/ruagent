//! Fake LSP server for `builtin::lsp` crash-loop tests (Go re-executes its
//! test binary as this server via `TestMain`; libtest writes to stdout
//! first, so the port uses a dedicated example binary).
//!
//! It records each spawn in the file named by
//! `DOCKER_AGENT_LSP_TEST_FAKE_SERVER_LOG`, answers the initialize/initialized
//! handshake once, then exits non-zero to simulate a crash after startup.

use std::io::{BufRead, BufReader, Write};

fn read_framed(r: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut len = 0usize;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length:") {
            len = n.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    Some(body)
}

fn main() {
    if let Ok(path) = std::env::var("DOCKER_AGENT_LSP_TEST_FAKE_SERVER_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "spawn");
        }
    }
    let mut stdin = BufReader::new(std::io::stdin());
    if let Some(body) = read_framed(&mut stdin) {
        let req: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        if req["method"] == "initialize" {
            let resp = serde_json::json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": {"capabilities": {}},
            })
            .to_string();
            let mut out = std::io::stdout();
            let ok = write!(out, "Content-Length: {}\r\n\r\n{resp}", resp.len()).is_ok()
                && out.flush().is_ok();
            if ok {
                let _ = read_framed(&mut stdin); // "initialized"; ignored.
            }
        }
    }
    std::process::exit(1);
}
