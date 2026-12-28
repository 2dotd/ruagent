//! Port of `pkg/tools/builtin/fetch/fetch_test.go` (41 test funcs), 1:1.
//!
//! Deviations:
//! - Go's `httptest.NewServer` with dynamic handlers becomes `wiremock` with
//!   static mocks; request-side assertions (Go asserts inside the handler or
//!   via captured variables) run against `MockServer::received_requests`.
//!   Unmatched wiremock requests answer 404 with an empty body, matching
//!   Go's `http.NotFound` default branch.
//! - Go's `tool.handler.CallTool(ctx, ToolArgs{...})` becomes the internal
//!   [`FetchState::call_tool`] seam (the Go tests call the unexported
//!   handler method); tests that go through the public `Tool.Handler`
//!   (the config-driven and expander tests) use `ToolCall` JSON args.
//! - `TestFetch_EscapeHTMLConfig` loads its config through `config.Load`;
//!   the tools crate has no configload dependency, so the equivalent
//!   `Toolset` value is built directly (documented in the test).
//! - Go's `newFetchToolForTest` wraps a real JS expander over an empty env
//!   provider; the port injects [`EnvExpander`] with the same
//!   engine-less `expandReferences` semantics (literal values pass through,
//!   `${env.NAME}` resolves from a variable table).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::Toolset;
use ruagent_core::context::Context;
use ruagent_core::schema::schema_to_map;
use ruagent_core::tools::{NoopRuntime, ToolCall, ToolCallResult, ToolHandler, ToolSet};
use ruagent_core::Result;
use ruagent_platform::useragent;
use ruagent_support::version::VERSION;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::capabilities::{get_instructions, Startable};
use crate::graph::as_;

// ---------------------------------------------------------------------------
// Test doubles
// ---------------------------------------------------------------------------

/// Go's test expander: `js.NewJsExpander(&testEnvProvider{})` — the
/// engine-less `expandReferences` semantics over a variable table:
/// `${env.NAME}` resolves from the table (unset variables expand to the
/// empty string, unbound names are left as-is); anything else passes
/// through untouched.
#[derive(Clone, Default)]
struct EnvExpander {
    vars: Arc<Mutex<HashMap<String, String>>>,
}

impl EnvExpander {
    fn with_vars(vars: HashMap<String, String>) -> Arc<Self> {
        Arc::new(Self {
            vars: Arc::new(Mutex::new(vars)),
        })
    }

    /// Same, but hands the caller the shared table so a test can mutate the
    /// environment after tool creation (Go `TestFetch_LazyReplaceHeaders`).
    fn shared(vars: HashMap<String, String>) -> (Arc<Self>, Arc<Mutex<HashMap<String, String>>>) {
        let table = Arc::new(Mutex::new(vars));
        (
            Arc::new(Self {
                vars: table.clone(),
            }),
            table,
        )
    }
}

#[async_trait]
impl HeaderExpander for EnvExpander {
    async fn expand_map(
        &self,
        _ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        let vars = self.vars.lock().unwrap();
        values
            .iter()
            .map(|(k, v)| (k.clone(), expand_refs(v, &vars)))
            .collect()
    }
}

/// Go `expandReferences` subset: `${env.NAME}` substitution only.
fn expand_refs(text: &str, vars: &HashMap<String, String>) -> String {
    if !text.contains("${") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            // Unterminated reference: the rest is left as-is.
            out.push_str(&rest[start..]);
            return out;
        };
        let expr = &rest[start + 2..start + end];
        match expr.strip_prefix("env.") {
            Some(name) => out.push_str(vars.get(name).map(String::as_str).unwrap_or("")),
            None => out.push_str(&rest[start..start + end + 1]),
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// Helpers (Go test-file level)
// ---------------------------------------------------------------------------

/// Go `newFetchToolForTest(opts...)`: `New(WithAllowPrivateIPs(true),
/// WithExpander(testExpander), opts...)`. The two prepended defaults are
/// applied here; no Go test overrides either through `opts`, so the caller's
/// `FetchOptions` fills in the rest.
fn new_fetch_tool_for_test(options: FetchOptions) -> Arc<FetchToolSet> {
    let mut options = options;
    options.allow_private_ips = true;
    if options.expander.is_none() {
        options.expander = Some(EnvExpander::with_vars(HashMap::new()));
    }
    FetchToolSet::new(options)
}

/// Go `tool.handler.CallTool(ctx, ToolArgs{URLs: urls, Format: format})`.
async fn call_tool(tool: &FetchToolSet, urls: &[&str], format: &str) -> Result<ToolCallResult> {
    tool.state
        .call_tool(
            &Context::background(),
            &FetchArgs {
                urls: urls.iter().map(|s| (*s).to_string()).collect(),
                format: format.to_string(),
                timeout: 0,
            },
        )
        .await
}

/// Go `list[0].Handler(ctx, ToolCall{Function: ToolCall{Arguments: args}},
/// NopRuntime{})`.
async fn call_handler(handler: &Arc<dyn ToolHandler>, arguments: &str) -> Result<ToolCallResult> {
    let call = ToolCall::function("1", TOOL_NAME_FETCH, arguments);
    handler
        .call(&Context::background(), &call, &NoopRuntime)
        .await
}

/// Go `json.Marshal`'s HTML escaping (`<`, `>`, `&` → `\u003c`, `\u003e`,
/// `\u0026`), applied textually like `result_json_with_options`. Equivalent
/// byte-for-byte to Go's `json.Marshal` for the printable data here.
fn go_marshalled(results: &[FetchResult]) -> String {
    serde_json::to_string(results)
        .expect("serializable results")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// Header lookup helper for recorded requests.
fn header_str(headers: &wiremock::Request, name: &str) -> Option<String> {
    headers
        .headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

// ---------------------------------------------------------------------------
// Tests (Go fetch_test.go, in file order)
// ---------------------------------------------------------------------------

/// Go `TestFetchToolWithOptions`.
#[tokio::test]
async fn fetch_tool_with_options() {
    let custom_timeout = Duration::from_secs(60);

    let tool = new_fetch_tool_for_test(FetchOptions {
        timeout: Some(custom_timeout),
        ..Default::default()
    });

    assert_eq!(tool.state.timeout, custom_timeout);
}

/// Go `TestFetchTool_Tools` — pins the schema (property order and shape).
#[tokio::test]
async fn fetch_tool_tools() {
    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let all_tools = tool.tools(&Context::background()).await.expect("tools");
    assert_eq!(all_tools.len(), 1);
    for t in &all_tools {
        assert!(t.handler.is_some());
        assert_eq!(t.category, "fetch");
    }

    let fetch_tool = &all_tools[0];
    assert_eq!(fetch_tool.name, "fetch");

    let schema = serde_json::to_string(&fetch_tool.parameters).expect("schema JSON");
    let i_urls = schema.find("\"urls\":").expect("urls key");
    let i_format = schema.find("\"format\":").expect("format key");
    let i_timeout = schema.find("\"timeout\":").expect("timeout key");
    assert!(i_urls < i_format);
    assert!(i_format < i_timeout);

    let expected = json!({
        "additionalProperties": false,
        "type": "object",
        "properties": {
            "format": {
                "description": "Output format",
                "enum": ["text", "markdown", "html"],
                "type": "string"
            },
            "timeout": {
                "description": "Request timeout in seconds (default: 30)",
                "maximum": 300,
                "minimum": 1,
                "type": "integer"
            },
            "urls": {
                "description": "URLs to fetch",
                "items": {"type": "string"},
                "minItems": 1,
                "type": "array"
            }
        },
        "required": ["urls", "format"]
    });
    assert_eq!(fetch_tool.parameters, expected);
}

/// Go `TestFetchTool_Instructions`.
#[tokio::test]
async fn fetch_tool_instructions() {
    let tool = new_fetch_tool_for_test(FetchOptions::default());
    let ts: Arc<dyn ToolSet> = tool;

    assert_eq!(
        get_instructions(&ts),
        "## Fetch Tool\n\nFetch HTTP/HTTPS URLs; respects robots.txt."
    );
}

/// Go `TestFetchTool_StartStop` — the set is `Instructable` only, not
/// `Startable` (no initialization or cleanup requirements).
#[tokio::test]
async fn fetch_tool_start_stop() {
    let tool = new_fetch_tool_for_test(FetchOptions::default());
    let ts: Arc<dyn ToolSet> = tool;

    assert!(
        as_::<dyn Startable>(&ts).is_none(),
        "Tool should not implement Startable"
    );
}

/// Go `TestFetch_Call_Success`.
#[tokio::test]
async fn fetch_call_success() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("Hello, World!")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let result = call_tool(&tool, &[&srv.uri()], "").await.expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Successfully fetched"));
    assert!(result.output.contains("Status: 200"));
    assert!(result.output.contains("Length: 13 bytes"));
    assert!(result.output.contains("Hello, World!"));
}

/// Go `TestFetch_Call_MultipleURLs`.
#[tokio::test]
async fn fetch_call_multiple_urls() {
    let srv1 = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("Server 1"))
        .mount(&srv1)
        .await;
    let srv2 = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("Server 2"))
        .mount(&srv2)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let result = call_tool(&tool, &[&srv1.uri(), &srv2.uri()], "")
        .await
        .expect("call");

    let results: Vec<FetchResult> =
        serde_json::from_str(&result.output).expect("valid JSON output");

    assert_eq!(results.len(), 2);
    assert_eq!(results[0].body, "Server 1");
    assert_eq!(results[1].body, "Server 2");
}

/// Go `TestFetch_Call_MultipleURLs_PreservesContent` — 6 subtests pinning
/// the per-format body, the 404-with-body entry, and the escape-HTML
/// behaviour of the multi-URL JSON output.
#[tokio::test]
async fn fetch_call_multiple_urls_preserves_content() {
    const HTML: &str = "<p>A &amp; B</p>";
    for (format, body, escape_html) in [
        ("html", HTML, false),
        ("markdown", "A & B", false),
        ("text", "A & B", false),
        ("html", HTML, true),
        ("markdown", "A & B", true),
        ("text", "A & B", true),
    ] {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/robots.txt"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .and(path("/missing"))
            .respond_with(
                ResponseTemplate::new(404)
                    .set_body_raw(HTML.as_bytes(), "text/html; charset=utf-8"),
            )
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(HTML.as_bytes(), "text/html; charset=utf-8"),
            )
            .mount(&srv)
            .await;

        let url0 = format!("{}/?a=1&b=2", srv.uri());
        let url1 = format!("{}/missing", srv.uri());
        let urls = [url0.as_str(), url1.as_str(), "invalid-url"];
        let tool = new_fetch_tool_for_test(FetchOptions {
            escape_html,
            ..Default::default()
        });

        let result = call_tool(&tool, &urls, format).await.expect("call");
        assert!(!result.is_error, "{}", result.output);

        let expected = vec![
            FetchResult {
                url: url0.clone(),
                status_code: 200,
                status: "200 OK".to_string(),
                content_type: "text/html; charset=utf-8".to_string(),
                content_length: body.len(),
                body: body.to_string(),
                ..Default::default()
            },
            FetchResult {
                url: url1.clone(),
                status_code: 404,
                status: "404 Not Found".to_string(),
                content_type: "text/html; charset=utf-8".to_string(),
                content_length: body.len(),
                body: body.to_string(),
                ..Default::default()
            },
            FetchResult {
                url: "invalid-url".to_string(),
                error: "invalid URL: missing scheme or host".to_string(),
                ..Default::default()
            },
        ];
        let results: Vec<FetchResult> =
            serde_json::from_str(&result.output).expect("valid JSON output");
        assert_eq!(results, expected);

        let original = go_marshalled(&expected);
        if escape_html {
            assert_eq!(result.output, original);
        } else {
            assert!(result.output.contains(body));
            assert!(result.output.contains(&url0));
            let parsed: Value = serde_json::from_str(&result.output).expect("valid JSON");
            assert_eq!(
                parsed,
                serde_json::to_value(&expected).expect("serializable")
            );
            assert!(result.output.len() < original.len());
        }
    }
}

/// Go `TestFetch_EscapeHTMLConfig` — 3 subtests (default / disabled /
/// legacy). Deviation: the Go test loads the config through `config.Load`
/// and `CreateToolSet`; the tools crate has no configload dependency, so
/// the equivalent `Toolset` value is built directly.
#[tokio::test]
async fn fetch_escape_html_config() {
    const BODY: &str = "<p>café & 日本語</p>\n";
    // Go: escape_html key absent (default), `false`, `true`.
    for escape_html in [None, Some(false), Some(true)] {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/robots.txt"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(BODY.as_bytes(), "text/html"))
            .mount(&srv)
            .await;

        let toolset_cfg = Toolset {
            allow_private_ips: Some(true),
            escape_html,
            ..Default::default()
        };
        let toolset =
            FetchToolSet::create_tool_set(&toolset_cfg, EnvExpander::with_vars(HashMap::new()))
                .expect("create");
        let all_tools = toolset.tools(&Context::background()).await.expect("tools");
        assert_eq!(all_tools.len(), 1);
        let schema = schema_to_map(&all_tools[0].parameters).expect("schema map");
        assert!(
            schema
                .get("properties")
                .is_none_or(|p| p.get("escape_html").is_none()),
            "escape_html must not leak into the tool schema"
        );

        let handler = all_tools[0].handler.as_ref().unwrap().clone();
        let url = format!("{}/?a=1&b=2", srv.uri());
        for urls in [
            vec![url.clone()],
            vec![url.clone(), "invalid-url".to_string()],
            vec!["invalid-url".to_string()],
        ] {
            let args = json!({"urls": urls, "format": "html"}).to_string();
            let result = call_handler(&handler, &args).await.expect("handler call");

            if urls[0] == "invalid-url" {
                assert_eq!(
                    result,
                    ToolCallResult::error(
                        "Error fetching invalid-url: invalid URL: missing scheme or host"
                    )
                );
            } else if urls.len() == 1 {
                assert_eq!(
                    result,
                    ToolCallResult::success(format!(
                        "Successfully fetched {url} (Status: 200, Length: {} bytes):\n\n{BODY}",
                        BODY.len()
                    ))
                );
            } else {
                assert!(!result.is_error, "{}", result.output);
                let want = vec![
                    FetchResult {
                        url: url.clone(),
                        status_code: 200,
                        status: "200 OK".to_string(),
                        content_type: "text/html".to_string(),
                        content_length: BODY.len(),
                        body: BODY.to_string(),
                        ..Default::default()
                    },
                    FetchResult {
                        url: "invalid-url".to_string(),
                        error: "invalid URL: missing scheme or host".to_string(),
                        ..Default::default()
                    },
                ];
                let original = go_marshalled(&want);
                let parsed: Value =
                    serde_json::from_str(&result.output).expect("valid JSON output");
                assert_eq!(parsed, serde_json::to_value(&want).expect("serializable"));
                if escape_html == Some(true) {
                    assert_eq!(result.output, original);
                } else {
                    assert!(result.output.contains("<p>café & 日本語</p>"));
                    assert!(result.output.contains(&url));
                }
            }
        }
    }
}

/// Go `TestFetch_Call_InvalidURL`.
#[tokio::test]
async fn fetch_call_invalid_url() {
    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let result = call_tool(&tool, &["invalid-url"], "").await.expect("call");

    assert!(result.output.contains("Error fetching"));
}

/// Go `TestFetch_Call_UnsupportedProtocol`.
#[tokio::test]
async fn fetch_call_unsupported_protocol() {
    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let result = call_tool(&tool, &["ftp://example.com"], "")
        .await
        .expect("call");

    assert!(result.output.contains("Error fetching"));
    assert!(result
        .output
        .contains("only HTTP and HTTPS URLs are supported"));
}

/// Go `TestFetch_Call_NoURLs` — a handler-level error (Go `CallTool`
/// returns `(nil, err)`), so the test calls the internal seam directly.
#[tokio::test]
async fn fetch_call_no_urls() {
    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let err = tool
        .state
        .call_tool(
            &Context::background(),
            &FetchArgs {
                urls: vec![],
                format: String::new(),
                timeout: 0,
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("at least one URL is required"),
        "got: {err}"
    );
}

/// Go `TestFetch_Markdown`.
#[tokio::test]
async fn fetch_markdown() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw("<h1>Hello docker agent</h1>".as_bytes(), "text/html"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let result = call_tool(&tool, &[&srv.uri()], "markdown")
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Successfully fetched"));
    assert!(result.output.contains("Status: 200"));
    assert!(result.output.contains("Length: 20 bytes"));
    assert!(result.output.contains("# Hello docker agent"));
}

/// Go `TestFetch_Text`.
#[tokio::test]
async fn fetch_text() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw("<h1>Hello docker agent</h1>".as_bytes(), "text/html"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let result = call_tool(&tool, &[&srv.uri()], "text").await.expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Successfully fetched"));
    assert!(result.output.contains("Status: 200"));
    assert!(result.output.contains("Length: 18 bytes"));
    assert!(result.output.contains("Hello docker agent"));
}

/// Go `TestFetch_RobotsAllowed`.
#[tokio::test]
async fn fetch_robots_allowed() {
    let robots_content = "User-agent: *\nAllow: /";
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(robots_content)
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/allowed"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("Content allowed by robots")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions::default());
    let result = call_tool(&tool, &[&format!("{}/allowed", srv.uri())], "text")
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Successfully fetched"));
    assert!(result.output.contains("Content allowed by robots"));
}

/// Go `TestFetch_RobotsBlocked`.
#[tokio::test]
async fn fetch_robots_blocked() {
    let robots_content = "User-agent: *\nDisallow: /blocked";
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(robots_content)
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/blocked"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("This should not be fetched")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions::default());
    let result = call_tool(&tool, &[&format!("{}/blocked", srv.uri())], "text")
        .await
        .expect("call");

    assert!(result.output.contains("Error fetching"));
    assert!(result.output.contains("URL blocked by robots.txt"));
}

/// Go `TestFetch_RobotsMissing`.
#[tokio::test]
async fn fetch_robots_missing() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/content"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("Content without robots.txt")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions::default());
    let result = call_tool(&tool, &[&format!("{}/content", srv.uri())], "text")
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Successfully fetched"));
    assert!(result.output.contains("Content without robots.txt"));
}

/// Go `TestFetch_RobotsCachePerHost_MultipleURLs` — regression test:
/// robots.txt is fetched once per host, but each URL's path is evaluated
/// individually.
#[tokio::test]
async fn fetch_robots_cache_per_host_multiple_urls() {
    let robots_content = "User-agent: *\nDisallow: /secret\nAllow: /";
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(robots_content)
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/public"))
        .respond_with(ResponseTemplate::new(200).set_body_string("public content"))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/secret/data"))
        .respond_with(ResponseTemplate::new(200).set_body_string("secret content"))
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions::default());
    let result = call_tool(
        &tool,
        &[
            &format!("{}/public", srv.uri()),
            &format!("{}/secret/data", srv.uri()),
        ],
        "text",
    )
    .await
    .expect("call");
    assert!(!result.is_error, "{}", result.output);

    let results: Vec<FetchResult> =
        serde_json::from_str(&result.output).expect("valid JSON output");
    assert_eq!(results.len(), 2);

    // First URL should succeed.
    assert_eq!(results[0].status_code, 200);
    assert_eq!(results[0].body, "public content");

    // Second URL should be blocked.
    assert!(results[1].error.contains("URL blocked by robots.txt"));

    // robots.txt should have been fetched exactly once.
    let reqs = srv.received_requests().await.expect("recording enabled");
    let robots_requests = reqs
        .iter()
        .filter(|r| r.url.path() == "/robots.txt")
        .count();
    assert_eq!(
        robots_requests, 1,
        "robots.txt should be fetched once per host"
    );
}

/// Go `TestFetch_RobotsUnexpectedStatus`.
#[tokio::test]
async fn fetch_robots_unexpected_status() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("content"))
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions::default());
    let result = call_tool(&tool, &[&format!("{}/page", srv.uri())], "text")
        .await
        .expect("call");

    assert!(result.output.contains("robots.txt check failed"));
    assert!(result.output.contains("unexpected status 500"));
}

/// Go `TestFetchTool_OutputSchema`.
#[tokio::test]
async fn fetch_tool_output_schema() {
    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let all_tools = tool.tools(&Context::background()).await.expect("tools");
    assert!(!all_tools.is_empty());

    for t in &all_tools {
        assert!(!t.output_schema.is_null());
    }
}

/// Go `TestFetchTool_ParametersAreObjects`.
#[tokio::test]
async fn fetch_tool_parameters_are_objects() {
    let tool = new_fetch_tool_for_test(FetchOptions::default());

    let all_tools = tool.tools(&Context::background()).await.expect("tools");
    assert!(!all_tools.is_empty());

    for t in &all_tools {
        let m = schema_to_map(&t.parameters).expect("schema map");
        assert_eq!(m.get("type").and_then(Value::as_str), Some("object"));
    }
}

/// Go `TestFetchTool_WithAllowedDomainsOption`.
#[tokio::test]
async fn fetch_tool_with_allowed_domains_option() {
    let tool = new_fetch_tool_for_test(FetchOptions {
        allowed_domains: vec!["example.com".to_string()],
        ..Default::default()
    });

    assert_eq!(tool.state.allowed_domains, vec!["example.com".to_string()]);
    assert!(tool.state.blocked_domains.is_empty());
}

/// Go `TestFetchTool_WithBlockedDomainsOption`.
#[tokio::test]
async fn fetch_tool_with_blocked_domains_option() {
    let tool = new_fetch_tool_for_test(FetchOptions {
        blocked_domains: vec!["evil.example.com".to_string()],
        ..Default::default()
    });

    assert_eq!(
        tool.state.blocked_domains,
        vec!["evil.example.com".to_string()]
    );
    assert!(tool.state.allowed_domains.is_empty());
}

/// Go `TestFetchTool_AllowedDomainsAppearInInstructions`.
#[tokio::test]
async fn fetch_tool_allowed_domains_appear_in_instructions() {
    let tool = new_fetch_tool_for_test(FetchOptions {
        allowed_domains: vec!["docker.com".to_string(), "github.com".to_string()],
        ..Default::default()
    });
    let ts: Arc<dyn ToolSet> = tool;

    let instructions = get_instructions(&ts);

    assert!(instructions.contains("restricted to these domains"));
    assert!(instructions.contains("docker.com"));
    assert!(instructions.contains("github.com"));
}

/// Go `TestFetchTool_BlockedDomainsAppearInInstructions`.
#[tokio::test]
async fn fetch_tool_blocked_domains_appear_in_instructions() {
    let tool = new_fetch_tool_for_test(FetchOptions {
        blocked_domains: vec!["169.254.169.254".to_string()],
        ..Default::default()
    });
    let ts: Arc<dyn ToolSet> = tool;

    let instructions = get_instructions(&ts);

    assert!(instructions.contains("must not fetch"));
    assert!(instructions.contains("169.254.169.254"));
}

/// Go `TestFetchTool_WithHeadersOption`.
#[tokio::test]
async fn fetch_tool_with_headers_option() {
    let headers = HashMap::from([
        (
            "Authorization".to_string(),
            "Bearer secret-token".to_string(),
        ),
        ("X-Api-Key".to_string(), "key-123".to_string()),
    ]);
    let tool = new_fetch_tool_for_test(FetchOptions {
        headers: headers.clone(),
        ..Default::default()
    });

    assert_eq!(tool.state.headers, headers);
}

/// Go `TestFetch_Headers_SentOnRequest` — caller headers reach the request
/// alongside the identity headers.
#[tokio::test]
async fn fetch_headers_sent_on_request() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("ok")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions {
        headers: HashMap::from([
            (
                "Authorization".to_string(),
                "Bearer secret-token".to_string(),
            ),
            ("X-Api-Key".to_string(), "key-123".to_string()),
        ]),
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/page", srv.uri())], "text")
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Successfully fetched"));

    let reqs = srv.received_requests().await.expect("recording enabled");
    let page = reqs
        .iter()
        .find(|r| r.url.path() == "/page")
        .expect("page request recorded");
    assert_eq!(
        header_str(page, "Authorization").as_deref(),
        Some("Bearer secret-token")
    );
    assert_eq!(header_str(page, "X-Api-Key").as_deref(), Some("key-123"));
    assert_eq!(
        header_str(page, "User-Agent").as_deref(),
        Some(useragent::header())
    );
    assert_eq!(
        header_str(page, useragent::HEADER_AGENT_VERSION).as_deref(),
        Some(VERSION)
    );
}

/// Go `TestFetch_Headers_OverrideDefaults` — pins the precedence rule:
/// caller-supplied headers win over the default User-Agent and the
/// format-driven Accept header.
#[tokio::test]
async fn fetch_headers_override_defaults() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions {
        headers: HashMap::from([
            ("User-Agent".to_string(), "CustomAgent/1.0".to_string()),
            ("Accept".to_string(), "application/json".to_string()),
        ]),
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/page", srv.uri())], "text")
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    let reqs = srv.received_requests().await.expect("recording enabled");
    let page = reqs
        .iter()
        .find(|r| r.url.path() == "/page")
        .expect("page request recorded");
    assert_eq!(
        header_str(page, "User-Agent").as_deref(),
        Some("CustomAgent/1.0")
    );
    assert_eq!(
        header_str(page, "Accept").as_deref(),
        Some("application/json")
    );
}

/// Go `TestMatchesDomain` — 38 cases. (Named `*_cases` because the bare
/// `matches_domain` name would collide with the function under test.)
#[test]
fn matches_domain_cases() {
    let tests: &[(&str, &str, &str, bool)] = &[
        ("exact match", "example.com", "example.com", true),
        ("case insensitive", "Example.COM", "example.com", true),
        ("subdomain match", "docs.example.com", "example.com", true),
        (
            "deep subdomain match",
            "a.b.example.com",
            "example.com",
            true,
        ),
        (
            "unrelated suffix does NOT match",
            "badexample.com",
            "example.com",
            false,
        ),
        ("different domain", "other.com", "example.com", false),
        (
            "leading dot pattern excludes apex",
            "example.com",
            ".example.com",
            false,
        ),
        (
            "leading dot pattern allows subdomain",
            "docs.example.com",
            ".example.com",
            true,
        ),
        ("empty host", "", "example.com", false),
        ("empty pattern", "example.com", "", false),
        (
            "only-dot pattern matches nothing",
            "example.com",
            ".",
            false,
        ),
        (
            "whitespace tolerated",
            " example.com ",
            " example.com ",
            true,
        ),
        (
            "ip address exact",
            "169.254.169.254",
            "169.254.169.254",
            true,
        ),
        // FQDN trailing dot (regression: must not bypass the matcher).
        (
            "trailing dot host matches apex pattern",
            "example.com.",
            "example.com",
            true,
        ),
        (
            "trailing dot host matches subdomain pattern",
            "docs.example.com.",
            "example.com",
            true,
        ),
        (
            "trailing dot pattern matches apex host",
            "example.com",
            "example.com.",
            true,
        ),
        (
            "trailing dot host matches strict-subdomain pattern",
            "docs.example.com.",
            ".example.com",
            true,
        ),
        // Wildcard glob form: alias for the leading-dot strict-subdomain match.
        (
            "wildcard matches subdomain",
            "docs.example.com",
            "*.example.com",
            true,
        ),
        (
            "wildcard matches deep subdomain",
            "a.b.example.com",
            "*.example.com",
            true,
        ),
        (
            "wildcard does NOT match apex",
            "example.com",
            "*.example.com",
            false,
        ),
        (
            "wildcard does NOT match unrelated suffix",
            "badexample.com",
            "*.example.com",
            false,
        ),
        (
            "wildcard with trailing dot host",
            "docs.example.com.",
            "*.example.com",
            true,
        ),
        (
            "interior wildcard never matches (defense in depth)",
            "foo.example.com",
            "foo.*",
            false,
        ),
        // CIDR form.
        ("ipv4 inside /16", "169.254.169.254", "169.254.0.0/16", true),
        ("ipv4 outside /16", "10.0.0.1", "169.254.0.0/16", false),
        (
            "ipv4 /32 exact",
            "169.254.169.254",
            "169.254.169.254/32",
            true,
        ),
        (
            "ipv4 /32 mismatch",
            "169.254.169.255",
            "169.254.169.254/32",
            false,
        ),
        ("private /8", "10.1.2.3", "10.0.0.0/8", true),
        (
            "hostname does not match cidr",
            "example.com",
            "10.0.0.0/8",
            false,
        ),
        ("ipv6 loopback", "::1", "::1/128", true),
        ("ipv6 ula", "fc00::1234", "fc00::/7", true),
        ("ipv6 outside ula", "2001:db8::1", "fc00::/7", false),
        (
            "malformed cidr never matches",
            "169.254.169.254",
            "10.0.0.0/33",
            false,
        ),
        // IPv4-mapped IPv6 bypass prevention (SSRF defense).
        (
            "ipv4-mapped ipv6 matches ipv4 cidr",
            "::ffff:169.254.169.254",
            "169.254.0.0/16",
            true,
        ),
        (
            "ipv4-mapped ipv6 matches ipv4 /32",
            "::ffff:10.0.0.1",
            "10.0.0.1/32",
            true,
        ),
        (
            "ipv4-mapped ipv6 outside ipv4 cidr",
            "::ffff:10.0.0.1",
            "169.254.0.0/16",
            false,
        ),
        (
            "ipv4-mapped ipv6 matches ipv4 literal",
            "::ffff:169.254.169.254",
            "169.254.169.254",
            true,
        ),
        (
            "ipv4 literal matches ipv4-mapped ipv6 cidr (edge case)",
            "169.254.169.254",
            "::ffff:169.254.0.0/112",
            true,
        ),
    ];
    assert_eq!(tests.len(), 38);

    for (name, host, pattern, want) in tests {
        assert_eq!(matches_domain(host, pattern), *want, "{name}");
    }
}

/// Go `TestFetch_AllowedDomains_DeniesUnknownHost`.
#[tokio::test]
async fn fetch_allowed_domains_denies_unknown_host() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("should not be reached"))
        .mount(&srv)
        .await;

    // Mock servers run on 127.0.0.1; an allow-list that does not include
    // it must short-circuit the request.
    let tool = new_fetch_tool_for_test(FetchOptions {
        allowed_domains: vec!["example.com".to_string()],
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/whatever", srv.uri())], "text")
        .await
        .expect("call");

    assert!(result.output.contains("Error fetching"));
    assert!(result.output.contains("is not in allowed_domains"));
}

/// Go `TestFetch_AllowedDomains_PermitsKnownHost`.
#[tokio::test]
async fn fetch_allowed_domains_permits_known_host() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("hello")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions {
        allowed_domains: vec!["127.0.0.1".to_string()],
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/page", srv.uri())], "text")
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Successfully fetched"));
    assert!(result.output.contains("hello"));

    let reqs = srv.received_requests().await.expect("recording enabled");
    assert!(
        !reqs.is_empty(),
        "the upstream should have been hit when the host is allow-listed"
    );
}

/// Go `TestFetch_BlockedDomains_DeniesMatchingHost`.
#[tokio::test]
async fn fetch_blocked_domains_denies_matching_host() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("should not be reached"))
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions {
        blocked_domains: vec!["127.0.0.1".to_string()],
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/page", srv.uri())], "text")
        .await
        .expect("call");

    assert!(result.output.contains("Error fetching"));
    assert!(result.output.contains("is blocked by blocked_domains"));
}

/// Go `TestFetch_BlockedDomains_DeniesIgnoringRobots` — the deny check runs
/// before robots.txt is fetched, so a server that errors on /robots.txt
/// still produces a clear domain error and no network call at all.
#[tokio::test]
async fn fetch_blocked_domains_denies_ignoring_robots() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("should not be reached"))
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions {
        blocked_domains: vec!["127.0.0.1".to_string()],
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/page", srv.uri())], "text")
        .await
        .expect("call");

    assert!(result.output.contains("is blocked by blocked_domains"));

    let reqs = srv.received_requests().await.expect("recording enabled");
    assert!(
        reqs.iter().all(|r| r.url.path() != "/robots.txt"),
        "blocked URLs must not trigger any network call, including robots.txt"
    );
}

/// Go `TestFetch_AllowedDomains_RejectsRedirectToBlockedHost` — regression
/// test for an SSRF-style bypass: an allow-listed origin returning a
/// redirect to a host that is NOT in the allow-list must be rejected before
/// the redirect is followed.
#[tokio::test]
async fn fetch_allowed_domains_rejects_redirect_to_blocked_host() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/start"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", "http://attacker.example.com/secret"),
        )
        .mount(&srv)
        .await;

    // Allow only the test server's host. The redirect target must be
    // rejected without any network call to attacker.example.com.
    let parsed = url::Url::parse(&srv.uri()).expect("valid server URI");
    let tool = new_fetch_tool_for_test(FetchOptions {
        allowed_domains: vec![parsed.host_str().unwrap().to_string()],
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/start", srv.uri())], "text")
        .await
        .expect("call");

    let reqs = srv.received_requests().await.expect("recording enabled");
    assert!(
        reqs.iter().any(|r| r.url.path() == "/start"),
        "the test server should have been hit at least once to issue the redirect"
    );
    assert!(result.output.contains("Error fetching"));
    assert!(
        result.output.contains("attacker.example.com"),
        "the error should mention the rejected redirect target"
    );
    assert!(result.output.contains("is not in allowed_domains"));
}

/// Go `TestFetch_BlockedDomains_RejectsRedirectToBlockedHost` — the
/// deny-list mirror of the allow-list regression test.
#[tokio::test]
async fn fetch_blocked_domains_rejects_redirect_to_blocked_host() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/innocent"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("Location", "http://169.254.169.254/metadata"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions {
        blocked_domains: vec!["169.254.169.254".to_string()],
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/innocent", srv.uri())], "text")
        .await
        .expect("call");

    assert!(result.output.contains("Error fetching"));
    assert!(result.output.contains("is blocked by blocked_domains"));
    assert!(result.output.contains("169.254.169.254"));
}

/// Go `TestMatchesDomain_EdgeCases` — additional edge cases from the
/// security review.
#[test]
fn matches_domain_edge_cases() {
    let tests: &[(&str, &str, &str, bool)] = &[
        // Port handling (should be stripped by url.Hostname() before
        // matches_domain is called).
        (
            "host with port should not match",
            "example.com:8080",
            "example.com",
            false,
        ),
        // IPv6 with zone ID (should be stripped by url.Hostname()).
        (
            "ipv6 with zone id should not match",
            "fe80::1%eth0",
            "fe80::1",
            false,
        ),
        // Empty CIDR prefix.
        ("empty after wildcard", "example.com", "*.", false),
        // Case sensitivity in IPv6.
        ("ipv6 case insensitive", "2001:DB8::1", "2001:db8::1", true),
        // Brackets in pattern (defensive).
        ("brackets in pattern", "::1", "[::1]", true),
        ("brackets in host", "[::1]", "::1", true),
    ];
    assert_eq!(tests.len(), 6);

    for (name, host, pattern, want) in tests {
        assert_eq!(matches_domain(host, pattern), *want, "{name}");
    }
}

/// Go `TestFetch_Headers_StrippedOnCrossHostRedirect` — custom headers are
/// NOT leaked when a request redirects to a different host (different port,
/// so `req.URL.Host` differs).
#[tokio::test]
async fn fetch_headers_stripped_on_cross_host_redirect() {
    // Server 2 (redirect target) starts first so its URI is known before
    // server 1's /start mock is mounted. Different port on the same
    // 127.0.0.1, so req.URL.Host differs (cross-host).
    let srv2 = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv2)
        .await;
    Mock::given(method("GET"))
        .and(path("/target"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("redirected content")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv2)
        .await;

    // Server 1: initial target that redirects to server 2.
    let srv1 = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv1)
        .await;
    Mock::given(method("GET"))
        .and(path("/start"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("Location", format!("{}/target", srv2.uri())),
        )
        .mount(&srv1)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions {
        headers: HashMap::from([(
            "X-Api-Key".to_string(),
            "secret-key-must-not-leak".to_string(),
        )]),
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/start", srv1.uri())], "text")
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("redirected content"));

    let reqs1 = srv1.received_requests().await.expect("recording enabled");
    let start = reqs1
        .iter()
        .find(|r| r.url.path() == "/start")
        .expect("start request recorded");
    assert_eq!(
        header_str(start, "X-Api-Key").as_deref(),
        Some("secret-key-must-not-leak"),
        "custom header should reach the initial host"
    );

    let reqs2 = srv2.received_requests().await.expect("recording enabled");
    let target = reqs2
        .iter()
        .find(|r| r.url.path() == "/target")
        .expect("redirect target recorded");
    assert!(
        header_str(target, "X-Api-Key").is_none(),
        "custom header MUST NOT leak to a redirect target on a different host"
    );
}

/// Go `TestFetch_Headers_PreservedOnSameHostRedirect` — headers ARE
/// preserved when redirecting within the same host (path-only redirect).
#[tokio::test]
async fn fetch_headers_preserved_on_same_host_redirect() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/start"))
        .respond_with(
            // Redirect to a different path on the same host.
            ResponseTemplate::new(302).insert_header("Location", "/target"),
        )
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/target"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("same-host redirect")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions {
        headers: HashMap::from([(
            "Authorization".to_string(),
            "Bearer secret-token".to_string(),
        )]),
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/start", srv.uri())], "text")
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("same-host redirect"));

    let reqs = srv.received_requests().await.expect("recording enabled");
    let start = reqs
        .iter()
        .find(|r| r.url.path() == "/start")
        .expect("start request recorded");
    let target = reqs
        .iter()
        .find(|r| r.url.path() == "/target")
        .expect("target request recorded");
    // Verify the Authorization header was sent to both requests (same host).
    assert_eq!(
        header_str(start, "Authorization").as_deref(),
        Some("Bearer secret-token")
    );
    assert_eq!(
        header_str(target, "Authorization").as_deref(),
        Some("Bearer secret-token"),
        "Authorization header should be preserved for same-host redirects"
    );
}

/// Go `TestFetch_Headers_StrippedOnRobotsCrossHostRedirect` — regression
/// test for a header leak through robots.txt: the toolset fetches
/// `/robots.txt` first, and an attacker controlling that file could redirect
/// the robots fetch to a third-party host. The robots request carries the
/// same custom headers, so they must be stripped on cross-host redirects
/// too.
#[tokio::test]
async fn fetch_headers_stripped_on_robots_cross_host_redirect() {
    // External host that observes any leaked credential.
    let ext = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&ext)
        .await;

    // Origin whose robots.txt 302-redirects to the external host.
    let origin = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/robots.txt", ext.uri())),
        )
        .mount(&origin)
        .await;
    Mock::given(method("GET"))
        .and(path("/page"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("page content")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&origin)
        .await;

    let tool = new_fetch_tool_for_test(FetchOptions {
        headers: HashMap::from([(
            "X-Api-Key".to_string(),
            "secret-key-must-not-leak".to_string(),
        )]),
        ..Default::default()
    });

    let result = call_tool(&tool, &[&format!("{}/page", origin.uri())], "text")
        .await
        .expect("call");
    assert!(!result.is_error, "{}", result.output);

    // Go asserts inside the external handler; the port checks every recorded
    // request. (Edge case beyond Go: the external host must actually have
    // been hit, otherwise the assertion would be vacuous.)
    let reqs = ext.received_requests().await.expect("recording enabled");
    assert!(
        !reqs.is_empty(),
        "the external host should have been hit via the robots.txt redirect"
    );
    for r in &reqs {
        assert!(
            header_str(r, "X-Api-Key").is_none(),
            "custom header MUST NOT leak via a robots.txt cross-host redirect"
        );
    }
}

/// Go `TestFetch_DefaultRefusesNonPublicAddresses` — pins the
/// security-relevant default: an out-of-the-box `New()` (no
/// `WithAllowPrivateIPs`) must refuse to dial loopback, RFC1918, link-local
/// incl. cloud metadata, and the unspecified address.
#[tokio::test]
async fn fetch_default_refuses_non_public_addresses() {
    for target in [
        "http://127.0.0.1/",
        "http://[::1]/",
        "http://10.0.0.1/",
        "http://169.254.169.254/latest/meta-data/",
        "http://0.0.0.0/",
    ] {
        let tool = FetchToolSet::new(FetchOptions::default()); // production constructor, no opt-in
        let result = call_tool(&tool, &[target], "text").await.expect("call");
        assert!(
            result.output.contains("non-public address"),
            "production default must refuse non-public addresses for {target} (got {:?})",
            result.output
        );
    }
}

/// Go `TestFetch_AllowPrivateIPsRestoresLegacyBehaviour` — the explicit
/// opt-in disables the dial-time SSRF check.
#[tokio::test]
async fn fetch_allow_private_ips_restores_legacy_behaviour() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("internal service response")
                .insert_header("Content-Type", "text/plain"),
        )
        .mount(&srv)
        .await;

    let tool = FetchToolSet::new(FetchOptions {
        allow_private_ips: true,
        ..Default::default()
    });
    let result = call_tool(&tool, &[&srv.uri()], "text").await.expect("call");
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result.output.contains("internal service response"),
        "WithAllowPrivateIPs(true) must permit dialling 127.0.0.1"
    );
}

/// Go `TestFetch_LazyReplaceHeaders` — header templates resolve at call
/// time, not at tool-creation time.
#[tokio::test]
async fn fetch_lazy_replace_headers() {
    let srv = MockServer::start().await;
    // Go's server echoes the received Docker-Token for every request
    // (including robots.txt); the port pins the same behaviour with one
    // mock per possible token value. If expansion happened eagerly at
    // creation time, the INITIAL mock would answer and the assertion below
    // would fail.
    Mock::given(method("GET"))
        .and(header("Docker-Token", "INITIAL"))
        .respond_with(ResponseTemplate::new(200).set_body_string("header value: \"INITIAL\""))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(header("Docker-Token", "REFRESHED"))
        .respond_with(ResponseTemplate::new(200).set_body_string("header value: \"REFRESHED\""))
        .mount(&srv)
        .await;

    let (expander, table) = EnvExpander::shared(HashMap::from([(
        "DOCKER_TOKEN".to_string(),
        "INITIAL".to_string(),
    )]));
    let toolset_cfg = Toolset {
        allow_private_ips: Some(true),
        headers: BTreeMap::from([(
            "Docker-Token".to_string(),
            "${env.DOCKER_TOKEN}".to_string(),
        )]),
        ..Default::default()
    };
    let toolset = FetchToolSet::create_tool_set(&toolset_cfg, expander).expect("create tool set");

    // Refresh the DOCKER_TOKEN after tool creation.
    table
        .lock()
        .unwrap()
        .insert("DOCKER_TOKEN".to_string(), "REFRESHED".to_string());

    let all_tools = toolset.tools(&Context::background()).await.expect("tools");

    let args = format!(r#"{{"urls": ["{}"], "format": "text"}}"#, srv.uri());
    let result = call_handler(all_tools[0].handler.as_ref().unwrap(), &args)
        .await
        .expect("handler call");

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("header value: \"REFRESHED\""));
}
