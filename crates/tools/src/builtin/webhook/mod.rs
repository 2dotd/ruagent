//! Port of `pkg/tools/builtin/webhook`: fire-and-forget notifications to a
//! deployment-configured endpoint (Slack, Discord, IFTTT, Telegram,
//! Mattermost, Rocket.Chat, Google Chat, Teams, or a generic JSON payload).
//!
//! Deviations from Go:
//!
//! - Go's `webhook.CreateToolSet` builds a `js.NewJsExpander(envProvider)`
//!   internally; the JavaScript engine is not ported, so the expander is
//!   injected by the caller (the teamloader creator wires the engine-less
//!   `EnvExpander`, the same deviation `WithExpander` documents in the
//!   loader).
//! - Go's `templateExpander` methods are synchronous because the environment
//!   provider is; ruagent environment lookups are async, so
//!   [`TemplateExpander`] is async too.
//! - Go's background delivery runs on `wg.Go` and recalls through the
//!   `tools.Runtime` stored by the *creating* call (`send` calls
//!   `t.setRuntime(rt)`). A Rust handler only receives `&dyn ToolRuntime` —
//!   a borrow that cannot outlive the call — so the owner injects the
//!   session runtime via [`WebhookToolSet::set_runtime`] and background
//!   failures recall into that handle; the call-scoped runtime only feeds
//!   the `Supports(Recall)` gate. Go's `sync.WaitGroup` becomes a list of
//!   `JoinHandle`s that `Stop` awaits.
//! - Go's `httpDoer.Do` reads `req.Body` off `*http.Request`; reqwest's
//!   `Body` is opaque and `Request` extensions are private, so the doer
//!   seam carries an [`HttpRequest`] stand-in instead.
//! - Go distinguishes a nil expander (typed `*js.Expander(nil)`) from a live
//!   one: `Expand`/`ExpandMap` only panic when expansion is actually needed
//!   (the text contains `${`, or the map is non-nil — even empty). The port
//!   stores `Option`; `None` panics on the same `${`-in-URL and
//!   non-empty-headers paths. A Rust config map is never nil, so an empty
//!   header map counts as Go's nil (no panic).
//! - Go's `Header.Set` accepts any string and lets the transport reject
//!   invalid fields; the port drops header names/values reqwest cannot
//!   represent.
//! - `main_test.go`'s `RunWithTempHome` has no Rust counterpart (nothing in
//!   this package touches the home directory).

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ruagent_config::latest::{Toolset, WebhookToolConfig};
use ruagent_config::GoDuration;
use ruagent_core::context::Context;
use ruagent_core::tools::{
    Capability, Tool, ToolAnnotations, ToolCallResult, ToolRuntime, ToolSet,
};
use ruagent_core::{Error, Result};
use ruagent_platform::httpclient::ssrf;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::capabilities::{Instructable, Startable};
use crate::handler::new_runtime_handler;

/// Go `ToolNameSendWebhook`.
pub const TOOL_NAME_SEND_WEBHOOK: &str = "send_webhook";

/// Go `category`.
const CATEGORY: &str = "webhook";
/// Go `maxRespRead`.
const MAX_RESP_READ: usize = 64 << 10;
/// Go `defaultMaxAttempts`.
const DEFAULT_MAX_ATTEMPTS: usize = 4;
/// Go `defaultDedupeWindow`.
const DEFAULT_DEDUPE_WINDOW: Duration = Duration::from_secs(30);
/// Go `defaultMinInterval`.
const DEFAULT_MIN_INTERVAL: Duration = Duration::from_secs(1);

/// Go `ToolSet.now`: swappable so tests can pin the clock.
type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Go `templateExpander`: resolves `${...}` templates in the configured URL
/// and headers at call time.
///
/// Deviation: Go's methods are synchronous; ruagent environment lookups are
/// async, so expansion is async here too (see the module docs).
#[async_trait]
pub trait TemplateExpander: Send + Sync {
    /// Go `Expand`: `values` holds bound `${name}` values (Go's nil map
    /// maps to an empty map here).
    async fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String;

    /// Go `ExpandMap`: expands each value without modifying the input map.
    async fn expand_map(
        &self,
        ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String>;
}

/// Go `sleep func(ctx, d) bool`: cancellation-aware sleep, false when the
/// wait was interrupted.
#[async_trait]
pub trait Sleeper: Send + Sync {
    async fn sleep(&self, ctx: &Context, d: Duration) -> bool;
}

/// Go `backoff.SleepWithContext`.
#[derive(Debug, Default, Clone, Copy)]
pub struct BackoffSleeper;

#[async_trait]
impl Sleeper for BackoffSleeper {
    async fn sleep(&self, ctx: &Context, d: Duration) -> bool {
        ruagent_support::backoff::sleep_with_context(&ctx.cancel, d).await
    }
}

/// The port's `*http.Request` stand-in for the [`HttpDoer`] seam: Go's doer
/// reads `req.Method`, `req.URL`, `req.Header` and `req.Body` directly;
/// reqwest's `Request` hides the body behind an unsplittable `Body` and
/// keeps its extensions private, so the port hands over the pieces.
#[derive(Clone)]
pub struct HttpRequest {
    pub method: reqwest::Method,
    pub url: url::Url,
    pub headers: reqwest::header::HeaderMap,
    pub body: Vec<u8>,
}

/// What [`HttpDoer`] hands back: the slice of the response `attempt` reads.
pub struct HttpResponse {
    pub status: u16,
    /// The `Retry-After` header value ("" when absent).
    pub retry_after: String,
    /// Body bytes, capped at [`MAX_RESP_READ`] (Go `io.LimitReader`).
    pub body: Vec<u8>,
}

/// A doer failure carrying only the root-cause message.
///
/// Go unwraps `*url.Error` before using the message because its `Error()`
/// string embeds the full request URL — webhook URLs carry secrets (Slack /
/// Discord / IFTTT / Telegram tokens). reqwest's error `Display` embeds the
/// URL the same way, so [`ReqwestDoer`] walks the source chain to the
/// deepest cause and never lets the URL escape.
#[derive(Debug)]
pub struct HttpDoError(pub String);

impl std::fmt::Display for HttpDoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HttpDoError {}

/// Go `httpDoer`: one HTTP exchange.
#[async_trait]
pub trait HttpDoer: Send + Sync {
    async fn do_req(&self, req: HttpRequest) -> std::result::Result<HttpResponse, HttpDoError>;
}

/// The production doer: the SSRF-safe reqwest client Go builds with
/// `httpclient.NewSafeClient(timeout, false)`.
pub struct ReqwestDoer(pub reqwest::Client);

#[async_trait]
impl HttpDoer for ReqwestDoer {
    async fn do_req(&self, req: HttpRequest) -> std::result::Result<HttpResponse, HttpDoError> {
        // Go's safe client dials through an SSRF-guarded resolver; IP
        // literals must be checked before sending (same as hooks' http_post).
        if let Err(e) = ssrf::guard_url(&req.url) {
            return Err(HttpDoError(e));
        }
        let mut r = reqwest::Request::new(req.method, req.url);
        *r.body_mut() = Some(req.body.into());
        for (k, v) in req.headers.iter() {
            r.headers_mut().insert(k.clone(), v.clone());
        }
        let mut resp = self
            .0
            .execute(r)
            .await
            .map_err(|e| HttpDoError(root_cause(&e)))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        // Go `io.ReadAll(io.LimitReader(resp.Body, maxRespRead))`: read
        // errors are ignored, the cap truncates.
        let mut body = Vec::new();
        while body.len() < MAX_RESP_READ {
            match resp.chunk().await {
                Ok(Some(c)) => body.extend(c.iter().take(MAX_RESP_READ - body.len()).copied()),
                Ok(None) | Err(_) => break,
            }
        }
        Ok(HttpResponse {
            status,
            retry_after,
            body,
        })
    }
}

/// The deepest cause in a reqwest error chain: its own `Display` embeds the
/// request URL, which may carry webhook secrets.
fn root_cause(err: &reqwest::Error) -> String {
    let mut cur: &dyn std::error::Error = err;
    let mut msg = err.to_string();
    while let Some(src) = cur.source() {
        msg = src.to_string();
        cur = src;
    }
    msg
}

/// Go `supportedProviders` (order preserved: it feeds the error text).
pub fn supported_providers() -> Vec<&'static str> {
    vec![
        "slack",
        "discord",
        "ifttt",
        "telegram",
        "mattermost",
        "rocketchat",
        "googlechat",
        "teams",
        "generic",
    ]
}

/// Go `textPayload`.
fn text_payload(msg: &str, _: &str, _: &str, _: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("text".to_string(), msg.to_string())])
}

/// Go `providerPayloads["discord"]`.
fn discord_payload(msg: &str, _: &str, _: &str, _: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("content".to_string(), msg.to_string())])
}

/// Go `providerPayloads["ifttt"]`.
fn ifttt_payload(msg: &str, value2: &str, value3: &str, _: &str) -> BTreeMap<String, String> {
    let mut p = BTreeMap::from([("value1".to_string(), msg.to_string())]);
    if !value2.is_empty() {
        p.insert("value2".to_string(), value2.to_string());
    }
    if !value3.is_empty() {
        p.insert("value3".to_string(), value3.to_string());
    }
    p
}

/// Go `providerPayloads["telegram"]`.
fn telegram_payload(msg: &str, _: &str, _: &str, chat_id: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("chat_id".to_string(), chat_id.to_string()),
        ("text".to_string(), msg.to_string()),
    ])
}

/// Go `providerPayloads`: the payload builder per provider. The `BTreeMap`
/// return matches Go's `json.Marshal` map key sorting.
type PayloadFn = fn(&str, &str, &str, &str) -> BTreeMap<String, String>;

fn provider_payloads() -> HashMap<&'static str, PayloadFn> {
    let entries: [(&'static str, PayloadFn); 9] = [
        ("generic", text_payload),
        ("slack", text_payload),
        ("mattermost", text_payload),
        ("rocketchat", text_payload),
        ("googlechat", text_payload),
        ("teams", text_payload),
        ("discord", discord_payload),
        ("ifttt", ifttt_payload),
        ("telegram", telegram_payload),
    ];
    HashMap::from(entries)
}

/// Go `normalizeProvider`.
pub fn normalize_provider(p: &str) -> String {
    match p.trim().to_lowercase().as_str() {
        "" => "generic".to_string(),
        "google_chat" | "gchat" => "googlechat".to_string(),
        "msteams" | "microsoftteams" | "microsoft_teams" => "teams".to_string(),
        "rocket.chat" | "rocket_chat" => "rocketchat".to_string(),
        other => other.to_string(),
    }
}

/// Go `buildPayload`.
pub fn build_payload(
    provider: &str,
    message: &str,
    value2: &str,
    value3: &str,
    chat_id: &str,
) -> Result<Vec<u8>> {
    let payloads = provider_payloads();
    let Some(build) = payloads.get(provider) else {
        return Err(Error::Other(anyhow::anyhow!(
            "unknown provider {:?} (supported: {})",
            provider,
            supported_providers().join(", ")
        )));
    };
    serde_json::to_vec(&build(message, value2, value3, chat_id))
        .map_err(|e| Error::Other(anyhow::anyhow!(e)))
}

/// Go `verdict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Go `delivered`.
    Delivered,
    /// Go `transient`.
    Transient,
    /// Go `permanent`.
    Permanent,
}

/// Go `SendArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SendArgs {
    pub message: String,
    #[serde(default)]
    pub value2: String,
    #[serde(default)]
    pub value3: String,
}

/// Go `MustSchemaFor[SendArgs]()`.
pub fn send_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "message": {
                "description": "The message text to deliver",
                "type": "string"
            },
            "value2": {
                "description": "IFTTT value2 field (provider=ifttt only)",
                "type": "string"
            },
            "value3": {
                "description": "IFTTT value3 field (provider=ifttt only)",
                "type": "string"
            }
        },
        "required": ["message"],
        "type": "object"
    })
}

/// Go `MustSchemaFor[string]()`.
pub fn string_schema() -> Value {
    json!({"type": "string"})
}

/// Go `ToolSet` state. Held in an `Arc` so the background-delivery task can
/// own it (Go's goroutine captures `t`).
struct State {
    cfg: Mutex<WebhookToolConfig>,
    expander: Option<Arc<dyn TemplateExpander>>,
    client: Mutex<Arc<dyn HttpDoer>>,
    max_attempts: usize,
    dedupe_window: Duration,
    min_interval: Mutex<Duration>,
    now: Mutex<Clock>,
    sleep: Mutex<Arc<dyn Sleeper>>,
    mu: Mutex<Inner>,
}

/// The mutex-guarded slice of Go `ToolSet`.
#[derive(Default)]
struct Inner {
    /// Go `rt`: the runtime background failures recall into. Go stores the
    /// creating call's runtime; the port stores the owner-injected handle
    /// (see the module docs).
    rt: Option<Arc<dyn ToolRuntime>>,
    /// Go `recent`.
    recent: HashMap<String, DateTime<Utc>>,
    /// Go `lastSent` (Go's zero time is `None` here).
    last_sent: Option<DateTime<Utc>>,
    /// Go `cancels`.
    cancels: Vec<CancellationToken>,
    /// Go `stopped`.
    stopped: bool,
    /// Go `wg`: the background-delivery tasks `Stop` waits for.
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl State {
    fn clock(&self) -> DateTime<Utc> {
        let now = self.now.lock().unwrap().clone();
        now()
    }

    fn provider(&self) -> String {
        normalize_provider(&self.cfg.lock().unwrap().provider)
    }

    fn mu(&self) -> &Mutex<Inner> {
        &self.mu
    }

    /// Go `(*ToolSet).send`.
    async fn send(
        self: &Arc<Self>,
        ctx: &Context,
        args: &SendArgs,
        rt: &dyn ToolRuntime,
    ) -> ToolCallResult {
        if args.message.trim().is_empty() {
            return ToolCallResult::error("Error: message is required.");
        }

        let now = self.clock();
        if self.is_duplicate(args, now) {
            return ToolCallResult::success(format!(
                "Suppressed: an identical message was already delivered to the {} webhook within the last {}.",
                self.provider(),
                GoDuration::from_std(self.dedupe_window)
            ));
        }
        if let Some(wait) = self.rate_limited(now) {
            return ToolCallResult::error(format!(
                "Error: rate limited; wait {} before sending another notification.",
                GoDuration::from_std(round_ms(wait))
            ));
        }
        self.mark_sent(args, now);

        if rt.supports(Capability::Recall) {
            // Go `t.setRuntime(rt)`: the port cannot store the call-scoped
            // borrow; the owner injects the handle via set_runtime instead.
            let (bg, token, ok) = self.delivery_context(ctx);
            if ok {
                // Go `t.wg.Go(...)`: deliver in the background, recall only
                // when delivery ultimately fails.
                let state = self.clone();
                let task_args = args.clone();
                let handle = tokio::spawn(async move {
                    let (msg, failed) = state.deliver(&bg, &task_args).await;
                    if failed {
                        state.recall(&bg, &msg).await;
                    }
                    token.cancel(); // Go `defer cancel()`
                });
                self.mu().lock().unwrap().tasks.push(handle);
                return ToolCallResult::success(format!(
                    "Queued delivery to the {} webhook. You will only be notified if it ultimately fails.",
                    self.provider()
                ));
            }
            token.cancel();
        }

        let (msg, failed) = self.deliver(ctx, args).await;
        if failed {
            ToolCallResult::error(msg)
        } else {
            ToolCallResult::success(msg)
        }
    }

    /// Go `(*ToolSet).deliver`: retry loop; returns (message, failed).
    async fn deliver(&self, ctx: &Context, args: &SendArgs) -> (String, bool) {
        let provider = self.provider();
        let mut last_err = String::new();
        let mut retry_after = Duration::ZERO;

        for attempt in 0..self.max_attempts {
            if attempt > 0 {
                let sleeper = self.sleep.lock().unwrap().clone();
                if !sleeper
                    .sleep(ctx, self.retry_delay(attempt as i64, retry_after))
                    .await
                {
                    return (
                        format!(
                            "Delivery to the {provider} webhook was cancelled after {attempt} attempt(s): {last_err}"
                        ),
                        true,
                    );
                }
            }

            let (v, ra, detail) = self.attempt(ctx, args).await;
            retry_after = ra;
            match v {
                Verdict::Delivered => {
                    return (
                        format!(
                            "Delivered to the {provider} webhook (attempt {}/{}).",
                            attempt + 1,
                            self.max_attempts
                        ),
                        false,
                    )
                }
                Verdict::Permanent => {
                    return (
                        format!("Delivery to the {provider} webhook failed permanently: {detail}"),
                        true,
                    )
                }
                Verdict::Transient => last_err = detail,
            }
        }
        (
            format!(
                "Delivery to the {provider} webhook failed after {} attempt(s): {last_err}",
                self.max_attempts
            ),
            true,
        )
    }

    /// Go `(*ToolSet).retryDelay`.
    fn retry_delay(&self, attempt: i64, retry_after: Duration) -> Duration {
        if retry_after > Duration::ZERO {
            return retry_after.min(ruagent_support::backoff::MAX_RETRY_AFTER_WAIT);
        }
        ruagent_support::backoff::calculate(attempt)
    }

    /// Go `(*ToolSet).attempt`.
    async fn attempt(&self, ctx: &Context, args: &SendArgs) -> (Verdict, Duration, String) {
        let cfg = self.cfg.lock().unwrap().clone();
        // Go `t.expander.Expand(ctx, t.cfg.URL, nil)`: a nil expander only
        // panics when the text actually needs expansion.
        let endpoint = match self.expander.as_ref() {
            Some(exp) => exp.expand(ctx, &cfg.url, &HashMap::new()).await,
            None => {
                if cfg.url.contains("${") {
                    panic!("webhook toolset has no template expander");
                }
                cfg.url.clone()
            }
        };
        let Ok(u) = url::Url::parse(&endpoint) else {
            return (
                Verdict::Permanent,
                Duration::ZERO,
                "configured url is not a valid http(s) URL".to_string(),
            );
        };
        if u.scheme() != "http" && u.scheme() != "https" {
            return (
                Verdict::Permanent,
                Duration::ZERO,
                "configured url is not a valid http(s) URL".to_string(),
            );
        }

        let body = match build_payload(
            &normalize_provider(&cfg.provider),
            &args.message,
            &args.value2,
            &args.value3,
            &cfg.chat_id,
        ) {
            Ok(b) => b,
            Err(e) => return (Verdict::Permanent, Duration::ZERO, e.to_string()),
        };

        // Go sets Content-Type first, then useragent.SetIdentity, then the
        // expanded config headers (`Header.Set` replaces same-name entries).
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        // set_identity only touches the header map; a throwaway request keeps
        // the frozen platform API unchanged.
        let mut identity = reqwest::Request::new(reqwest::Method::POST, u.clone());
        ruagent_platform::useragent::set_identity(&mut identity, ctx).await;
        for (k, v) in identity.headers() {
            headers.insert(k.clone(), v.clone());
        }
        // Go's config carries `map[string]string`; the trait mirrors the
        // ported EnvExpander, which takes a HashMap.
        let config_headers: HashMap<String, String> = cfg
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let expanded = match self.expander.as_ref() {
            Some(exp) => exp.expand_map(ctx, &config_headers).await,
            None => {
                // Go `ExpandMap(nil)` returns nil without touching the
                // receiver; a non-nil map (even empty) reaches the VM and
                // panics on the typed-nil expander. The port's map is never
                // nil, so only non-empty counts as "needs expansion".
                if !config_headers.is_empty() {
                    panic!("webhook toolset has no template expander");
                }
                config_headers
            }
        };
        for (k, v) in expanded {
            let (Ok(name), Ok(value)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(&v),
            ) else {
                continue;
            };
            headers.insert(name, value);
        }

        let req = HttpRequest {
            method: reqwest::Method::POST,
            url: u,
            headers,
            body,
        };
        let client = self.client.lock().unwrap().clone();
        match client.do_req(req).await {
            Err(e) => (
                Verdict::Transient,
                Duration::ZERO,
                format!("request failed: {e}"),
            ),
            Ok(resp) => match resp.status {
                s if (200..300).contains(&s) => (Verdict::Delivered, Duration::ZERO, String::new()),
                s if s == 429 || s >= 500 => (
                    Verdict::Transient,
                    parse_retry_after(&resp.retry_after),
                    format!("HTTP {s}: {}", snippet(&resp.body)),
                ),
                s => (
                    Verdict::Permanent,
                    Duration::ZERO,
                    format!("HTTP {s}: {}", snippet(&resp.body)),
                ),
            },
        }
    }

    /// Go `(*ToolSet).isDuplicate`.
    fn is_duplicate(&self, args: &SendArgs, now: DateTime<Utc>) -> bool {
        let window = chrono::Duration::from_std(self.dedupe_window).unwrap_or_default();
        let mut g = self.mu().lock().unwrap();
        // Go prunes entries older than the window while scanning.
        g.recent
            .retain(|_, at| now.signed_duration_since(*at) <= window);
        g.recent
            .get(&dedupe_key(args))
            .is_some_and(|at| now.signed_duration_since(*at) <= window)
    }

    /// Go `(*ToolSet).rateLimited`: remaining wait when limited.
    fn rate_limited(&self, now: DateTime<Utc>) -> Option<Duration> {
        let g = self.mu().lock().unwrap();
        let last = g.last_sent?;
        let min = chrono::Duration::from_std(*self.min_interval.lock().unwrap()).ok()?;
        let elapsed = now.signed_duration_since(last);
        if elapsed < min {
            (min - elapsed).to_std().ok()
        } else {
            None
        }
    }

    /// Go `(*ToolSet).markSent`.
    fn mark_sent(&self, args: &SendArgs, now: DateTime<Utc>) {
        let mut g = self.mu().lock().unwrap();
        g.recent.insert(dedupe_key(args), now);
        g.last_sent = Some(now);
    }

    /// Go `(*ToolSet).recall`.
    async fn recall(&self, ctx: &Context, message: &str) {
        let rt = self.mu().lock().unwrap().rt.clone();
        let Some(rt) = rt else { return };
        if let Err(e) = rt.recall(ctx, &format!("⚠️ {message}")).await {
            tracing::warn!(error = %e, "Failed to enqueue webhook delivery-failure recall");
        }
    }

    /// Go `(*ToolSet).setRuntime`.
    fn set_runtime(&self, rt: Option<Arc<dyn ToolRuntime>>) {
        self.mu().lock().unwrap().rt = rt;
    }

    /// Go `(*ToolSet).deliveryContext`: a detached context `Stop` can cancel.
    fn delivery_context(&self, call_ctx: &Context) -> (Context, CancellationToken, bool) {
        let ctx = call_ctx.without_cancel();
        let token = ctx.cancel.clone();
        let mut g = self.mu().lock().unwrap();
        if g.stopped {
            return (ctx, token, false);
        }
        g.cancels.push(token.clone());
        (ctx, token, true)
    }
}

/// Go `Duration.Round(time.Millisecond)` (half away from zero).
fn round_ms(d: Duration) -> Duration {
    let rounded = (d.as_nanos() + 500_000) / 1_000_000 * 1_000_000;
    Duration::from_nanos(u64::try_from(rounded).unwrap_or(u64::MAX))
}

/// Go `parseRetryAfter`: integer seconds only.
pub fn parse_retry_after(v: &str) -> Duration {
    match v.trim().parse::<i64>() {
        Ok(secs) if secs > 0 => Duration::from_secs(secs.unsigned_abs()),
        _ => Duration::ZERO,
    }
}

/// Go `snippet`. Deviation: Go slices raw bytes at 200, which can split a
/// rune; the port snaps to the previous character boundary.
pub fn snippet(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    let trimmed = s.trim();
    if trimmed.len() > 200 {
        let mut end = 200;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &trimmed[..end])
    } else if trimmed.is_empty() {
        "(no body)".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Go `dedupeKey`: sha256 of the NUL-joined fields, first 8 bytes hex.
pub fn dedupe_key(args: &SendArgs) -> String {
    let mut h = Sha256::new();
    h.update(args.message.as_bytes());
    h.update([0u8]);
    h.update(args.value2.as_bytes());
    h.update([0u8]);
    h.update(args.value3.as_bytes());
    hex::encode(&h.finalize()[..8])
}

/// The public toolset: a thin [`Arc`] wrapper so handlers and background
/// tasks can own the state.
pub struct WebhookToolSet {
    state: Arc<State>,
}

impl std::fmt::Debug for WebhookToolSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookToolSet").finish_non_exhaustive()
    }
}

impl WebhookToolSet {
    /// Go `New`. Deviation: Go replaces a nil expander with a typed nil that
    /// panics only when expansion is needed; the port stores `None` and
    /// [`State::attempt`] panics at the same points (see the module docs).
    pub fn new(
        cfg: WebhookToolConfig,
        expander: Option<Arc<dyn TemplateExpander>>,
        timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(State {
                cfg: Mutex::new(cfg),
                expander,
                client: Mutex::new(Arc::new(ReqwestDoer(ssrf::new_safe_client(timeout, false)))),
                max_attempts: DEFAULT_MAX_ATTEMPTS,
                dedupe_window: DEFAULT_DEDUPE_WINDOW,
                min_interval: Mutex::new(DEFAULT_MIN_INTERVAL),
                now: Mutex::new(Arc::new(Utc::now)),
                sleep: Mutex::new(Arc::new(BackoffSleeper)),
                mu: Mutex::new(Inner::default()),
            }),
        })
    }

    /// Go `CreateToolSet`. Deviation: Go builds the JS expander from the
    /// runtime config inside the constructor; the port receives the expander
    /// from the caller (see the module docs).
    pub fn create_tool_set(
        toolset: &Toolset,
        expander: Arc<dyn TemplateExpander>,
    ) -> Result<Arc<Self>> {
        let cfg = &toolset.webhook_config;
        if cfg.url.trim().is_empty() {
            return Err(Error::Other(anyhow::anyhow!(
                "webhook tool requires a url in webhook_config"
            )));
        }
        let provider = normalize_provider(&cfg.provider);
        if !provider_payloads().contains_key(provider.as_str()) {
            return Err(Error::Other(anyhow::anyhow!(
                "webhook tool: unknown provider {:?} (supported: {})",
                cfg.provider,
                supported_providers().join(", ")
            )));
        }
        if provider == "telegram" && cfg.chat_id.trim().is_empty() {
            return Err(Error::Other(anyhow::anyhow!(
                "webhook tool: provider telegram requires chat_id in webhook_config"
            )));
        }

        // Go `httpclient.DefaultToolHTTPTimeout`, overridden by the
        // declaration's per-toolset `timeout` (seconds).
        let timeout = if toolset.timeout > 0 {
            Duration::from_secs(toolset.timeout as u64)
        } else {
            ssrf::DEFAULT_TOOL_HTTP_TIMEOUT
        };
        Ok(Self::new(cfg.clone(), Some(expander), timeout))
    }

    /// Port addition (no Go counterpart): the owner hands over the owned
    /// session runtime background delivery failures recall into. Go stores
    /// the creating call's runtime; see the module docs. `None` clears it.
    pub fn set_runtime(&self, rt: Option<Arc<dyn ToolRuntime>>) {
        self.state.set_runtime(rt);
    }

    /// Go `(*ToolSet).send`.
    pub async fn send(
        &self,
        ctx: &Context,
        args: &SendArgs,
        rt: &dyn ToolRuntime,
    ) -> ToolCallResult {
        self.state.send(ctx, args, rt).await
    }

    /// Go `(*ToolSet).deliver` (used by tests and the background task).
    pub async fn deliver(&self, ctx: &Context, args: &SendArgs) -> (String, bool) {
        self.state.deliver(ctx, args).await
    }
}

#[async_trait]
impl Startable for WebhookToolSet {
    /// Go `(*ToolSet).Start`.
    async fn start(&self, _ctx: &Context) -> Result<()> {
        self.state.mu().lock().unwrap().stopped = false;
        Ok(())
    }

    /// Go `(*ToolSet).Stop`: cancel outstanding deliveries and wait for the
    /// background tasks (Go `wg.Wait`).
    async fn stop(&self, _ctx: &Context) -> Result<()> {
        let (cancels, tasks) = {
            let mut g = self.state.mu().lock().unwrap();
            g.stopped = true;
            (std::mem::take(&mut g.cancels), std::mem::take(&mut g.tasks))
        };
        for c in cancels {
            c.cancel();
        }
        for h in tasks {
            let _ = h.await;
        }
        Ok(())
    }
}

#[async_trait]
impl Instructable for WebhookToolSet {
    /// Go `(*ToolSet).Instructions`.
    fn instructions(&self) -> String {
        r##"## Webhook Tool

send_webhook(message) delivers a notification to the destination configured for
this agent. You do not choose the destination or its credentials.

- Delivery is reliable: transient failures (rate limits, 5xx, network errors) are
  retried with backoff, honouring the server's Retry-After.
- It is fire-and-forget: the call returns immediately and you are messaged only
  if delivery ultimately fails.
- Identical messages sent again within a short window are suppressed, and
  notifications are rate limited, so avoid resending on your own."##
            .to_string()
    }
}

#[async_trait]
impl ToolSet for WebhookToolSet {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        let state = self.state.clone();
        let handler = new_runtime_handler(send_schema(), move |_ctx, args: SendArgs, rt| {
            let state = state.clone();
            Box::pin(async move { Ok(state.send(_ctx, &args, rt).await) })
        });

        Ok(vec![Tool {
            name: TOOL_NAME_SEND_WEBHOOK.into(),
            category: CATEGORY.into(),
            description: "Send a notification to the configured webhook (Slack, Discord, IFTTT, Telegram, Mattermost, Rocket.Chat, Google Chat, Teams, or a generic endpoint). The destination is set in the agent's configuration, so you only supply the message. Delivery is retried automatically; you are notified only if it ultimately fails.".into(),
            parameters: send_schema(),
            output_schema: string_schema(),
            handler: Some(handler),
            annotations: ToolAnnotations {
                title: "Send Webhook".into(),
                ..Default::default()
            },
            add_description_parameter: true,
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Startable, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "expander_tests.rs"]
mod expander_tests;
#[cfg(test)]
#[path = "webhook_tests.rs"]
mod webhook_tests;

/// Go `testNow` (webhook_test.go).
#[cfg(test)]
pub(crate) fn test_now() -> DateTime<Utc> {
    chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 7, 15, 12, 0, 0)
        .single()
        .expect("valid instant")
}
