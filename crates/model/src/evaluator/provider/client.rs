//! Port of `pkg/evaluator/provider/client.go`: the shared evaluation flow —
//! timeout, state validation, credential lookup, the Decisions request,
//! response decoding, and usage observation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Error};
use http::header::{HeaderValue, ACCEPT, CONTENT_TYPE};
use reqwest::Url;
use ruagent_core::Context;
use ruagent_platform::catalog;
use ruagent_platform::environment::Provider as EnvProvider;
use ruagent_platform::evaluator::{observe_usage, EvaluatorResult, TerminalError, UsageRecord};
use ruagent_platform::httpclient::{HttpClient, Middleware, Next, RetryPolicy};
use serde::Deserialize;
use serde_json::{value::RawValue, Value};

use crate::config::environment as mirror_env;
use crate::provider::modelsgateway::gateway;
use crate::provider::options::ModelOptions;

use super::{gateway_model_config, usage, CtxEnv, MAX_RESPONSE_BYTES};

/// The deadline fired rather than the parent being cancelled; drives the
/// `context.Canceled` vs `context.DeadlineExceeded` error identity Go's
/// `ctx.Err()` provides (typesafe_test.go
/// TestEvaluateCancellationAndTimeout, provider_test.go
/// TestEvaluateCanceledBeforeLookup).
pub(crate) type DeadlineState = Arc<AtomicBool>;

/// Go `context.Canceled` / `context.DeadlineExceeded` sentinels, chosen by
/// whether the evaluation deadline fired first.
fn cancel_error(deadline: &DeadlineState) -> Error {
    if deadline.load(Ordering::SeqCst) {
        anyhow!("context deadline exceeded")
    } else {
        anyhow!("context canceled")
    }
}

/// Go `requestError` (client.go:150): preserve cancellation identity without
/// exposing transport errors or URLs.
fn request_error(ctx: &Context, deadline: &DeadlineState, message: &str) -> Error {
    if ctx.is_cancelled() {
        anyhow!("{message}: {}", cancel_error(deadline))
    } else {
        anyhow!("{}", message)
    }
}

/// Go `blockReasons` (client.go:117): Decisions input-safety reasons;
/// anything else is not echoed back.
const BLOCK_REASONS: [&str; 6] = [
    "safety",
    "other",
    "blocklist",
    "prohibited_content",
    "image_safety",
    "content_blocked",
];

/// Go `blockedError` (client.go:119).
fn blocked_error(reason: &str) -> Error {
    if !BLOCK_REASONS.contains(&reason) {
        return anyhow!("evaluator input was blocked by provider filters");
    }
    anyhow!("evaluator input was blocked by provider filters ({reason})")
}

/// Go `payload`/`result` func params of `evaluatorClient.evaluate`.
pub(crate) trait Payloads: Send + Sync {
    fn payload(&self, raw_state: &[u8]) -> Result<Vec<u8>, Error>;
    /// Go passes `response.Answers` (a `json.RawMessage`) untouched, so a
    /// per-answer decode failure (e.g. an overflowing number) cannot break
    /// the response-level usage accounting.
    fn result(
        &self,
        raw_answers: Option<&RawValue>,
        record: &UsageRecord,
    ) -> Result<EvaluatorResult, Error>;
}

/// Go `evaluatorClient` (client.go:24): the shared half of every backend.
pub(crate) struct EvaluatorClient {
    pub(super) client: HttpClient,
    pub(super) env: Arc<dyn EnvProvider>,
    pub(super) endpoint: String,
    pub(super) token_key: String,
    pub(super) model: String,
    pub(super) timeout: Duration,
    pub(super) cost: Option<ruagent_config::latest::CostConfig>,
    pub(super) official_pricing: bool,
    pub(super) provider: String,
    pub(super) base_url: String,
    pub(super) model_opts: ModelOptions,
}

/// `connection` returns the HTTP client, endpoint and credential; `api_key`
/// reports a provider API key rather than a bearer token.
struct Connection {
    client: HttpClient,
    endpoint: String,
    token: String,
    api_key: bool,
}

impl EvaluatorClient {
    async fn connection(
        &self,
        ctx: &Context,
        deadline: &DeadlineState,
    ) -> Result<Connection, Error> {
        let gateway = self.model_opts.gateway();
        if !gateway.is_empty() {
            // Go: `u, _ := url.Parse(p.endpoint)` — a parse error leaves the
            // zero URL whose EscapedPath is "".
            let path_suffix = Url::parse(&self.endpoint)
                .map(|u| u.path().to_string())
                .unwrap_or_default();
            // Go trims trailing "/" from the gateway's escaped path and
            // re-renders the URL (RawPath drives String()).
            let gateway_url = trim_gateway_path(gateway).ok_or_else(|| {
                request_error(ctx, deadline, "failed to authenticate evaluator gateway")
            })?;
            let cfg = gateway_model_config(&self.provider, &self.model, &self.base_url);
            let env = Arc::new(CtxEnv {
                ctx: ctx.clone(),
                inner: self.env.clone(),
            }) as Arc<dyn mirror_env::Provider>;
            let connection = tokio::select! {
                r = gateway::new_gateway_client(
                    Some(env),
                    &gateway_url,
                    &self.base_url,
                    &path_suffix,
                    &cfg,
                    Some(&self.model_opts),
                    vec![Arc::new(EvaluatorHeader) as Arc<dyn Middleware>],
                ) => r,
                _ = ctx.cancelled() => return Err(cancel_error(deadline)),
            }
            .map_err(|e| {
                tracing::debug!(error = %e, "evaluator gateway connection failed");
                request_error(ctx, deadline, "failed to authenticate evaluator gateway")
            })?;
            // Go: `connection.HTTPClient.CheckRedirect = ErrUseLastResponse`.
            let mut client = connection.http_client.no_redirect();
            client.retry = RetryPolicy::none();
            return Ok(Connection {
                client,
                endpoint: connection.base_url,
                token: connection.auth_token,
                api_key: false,
            });
        }
        if let Some(source) = self.model_opts.token_source() {
            let token = tokio::select! {
                r = source(ctx) => r,
                _ = ctx.cancelled() => return Err(cancel_error(deadline)),
            };
            let token = token.map_err(|_| {
                request_error(ctx, deadline, "failed to resolve evaluator credentials")
            })?;
            if ctx.is_cancelled() {
                return Err(cancel_error(deadline));
            }
            return Ok(Connection {
                client: self.client.clone(),
                endpoint: self.endpoint.clone(),
                token,
                api_key: false,
            });
        }
        for key in catalog::token_keys(&self.provider, &self.token_key) {
            let token = tokio::select! {
                t = self.env.get(ctx, &key) => t,
                _ = ctx.cancelled() => return Err(cancel_error(deadline)),
            };
            if ctx.is_cancelled() {
                return Err(cancel_error(deadline));
            }
            if token.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                return Ok(Connection {
                    client: self.client.clone(),
                    endpoint: self.endpoint.clone(),
                    token: token.unwrap_or_default(),
                    api_key: true,
                });
            }
        }
        Err(anyhow!("evaluator API key is missing"))
    }

    /// Go `evaluatorClient.evaluate` (client.go:79): the whole flow. The Go
    /// `context.WithTimeout` becomes a child ctx whose token the deadline
    /// timer cancels; the inner flow keeps running afterwards so its
    /// cancellation errors surface from the phase that was awaiting, exactly
    /// like Go's `ctx.Err()` checks.
    pub(crate) async fn evaluate<P: Payloads>(
        &self,
        parent: &Context,
        state: Value,
        payloads: &P,
    ) -> Result<EvaluatorResult, Error> {
        let ctx = parent.child();
        let deadline: DeadlineState = Arc::new(AtomicBool::new(false));
        let timer = tokio::time::sleep(self.timeout);
        tokio::pin!(timer);
        let mut flow = Box::pin(self.evaluate_flow(&ctx, &deadline, state, payloads));
        loop {
            tokio::select! {
                r = &mut flow => return r,
                _ = &mut timer => {
                    deadline.store(true, Ordering::SeqCst);
                    ctx.cancel.cancel();
                    // Keep polling: the flow reports the deadline from the
                    // phase that was awaiting, Go-style.
                }
            }
        }
    }

    async fn evaluate_flow<P: Payloads>(
        &self,
        ctx: &Context,
        deadline: &DeadlineState,
        state: Value,
        payloads: &P,
    ) -> Result<EvaluatorResult, Error> {
        if ctx.is_cancelled() {
            return Err(cancel_error(deadline));
        }

        let raw_state = serde_json::to_vec(&state)
            .map_err(|_| anyhow!("evaluator state must be JSON-serializable"))?;
        // Go rejects empty state and any first byte outside `"{[`: numbers,
        // booleans and null serialize but are not valid Decisions state.
        // (NaN/Inf, channels and custom marshal errors have no serde_json
        // Value counterpart — documented deviation in docs/port/model.md.)
        if raw_state.is_empty() || !matches!(raw_state[0], b'"' | b'{' | b'[') {
            return Err(anyhow!(
                "evaluator state must be a string, object, or array"
            ));
        }
        let payload = payloads
            .payload(&raw_state)
            .map_err(|_| anyhow!("failed to encode evaluator request"))?;
        if ctx.is_cancelled() {
            return Err(cancel_error(deadline));
        }
        let connection = self.connection(ctx, deadline).await?;
        let mut req = connection
            .client
            .inner()
            .post(&connection.endpoint)
            .body(payload)
            .build()
            .map_err(|_| anyhow!("failed to construct evaluator request"))?;
        {
            let headers = req.headers_mut();
            if connection.token.is_empty() {
                // Go: `case token == "":` sets no auth header at all.
            } else if connection.api_key && self.provider == "google" {
                if let Ok(v) = HeaderValue::from_str(&connection.token) {
                    headers.insert("X-Goog-Api-Key", v);
                }
            } else if let Ok(v) = HeaderValue::from_str(&format!("Bearer {}", connection.token)) {
                headers.insert(http::header::AUTHORIZATION, v);
            }
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        }
        let mut record = UsageRecord {
            model: self.model.clone(),
            ..Default::default()
        };
        // Go `defer evaluator.ObserveUsage(ctx, record)`: every exit after
        // the request attempt reports the record accumulated so far.
        let outcome = self
            .finish(ctx, deadline, &mut record, req, connection, payloads)
            .await;
        observe_usage(ctx, &record);
        outcome
    }

    async fn finish<P: Payloads>(
        &self,
        ctx: &Context,
        deadline: &DeadlineState,
        record: &mut UsageRecord,
        req: reqwest::Request,
        connection: Connection,
        payloads: &P,
    ) -> Result<EvaluatorResult, Error> {
        let resp = tokio::select! {
            r = connection.client.send(ctx, req, RetryPolicy::none()) => r,
            _ = ctx.cancelled() => {
                return Err(request_error(ctx, deadline, "evaluator request failed"));
            }
        }
        .map_err(|_| request_error(ctx, deadline, "evaluator request failed"))?;

        // Go `io.ReadAll(io.LimitReader(resp.Body, maxResponseBytes+1))`:
        // cap the read so an oversized body is rejected instead of buffered
        // in full.
        let mut resp = resp;
        let mut body: Vec<u8> = Vec::new();
        loop {
            let chunk = tokio::select! {
                c = resp.chunk() => c,
                _ = ctx.cancelled() => {
                    return Err(request_error(
                        ctx,
                        deadline,
                        "failed to read evaluator response",
                    ));
                }
            };
            match chunk {
                Ok(Some(c)) => {
                    body.extend_from_slice(&c);
                    if body.len() > MAX_RESPONSE_BYTES {
                        return Err(anyhow!("evaluator response exceeds size limit"));
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    return Err(request_error(
                        ctx,
                        deadline,
                        "failed to read evaluator response",
                    ));
                }
            }
        }

        let (response, decode_err) = match serde_json::from_slice::<TypesafeResponse>(&body) {
            Ok(r) => (r, None),
            Err(e) => (TypesafeResponse::default(), Some(e)),
        };
        // json.Unmarshal(response.Model, &model): a present-but-non-string
        // model is a model error, distinct from a whole-response decode
        // failure (Go keeps RawMessage fields raw for the same reason).
        let mut model = String::new();
        let mut model_err = false;
        if let Some(v) = response.model.as_ref() {
            match v.as_str() {
                Some(s) => model.push_str(s),
                None => model_err = true,
            }
        }
        if model.trim().is_empty() && self.provider == "google" {
            model = self.model.clone();
        }
        if !model.trim().is_empty() {
            record.model = model.clone();
        }
        let mut usage_err: Option<Error> = None;
        if decode_err.is_none() {
            let reported = match self.provider.as_str() {
                "openai" => usage::reported_openai_usage(response.usage.as_ref()),
                "google" => usage::reported_google_usage(response.usage.as_ref()),
                _ => usage::reported_usage(response.usage.as_ref()),
            };
            match reported {
                Ok(u) => record.usage = u,
                Err(e) => usage_err = Some(e),
            }
            record.cost = self.estimate_cost(&model, record.usage.as_ref());
        }
        let status = resp.status().as_u16();
        if status != 200 {
            let reason = self.blocked_status(status, &body);
            if !reason.is_empty() {
                return Err(blocked_error(&reason));
            }
            return Err(anyhow!("evaluator returned HTTP status {status}"));
        }
        if decode_err.is_some() || (response.model.is_some() && model_err) {
            return Err(anyhow!("invalid evaluator response JSON"));
        }
        if model.trim().is_empty() {
            return Err(anyhow!("evaluator response is missing the model"));
        }
        if let Some(e) = usage_err {
            // Untrustworthy accounting must stop the run, not select a fallback.
            return Err(Error::new(TerminalError(e)));
        }
        if self.provider == "google" {
            if let Some(feedback) = response.prompt_feedback.as_ref() {
                if !feedback.block_reason.is_empty() {
                    return Err(blocked_error(&feedback.block_reason));
                }
            }
        }
        // Go passes response.Answers (RawMessage) to result(); the backends
        // distinguish absent from JSON null themselves.
        payloads.result(response.answers.as_deref(), record)
    }

    /// `blockedStatus` (client.go:132): the documented safety code of a
    /// Google 400, or "".
    fn blocked_status(&self, status: u16, body: &[u8]) -> String {
        if self.provider != "google" || status != 400 {
            return String::new();
        }
        #[derive(Deserialize)]
        struct Failure {
            error: FailureError,
        }
        #[derive(Deserialize)]
        struct FailureError {
            #[serde(default)]
            code: String,
        }
        let Ok(failure) = serde_json::from_slice::<Failure>(body) else {
            return String::new();
        };
        if BLOCK_REASONS.contains(&failure.error.code.as_str()) {
            failure.error.code
        } else {
            String::new()
        }
    }
}

/// Go `httpclient.WithHeader("X-Cagent-Evaluator", "1")` passed to
/// `base.NewGatewayClient` as an extra middleware.
struct EvaluatorHeader;

#[async_trait::async_trait]
impl Middleware for EvaluatorHeader {
    async fn handle(
        &self,
        ctx: &Context,
        mut req: reqwest::Request,
        next: Next<'_>,
    ) -> crate::httpclient::HttpResult {
        req.headers_mut()
            .insert("X-Cagent-Evaluator", HeaderValue::from_static("1"));
        next.run(ctx, req).await
    }
}

/// Go `evaluatorClient.connection` gateway branch:
/// `gatewayURL.RawPath = strings.TrimRight(gatewayURL.EscapedPath(), "/")`
/// then `gatewayURL.String()`. `None` for an unparseable gateway (Go would
/// read the zero URL, but `New` already rejected it).
fn trim_gateway_path(gateway: &str) -> Option<String> {
    let u = Url::parse(gateway).ok()?;
    let trimmed = u.path().trim_end_matches('/');
    let host = u.host_str()?;
    let port_suffix = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    let mut out = format!("{}://{host}{port_suffix}", u.scheme());
    if !trimmed.is_empty() {
        out.push_str(trimmed);
    }
    // Go's `gatewayURL.String()` keeps the gateway's query (and only the
    // path loses its trailing "/"); the gateway layer merges it into the
    // request (gateway_test.go TestEvaluateGateway asserts `tier=paid`).
    if let Some(query) = u.query() {
        out.push('?');
        out.push_str(query);
    }
    Some(out)
}

/// Go `typesafeResponse` (typesafe.go:44): RawMessage fields stay raw so a
/// per-field type mismatch (e.g. a non-string `model`) is distinguishable
/// from a whole-response decode failure, and an answer-level decode failure
/// (e.g. `1e400`) cannot corrupt the response-level accounting.
#[derive(Deserialize, Default)]
struct TypesafeResponse {
    #[serde(default)]
    model: Option<Value>,
    #[serde(default)]
    answers: Option<Box<RawValue>>,
    #[serde(default)]
    usage: Option<Value>,
    #[serde(default)]
    prompt_feedback: Option<PromptFeedback>,
}

#[derive(Deserialize)]
struct PromptFeedback {
    #[serde(default)]
    block_reason: String,
}
