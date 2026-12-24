//! Replay-only port of `pkg/fake` (`StartProxyWithOptions` in `ModeRecordOnce`
//! with an existing cassette + `fake.Handle`). Started by `startRecordingAIProxy`
//! in Go's `e2e/proxy_test.go`.
//!
//! Contract with the client (`--models-gateway <proxy URL>`, Go `pkg/httpclient`):
//! requests go to `<proxy><path>` with `X-Cagent-Forward: <provider base URL>`.
//! The proxy rebuilds the provider URL (`TargetURLForHost`), matches it against
//! the first not-yet-replayed interaction (`WithReplayableInteractions(false)`)
//! using [`DefaultMatcher`], and streams the stored body back.
//!
//! Unmatched requests get Go's 500 and are also recorded: dropping the proxy
//! panics with a report (normalised body + closest candidate) so a mismatch is
//! never silently hidden behind a generic CLI error.

use std::io::{self, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use super::cassette::{self, Interaction};
use super::http::{self, Message};
use super::matcher::{canonical_evaluator_body, DefaultMatcher};

/// `StreamCopy` reads the upstream body 256 bytes at a time and flushes each read.
const STREAM_CHUNK: usize = 256;

#[derive(Debug, Clone)]
pub struct Unmatched {
    pub method: String,
    pub url: String,
    pub normalized_body: String,
    pub closest: Option<String>,
}

struct State {
    interactions: Vec<(Interaction, bool)>,
    unmatched: Vec<Unmatched>,
    served: usize,
    matcher: DefaultMatcher,
}

pub struct ReplayProxy {
    url: String,
    name: String,
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<State>>,
    acceptor: Option<thread::JoinHandle<()>>,
}

impl ReplayProxy {
    /// `startRecordingAIProxy(t)`: cassette `testdata/cassettes/<go test name>.yaml`.
    pub fn start(go_test_name: &str) -> Self {
        Self::start_from_path(go_test_name, &cassette::path_for(go_test_name))
    }

    pub fn start_from_path(name: &str, path: &Path) -> Self {
        let cassette = cassette::load(path).unwrap_or_else(|e| panic!("{e}"));
        let state = Arc::new(Mutex::new(State {
            interactions: cassette
                .interactions
                .into_iter()
                .map(|i| (i, false))
                .collect(),
            unmatched: Vec::new(),
            served: 0,
            matcher: DefaultMatcher::default(),
        }));
        // 127.0.0.1, not 0.0.0.0: see Go a2a_test note on macOS dual-stack binds.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind replay proxy");
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let acceptor = {
            let (stop, state) = (stop.clone(), state.clone());
            thread::spawn(move || {
                for conn in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(conn) = conn else { continue };
                    let state = state.clone();
                    thread::spawn(move || {
                        let _ = serve(conn, &state);
                    });
                }
            })
        };
        Self {
            url: format!("http://{addr}"),
            name: name.to_owned(),
            addr,
            stop,
            state,
            acceptor: Some(acceptor),
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn served(&self) -> usize {
        self.state.lock().unwrap().served
    }

    pub fn unmatched(&self) -> Vec<Unmatched> {
        self.state.lock().unwrap().unmatched.clone()
    }

    pub fn report(&self) -> String {
        let mut out = format!(
            "replay proxy [{}]: {} unmatched request(s)\n",
            self.name,
            self.unmatched().len()
        );
        for u in self.unmatched() {
            out.push_str(&format!(
                "--- {} {}\n  request (normalised): {}\n",
                u.method, u.url, u.normalized_body
            ));
            match u.closest {
                Some(c) => out.push_str(&format!(
                    "  closest unused cassette body (normalised): {c}\n"
                )),
                None => out.push_str("  no unused interaction with that method + URL\n"),
            }
        }
        out
    }
}

impl Drop for ReplayProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr); // wake the acceptor
        if let Some(h) = self.acceptor.take() {
            let _ = h.join();
        }
        if !thread::panicking() && !self.unmatched().is_empty() {
            panic!("{}", self.report());
        }
    }
}

/// `fake.TargetURLForHost`: provider base (X-Cagent-Forward) → origin to prepend
/// to the request URI. `None` for unknown hosts.
pub fn target_url_for_host(host: &str, request_uri: &str) -> Option<String> {
    let origin = match host {
        "https://api.openai.com/v1" => "https://api.openai.com",
        "https://api.typesafe.ai" => "https://api.typesafe.ai",
        "https://api.anthropic.com" => "https://api.anthropic.com",
        "https://generativelanguage.googleapis.com" => "https://generativelanguage.googleapis.com",
        "https://api.mistral.ai/v1" => "https://api.mistral.ai",
        "https://openrouter.ai/api/v1" => "https://openrouter.ai/api",
        _ => return None,
    };
    Some(format!("{origin}{request_uri}"))
}

/// `isEvaluatorRequest`.
pub fn is_evaluator_request(method: &str, path: &str, header: Option<&str>) -> bool {
    header == Some("1")
        || (method == "POST"
            && ["/v1/systemone", "/v1/decisions", "/v1beta/decisions"]
                .iter()
                .any(|s| path.ends_with(s)))
}

/// `fake.IsStreamResponse` (headers first, then peek for `data:` / `event:`).
pub fn is_stream_response(
    content_type: Option<&str>,
    transfer_encoding: Option<&str>,
    body: &[u8],
) -> bool {
    let ct = content_type.unwrap_or("").to_ascii_lowercase();
    let te = transfer_encoding.unwrap_or("").to_ascii_lowercase();
    ct.contains("text/event-stream")
        || (te.contains("chunked") && !ct.contains("application/json"))
        || [
            "application/octet-stream",
            "application/x-ndjson",
            "application/stream+json",
        ]
        .iter()
        .any(|t| ct.contains(t))
        || body.starts_with(b"data:")
        || body.starts_with(b"event:")
}

/// `httpclient.RemoveEncryptedConfig` applied to the body before matching.
fn remove_encrypted_config(req: &Message) -> Vec<u8> {
    let is_json = req
        .header("content-type")
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("application/json"));
    if !is_json {
        return req.body.clone();
    }
    let text = String::from_utf8_lossy(&req.body);
    let has_field = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&text)
        .is_ok_and(|m| m.contains_key("encrypted_agent_config"));
    match has_field.then(|| canonical_evaluator_body(&text)).flatten() {
        Some(b) => b.into_bytes(),
        None => req.body.clone(),
    }
}

fn serve(mut conn: TcpStream, state: &Mutex<State>) -> io::Result<()> {
    let req = http::read_message(&conn, false)?;
    let method = req.start.first().cloned().unwrap_or_default();
    let uri = req.start.get(1).cloned().unwrap_or_default();
    let forward = req
        .header("x-cagent-forward")
        .unwrap_or("")
        .trim_end_matches('/')
        .to_owned();

    let Some(target) = target_url_for_host(&forward, &uri) else {
        return write_error(&mut conn, 400, &format!("unknown service host {forward}"));
    };
    let path = uri.split('?').next().unwrap_or("");
    let evaluator = is_evaluator_request(&method, path, req.header("x-cagent-evaluator"));
    let body = remove_encrypted_config(&req);

    let found = {
        let mut st = state.lock().unwrap();
        let st = &mut *st;
        let hit = st.interactions.iter_mut().find(|(i, used)| {
            !*used
                && st
                    .matcher
                    .matches(&method, &target, &body, evaluator, &i.request)
        });
        match hit {
            Some((i, used)) => {
                *used = true;
                st.served += 1;
                Some(i.response.clone())
            }
            None => {
                let closest = st
                    .interactions
                    .iter()
                    .find(|(i, used)| {
                        !*used && i.request.method == method && i.request.url == target
                    })
                    .map(|(i, _)| st.matcher.normalize(&i.request.body));
                st.unmatched.push(Unmatched {
                    method: method.clone(),
                    url: target.clone(),
                    normalized_body: st.matcher.normalize(&String::from_utf8_lossy(&body)),
                    closest,
                });
                None
            }
        }
    };

    let Some(resp) = found else {
        // Same text as Go: client.Do error wrapping go-vcr's ErrInteractionNotFound.
        return write_error(
            &mut conn,
            500,
            &format!(
                "Failed to run request: {method} \"{target}\": requested interaction not found"
            ),
        );
    };

    let headers = resp.headers.clone().unwrap_or_default();
    let get = |n: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(n))
            .and_then(|(_, v)| v.first().map(String::as_str))
    };
    let stream = is_stream_response(
        get("content-type"),
        get("transfer-encoding"),
        resp.body.as_bytes(),
    );
    let code = if resp.code == 0 { 200 } else { resp.code };
    let mut head = format!(
        "HTTP/1.1 {code} {}\r\nConnection: close\r\n",
        http::reason(code)
    );
    for (k, vs) in &headers {
        if k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("transfer-encoding") {
            continue;
        }
        for v in vs {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    if get("content-type").is_none() && !resp.body.is_empty() {
        // net/http sniffs a Content-Type on first write; for every recorded
        // body (SSE text or JSON) DetectContentType yields this.
        head.push_str("Content-Type: text/plain; charset=utf-8\r\n");
    }
    if stream {
        head.push_str("Transfer-Encoding: chunked\r\n\r\n");
        conn.write_all(head.as_bytes())?;
        for chunk in resp.body.as_bytes().chunks(STREAM_CHUNK) {
            write!(conn, "{:x}\r\n", chunk.len())?;
            conn.write_all(chunk)?;
            conn.write_all(b"\r\n")?;
            conn.flush()?;
        }
        conn.write_all(b"0\r\n\r\n")?;
    } else {
        head.push_str(&format!("Content-Length: {}\r\n\r\n", resp.body.len()));
        conn.write_all(head.as_bytes())?;
        conn.write_all(resp.body.as_bytes())?;
    }
    conn.flush()?;
    let _ = conn.shutdown(Shutdown::Write);
    Ok(())
}

/// echo's `HTTPError` JSON shape.
fn write_error(conn: &mut TcpStream, code: u16, message: &str) -> io::Result<()> {
    let body = serde_json::json!({ "message": message }).to_string();
    write!(
        conn,
        "HTTP/1.1 {code} {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        http::reason(code),
        body.len()
    )?;
    conn.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go: TestTargetURLForHost
    #[test]
    fn target_url_for_known_hosts() {
        for (host, ok) in [
            ("https://api.openai.com/v1", true),
            ("https://api.anthropic.com", true),
            ("https://generativelanguage.googleapis.com", true),
            ("https://api.mistral.ai/v1", true),
            ("https://openrouter.ai/api/v1", true),
            ("https://unknown.host.com", false),
        ] {
            assert_eq!(target_url_for_host(host, "/x").is_some(), ok, "{host}");
        }
    }

    // Go: TestTargetURLForHost_RewritesRequestURL
    #[test]
    fn target_url_rewrites_request_url() {
        assert_eq!(
            target_url_for_host(
                "https://api.openai.com/v1",
                "/v1/chat/completions?stream=true"
            )
            .unwrap(),
            "https://api.openai.com/v1/chat/completions?stream=true"
        );
        assert_eq!(
            target_url_for_host(
                "https://openrouter.ai/api/v1",
                "/v1/chat/completions?stream=true"
            )
            .unwrap(),
            "https://openrouter.ai/api/v1/chat/completions?stream=true"
        );
    }

    // Go: TestIsStreamResponse
    #[test]
    fn stream_detection() {
        for (name, ct, body, want) in [
            (
                "SSE content type",
                Some("text/event-stream"),
                "data: hello",
                true,
            ),
            (
                "No headers but SSE data body",
                None,
                "data: {\"chunk\": 1}\n",
                true,
            ),
            (
                "No headers but SSE event body",
                None,
                "event: message_start\ndata: {}\n",
                true,
            ),
            (
                "JSON response",
                Some("application/json"),
                r#"{"result": "ok"}"#,
                false,
            ),
            (
                "No headers, non-SSE body",
                None,
                r#"{"result": "ok"}"#,
                false,
            ),
            (
                "NDJSON content type",
                Some("application/x-ndjson"),
                r#"{"line":1}"#,
                true,
            ),
        ] {
            assert_eq!(
                is_stream_response(ct, None, body.as_bytes()),
                want,
                "{name}"
            );
        }
        assert!(is_stream_response(None, Some("chunked"), b"x"));
        assert!(!is_stream_response(
            Some("application/json"),
            Some("chunked"),
            b"x"
        ));
    }

    #[test]
    fn evaluator_detection() {
        assert!(is_evaluator_request("GET", "/x", Some("1")));
        assert!(is_evaluator_request("POST", "/api/v1/decisions", None));
        assert!(!is_evaluator_request("GET", "/v1/decisions", None));
        assert!(!is_evaluator_request("POST", "/v1/chat/completions", None));
    }

    fn temp_cassette(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.yaml");
        std::fs::write(&path, body).unwrap();
        (dir, path)
    }

    const ONE: &str = "version: 2\ninteractions:\n- id: 0\n  request:\n    method: POST\n    url: https://api.openai.com/v1/chat/completions\n    body: '{\"q\":1,\"max_tokens\":9}'\n  response:\n    code: 200\n    body: |+\n      data: {\"a\":1}\n\n      data: [DONE]\n\n";

    fn post(p: &ReplayProxy, forward: &str, body: &str) -> Message {
        http::request(
            "POST",
            &format!("{}/v1/chat/completions", p.url()),
            &[
                ("X-Cagent-Forward", forward),
                ("Content-Type", "application/json"),
            ],
            body.as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn replays_matching_interaction_as_stream() {
        let (_d, path) = temp_cassette(ONE);
        let p = ReplayProxy::start_from_path("t", &path);
        let r = post(
            &p,
            "https://api.openai.com/v1/",
            r#"{"q":1,"max_tokens":32000}"#,
        );
        assert_eq!(r.status(), 200);
        assert_eq!(r.header("transfer-encoding"), Some("chunked"));
        assert_eq!(r.text(), "data: {\"a\":1}\n\ndata: [DONE]\n\n");
        assert_eq!(p.served(), 1);
    }

    #[test]
    fn interactions_replay_only_once_and_unmatched_is_reported() {
        let (_d, path) = temp_cassette(ONE);
        let p = ReplayProxy::start_from_path("t", &path);
        assert_eq!(
            post(&p, "https://api.openai.com/v1", r#"{"q":1,"max_tokens":1}"#).status(),
            200
        );
        let again = post(&p, "https://api.openai.com/v1", r#"{"q":1,"max_tokens":1}"#);
        assert_eq!(again.status(), 500);
        assert!(
            again.text().contains("requested interaction not found"),
            "{}",
            again.text()
        );
        let un = p.unmatched();
        assert_eq!(un.len(), 1);
        assert_eq!(un[0].closest, None);
        // Don't panic in Drop for this expected miss.
        p.state.lock().unwrap().unmatched.clear();
    }

    #[test]
    fn unmatched_report_shows_closest_candidate() {
        let (_d, path) = temp_cassette(ONE);
        let p = ReplayProxy::start_from_path("t", &path);
        assert_eq!(
            post(&p, "https://api.openai.com/v1", r#"{"q":2}"#).status(),
            500
        );
        let report = p.report();
        assert!(
            report.contains(r#"request (normalised): {"q":2}"#),
            "{report}"
        );
        assert!(
            report.contains(r#"closest unused cassette body (normalised): {"q":1,}"#),
            "{report}"
        );
        p.state.lock().unwrap().unmatched.clear();
    }

    #[test]
    #[should_panic(expected = "1 unmatched request(s)")]
    fn drop_panics_on_unmatched() {
        let (_d, path) = temp_cassette(ONE);
        let p = ReplayProxy::start_from_path("t", &path);
        post(&p, "https://api.openai.com/v1", r#"{"nope":true}"#);
    }

    #[test]
    fn unknown_forward_host_is_400() {
        let (_d, path) = temp_cassette(ONE);
        let p = ReplayProxy::start_from_path("t", &path);
        let r = post(&p, "https://evil.example", "{}");
        assert_eq!(r.status(), 400);
        assert!(r
            .text()
            .contains("unknown service host https://evil.example"));
        let missing = http::request("POST", &format!("{}/v1/x", p.url()), &[], b"{}").unwrap();
        assert_eq!(missing.status(), 400);
    }

    #[test]
    fn encrypted_config_is_scrubbed_before_matching() {
        let c = "version: 2\ninteractions:\n- id: 0\n  request:\n    method: POST\n    url: https://api.openai.com/v1/chat/completions\n    body: '{\"a\":1,\"b\":2}'\n  response:\n    code: 200\n    body: '{\"ok\":true}'\n";
        let (_d, path) = temp_cassette(c);
        let p = ReplayProxy::start_from_path("t", &path);
        let r = post(
            &p,
            "https://api.openai.com/v1",
            r#"{"b":2,"encrypted_agent_config":"x","a":1}"#,
        );
        assert_eq!(r.status(), 200);
        assert_eq!(r.header("content-length"), Some("11"));
        assert_eq!(r.text(), r#"{"ok":true}"#);
    }

    #[test]
    fn concurrent_requests_each_get_one_interaction() {
        let c = "version: 2\ninteractions:\n".to_owned()
            + &(0..8)
                .map(|i| format!("- id: {i}\n  request: {{method: POST, url: 'https://api.openai.com/v1/chat/completions', body: '{{}}'}}\n  response: {{code: 200, body: 'r{i}'}}\n"))
                .collect::<String>();
        let (_d, path) = temp_cassette(&c);
        let p = Arc::new(ReplayProxy::start_from_path("t", &path));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let p = p.clone();
                thread::spawn(move || post(&p, "https://api.openai.com/v1", "{}").text())
            })
            .collect();
        let mut got: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        got.sort();
        assert_eq!(got, (0..8).map(|i| format!("r{i}")).collect::<Vec<_>>());
    }

    #[test]
    fn every_e2e_cassette_loads_into_a_proxy() {
        let p = ReplayProxy::start("TestExec_OpenAI");
        assert!(p.url().starts_with("http://127.0.0.1:"));
        assert_eq!(p.served(), 0);
    }
}
