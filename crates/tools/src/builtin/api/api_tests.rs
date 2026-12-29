//! Port of `pkg/tools/builtin/api/client/client_test.go` (11 test
//! functions) and the parts of `api_test.go` / `creator_test.go` that do
//! not need the JavaScript engine or the upstream header resolver.
//!
//! Deviations from Go:
//! - `httptest.NewServer` → `wiremock` `MockServer` (same as the fetch and
//!   webhook ports); in-handler assertions run against
//!   `received_requests`.
//! - Go's `js.NewJsExpander(env)` → a local [`TestExpander`] implementing
//!   [`ApiExpander`] with the same `${env.NAME}` / `${NAME}` semantics
//!   (the real `EnvExpander` is exercised through the teamloader creator
//!   test).
//! - Go's unexported `tool.callTool` seam → the public `Tool.Handler`
//!   path (`Tools()` + `handler.call`), which carries the same repair
//!   prior.
//! - `TestCreatorWithoutJavaScript` (creator_test.go) ports into the
//!   teamloader creator tests, where the real `EnvExpander` is wired.
//! - `TestLegacyUpstreamHeaders` (api_test.go) → `legacy_upstream_headers`:
//!   Go's "New" subcase is `ApiToolSet::new` with the upstream resolver
//!   option (Go's `api.New`), the "Creator" subcase `create_tool_set`.
//! - `TestCreatorValidatesBeforeBuildingExpander` cannot observe "expander
//!   not constructed" (the port receives a ready expander); it pins the
//!   error instead.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::*;
use pretty_assertions::assert_eq;
use ruagent_core::tools::{FunctionCall, NoopRuntime};
use ruagent_platform::useragent;
use ruagent_support::version::VERSION;
use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Go `testExpander`'s environment: a mutable provider so tests can change
/// a value *after* tool creation (the lazy-refresh contract).
struct MutableEnv(Mutex<HashMap<String, String>>);

impl MutableEnv {
    fn new(vars: &[(&str, &str)]) -> Arc<Self> {
        Arc::new(Self(Mutex::new(
            vars.iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        )))
    }

    fn set(&self, name: &str, value: &str) {
        self.0
            .lock()
            .unwrap()
            .insert(name.to_string(), value.to_string());
    }
}

/// Go `js.NewJsExpander(env)` stand-in for `${env.NAME}` and `${NAME}`
/// templates: unknown expressions stay untouched, like `EnvExpander`.
struct TestExpander {
    env: Arc<MutableEnv>,
}

impl TestExpander {
    fn new(env: Arc<MutableEnv>) -> Self {
        Self { env }
    }
}

#[async_trait]
impl ApiExpander for TestExpander {
    async fn expand(&self, _ctx: &Context, text: &str, values: &HashMap<String, String>) -> String {
        if !text.contains("${") {
            return text.to_string();
        }
        let re = regex::Regex::new(r"\$\{\s*(env\.)?([A-Za-z_][A-Za-z0-9_]*)\s*\}").unwrap();
        let env = self.env.0.lock().unwrap();
        re.replace_all(text, |caps: &regex::Captures| {
            let name = caps.get(2).map(|m| m.as_str()).unwrap_or_default();
            if caps.get(1).is_some() {
                // ${env.NAME}
                env.get(name)
                    .cloned()
                    .unwrap_or_else(|| caps[0].to_string())
            } else {
                values
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| caps[0].to_string())
            }
        })
        .into_owned()
    }

    async fn expand_map(
        &self,
        ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        let mut out = HashMap::with_capacity(values.len());
        for (k, v) in values {
            out.insert(k.clone(), self.expand(ctx, v, &HashMap::new()).await);
        }
        out
    }
}

fn test_expander() -> Arc<TestExpander> {
    Arc::new(TestExpander::new(MutableEnv::new(&[])))
}

/// Go `r.URL.String()`'s path portion (path + query), as asserted by the
/// received-URL checks.
fn path_with_query(url: &url::Url) -> String {
    match url.query() {
        Some(q) => format!("{}?{}", url.path(), q),
        None => url.path().to_string(),
    }
}

/// Go `newAPIToolForTest`: bypasses SSRF dial-time protection so tests can
/// talk to the local mock server.
fn new_api_tool_for_test(config: APIToolConfig) -> Arc<ApiToolSet> {
    ApiToolSet::new(
        config,
        test_expander(),
        ApiOptions {
            timeout: None,
            allow_private_ips: true,
            ..Default::default()
        },
    )
}

/// Go `getTestServer`: a server that records the request and answers
/// `{"status":"ok"}`.
async fn get_test_server() -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"status":"ok"}"#))
        .mount(&srv)
        .await;
    srv
}

/// Drive the public handler path (Go: `tool.callTool(ctx, call, NopRuntime)`).
async fn call_tool(tool: &ApiToolSet, arguments: &str) -> Result<ToolCallResult> {
    let defs = tool.tools(&Context::background()).await.expect("tools");
    let call = ToolCall {
        id: "1".into(),
        function: FunctionCall {
            name: defs[0].name.clone(),
            arguments: arguments.into(),
        },
        ..Default::default()
    };
    defs[0]
        .handler
        .as_ref()
        .expect("handler")
        .call(&Context::background(), &call, &NoopRuntime)
        .await
}

/// Go `TestAPITool_GET`.
#[tokio::test]
async fn api_tool_get() {
    let srv = get_test_server().await;

    let tool = new_api_tool_for_test(APIToolConfig {
        method: "GET".into(),
        endpoint: format!("{}/api?key=${{key}}&value=${{value}}", srv.uri()),
        ..Default::default()
    });

    let result = call_tool(&tool, r#"{"key": "mykey", "value": "myvalue"}"#)
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert_eq!(
        serde_json::from_str::<Value>(&result.output).unwrap(),
        json!({"status":"ok"})
    );
    let reqs = srv.received_requests().await.expect("recording enabled");
    let req = reqs.last().expect("GET recorded");
    assert_eq!(req.method.as_ref(), "GET");
    assert_eq!(path_with_query(&req.url), "/api?key=mykey&value=myvalue");
}

/// Go `TestAPITool_POST`.
#[tokio::test]
async fn api_tool_post() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"status":"ok"}"#))
        .mount(&srv)
        .await;

    let tool = new_api_tool_for_test(APIToolConfig {
        method: "POST".into(),
        endpoint: srv.uri(),
        ..Default::default()
    });

    let result = call_tool(&tool, r#"{"name":"John Doe","age":30}"#)
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    let reqs = srv.received_requests().await.expect("recording enabled");
    let req = reqs.last().expect("POST recorded");
    assert_eq!(req.method.as_ref(), "POST");
    assert_eq!(
        req.headers
            .get("Content-Type")
            .and_then(|v| v.to_str().ok()),
        Some("application/json")
    );

    let received_data: Value = serde_json::from_slice(&req.body).expect("valid JSON body");
    assert_eq!(received_data["name"], json!("John Doe"));
    assert_eq!(received_data["age"], json!(30));
}

/// Go `TestAPITool_Headers`.
#[tokio::test]
async fn api_tool_headers() {
    let srv = get_test_server().await;

    let mut headers = std::collections::BTreeMap::new();
    headers.insert("X-Custom-Header".into(), "custom-value".into());
    headers.insert("X-API-Key".into(), "secret-key".into());
    headers.insert("X-Another-Header".into(), "another-value".into());

    let tool = new_api_tool_for_test(APIToolConfig {
        method: "GET".into(),
        endpoint: srv.uri(),
        headers,
        ..Default::default()
    });

    let result = call_tool(&tool, "").await.expect("call");

    assert!(!result.is_error, "{}", result.output);
    let reqs = srv.received_requests().await.expect("recording enabled");
    let req = reqs.last().expect("recorded");
    assert_eq!(
        req.headers
            .get("X-Custom-Header")
            .and_then(|v| v.to_str().ok()),
        Some("custom-value")
    );
    assert_eq!(
        req.headers.get("X-API-Key").and_then(|v| v.to_str().ok()),
        Some("secret-key")
    );
    assert_eq!(
        req.headers
            .get("X-Another-Header")
            .and_then(|v| v.to_str().ok()),
        Some("another-value")
    );
}

/// Go `TestAPITool_IdentityHeaders`: pins the identity headers every
/// built-in HTTP tool sends.
#[tokio::test]
async fn api_tool_identity_headers() {
    let srv = get_test_server().await;

    let tool = new_api_tool_for_test(APIToolConfig {
        method: "GET".into(),
        endpoint: srv.uri(),
        ..Default::default()
    });

    let result = call_tool(&tool, "").await.expect("call");
    assert!(!result.is_error, "{}", result.output);

    let reqs = srv.received_requests().await.expect("recording enabled");
    let req = reqs.last().expect("recorded");
    assert_eq!(
        req.headers.get("User-Agent").and_then(|v| v.to_str().ok()),
        Some(useragent::header())
    );
    assert_eq!(
        req.headers
            .get(useragent::HEADER_AGENT_VERSION)
            .and_then(|v| v.to_str().ok()),
        Some(VERSION)
    );
}

/// Go `TestAPITool_ReadOnlyHint`.
#[tokio::test]
async fn api_tool_read_only_hint() {
    let cases: Vec<(&str, &str, bool)> = vec![
        ("GET", "GET", true),
        ("POST", "POST", false),
        ("PUT", "PUT", false),
        ("PATCH", "PATCH", false),
        ("DELETE", "DELETE", false),
        ("HEAD", "HEAD", false),
        ("OPTIONS", "OPTIONS", false),
        ("empty", "", false),
        ("lowercase", "get", false),
        ("whitespace", " GET ", false),
        ("custom", "CUSTOM", false),
    ];
    for (name, method, read_only) in cases {
        let tool = ApiToolSet::new(
            APIToolConfig {
                name: "test_api".into(),
                method: method.into(),
                endpoint: "https://example.com/api".into(),
                ..Default::default()
            },
            test_expander(),
            ApiOptions::default(),
        );

        let tools_list = tool.tools(&Context::background()).await.expect("tools");
        assert_eq!(tools_list.len(), 1);
        assert_eq!(
            tools_list[0].annotations.read_only_hint,
            Some(read_only),
            "{name}"
        );
        assert_eq!(tools_list[0].annotations.destructive_hint, None, "{name}");
    }
}

/// Go `TestAPITool_DefaultOutputSchema`.
#[tokio::test]
async fn api_tool_default_output_schema() {
    let tool = ApiToolSet::new(
        APIToolConfig {
            name: "default-schema".into(),
            method: "GET".into(),
            endpoint: "https://example.com/api".into(),
            ..Default::default()
        },
        test_expander(),
        ApiOptions::default(),
    );

    let tools_list = tool.tools(&Context::background()).await.expect("tools");
    assert_eq!(tools_list.len(), 1);
    assert_eq!(tools_list[0].output_schema, string_schema());
}

/// Go `TestAPITool_CustomOutputSchema`.
#[tokio::test]
async fn api_tool_custom_output_schema() {
    let tool = ApiToolSet::new(
        APIToolConfig {
            name: "user-info".into(),
            method: "GET".into(),
            endpoint: "https://example.com/api/users/${id}".into(),
            required: vec!["id".into()],
            args: std::collections::BTreeMap::from([("id".into(), json!({"type": "number"}))]),
            output_schema: serde_json::from_str(
                r#"{
                    "type": "object",
                    "properties": {
                        "first_name": {"type": "string"},
                        "last_name": {"type": "string"},
                        "age": {"type": "number"}
                    },
                    "required": ["first_name", "last_name"]
                }"#,
            )
            .unwrap(),
            ..Default::default()
        },
        test_expander(),
        ApiOptions::default(),
    );

    let tools_list = tool.tools(&Context::background()).await.expect("tools");
    assert_eq!(tools_list.len(), 1);

    assert_eq!(tools_list[0].output_schema["type"], json!("object"));
    let props = &tools_list[0].output_schema["properties"];
    assert!(props.get("first_name").is_some());
    assert!(props.get("age").is_some());
}

/// Go `TestAPITool_RejectsLocalAddresses`: the production constructor must
/// refuse loopback / RFC1918 / link-local / unspecified targets at dial
/// time so a crafted endpoint cannot probe internal services or the cloud
/// metadata endpoint.
#[tokio::test]
async fn api_tool_rejects_local_addresses() {
    let targets = [
        "http://127.0.0.1/api",
        "http://[::1]/api",
        "http://10.0.0.1/api",
        "http://169.254.169.254/latest/meta-data/",
        "http://0.0.0.0/api",
    ];
    for target in targets {
        let tool = ApiToolSet::new(
            APIToolConfig {
                method: "GET".into(),
                endpoint: target.into(),
                ..Default::default()
            },
            test_expander(),
            ApiOptions::default(),
        );

        let err = call_tool(&tool, "")
            .await
            .expect_err("must refuse local address");
        assert!(
            format!("{err}").contains("non-public address"),
            "{target}: {err}"
        );
    }
}

/// Go `TestAPITool_AllowPrivateIPsRestoresLegacyBehaviour`.
#[tokio::test]
async fn api_tool_allow_private_ips_restores_legacy_behaviour() {
    let srv = get_test_server().await;

    let tool = ApiToolSet::new(
        APIToolConfig {
            method: "GET".into(),
            endpoint: srv.uri(),
            ..Default::default()
        },
        test_expander(),
        ApiOptions {
            timeout: None,
            allow_private_ips: true,
            ..Default::default()
        },
    );

    let result = call_tool(&tool, "").await;
    assert!(
        result.is_ok(),
        "WithAllowPrivateIPs(true) must permit dialling 127.0.0.1"
    );
}

/// Go `TestAPITool_TimeoutHonoured`: `WithTimeout` caps the request. The
/// stand-in server accepts and holds every connection open without ever
/// answering (Go's slow handler waits on the request context).
#[tokio::test]
async fn api_tool_timeout_honoured() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        // Hold every accepted socket open so the client can only time out.
        let mut held: Vec<tokio::net::TcpStream> = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });

    let tool = ApiToolSet::new(
        APIToolConfig {
            method: "GET".into(),
            endpoint: format!("http://{addr}/api"),
            ..Default::default()
        },
        test_expander(),
        ApiOptions {
            timeout: Some(Duration::from_millis(50)),
            allow_private_ips: true,
            ..Default::default()
        },
    );

    assert!(
        call_tool(&tool, "").await.is_err(),
        "WithTimeout must cap the request"
    );
}

/// Go `TestAPITool_ErrorStatusCode`.
#[tokio::test]
async fn api_tool_error_status_code() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(500).set_body_string(r#"{"error":"internal server error"}"#),
        )
        .mount(&srv)
        .await;

    let tool = new_api_tool_for_test(APIToolConfig {
        method: "GET".into(),
        endpoint: srv.uri(),
        ..Default::default()
    });

    let result = call_tool(&tool, "").await.expect("call");

    assert!(result.is_error);
    assert!(
        result.output.contains("API request failed with status 500"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("internal server error"),
        "{}",
        result.output
    );
}

/// Port of `api_test.go` `TestAPITool_LazyReplaceHeaders`: the endpoint
/// template resolves against the environment *at request time*, so a value
/// refreshed after tool creation is honoured. (Go uses `js.NewJsExpander`;
/// the port's [`TestExpander`] has the same `${env.NAME}` semantics.)
#[tokio::test]
async fn api_tool_lazy_replace_headers() {
    let srv = get_test_server().await;

    let env = MutableEnv::new(&[("DOCKER_TOKEN", "INITIAL")]);
    let tool = ApiToolSet::new(
        APIToolConfig {
            method: "GET".into(),
            endpoint: format!(
                "{}/api?token=${{env.DOCKER_TOKEN}}&value=${{value}}",
                srv.uri()
            ),
            ..Default::default()
        },
        Arc::new(TestExpander::new(Arc::clone(&env))),
        ApiOptions {
            timeout: None,
            allow_private_ips: true,
            ..Default::default()
        },
    );

    // Refresh the DOCKER_TOKEN after tool creation.
    env.set("DOCKER_TOKEN", "REFRESHED");

    let result = call_tool(&tool, r#"{"value": "myvalue"}"#)
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert_eq!(
        serde_json::from_str::<Value>(&result.output).unwrap(),
        json!({"status":"ok"})
    );
    let reqs = srv.received_requests().await.expect("recording enabled");
    let req = reqs.last().expect("recorded");
    assert_eq!(
        path_with_query(&req.url),
        "/api?token=REFRESHED&value=myvalue"
    );
}

/// Port addition (Go's `TestCreatorValidatesBeforeBuildingExpander`): the
/// declaration is validated before anything else — an empty endpoint fails
/// with Go's message. (Go additionally asserts the expander factory is
/// never called; the port receives a ready expander, so that ordering is
/// unobservable — see module docs.)
#[test]
fn create_tool_set_requires_endpoint() {
    let err = ApiToolSet::create_tool_set(&Toolset::default(), test_expander())
        .err()
        .expect("empty endpoint must fail");
    assert!(err.contains("requires an endpoint"), "{err}");
}

/// Go `TestLegacyUpstreamHeaders`: `${headers.Authorization}` resolves from
/// the upstream request headers on the call context, through both the
/// `New` and the registry (`Creator`) constructors.
#[tokio::test]
async fn legacy_upstream_headers() {
    for constructor in ["New", "Creator"] {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&srv)
            .await;
        let config = APIToolConfig {
            method: "GET".into(),
            endpoint: srv.uri(),
            headers: [(
                "Authorization".to_string(),
                "${headers.Authorization}".to_string(),
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let set = if constructor == "New" {
            ApiToolSet::new(
                config,
                test_expander(),
                ApiOptions {
                    allow_private_ips: true,
                    header_resolver: Some(upstream_header_resolver()),
                    ..Default::default()
                },
            )
        } else {
            let toolset = Toolset {
                api_config: config,
                allow_private_ips: Some(true),
                ..Default::default()
            };
            ApiToolSet::create_tool_set(&toolset, test_expander()).expect(constructor)
        };

        let defs = set.tools(&Context::background()).await.expect("tools");
        let mut upstream = reqwest::header::HeaderMap::new();
        upstream.insert(
            reqwest::header::AUTHORIZATION,
            reqwest::header::HeaderValue::from_static("Bearer upstream"),
        );
        let ctx = ruagent_platform::upstream::with_headers(&Context::background(), upstream);
        defs[0]
            .handler
            .as_ref()
            .expect("handler")
            .call(&ctx, &ToolCall::default(), &NoopRuntime)
            .await
            .unwrap_or_else(|e| panic!("{constructor}: {e}"));

        let reqs = srv.received_requests().await.expect("recording enabled");
        assert_eq!(
            reqs.last()
                .expect("recorded")
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer upstream"),
            "{constructor}"
        );
    }
}
