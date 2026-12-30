//! Port of `github.com/rumpl/harness/opencode` (`opencode.go`, `parse.go`,
//! `runner.go`): the opencode driver. Turns run through opencode's local
//! HTTP/SSE server (`opencode serve`), whose event stream carries token
//! deltas the `run --format json` output lacks.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::harness::{HarnessEvent, HarnessEventType as T, HarnessUsage};
use serde_json::{json, Map, Value};

use super::base::{
    event, extract_usage, json_object_string, other, parse_json, str_field, CliProvider,
    StreamParser, StreamingProvider, MAX_STREAM_LINE_BYTES,
};

/// Go `serverReadyTimeout`.
const SERVER_READY_TIMEOUT: Duration = Duration::from_secs(10);

/// Go `opencode.provider`.
#[derive(Debug, Clone, Default)]
pub struct Provider {
    model: String,
    agent: String,
    thinking: bool,
}

impl Provider {
    /// Go `opencode.New` + `WithAgent` / `WithThinking`.
    pub fn new(model: &str, agent: &str, thinking: bool) -> Self {
        Self {
            model: model.to_string(),
            agent: agent.to_string(),
            thinking,
        }
    }

    fn args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        let mut args: Vec<String> = [
            "opencode",
            "run",
            "--format",
            "json",
            "--dangerously-skip-permissions",
        ]
        .map(String::from)
        .to_vec();
        if !self.model.is_empty() {
            args.extend(["--model".into(), self.model.clone()]);
        }
        if !self.agent.is_empty() {
            args.extend(["--agent".into(), self.agent.clone()]);
        }
        if self.thinking {
            args.push("--thinking".into());
        }
        if !session_id.is_empty() {
            args.extend(["--session".into(), session_id.to_string()]);
        }
        args.push(prompt.to_string());
        args
    }
}

impl CliProvider for Provider {
    fn name(&self) -> &str {
        "opencode"
    }
    fn print_args(&self, prompt: &str) -> Vec<String> {
        self.args("", prompt)
    }
    fn resume_args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        self.args(session_id, prompt)
    }
    fn new_parser(&self) -> Box<dyn StreamParser> {
        Box::<Parser>::default()
    }
    fn streaming(&self) -> Option<&dyn StreamingProvider> {
        Some(self)
    }
}

#[async_trait]
impl StreamingProvider for Provider {
    async fn run(
        &self,
        ctx: &Context,
        prompt: &str,
        handle: &mut (dyn FnMut(HarnessEvent) + Send),
    ) -> Result<()> {
        self.run_turn(ctx, "", prompt, handle).await
    }

    async fn resume(
        &self,
        ctx: &Context,
        session_id: &str,
        prompt: &str,
        handle: &mut (dyn FnMut(HarnessEvent) + Send),
    ) -> Result<()> {
        self.run_turn(ctx, session_id, prompt, handle).await
    }
}

impl Provider {
    /// Go `provider.run`.
    async fn run_turn(
        &self,
        ctx: &Context,
        resume_session_id: &str,
        prompt: &str,
        handle: &mut (dyn FnMut(HarnessEvent) + Send),
    ) -> Result<()> {
        let (provider_id, model_id) = split_model(&self.model)?;
        let cwd = std::env::current_dir()
            .map_err(|e| other(format!("get cwd: {e}")))?
            .to_string_lossy()
            .into_owned();
        let port = free_port()?;
        let base_url = format!("http://127.0.0.1:{port}");

        let mut cmd = tokio::process::Command::new("opencode");
        cmd.args([
            "serve",
            "--hostname",
            "127.0.0.1",
            "--port",
            &port.to_string(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .env_remove("OPENCODE_SERVER_PASSWORD")
        // Go stopCommand: the server never outlives the turn.
        .kill_on_drop(true);
        let _server = cmd
            .spawn()
            .map_err(|e| other(format!("start opencode server: {e}")))?;

        let client = ruagent_platform::httpclient::HttpClient::new()
            .inner()
            .clone();
        let dir = directory_query(&cwd);
        let turn = async {
            wait_for_server(&client, &base_url).await?;
            let session_id = if resume_session_id.is_empty() {
                self.create_session(&client, &base_url, &dir, provider_id, model_id, prompt)
                    .await?
            } else {
                require_session(&client, &base_url, &dir, resume_session_id).await?;
                resume_session_id.to_string()
            };
            let mut sid = event(T::SessionId);
            sid.session_id = session_id.clone();
            handle(sid);

            let events = open_event_stream(&client, &base_url, &dir).await?;
            let post = self.post_prompt(
                &client,
                &base_url,
                &dir,
                &session_id,
                provider_id,
                model_id,
                prompt,
            );
            tokio::pin!(post);
            let mut parser = Parser::default();
            let read = read_events(events, &session_id, &mut parser, handle);
            tokio::pin!(read);
            // Go cancels the event stream when the post fails.
            let mut post_result: Option<Result<()>> = None;
            let read_result = loop {
                tokio::select! {
                    r = &mut post, if post_result.is_none() => {
                        r?;
                        post_result = Some(Ok(()));
                    }
                    r = &mut read => break r,
                }
            };
            match read_result {
                Err(e) => return Err(e),
                Ok(false) => return Err(other("opencode stream ended before result")),
                Ok(true) => {}
            }
            if let Some(r) = post_result {
                return r;
            }
            // The final SSE event is enough; do not hang if the HTTP
            // request takes a little longer to close.
            match tokio::time::timeout(Duration::from_secs(5), post).await {
                Ok(r) => r,
                Err(_) => Ok(()),
            }
        };
        tokio::select! {
            r = turn => r,
            _ = ctx.cancelled() => Err(Error::Cancelled),
        }
    }

    /// Go `createSession`.
    async fn create_session(
        &self,
        client: &reqwest::Client,
        base_url: &str,
        dir: &str,
        provider_id: &str,
        model_id: &str,
        prompt: &str,
    ) -> Result<String> {
        let mut body = json!({
            "title": title_from_prompt(prompt),
            "model": {"providerID": provider_id, "id": model_id},
        });
        if !self.agent.is_empty() {
            body["agent"] = json!(self.agent);
        }
        let resp = do_json(
            client,
            reqwest::Method::POST,
            &format!("{base_url}/session?{dir}"),
            Some(body),
        )
        .await
        .map_err(|e| other(format!("create opencode session: {e}")))?;
        let id = resp.get("id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() {
            return Err(other("create opencode session: empty session id"));
        }
        Ok(id.to_string())
    }

    /// Go `postPrompt`.
    #[allow(clippy::too_many_arguments)]
    async fn post_prompt(
        &self,
        client: &reqwest::Client,
        base_url: &str,
        dir: &str,
        session_id: &str,
        provider_id: &str,
        model_id: &str,
        prompt: &str,
    ) -> Result<()> {
        let mut body = json!({
            "model": {"providerID": provider_id, "modelID": model_id},
            "parts": [{"type": "text", "text": prompt}],
        });
        if !self.agent.is_empty() {
            body["agent"] = json!(self.agent);
        }
        let url = format!(
            "{base_url}/session/{}/message?{dir}",
            path_escape(session_id)
        );
        do_json(client, reqwest::Method::POST, &url, Some(body))
            .await
            .map(|_| ())
            .map_err(|e| other(format!("send opencode prompt: {e}")))
    }
}

/// Go `requireSession`.
async fn require_session(
    client: &reqwest::Client,
    base_url: &str,
    dir: &str,
    session_id: &str,
) -> Result<()> {
    let url = format!("{base_url}/session/{}?{dir}", path_escape(session_id));
    let resp = do_json(client, reqwest::Method::GET, &url, None)
        .await
        .map_err(|e| other(format!("resume opencode session {session_id:?}: {e}")))?;
    if resp
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        return Err(other(format!(
            "resume opencode session {session_id:?}: empty session id"
        )));
    }
    Ok(())
}

/// Go `readEvents`: `data: ` SSE lines for this session, until a result.
async fn read_events(
    resp: reqwest::Response,
    session_id: &str,
    parser: &mut Parser,
    handle: &mut (dyn FnMut(HarnessEvent) + Send),
) -> Result<bool> {
    let mut stream = resp.bytes_stream();
    let mut pending: Vec<u8> = Vec::new();
    let mut on_line = |line: &[u8]| -> bool {
        let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line));
        let Some(data) = line.strip_prefix("data: ") else {
            return false;
        };
        if data.is_empty() {
            return false;
        }
        let sid = event_session_id(data);
        if !sid.is_empty() && sid != session_id {
            return false;
        }
        for ev in parser.parse_line(data) {
            let done = ev.kind == T::Result;
            handle(ev);
            if done {
                return true;
            }
        }
        false
    };
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| other(format!("read opencode event stream: {e}")))?;
        pending.extend_from_slice(&chunk);
        while let Some(i) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=i).collect();
            if on_line(&line[..line.len() - 1]) {
                return Ok(true);
            }
        }
        if pending.len() > MAX_STREAM_LINE_BYTES {
            return Err(other("read opencode event stream: token too long"));
        }
    }
    if !pending.is_empty() && on_line(&pending) {
        return Ok(true);
    }
    Ok(false)
}

/// Go `openEventStream`.
async fn open_event_stream(
    client: &reqwest::Client,
    base_url: &str,
    dir: &str,
) -> Result<reqwest::Response> {
    let resp = client
        .get(format!("{base_url}/event?{dir}"))
        .send()
        .await
        .map_err(|e| other(format!("open opencode event stream: {e}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = limited_text(resp).await;
        return Err(other(format!(
            "open opencode event stream: {status}: {body}"
        )));
    }
    Ok(resp)
}

/// Go `waitForServer`.
async fn wait_for_server(client: &reqwest::Client, base_url: &str) -> Result<()> {
    let deadline = tokio::time::Instant::now() + SERVER_READY_TIMEOUT;
    loop {
        if server_healthy(client, base_url).await {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(other("wait for opencode server: context deadline exceeded"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Go `serverHealthy`.
async fn server_healthy(client: &reqwest::Client, base_url: &str) -> bool {
    match client
        .get(format!("{base_url}/global/health"))
        .timeout(Duration::from_secs(1))
        .send()
        .await
    {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

/// Go `doJSON`: non-2xx statuses become `"<status>: <body>"` errors.
async fn do_json(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: &str,
    body: Option<Value>,
) -> std::result::Result<Value, String> {
    let mut req = client.request(method, url);
    if let Some(body) = body {
        req = req.json(&body);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        let status = resp.status();
        return Err(format!("{status}: {}", limited_text(resp).await));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

async fn limited_text(resp: reqwest::Response) -> String {
    let bytes = resp.bytes().await.unwrap_or_default();
    let cut = &bytes[..bytes.len().min(4096)];
    String::from_utf8_lossy(cut).trim().to_string()
}

/// Go `eventSessionID`.
fn event_session_id(data: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return String::new();
    };
    let props = &v["properties"];
    for id in [
        &props["sessionID"],
        &props["part"]["sessionID"],
        &props["info"]["sessionID"],
    ] {
        if let Some(id) = id.as_str().filter(|s| !s.is_empty()) {
            return id.to_string();
        }
    }
    String::new()
}

/// Go `splitModel`.
fn split_model(model: &str) -> Result<(&str, &str)> {
    match model.split_once('/') {
        Some((p, m)) if !p.is_empty() && !m.is_empty() => Ok((p, m)),
        _ => Err(other(format!(
            "opencode model must be in provider/model form, got {model:?}"
        ))),
    }
}

/// Go `titleFromPrompt`.
fn title_from_prompt(prompt: &str) -> String {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return "harness run".into();
    }
    prompt.chars().take(80).collect()
}

/// Go `directoryQuery` (`url.Values.Encode`).
fn directory_query(cwd: &str) -> String {
    format!("directory={}", query_escape(cwd))
}

fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Go `url.PathEscape`.
fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b'$'
            | b'&'
            | b'+'
            | b','
            | b':'
            | b';'
            | b'='
            | b'@' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Go `freePort`.
fn free_port() -> Result<u16> {
    let ln = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| other(format!("find free port: {e}")))?;
    ln.local_addr()
        .map(|a| a.port())
        .map_err(|e| other(format!("find free port: {e}")))
}

// ---- parse.go ---------------------------------------------------------------

/// Go `harness.Usage` with the fields opencode accumulates.
#[derive(Debug, Clone, Copy, Default)]
struct Usage {
    input_tokens: i64,
    output_tokens: i64,
    cache_read_input_tokens: i64,
    cache_creation_input_tokens: i64,
    total_cost_usd: f64,
    num_turns: i64,
    duration_ms: i64,
}

impl Usage {
    fn harness(self) -> HarnessUsage {
        HarnessUsage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_input_tokens: self.cache_read_input_tokens,
            cache_creation_input_tokens: self.cache_creation_input_tokens,
            total_cost_usd: self.total_cost_usd,
        }
    }
}

/// Go `opencode.parser`.
#[derive(Default)]
pub struct Parser {
    last_text: String,
    usage: Usage,
    have_usage: bool,
    started_at: i64,
    part_types: HashMap<String, String>,
    streamed_parts: HashSet<String>,
}

impl StreamParser for Parser {
    fn parse_line(&mut self, line: &str) -> Vec<HarnessEvent> {
        let Some(obj) = parse_json(line) else {
            return Vec::new();
        };
        match str_field(&obj, "type") {
            "message.part.updated" => self.parse_part_updated(&obj),
            "message.part.delta" => self.parse_part_delta(&obj),
            "session.status" => self.parse_session_status(&obj),
            "step_start" => {
                self.start_step(event_timestamp(&obj));
                let sid = str_field(&obj, "sessionID");
                if sid.is_empty() {
                    return Vec::new();
                }
                let mut ev = event(T::SessionId);
                ev.session_id = sid.to_string();
                vec![ev]
            }
            "step_finish" => match event_part(&obj) {
                Some(part) => self.finish_step(part, event_timestamp(&obj)),
                None => Vec::new(),
            },
            "text" => event_part(&obj)
                .map(|p| self.parse_text_part(p))
                .unwrap_or_default(),
            "reasoning" => event_part(&obj)
                .map(|p| self.parse_reasoning_part(p))
                .unwrap_or_default(),
            "tool_use" | "tool" => event_part(&obj).map(parse_tool_part).unwrap_or_default(),
            "usage" => self.parse_usage_event(&obj),
            _ => Vec::new(),
        }
    }
}

impl Parser {
    fn parse_part_updated(&mut self, obj: &Map<String, Value>) -> Vec<HarnessEvent> {
        let Some(part) = event_part(obj) else {
            return Vec::new();
        };
        self.remember_part(part);
        match str_field(part, "type") {
            "text" => self.parse_text_part(part),
            "reasoning" => self.parse_reasoning_part(part),
            "tool" => parse_tool_part(part),
            "step-start" => {
                self.start_step(event_timestamp(obj));
                Vec::new()
            }
            "step-finish" => self.finish_step(part, event_timestamp(obj)),
            _ => Vec::new(),
        }
    }

    fn parse_text_part(&mut self, part: &Map<String, Value>) -> Vec<HarnessEvent> {
        let text = str_field(part, "text");
        if !has_time_end(part) || text.is_empty() || self.was_streamed(part) {
            return Vec::new();
        }
        self.last_text.push_str(text);
        let mut ev = event(T::Text);
        ev.text = text.to_string();
        vec![ev]
    }

    fn parse_reasoning_part(&mut self, part: &Map<String, Value>) -> Vec<HarnessEvent> {
        let text = str_field(part, "text");
        if !has_time_end(part) || text.is_empty() || self.was_streamed(part) {
            return Vec::new();
        }
        let mut ev = event(T::Reasoning);
        ev.reasoning = text.to_string();
        vec![ev]
    }

    fn parse_part_delta(&mut self, obj: &Map<String, Value>) -> Vec<HarnessEvent> {
        let Some(props) = obj.get("properties").and_then(Value::as_object) else {
            return Vec::new();
        };
        if str_field(props, "field") != "text" {
            return Vec::new();
        }
        let delta = str_field(props, "delta");
        if delta.is_empty() {
            return Vec::new();
        }
        let part_id = str_field(props, "partID");
        if !part_id.is_empty() {
            self.streamed_parts.insert(part_id.to_string());
        }
        if self.part_types.get(part_id).map(String::as_str) == Some("reasoning") {
            let mut ev = event(T::Reasoning);
            ev.reasoning = delta.to_string();
            return vec![ev];
        }
        self.last_text.push_str(delta);
        let mut ev = event(T::Text);
        ev.text = delta.to_string();
        vec![ev]
    }

    fn start_step(&mut self, started_at: i64) {
        self.last_text.clear();
        self.part_types.clear();
        self.streamed_parts.clear();
        if self.started_at == 0 {
            self.started_at = started_at;
        }
    }

    fn finish_step(&mut self, part: &Map<String, Value>, ended_at: i64) -> Vec<HarnessEvent> {
        if let Some(u) = extract_opencode_usage(part) {
            self.add_usage(u);
        }
        if !is_final_step_reason(str_field(part, "reason")) {
            self.last_text.clear();
            self.part_types.clear();
            self.streamed_parts.clear();
            return Vec::new();
        }
        self.emit_result(ended_at)
    }

    fn parse_usage_event(&mut self, obj: &Map<String, Value>) -> Vec<HarnessEvent> {
        if let Some(u) = extract_opencode_usage(obj) {
            self.add_usage(u);
        }
        if self.last_text.is_empty() {
            return Vec::new();
        }
        self.emit_result(int_field_or(obj, "timestamp", 0))
    }

    fn parse_session_status(&mut self, obj: &Map<String, Value>) -> Vec<HarnessEvent> {
        match obj.get("properties").and_then(Value::as_object) {
            Some(props) if str_field(props, "status") == "idle" => self.emit_result(0),
            _ => Vec::new(),
        }
    }

    fn add_usage(&mut self, u: Usage) {
        self.have_usage = true;
        self.usage.input_tokens += u.input_tokens;
        self.usage.output_tokens += u.output_tokens;
        self.usage.cache_read_input_tokens += u.cache_read_input_tokens;
        self.usage.cache_creation_input_tokens += u.cache_creation_input_tokens;
        self.usage.total_cost_usd += u.total_cost_usd;
        self.usage.duration_ms += u.duration_ms;
        self.usage.num_turns += if u.num_turns != 0 { u.num_turns } else { 1 };
    }

    fn emit_result(&mut self, ended_at: i64) -> Vec<HarnessEvent> {
        if self.last_text.is_empty() && !self.have_usage {
            return Vec::new();
        }
        let usage = self.have_usage.then(|| {
            let mut u = self.usage;
            if self.started_at != 0 && ended_at > self.started_at {
                u.duration_ms = ended_at - self.started_at;
            }
            u.harness()
        });
        let mut ev = event(T::Result);
        ev.result = std::mem::take(&mut self.last_text);
        ev.usage = usage;
        *self = Self::default();
        vec![ev]
    }

    fn remember_part(&mut self, part: &Map<String, Value>) {
        let (id, typ) = (str_field(part, "id"), str_field(part, "type"));
        if !id.is_empty() && !typ.is_empty() {
            self.part_types.insert(id.to_string(), typ.to_string());
        }
    }

    fn was_streamed(&self, part: &Map<String, Value>) -> bool {
        let id = str_field(part, "id");
        !id.is_empty() && self.streamed_parts.contains(id)
    }
}

fn parse_tool_part(part: &Map<String, Value>) -> Vec<HarnessEvent> {
    let mut name = str_field(part, "tool");
    if name.is_empty() {
        name = str_field(part, "name");
    }
    if name.is_empty() {
        return Vec::new();
    }
    let Some(state) = part.get("state").and_then(Value::as_object) else {
        return Vec::new();
    };
    let status = str_field(state, "status");
    if status != "completed" && status != "error" {
        return Vec::new();
    }
    let id = str_field(part, "id");
    let mut call = event(T::ToolCall);
    call.tool_id = id.to_string();
    call.tool_name = name.to_string();
    call.tool_args = json_object_string(state.get("input"));
    let mut result = event(T::ToolResult);
    result.tool_id = id.to_string();
    result.tool_name = name.to_string();
    result.tool_output = opencode_tool_output(state);
    result.tool_error = status == "error";
    vec![call, result]
}

const OUTPUT_FIELDS: &[&str] = &["output", "stdout", "stderr", "error"];

fn first_string_field<'a>(m: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| m.get(*k).and_then(Value::as_str))
}

fn opencode_tool_output(state: &Map<String, Value>) -> String {
    first_string_field(state, OUTPUT_FIELDS)
        .or_else(|| {
            state
                .get("metadata")
                .and_then(Value::as_object)
                .and_then(|m| first_string_field(m, OUTPUT_FIELDS))
        })
        .unwrap_or("")
        .to_string()
}

fn event_part(obj: &Map<String, Value>) -> Option<&Map<String, Value>> {
    if let Some(part) = obj.get("part").and_then(Value::as_object) {
        return Some(part);
    }
    obj.get("properties")?.get("part")?.as_object()
}

fn event_timestamp(obj: &Map<String, Value>) -> i64 {
    let ts = int_field_or(obj, "timestamp", 0);
    if ts != 0 {
        return ts;
    }
    obj.get("properties")
        .and_then(Value::as_object)
        .map(|p| int_field_or(p, "time", 0))
        .unwrap_or(0)
}

fn is_final_step_reason(reason: &str) -> bool {
    !matches!(reason, "" | "tool-calls" | "tool_calls")
}

fn extract_opencode_usage(obj: &Map<String, Value>) -> Option<Usage> {
    if let Some(u) = obj
        .get("part")
        .and_then(Value::as_object)
        .and_then(extract_opencode_usage_from_map)
    {
        return Some(u);
    }
    extract_opencode_usage_from_map(obj)
}

fn extract_opencode_usage_from_map(obj: &Map<String, Value>) -> Option<Usage> {
    if let Some(u) = extract_usage(obj) {
        return Some(Usage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cache_read_input_tokens: u.cache_read_input_tokens,
            cache_creation_input_tokens: u.cache_creation_input_tokens,
            total_cost_usd: u.total_cost_usd,
            num_turns: int_field_or(obj, "num_turns", 0),
            duration_ms: int_field_or(obj, "duration_ms", 0),
        });
    }
    if let Some(u) = obj
        .get("usage")
        .and_then(Value::as_object)
        .and_then(|raw| extract_opencode_token_usage(raw, obj))
    {
        return Some(u);
    }
    obj.get("tokens")
        .and_then(Value::as_object)
        .and_then(|raw| extract_opencode_token_usage(raw, obj))
}

fn extract_opencode_token_usage(
    tokens: &Map<String, Value>,
    container: &Map<String, Value>,
) -> Option<Usage> {
    let mut u = Usage {
        input_tokens: int_any_field(tokens, &["input", "input_tokens"])?,
        output_tokens: int_any_field(tokens, &["output", "output_tokens"])?,
        ..Default::default()
    };
    if let Some(cache) = tokens.get("cache").and_then(Value::as_object) {
        u.cache_read_input_tokens = int_field_or(cache, "read", 0);
        u.cache_creation_input_tokens = int_field_or(cache, "write", 0);
    }
    if let Some(v) = int_any_field(
        tokens,
        &[
            "cache_read_input_tokens",
            "cached_input_tokens",
            "cacheRead",
        ],
    ) {
        u.cache_read_input_tokens = v;
    }
    if let Some(v) = int_any_field(tokens, &["cache_creation_input_tokens", "cacheWrite"]) {
        u.cache_creation_input_tokens = v;
    }
    if let Some(v) = float_any_field(container, &["cost", "total_cost_usd"])
        .or_else(|| float_any_field(tokens, &["cost", "total_cost_usd"]))
    {
        u.total_cost_usd = v;
    }
    u.num_turns = int_field_or(container, "num_turns", int_field_or(tokens, "num_turns", 0));
    u.duration_ms = int_field_or(
        container,
        "duration_ms",
        int_field_or(tokens, "duration_ms", 0),
    );
    Some(u)
}

/// Go `hasTimeEnd`.
fn has_time_end(part: &Map<String, Value>) -> bool {
    let Some(end) = part
        .get("time")
        .and_then(Value::as_object)
        .and_then(|t| t.get("end"))
    else {
        return false;
    };
    match end {
        Value::Null => false,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn int_field_or(m: &Map<String, Value>, key: &str, fallback: i64) -> i64 {
    int_any_field(m, &[key]).unwrap_or(fallback)
}

fn int_any_field(m: &Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .find_map(|k| m.get(*k).and_then(Value::as_f64).map(|f| f as i64))
}

fn float_any_field(m: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| m.get(*k).and_then(Value::as_f64))
}
