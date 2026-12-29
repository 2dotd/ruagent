//! Port of docker-agent `examples/chat`: a minimal REPL client for
//! `docker agent serve chat` over the OpenAI-compatible HTTP API.
//!
//! Deviation: Go uses the official `openai-go` SDK; there is no maintained
//! official Rust SDK, so this speaks the three endpoints it needs
//! (`GET /models`, `POST /chat/completions` plain and SSE) with reqwest.

use anyhow::{anyhow, bail, Result};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Go `openai.ChatCompletionMessageParamUnion` (user/assistant only here).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: content.into(),
        }
    }
}

pub struct Client {
    base_url: String,
    http: reqwest::Client,
}

impl Client {
    /// Go `openai.NewClient(WithBaseURL(base), WithAPIKey("not-needed"))`.
    pub fn new(base_url: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            // A loopback demo client for a local server. lint:allow(Lint/HTTPClientTransport)
            http: reqwest::Client::new(),
        }
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        // The chat server doesn't validate API keys; the SDK needs one.
        self.http
            .post(format!("{}{path}", self.base_url))
            .bearer_auth("not-needed")
    }

    /// Go `pickDefaultModel`: the first agent `/v1/models` advertises.
    pub async fn pick_default_model(&self) -> Result<String> {
        let page: Value = self
            .http
            .get(format!("{}/models", self.base_url))
            .bearer_auth("not-needed")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        page["data"]
            .as_array()
            .and_then(|d| d.first())
            .and_then(|m| m["id"].as_str())
            .map(str::to_string)
            .ok_or_else(|| anyhow!("server exposes no models"))
    }

    /// Go `chat`: sends the history, prints the reply (deltas when
    /// streaming) via `out`, and returns the assembled content.
    pub async fn chat(
        &self,
        model: &str,
        history: &[ChatMessage],
        stream: bool,
        mut out: impl FnMut(&str),
    ) -> Result<String> {
        let body = json!({"model": model, "messages": history, "stream": stream});
        let resp = self
            .post("/chat/completions")
            .json(&body)
            .send()
            .await?
            .error_for_status()?;
        if !stream {
            let v: Value = resp.json().await?;
            let Some(content) = v["choices"].as_array().and_then(|c| c.first()) else {
                bail!("server returned no choices");
            };
            let content = content["message"]["content"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            out(&content);
            out("\n");
            return Ok(content);
        }
        let mut reply = String::new();
        let mut parser = SseParser::default();
        let mut bytes = resp.bytes_stream();
        while let Some(chunk) = bytes.next().await {
            for data in parser.push(&chunk?) {
                if let Some(delta) = delta_content(&data)? {
                    out(&delta);
                    reply.push_str(&delta);
                }
            }
        }
        out("\n");
        Ok(reply)
    }
}

/// Incremental SSE `data:` extractor; yields one payload per event and
/// stops at `[DONE]`.
#[derive(Default)]
pub struct SseParser {
    buf: String,
    done: bool,
}

impl SseParser {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.push_str(&String::from_utf8_lossy(chunk));
        let mut events = Vec::new();
        while let Some(pos) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=pos).collect();
            let line = line.trim_end_matches(['\r', '\n']);
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim_start();
            if self.done {
                continue;
            }
            if data == "[DONE]" {
                self.done = true;
                continue;
            }
            events.push(data.to_string());
        }
        events
    }
}

/// `choices[0].delta.content` of one stream chunk; `None` when the chunk has
/// no choices or an empty delta (Go skips both).
pub fn delta_content(data: &str) -> Result<Option<String>> {
    let v: Value = serde_json::from_str(data)?;
    Ok(v["choices"]
        .as_array()
        .and_then(|c| c.first())
        .and_then(|c| c["delta"]["content"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn sse_parser_handles_split_chunks_and_done() {
        let mut p = SseParser::default();
        assert!(p.push(b"data: {\"a\"").is_empty());
        assert_eq!(
            p.push(b":1}\r\n\r\n: comment\ndata: [DONE]\ndata: late\n"),
            ["{\"a\":1}"]
        );
    }

    #[test]
    fn delta_content_skips_empty() {
        assert_eq!(
            delta_content(r#"{"choices":[{"delta":{"content":"hi"}}]}"#)
                .unwrap()
                .as_deref(),
            Some("hi")
        );
        assert_eq!(
            delta_content(r#"{"choices":[{"delta":{"content":""}}]}"#).unwrap(),
            None
        );
        assert_eq!(delta_content(r#"{"choices":[]}"#).unwrap(), None);
        assert!(delta_content("nope").is_err());
    }

    async fn serve(router: axum::Router) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
        url
    }

    #[tokio::test]
    async fn round_trip_against_fake_server() {
        use axum::routing::{get, post};
        let router = axum::Router::new()
            .route("/v1/models", get(|| async { axum::Json(json!({"data": [{"id": "root"}, {"id": "b"}]})) }))
            .route(
                "/v1/chat/completions",
                post(|axum::Json(body): axum::Json<Value>| async move {
                    assert_eq!(body["messages"][0]["role"], "user");
                    if body["stream"] == true {
                        "data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"llo\"}}]}\n\ndata: [DONE]\n\n".to_string()
                    } else {
                        json!({"choices": [{"message": {"content": "hello"}}]}).to_string()
                    }
                }),
            );
        let c = Client::new(&serve(router).await);
        assert_eq!(c.pick_default_model().await.unwrap(), "root");
        let history = [ChatMessage::user("hi")];
        let mut printed = String::new();
        assert_eq!(
            c.chat("root", &history, true, |s| printed.push_str(s))
                .await
                .unwrap(),
            "hello"
        );
        assert_eq!(printed, "hello\n");
        assert_eq!(
            c.chat("root", &history, false, |_| {}).await.unwrap(),
            "hello"
        );
    }

    #[tokio::test]
    async fn no_models_is_an_error() {
        use axum::routing::get;
        let router = axum::Router::new().route(
            "/v1/models",
            get(|| async { axum::Json(json!({"data": []})) }),
        );
        let err = Client::new(&serve(router).await)
            .pick_default_model()
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "server exposes no models");
    }
}
