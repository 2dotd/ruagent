//! Port of the `pkg/tools/builtin/openapi` Go tests: `openapi_test.go`
//! (34 test funcs), `limit_test.go` (4), and `expander_test.go` (2).
//!
//! Deviations from Go:
//! - `httptest.NewServer` → `wiremock` `MockServer`; in-handler assertions
//!   run against `received_requests` after the fact.
//! - Go's `js.NewJsExpander(&testEnvProvider{})` (empty env) → a local
//!   [`TestExpander`]; the port's test URLs carry no templates, so the
//!   passthrough is behaviourally identical.
//! - Go's `t.Context()` → `Context::background()`.
//! - Go's direct `openAPIHandler` construction (limit tests) → the port's
//!   private [`OpenApiHandler`], reachable from this child module.
//! - Go's `assert.JSONEq` → parse both sides and compare `serde_json`
//!   values.
//! - `TestConfiguredResponseLimits`'s `/oversized` server branch is never
//!   hit by any Go case; the port omits the dead mock.
//! - Go's `utf8.ValidString` assertions are trivially true for a Rust
//!   `String`; kept as no-op parity checks.
//! - Go's nil-expander cases (untyped nil, typed nil) are the port's
//!   single `Option::None`; Go's empty-map panic case becomes a panic on
//!   non-empty headers (see the module docs).
//! - Go's `TestMain` has no Rust counterpart.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use pretty_assertions::assert_eq;
use ruagent_core::tools::NoopRuntime;
use ruagent_platform::useragent;
use ruagent_support::version::VERSION;
use serde_yaml::Value as Yaml;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::spec::normalize_yaml_value;
use super::*;

/// Go `testEnvProvider` stand-in: an empty environment. The port's test
/// URLs carry no `${...}` templates, so expansion is a passthrough.
struct TestExpander;

#[async_trait]
impl HeaderExpander for TestExpander {
    async fn expand(
        &self,
        _ctx: &Context,
        text: &str,
        _values: &HashMap<String, String>,
    ) -> String {
        text.to_string()
    }

    async fn expand_map(
        &self,
        _ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        values.clone()
    }
}

fn test_expander() -> Arc<TestExpander> {
    Arc::new(TestExpander)
}

/// Go `petStoreSpec`.
const PET_STORE_SPEC: &str = r##"{
  "openapi": "3.0.0",
  "info": { "title": "Pet Store", "version": "1.0.0" },
  "paths": {
    "/pets": {
      "get": {
        "operationId": "listPets",
        "summary": "List all pets",
        "parameters": [
          {
            "name": "limit",
            "in": "query",
            "required": false,
            "schema": { "type": "integer" },
            "description": "Maximum number of pets to return"
          }
        ],
        "responses": {
          "200": { "description": "A list of pets" }
        }
      },
      "post": {
        "operationId": "createPet",
        "summary": "Create a pet",
        "requestBody": {
          "required": true,
          "content": {
            "application/json": {
              "schema": {
                "type": "object",
                "properties": {
                  "name": { "type": "string", "description": "The pet name" },
                  "tag": { "type": "string" }
                },
                "required": ["name"]
              }
            }
          }
        },
        "responses": {
          "201": { "description": "Pet created" }
        }
      }
    },
    "/pets/{petId}": {
      "get": {
        "operationId": "showPetById",
        "summary": "Info for a specific pet",
        "parameters": [
          {
            "name": "petId",
            "in": "path",
            "required": true,
            "schema": { "type": "string" },
            "description": "The id of the pet to retrieve"
          }
        ],
        "responses": {
          "200": { "description": "Expected response to a valid request" }
        }
      }
    }
  }
}"##;

/// Go `serveSpec`: a server that answers every request with the spec JSON.
async fn serve_spec(spec: &str) -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_string(spec),
        )
        .mount(&srv)
        .await;
    srv
}

/// Go `toolByName`.
fn tool_by_name<'a>(tools_list: &'a [Tool], name: &str) -> &'a Tool {
    for tl in tools_list {
        if tl.name == name {
            return tl;
        }
    }
    panic!("tool {name:?} not found");
}

/// Go `callTool`: drive the public `Tool.Handler` path (which carries the
/// same repair prior as the direct `callTool` seam).
async fn call_tool(tool: &Tool, args: &str) -> Result<ToolCallResult> {
    tool.handler
        .as_ref()
        .expect("handler")
        .call(
            &Context::background(),
            &ToolCall::function("1", tool.name.clone(), args),
            &NoopRuntime,
        )
        .await
}

/// Go `newOpenAPIToolForTest`: bypasses SSRF dial-time protection so tests
/// can talk to the local mock servers.
fn new_openapi_tool_for_test(
    spec_url: &str,
    headers: BTreeMap<String, String>,
) -> Arc<OpenApiToolSet> {
    OpenApiToolSet::new(
        spec_url,
        headers,
        OpenApiOptions {
            allow_private_ips: true,
            expander: Some(test_expander()),
            ..Default::default()
        },
    )
}

/// Go `r.URL.String()`'s path portion (path + query).
fn path_with_query(url: &url::Url) -> String {
    match url.query() {
        Some(q) => format!("{}?{}", url.path(), q),
        None => url.path().to_string(),
    }
}

/// Go `TestOpenAPITool_Tools`.
#[tokio::test]
async fn openapi_tool_tools() {
    let spec_srv = serve_spec(PET_STORE_SPEC).await;
    let open_api =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new());

    let tools_list = open_api.tools(&Context::background()).await.expect("tools");
    assert_eq!(tools_list.len(), 3);

    let list_pets = tool_by_name(&tools_list, "listPets");
    assert_eq!(list_pets.description, "List all pets");
    assert_eq!(list_pets.category, "openapi");
    assert_eq!(list_pets.annotations.read_only_hint, Some(true));

    let create_pet = tool_by_name(&tools_list, "createPet");
    assert_eq!(create_pet.description, "Create a pet");
    assert_eq!(create_pet.annotations.read_only_hint, Some(false));

    let show_pet = tool_by_name(&tools_list, "showPetById");
    assert_eq!(show_pet.description, "Info for a specific pet");
}

/// Go `TestOpenAPITool_ToolParameters`.
#[tokio::test]
async fn openapi_tool_tool_parameters() {
    let spec_srv = serve_spec(PET_STORE_SPEC).await;
    let open_api =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new());

    let tools_list = open_api.tools(&Context::background()).await.expect("tools");
    let list_pets = tool_by_name(&tools_list, "listPets");

    let schema = &list_pets.parameters;
    assert_eq!(schema["type"], json!("object"));

    let props = &schema["properties"];
    let limit_prop = &props["limit"];
    assert_eq!(limit_prop["type"], json!("integer"));
    assert_eq!(
        limit_prop["description"],
        json!("Maximum number of pets to return")
    );
}

/// Go `TestOpenAPITool_CallGET`.
#[tokio::test]
async fn openapi_tool_call_get() {
    let api_srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_string(r##"[{"id":1,"name":"Fido"}]"##),
        )
        .mount(&api_srv)
        .await;

    let spec = format!(
        r##"{{
        "openapi": "3.0.0",
        "info": {{ "title": "Test", "version": "1.0.0" }},
        "servers": [{{"url": "{api}"}}],
        "paths": {{
            "/pets": {{
                "get": {{
                    "operationId": "listPets",
                    "summary": "List pets",
                    "parameters": [
                        {{"name": "limit", "in": "query", "schema": {{"type": "integer"}}}}
                    ],
                    "responses": {{ "200": {{"description": "ok"}} }}
                }}
            }}
        }}
    }}"##,
        api = api_srv.uri()
    );

    let spec_srv = serve_spec(&spec).await;
    let tools_list =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new())
            .tools(&Context::background())
            .await
            .expect("tools");
    assert_eq!(tools_list.len(), 1);

    let result = call_tool(&tools_list[0], r##"{"limit": 10}"##)
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    assert_eq!(
        serde_json::from_str::<Value>(&result.output).unwrap(),
        json!([{"id":1,"name":"Fido"}])
    );
    let reqs = api_srv
        .received_requests()
        .await
        .expect("recording enabled");
    let req = reqs.last().expect("GET recorded");
    assert_eq!(path_with_query(&req.url), "/pets?limit=10");
}

/// Go `TestOpenAPITool_CallPOST`.
#[tokio::test]
async fn openapi_tool_call_post() {
    let api_srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(201).set_body_string(r##"{"id":1,"name":"Fido"}"##))
        .mount(&api_srv)
        .await;

    let spec = format!(
        r##"{{
        "openapi": "3.0.0",
        "info": {{ "title": "Test", "version": "1.0.0" }},
        "servers": [{{"url": "{api}"}}],
        "paths": {{
            "/pets": {{
                "post": {{
                    "operationId": "createPet",
                    "summary": "Create a pet",
                    "requestBody": {{
                        "content": {{
                            "application/json": {{
                                "schema": {{
                                    "type": "object",
                                    "properties": {{
                                        "name": {{"type": "string"}},
                                        "tag": {{"type": "string"}}
                                    }},
                                    "required": ["name"]
                                }}
                            }}
                        }}
                    }},
                    "responses": {{ "201": {{"description": "created"}} }}
                }}
            }}
        }}
    }}"##,
        api = api_srv.uri()
    );

    let spec_srv = serve_spec(&spec).await;
    let tools_list =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new())
            .tools(&Context::background())
            .await
            .expect("tools");
    assert_eq!(tools_list.len(), 1);

    let result = call_tool(
        &tools_list[0],
        r##"{"body_name": "Fido", "body_tag": "dog"}"##,
    )
    .await
    .expect("call");

    assert!(!result.is_error, "{}", result.output);
    let reqs = api_srv
        .received_requests()
        .await
        .expect("recording enabled");
    let req = reqs.last().expect("POST recorded");
    assert_eq!(req.method.as_ref(), "POST");

    let body: Value = serde_json::from_slice(&req.body).expect("valid JSON body");
    assert_eq!(body["name"], json!("Fido"));
    assert_eq!(body["tag"], json!("dog"));
}

/// Go `TestOpenAPITool_PathParameters`.
#[tokio::test]
async fn openapi_tool_path_parameters() {
    let api_srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r##"{"id":"123","name":"Fido"}"##))
        .mount(&api_srv)
        .await;

    let spec = format!(
        r##"{{
        "openapi": "3.0.0",
        "info": {{ "title": "Test", "version": "1.0.0" }},
        "servers": [{{"url": "{api}"}}],
        "paths": {{
            "/pets/{{petId}}": {{
                "get": {{
                    "operationId": "getPet",
                    "summary": "Get a pet",
                    "parameters": [
                        {{"name": "petId", "in": "path", "required": true, "schema": {{"type": "string"}}}}
                    ],
                    "responses": {{ "200": {{"description": "ok"}} }}
                }}
            }}
        }}
    }}"##,
        api = api_srv.uri()
    );

    let spec_srv = serve_spec(&spec).await;
    let tools_list =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new())
            .tools(&Context::background())
            .await
            .expect("tools");
    assert_eq!(tools_list.len(), 1);

    let result = call_tool(&tools_list[0], r##"{"petId": "123"}"##)
        .await
        .expect("call");

    assert!(!result.is_error, "{}", result.output);
    let reqs = api_srv
        .received_requests()
        .await
        .expect("recording enabled");
    let req = reqs.last().expect("GET recorded");
    assert_eq!(path_with_query(&req.url), "/pets/123");
}

/// Go `TestOpenAPITool_CustomHeaders`.
#[tokio::test]
async fn openapi_tool_custom_headers() {
    let api_srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r##"{"ok":true}"##))
        .mount(&api_srv)
        .await;

    let spec = format!(
        r##"{{
        "openapi": "3.0.0",
        "info": {{ "title": "Test", "version": "1.0.0" }},
        "servers": [{{"url": "{api}"}}],
        "paths": {{
            "/data": {{
                "get": {{
                    "operationId": "getData",
                    "summary": "Get data",
                    "responses": {{ "200": {{"description": "ok"}} }}
                }}
            }}
        }}
    }}"##,
        api = api_srv.uri()
    );

    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_string(), "Bearer test-token".to_string());
    headers.insert("X-Custom".to_string(), "custom-value".to_string());

    let spec_srv = serve_spec(&spec).await;
    let tools_list =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), headers)
            .tools(&Context::background())
            .await
            .expect("tools");
    assert_eq!(tools_list.len(), 1);

    call_tool(&tools_list[0], "{}").await.expect("call");

    let reqs = api_srv
        .received_requests()
        .await
        .expect("recording enabled");
    let req = reqs.last().expect("GET recorded");
    assert_eq!(
        req.headers
            .get("Authorization")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer test-token")
    );
    assert_eq!(
        req.headers.get("X-Custom").and_then(|v| v.to_str().ok()),
        Some("custom-value")
    );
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

/// Go `TestOpenAPITool_ErrorResponse`.
#[tokio::test]
async fn openapi_tool_error_response() {
    let api_srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404).set_body_string(r##"{"error":"not found"}"##))
        .mount(&api_srv)
        .await;

    let spec = format!(
        r##"{{
        "openapi": "3.0.0",
        "info": {{ "title": "Test", "version": "1.0.0" }},
        "servers": [{{"url": "{api}"}}],
        "paths": {{
            "/missing": {{
                "get": {{
                    "operationId": "getMissing",
                    "summary": "Get missing resource",
                    "responses": {{ "404": {{"description": "not found"}} }}
                }}
            }}
        }}
    }}"##,
        api = api_srv.uri()
    );

    let spec_srv = serve_spec(&spec).await;
    let tools_list =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new())
            .tools(&Context::background())
            .await
            .expect("tools");
    assert_eq!(tools_list.len(), 1);

    let result = call_tool(&tools_list[0], "{}").await.expect("call");

    assert!(result.is_error);
    assert!(result.output.contains("404"), "{}", result.output);
}

/// Go `TestOpenAPITool_InvalidSpecURL`.
#[tokio::test]
async fn openapi_tool_invalid_spec_url() {
    // `Tool` is not Debug, so `expect_err` is unavailable; let-else avoids
    // the `err_expect` lint without dropping the error value.
    let Err(err) = OpenApiToolSet::new(
        "http://127.0.0.1:1/nonexistent",
        BTreeMap::new(),
        OpenApiOptions::default(),
    )
    .tools(&Context::background())
    .await
    else {
        panic!("must fail");
    };
    assert!(
        format!("{err}").contains("failed to fetch OpenAPI spec"),
        "{err}"
    );
}

/// Go `TestOpenAPITool_RejectsLocalSpecURL`: the production constructor
/// must refuse a malicious spec URL pointing at a private/loopback host.
#[tokio::test]
async fn openapi_tool_rejects_local_spec_url() {
    for target in [
        "http://127.0.0.1/openapi.json",
        "http://[::1]/openapi.json",
        "http://10.0.0.1/openapi.json",
        "http://169.254.169.254/latest/meta-data/",
    ] {
        let Err(err) = OpenApiToolSet::new(target, BTreeMap::new(), OpenApiOptions::default())
            .tools(&Context::background())
            .await
        else {
            panic!("must refuse local address");
        };
        assert!(
            format!("{err}").contains("non-public address"),
            "{target}: {err}"
        );
    }
}

/// Go `TestOpenAPITool_AllowPrivateIPsRestoresLegacyBehaviour`.
#[tokio::test]
async fn openapi_tool_allow_private_ips_restores_legacy_behaviour() {
    let spec_srv = serve_spec(PET_STORE_SPEC).await;

    let result = OpenApiToolSet::new(
        &format!("{}/openapi.json", spec_srv.uri()),
        BTreeMap::new(),
        OpenApiOptions {
            allow_private_ips: true,
            ..Default::default()
        },
    )
    .tools(&Context::background())
    .await;
    assert!(
        result.is_ok(),
        "WithAllowPrivateIPs(true) must permit dialling 127.0.0.1"
    );
}

/// Go `TestOpenAPITool_TimeoutHonoured`: `WithTimeout` caps the spec fetch.
/// The stand-in server accepts and holds every connection open without
/// ever answering (Go's slow handler waits on the request context).
#[tokio::test]
async fn openapi_tool_timeout_honoured() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held: Vec<tokio::net::TcpStream> = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });

    let tool = OpenApiToolSet::new(
        &format!("http://{addr}/openapi.json"),
        BTreeMap::new(),
        OpenApiOptions {
            timeout: Some(Duration::from_millis(50)),
            allow_private_ips: true,
            ..Default::default()
        },
    );

    assert!(
        tool.tools(&Context::background()).await.is_err(),
        "WithTimeout must cap the spec fetch"
    );
}

/// Go `TestOpenAPITool_RejectsLocalSpecServerURL`: the production
/// constructor must refuse a loopback spec server even when the spec
/// advertises a private `servers[].url`.
#[tokio::test]
async fn openapi_tool_rejects_local_spec_server_url() {
    let spec_json = r##"{
  "openapi": "3.0.0",
  "info": {"title": "Probe", "version": "1.0.0"},
  "servers": [{"url": "http://169.254.169.254"}],
  "paths": {"/latest/meta-data/": {"get": {"operationId": "probe", "responses": {"200": {"description": ""}}}}}
}"##;
    let spec_srv = serve_spec(spec_json).await;

    let tools_list =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new())
            .tools(&Context::background())
            .await
            .expect("tools");
    assert_eq!(tools_list.len(), 1);

    // The production constructor must refuse the loopback spec server.
    let prod_tools = OpenApiToolSet::new(
        &format!("{}/openapi.json", spec_srv.uri()),
        BTreeMap::new(),
        OpenApiOptions::default(),
    )
    .tools(&Context::background())
    .await;
    assert!(
        prod_tools.is_err(),
        "production constructor must refuse a loopback spec server"
    );
}

/// Go `TestOpenAPITool_Instructions`.
#[test]
fn openapi_tool_instructions() {
    let instructions = OpenApiToolSet::new(
        "https://example.com/openapi.json",
        BTreeMap::new(),
        OpenApiOptions::default(),
    )
    .instructions_text();

    assert!(instructions.contains("OpenAPI"), "{instructions}");
    assert!(
        instructions.contains("https://example.com/openapi.json"),
        "{instructions}"
    );
}

/// Go `TestOpenAPITool_OpenAPI31NullType`: OpenAPI 3.1 `anyOf` with
/// `{"type": "null"}` must not cause a validation failure.
#[tokio::test]
async fn openapi_tool_openapi31_null_type() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": { "title": "Test", "version": "1.0.0" },
        "paths": {
            "/items": {
                "get": {
                    "operationId": "listItems",
                    "summary": "List items",
                    "responses": {
                        "200": {
                            "description": "ok",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "array",
                                        "items": { "$ref": "#/components/schemas/Item" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "Item": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "score": {
                            "anyOf": [
                                { "type": "integer" },
                                { "type": "null" }
                            ]
                        }
                    },
                    "required": ["name"]
                }
            }
        }
    }"##;

    let spec_srv = serve_spec(spec).await;
    let open_api =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new());

    let tools_list = open_api.tools(&Context::background()).await.expect("tools");
    assert_eq!(tools_list.len(), 1);
    assert_eq!(tools_list[0].name, "listItems");
}

/// Go `TestSanitizeToolName`.
#[test]
fn sanitize_tool_name_test() {
    let cases = [
        ("simple", "listPets", "listPets"),
        ("with path separators", "/pets/{petId}", "pets_petId"),
        ("with dashes", "get-pet-by-id", "get_pet_by_id"),
        ("with dots", "api.v1.getPet", "api_v1_getPet"),
        ("leading slash", "/api/pets", "api_pets"),
    ];
    for (name, input, want) in cases {
        assert_eq!(sanitize_tool_name(input), want, "{name}");
    }
}

/// Go `TestOpenAPITool_EnumAndDefaultTypes`.
#[tokio::test]
async fn openapi_tool_enum_and_default_types() {
    let spec = r##"{
        "openapi": "3.0.0",
        "info": { "title": "Test", "version": "1.0.0" },
        "paths": {
            "/items": {
                "get": {
                    "operationId": "listItems",
                    "summary": "List items",
                    "parameters": [
                        {
                            "name": "status",
                            "in": "query",
                            "schema": {
                                "type": "string",
                                "enum": ["active", "inactive"],
                                "default": "active"
                            }
                        },
                        {
                            "name": "limit",
                            "in": "query",
                            "schema": {
                                "type": "integer",
                                "enum": [10, 25, 50, 100],
                                "default": 25
                            }
                        }
                    ],
                    "responses": { "200": {"description": "ok"} }
                }
            }
        }
    }"##;

    let spec_srv = serve_spec(spec).await;
    let tools_list =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new())
            .tools(&Context::background())
            .await
            .expect("tools");
    assert_eq!(tools_list.len(), 1);

    let schema = &tools_list[0].parameters;
    let props = &schema["properties"];

    // String enum values remain strings.
    let status_prop = &props["status"];
    assert_eq!(status_prop["enum"], json!(["active", "inactive"]));
    assert_eq!(status_prop["default"], json!("active"));

    // Integer enum values remain integers (not strings).
    let limit_prop = &props["limit"];
    assert_eq!(limit_prop["enum"], json!([10, 25, 50, 100]));
    assert_eq!(limit_prop["default"], json!(25));
}

/// Go `TestOpenAPITool_EnumAndDefaultValueTypes`.
#[tokio::test]
async fn openapi_tool_enum_and_default_value_types() {
    let cases: Vec<(&str, &str, Value)> = vec![
        (
            "float",
            r##"{"type":"number","enum":[1.5],"default":1.5}"##,
            json!(1.5),
        ),
        (
            "boolean",
            r##"{"type":"boolean","enum":[false],"default":false}"##,
            json!(false),
        ),
        (
            "null",
            r##"{"type":"null","enum":[null],"default":null}"##,
            Value::Null,
        ),
        (
            "sequence",
            r##"{"type":"array","enum":[[1,true,null]],"default":[1,true,null]}"##,
            json!([1, true, null]),
        ),
        (
            "mapping",
            r##"{"type":"object","enum":[{"enabled":true}],"default":{"enabled":true}}"##,
            json!({"enabled": true}),
        ),
    ];
    for (name, schema, want) in cases {
        let spec = format!(
            r##"{{
                "openapi": "3.1.0",
                "info": {{"title": "Test", "version": "1.0.0"}},
                "paths": {{
                    "/items": {{
                        "get": {{
                            "operationId": "listItems",
                            "parameters": [{{"name": "value", "in": "query", "schema": {schema}}}],
                            "responses": {{"200": {{"description": "ok"}}}}
                        }}
                    }}
                }}
            }}"##
        );
        let spec_srv = serve_spec(&spec).await;
        let tools_list =
            new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new())
                .tools(&Context::background())
                .await
                .expect("tools");
        assert_eq!(tools_list.len(), 1, "{name}");

        let prop = &tools_list[0].parameters["properties"]["value"];
        assert_eq!(prop["enum"], json!([want]), "{name}");
        assert!(prop.get("default").is_some(), "{name}");
        assert_eq!(prop["default"], want, "{name}");
    }
}

/// Go `TestNormalizeYAMLValue`.
#[test]
fn normalize_yaml_value_test() {
    let cases: Vec<(&str, &str, Value)> = vec![
        ("string", "active", json!("active")),
        ("uint64 to int", "25", json!(25)),
        ("int64 to int", "-3", json!(-3)),
        ("float", "1.5", json!(1.5)),
        ("boolean", "false", json!(false)),
        ("null", "null", Value::Null),
        ("sequence", "[1, two, null]", json!([1, "two", null])),
        (
            "ordered map",
            "{enabled: true, count: 2}",
            json!({"enabled": true, "count": 2}),
        ),
    ];
    for (name, input, want) in cases {
        let y: Yaml = serde_yaml::from_str(input).unwrap();
        assert_eq!(normalize_yaml_value(&y), want, "{name}");
    }
}

/// Go `TestParseOpenAPISpec_YAMLAndRefs`.
#[test]
fn parse_openapi_spec_yaml_and_refs() {
    let yaml_spec = r##"
openapi: "3.1.0"
info:
  title: Ref API
  version: "1.0.0"
servers:
  - url: https://api.example.com/v1
paths:
  /items/{id}:
    parameters:
      - $ref: "#/components/parameters/ItemID"
    post:
      operationId: updateItem
      requestBody:
        $ref: "#/components/requestBodies/ItemUpdate"
      responses:
        "200":
          description: ok
components:
  parameters:
    ItemID:
      name: id
      in: path
      required: true
      schema:
        type: [string, "null"]
  requestBodies:
    ItemUpdate:
      content:
        application/json:
          schema:
            $ref: "#/components/schemas/UpdatePayload"
  schemas:
    UpdatePayload:
      type: object
      required: [count]
      properties:
        count:
          $ref: "#/components/schemas/Count"
    Count:
      type: [integer, "null"]
      default: 10
"##;
    let doc = parse_openapi_spec(yaml_spec.as_bytes()).expect("parse");
    assert_eq!(doc.servers.len(), 1);
    assert_eq!(doc.servers[0].url, "https://api.example.com/v1");
    assert_eq!(doc.paths.len(), 1);
    assert_eq!(doc.paths[0].operations.len(), 1);

    let op = &doc.paths[0].operations[0].operation;
    assert_eq!(op.operation_id, "updateItem");
    assert_eq!(op.parameters.len(), 1);
    assert_eq!(op.parameters[0].name, "id");
    assert!(op.parameters[0].required);
    assert_eq!(op.parameters[0].schema["type"], json!("string"));

    let rb = op.request_body.as_ref().expect("request body");
    assert_eq!(rb.properties.len(), 1);
    assert_eq!(rb.properties[0].name, "count");
    assert_eq!(rb.properties[0].schema["type"], json!("integer"));
    assert_eq!(rb.properties[0].schema["default"], json!(10));
    assert_eq!(rb.required, vec!["count".to_string()]);
}

/// Go `TestParseOpenAPISpec_CircularRefAndInvalid`.
#[test]
fn parse_openapi_spec_circular_ref_and_invalid() {
    let circular_spec = r##"{
        "openapi": "3.0.0",
        "paths": {
            "/loop": {
                "get": {
                    "operationId": "loop",
                    "parameters": [{"name": "p", "in": "query", "schema": {"$ref": "#/components/schemas/A"}}]
                }
            }
        },
        "components": {
            "schemas": {
                "A": {"$ref": "#/components/schemas/B"},
                "B": {"$ref": "#/components/schemas/A"}
            }
        }
    }"##;
    let doc = parse_openapi_spec(circular_spec.as_bytes()).expect("parse");
    assert_eq!(
        doc.paths[0].operations[0].operation.parameters[0].schema["type"],
        json!("string")
    );

    let err = parse_openapi_spec(b"not: [valid")
        .err()
        .expect("invalid YAML must fail");
    assert!(err.contains("failed to parse OpenAPI spec"), "{err}");

    let err = parse_openapi_spec(r##"{"info": {"title": "no version"}}"##.as_bytes())
        .err()
        .expect("missing version must fail");
    assert!(err.contains("missing openapi version field"), "{err}");
}

/// Go `TestParseOpenAPISpec_RejectsSwagger2AndUnsupportedVersions`.
#[test]
fn parse_openapi_spec_rejects_swagger2_and_unsupported_versions() {
    let swagger_spec = r##"{
        "swagger": "2.0",
        "info": {"title": "Legacy", "version": "1.0.0"},
        "host": "api.example.com",
        "basePath": "/v1",
        "paths": {"/pets": {"get": {"operationId": "listPets", "responses": {"200": {"description": "ok"}}}}}
    }"##;
    let err = parse_openapi_spec(swagger_spec.as_bytes())
        .err()
        .expect("swagger must fail");
    assert!(err.contains("Swagger 2.0 is not supported"), "{err}");

    let cases = [
        ("openapi 2.0", r##"{"openapi": "2.0", "paths": {}}"##),
        ("openapi 4.0.0", r##"{"openapi": "4.0.0", "paths": {}}"##),
        ("non-string version", r##"{"openapi": 3, "paths": {}}"##),
    ];
    for (name, spec) in cases {
        let err = parse_openapi_spec(spec.as_bytes())
            .err()
            .expect("unsupported version must fail");
        assert!(err.contains("unsupported openapi version"), "{name}: {err}");
    }
}

/// Go `TestParseOpenAPISpec_RejectsSwagger2AndUnsupportedVersions`'s
/// toolset path: the Swagger rejection surfaces through `Tools()`.
#[tokio::test]
async fn parse_openapi_spec_rejects_swagger2_via_toolset() {
    let swagger_spec = r##"{
        "swagger": "2.0",
        "info": {"title": "Legacy", "version": "1.0.0"},
        "host": "api.example.com",
        "basePath": "/v1",
        "paths": {"/pets": {"get": {"operationId": "listPets", "responses": {"200": {"description": "ok"}}}}}
    }"##;
    let spec_srv = serve_spec(swagger_spec).await;
    let Err(err) =
        new_openapi_tool_for_test(&format!("{}/swagger.json", spec_srv.uri()), BTreeMap::new())
            .tools(&Context::background())
            .await
    else {
        panic!("swagger must fail");
    };
    assert!(
        format!("{err}").contains("Swagger 2.0 is not supported"),
        "{err}"
    );
}

/// Go `TestParseOpenAPISpec_PercentEncodedPointers`.
#[test]
fn parse_openapi_spec_percent_encoded_pointers() {
    let spec = r##"{
        "openapi": "3.0.3",
        "info": {"title": "Encoded Pointers", "version": "1.0.0"},
        "paths": {
            "/pets": {
                "get": {
                    "operationId": "getPets",
                    "parameters": [
                        {"name": "slash_path", "in": "query", "schema": {"$ref": "#/components%2Fschemas%2FPet"}},
                        {"name": "leading_slash", "in": "query", "schema": {"$ref": "#%2Fcomponents%2Fschemas%2FPet"}},
                        {"name": "tilde_space", "in": "query", "schema": {"$ref": "#/components%2Fschemas%2FMy%7E1Pet%7E01%20V2"}}
                    ]
                }
            }
        },
        "components": {
            "schemas": {
                "Pet": {"type": "integer", "description": "Pet ID"},
                "My/Pet~1 V2": {"type": "boolean", "description": "Special key"}
            }
        }
    }"##;

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    assert_eq!(doc.paths.len(), 1);
    assert_eq!(doc.paths[0].operations.len(), 1);

    let params = &doc.paths[0].operations[0].operation.parameters;
    assert_eq!(params.len(), 3);
    assert_eq!(params[0].schema["type"], json!("integer"));
    assert_eq!(params[0].schema["description"], json!("Pet ID"));
    assert_eq!(params[1].schema["type"], json!("integer"));
    assert_eq!(params[2].schema["type"], json!("boolean"));
    assert_eq!(params[2].schema["description"], json!("Special key"));
}

/// Go `TestParseOpenAPISpec_RefSiblingConjunction`.
#[test]
fn parse_openapi_spec_ref_sibling_conjunction() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": {"title": "Sibling Conjunction", "version": "1.0.0"},
        "paths": {
            "/items": {
                "post": {
                    "operationId": "createItem",
                    "parameters": [
                        {
                            "name": "mode",
                            "in": "query",
                            "schema": {
                                "$ref": "#/components/schemas/Mode",
                                "enum": ["b", "c"],
                                "description": "narrowed"
                            }
                        }
                    ],
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "$ref": "#/components/schemas/BaseBody",
                                    "required": ["extra"],
                                    "properties": {
                                        "extra": {"type": "integer"}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "Mode": {
                    "type": "string",
                    "enum": ["a", "b"]
                },
                "BaseBody": {
                    "type": "object",
                    "required": ["id"],
                    "properties": {
                        "id": {"type": "string"}
                    }
                }
            }
        }
    }"##;

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    assert_eq!(doc.paths.len(), 1);
    assert_eq!(doc.paths[0].operations.len(), 1);

    let op = &doc.paths[0].operations[0].operation;
    assert_eq!(op.parameters.len(), 1);
    assert_eq!(op.parameters[0].schema["enum"], json!(["b"]));
    assert_eq!(op.parameters[0].schema["description"], json!("narrowed"));

    let rb = op.request_body.as_ref().expect("request body");
    assert_eq!(rb.required, vec!["id".to_string(), "extra".to_string()]);
    assert_eq!(rb.properties.len(), 2);
    assert_eq!(rb.properties[0].name, "id");
    assert_eq!(rb.properties[1].name, "extra");
}

/// Go `TestParseOpenAPISpec_RefSiblingEdgeCases`.
#[test]
fn parse_openapi_spec_ref_sibling_edge_cases() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": {"title": "Sibling Edge Cases", "version": "1.0.0"},
        "paths": {
            "/edge": {
                "post": {
                    "operationId": "edgeOp",
                    "parameters": [
                        {
                            "name": "empty_enum",
                            "in": "query",
                            "schema": {
                                "$ref": "#/components/schemas/OnlyA",
                                "enum": ["b"]
                            }
                        },
                        {
                            "name": "numeric_enum",
                            "in": "query",
                            "schema": {
                                "$ref": "#/components/schemas/NumEnum",
                                "enum": [1.0, {"v": [2.0]}]
                            }
                        },
                        {
                            "name": "narrow_to_int",
                            "in": "query",
                            "schema": {
                                "$ref": "#/components/schemas/NumberOrNull",
                                "type": ["integer", "string"]
                            }
                        },
                        {
                            "name": "int_with_number",
                            "in": "query",
                            "schema": {
                                "$ref": "#/components/schemas/IntOnly",
                                "type": "number"
                            }
                        },
                        {
                            "name": "disjoint_types",
                            "in": "query",
                            "schema": {
                                "$ref": "#/components/schemas/OnlyString",
                                "type": "integer"
                            }
                        },
                        {
                            "name": "nullable_number_int",
                            "in": "query",
                            "schema": {
                                "$ref": "#/components/schemas/NumberOrNull",
                                "type": ["integer", "null"]
                            }
                        },
                        {
                            "name": "null_first_number_int",
                            "in": "query",
                            "schema": {
                                "$ref": "#/components/schemas/NullOrNumber",
                                "type": ["null", "integer"]
                            }
                        },
                        {
                            "name": "direct_null_first",
                            "in": "query",
                            "schema": {
                                "type": ["null", "string"]
                            }
                        }
                    ],
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "$ref": "#/components/schemas/BodyWithCount",
                                    "properties": {
                                        "count": {"enum": [2.0, 3]}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "OnlyA": {"type": "string", "enum": ["a"]},
                "NumEnum": {"type": "number", "enum": [1, {"v": [2]}, 3]},
                "NumberOrNull": {"type": ["number", "null"]},
                "NullOrNumber": {"type": ["null", "number"]},
                "IntOnly": {"type": "integer"},
                "OnlyString": {"type": "string"},
                "BodyWithCount": {
                    "type": "object",
                    "properties": {
                        "count": {"type": "integer", "enum": [1, 2]}
                    }
                }
            }
        }
    }"##;

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    assert_eq!(doc.paths.len(), 1);
    assert_eq!(doc.paths[0].operations.len(), 1);

    let op = &doc.paths[0].operations[0].operation;
    assert_eq!(op.parameters.len(), 8);

    // Disjoint enum intersection preserves an explicit empty enum slice.
    assert_eq!(op.parameters[0].schema["enum"], json!([]));

    // Numeric equality matches 1 == 1.0 and {"v":[2]} == {"v":[2.0]}.
    assert_eq!(op.parameters[1].schema["enum"], json!([1, {"v": [2]}]));

    // Number & integer subtypes narrow to integer in both directions.
    assert_eq!(op.parameters[2].schema["type"], json!("integer"));
    assert_eq!(op.parameters[3].schema["type"], json!("integer"));

    // Disjoint types mark the schema unsatisfiable via an empty enum.
    assert_eq!(op.parameters[4].schema["enum"], json!([]));

    // Nullable unions collapse to the non-null intersected type regardless
    // of null position.
    assert_eq!(op.parameters[5].schema["type"], json!("integer"));
    assert_eq!(op.parameters[6].schema["type"], json!("integer"));
    assert_eq!(op.parameters[7].schema["type"], json!("string"));

    // Overlapping properties merge constraints instead of overwriting.
    let rb = op.request_body.as_ref().expect("request body");
    assert_eq!(rb.properties.len(), 1);
    assert_eq!(rb.properties[0].name, "count");
    assert_eq!(rb.properties[0].schema["type"], json!("integer"));
    assert_eq!(rb.properties[0].schema["enum"], json!([2]));
}

/// Go `TestParseOpenAPISpec_OverlappingPropertyRefs`.
#[test]
fn parse_openapi_spec_overlapping_property_refs() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": {"title": "Overlapping Property Refs", "version": "1.0.0"},
        "paths": {
            "/items": {
                "post": {
                    "operationId": "createItem",
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "$ref": "#/components/schemas/BaseBody",
                                    "properties": {
                                        "mode": {"$ref": "#/components/schemas/ModeB"},
                                        "tag": {"$ref": "#/components/schemas/TagSub"}
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "/nodes": {
                "post": {
                    "operationId": "createNode",
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "$ref": "#/components/schemas/Node",
                                    "properties": {
                                        "child": {"description": "nested"}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "ModeA": {"type": "string", "enum": ["a", "b"]},
                "ModeB": {"type": "string", "enum": ["b", "c"]},
                "TagSub": {"type": "string", "enum": ["y", "z"]},
                "BaseBody": {
                    "type": "object",
                    "properties": {
                        "mode": {"$ref": "#/components/schemas/ModeA"},
                        "tag": {"type": "string", "enum": ["x", "y"]}
                    }
                },
                "Node": {
                    "type": "object",
                    "properties": {
                        "child": {"$ref": "#/components/schemas/Node"}
                    }
                }
            }
        }
    }"##;

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    assert_eq!(doc.paths.len(), 2);

    let body = doc.paths[0].operations[0]
        .operation
        .request_body
        .as_ref()
        .expect("body");
    assert_eq!(body.properties.len(), 2);
    assert_eq!(body.properties[0].name, "mode");
    assert_eq!(body.properties[0].schema["type"], json!("string"));
    assert_eq!(body.properties[0].schema["enum"], json!(["b"]));
    assert_eq!(body.properties[1].name, "tag");
    assert_eq!(body.properties[1].schema["enum"], json!(["y"]));

    let node_body = doc.paths[1].operations[0]
        .operation
        .request_body
        .as_ref()
        .expect("node body");
    assert_eq!(node_body.properties.len(), 1);
    assert_eq!(node_body.properties[0].name, "child");
    assert_eq!(node_body.properties[0].schema["type"], json!("object"));
    assert_eq!(
        node_body.properties[0].schema["description"],
        json!("nested")
    );
}

/// Go `TestParseOpenAPISpec_RefSiblingVersionAndObjectRules` — subtest 1:
/// openapi 3.0 ignores ref siblings.
#[test]
fn parse_openapi_spec_ref_siblings_ignored_in_30() {
    let spec = r##"{
            "openapi": "3.0.3",
            "info": {"title": "OAS 3.0 Refs", "version": "1.0.0"},
            "paths": {
                "/items": {
                    "post": {
                        "operationId": "createItem",
                        "parameters": [
                            {
                                "$ref": "#/components/parameters/SharedParam",
                                "description": "ignored",
                                "required": true,
                                "name": "other"
                            },
                            {
                                "name": "mode",
                                "in": "query",
                                "schema": {
                                    "$ref": "#/components/schemas/Mode",
                                    "enum": ["b"],
                                    "description": "ignored"
                                }
                            }
                        ],
                        "requestBody": {
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "$ref": "#/components/schemas/BaseBody",
                                        "required": ["extra"],
                                        "properties": {
                                            "extra": {"type": "integer"}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "components": {
                "parameters": {
                    "SharedParam": {
                        "name": "q",
                        "in": "query",
                        "description": "shared",
                        "required": false,
                        "schema": {"type": "string"}
                    }
                },
                "schemas": {
                    "Mode": {
                        "type": "string",
                        "enum": ["a", "b"],
                        "description": "base"
                    },
                    "BaseBody": {
                        "type": "object",
                        "required": ["id"],
                        "properties": {
                            "id": {"type": "string"}
                        }
                    }
                }
            }
        }"##;

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    let op = &doc.paths[0].operations[0].operation;
    assert_eq!(op.parameters.len(), 2);

    assert_eq!(op.parameters[0].name, "q");
    assert_eq!(op.parameters[0].description, "shared");
    assert!(!op.parameters[0].required);

    assert_eq!(op.parameters[1].schema["enum"], json!(["a", "b"]));
    assert_eq!(op.parameters[1].schema["description"], json!("base"));

    let rb = op.request_body.as_ref().expect("request body");
    assert_eq!(rb.required, vec!["id".to_string()]);
    assert_eq!(rb.properties.len(), 1);
    assert_eq!(rb.properties[0].name, "id");
}

/// Go `TestParseOpenAPISpec_RefSiblingVersionAndObjectRules` — subtest 2:
/// openapi 3.1 non-schema reference objects only override summary and
/// description.
#[test]
fn parse_openapi_spec_31_reference_objects() {
    let spec = r##"{
            "openapi": "3.1.0",
            "info": {"title": "OAS 3.1 Reference Objects", "version": "1.0.0"},
            "paths": {
                "/items": {
                    "post": {
                        "operationId": "createItem",
                        "parameters": [
                            {
                                "$ref": "#/components/parameters/SharedParam",
                                "description": "custom",
                                "summary": "ignored",
                                "name": "other",
                                "in": "path",
                                "required": true,
                                "schema": {"type": "integer"}
                            }
                        ],
                        "requestBody": {
                            "$ref": "#/components/requestBodies/SharedBody",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "injected": {"type": "string"}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "components": {
                "parameters": {
                    "SharedParam": {
                        "name": "q",
                        "in": "query",
                        "description": "shared",
                        "required": false,
                        "schema": {"type": "string"}
                    }
                },
                "requestBodies": {
                    "SharedBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "id": {"type": "string"}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }"##;

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    let op = &doc.paths[0].operations[0].operation;
    assert_eq!(op.parameters.len(), 1);

    assert_eq!(op.parameters[0].name, "q");
    assert_eq!(op.parameters[0].location, "query");
    assert_eq!(op.parameters[0].description, "custom");
    assert!(!op.parameters[0].required);
    assert_eq!(op.parameters[0].schema["type"], json!("string"));

    let rb = op.request_body.as_ref().expect("request body");
    assert_eq!(rb.properties.len(), 1);
    assert_eq!(rb.properties[0].name, "id");
}

/// Go `TestParseOpenAPISpec_RefSiblingVersionAndObjectRules` — subtest 3:
/// recursive property truncation preserves type and enforces incompatible
/// constraints.
#[test]
fn parse_openapi_spec_recursive_truncation() {
    let spec = r##"{
            "openapi": "3.1.0",
            "info": {"title": "Recursive Truncation", "version": "1.0.0"},
            "paths": {
                "/nodes": {
                    "post": {
                        "operationId": "createNode",
                        "requestBody": {
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "$ref": "#/components/schemas/NodeAlias",
                                        "properties": {
                                            "child": {"description": "nested"},
                                            "bad": {"type": "string", "description": "wrong"}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "components": {
                "schemas": {
                    "NodeAlias": {"$ref": "#/components/schemas/Node"},
                    "Node": {
                        "type": "object",
                        "properties": {
                            "child": {"$ref": "#/components/schemas/NodeAlias"},
                            "bad": {"$ref": "#/components/schemas/NodeAlias"}
                        }
                    }
                }
            }
        }"##;

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    let body = doc.paths[0].operations[0]
        .operation
        .request_body
        .as_ref()
        .expect("body");
    assert_eq!(body.properties.len(), 2);

    assert_eq!(body.properties[0].name, "child");
    assert_eq!(body.properties[0].schema["type"], json!("object"));
    assert_eq!(body.properties[0].schema["description"], json!("nested"));

    assert_eq!(body.properties[1].name, "bad");
    assert_eq!(body.properties[1].schema["enum"], json!([]));
}

/// Go `TestParseOpenAPISpec_NestedRecursivePropertyRefs`.
#[test]
fn parse_openapi_spec_nested_recursive_property_refs() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": {"title": "Nested Recursive Refs", "version": "1.0.0"},
        "paths": {
            "/pair": {
                "post": {
                    "operationId": "createPair",
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "$ref": "#/components/schemas/PairBase",
                                    "properties": {
                                        "node": {"$ref": "#/components/schemas/Right"}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "Left": {
                    "type": "object",
                    "properties": {
                        "child": {"$ref": "#/components/schemas/Left"}
                    }
                },
                "Right": {
                    "type": "object",
                    "properties": {
                        "child": {"$ref": "#/components/schemas/Right"}
                    }
                },
                "PairBase": {
                    "type": "object",
                    "properties": {
                        "node": {"$ref": "#/components/schemas/Left"}
                    }
                }
            }
        }
    }"##;

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    assert_eq!(doc.paths.len(), 1);

    let body = doc.paths[0].operations[0]
        .operation
        .request_body
        .as_ref()
        .expect("body");
    assert_eq!(body.properties.len(), 1);
    assert_eq!(body.properties[0].name, "node");
    assert_eq!(body.properties[0].schema["type"], json!("object"));
}

/// Go `TestParseOpenAPISpec_ExcludesHeaderAndCookieParameters`.
#[tokio::test]
async fn parse_openapi_spec_excludes_header_and_cookie_parameters() {
    let api_srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_string(r##"{"ok":true}"##),
        )
        .mount(&api_srv)
        .await;

    let spec = format!(
        r##"{{
        "openapi": "3.0.3",
        "info": {{"title": "Locations", "version": "1.0.0"}},
        "servers": [{{"url": "{api}"}}],
        "paths": {{
            "/items/{{id}}": {{
                "parameters": [
                    {{"name": "X-API-Key", "in": "header", "required": true, "schema": {{"type": "string"}}}},
                    {{"name": "session", "in": "cookie", "required": true, "schema": {{"type": "string"}}}},
                    {{"name": "id", "in": "path", "required": true, "schema": {{"type": "string"}}}}
                ],
                "get": {{
                    "operationId": "getItem",
                    "parameters": [
                        {{"name": "X-Trace", "in": "header", "schema": {{"type": "string"}}}},
                        {{"name": "verbose", "in": "query", "schema": {{"type": "boolean"}}}}
                    ],
                    "responses": {{"200": {{"description": "ok"}}}}
                }}
            }}
        }}
    }}"##,
        api = api_srv.uri()
    );

    let spec_srv = serve_spec(&spec).await;
    let tools_list =
        new_openapi_tool_for_test(&format!("{}/openapi.json", spec_srv.uri()), BTreeMap::new())
            .tools(&Context::background())
            .await
            .expect("tools");
    assert_eq!(tools_list.len(), 1);

    let schema = &tools_list[0].parameters;
    let props = &schema["properties"];
    assert!(props.get("id").is_some());
    assert!(props.get("verbose").is_some());
    assert!(props.get("X-API-Key").is_none());
    assert!(props.get("session").is_none());
    assert!(props.get("X-Trace").is_none());
    assert_eq!(schema["required"], json!(["id"]));

    let res = call_tool(&tools_list[0], r##"{"id":"42","verbose":true}"##)
        .await
        .expect("call");
    assert!(!res.is_error, "{}", res.output);
    let reqs = api_srv
        .received_requests()
        .await
        .expect("recording enabled");
    let req = reqs.last().expect("GET recorded");
    assert_eq!(path_with_query(&req.url), "/items/42?verbose=true");
    assert!(req.headers.get("X-API-Key").is_none());
}

/// Go `TestParseOpenAPISpec_DiamondRefMemoization`.
#[test]
fn parse_openapi_spec_diamond_ref_memoization() {
    let mut schemas = String::new();
    for i in 0..29 {
        schemas.push_str(&format!(
            "\"L{i}\":{{\"type\":\"object\",\"properties\":{{\"a\":{{\"$ref\":\"#/components/schemas/L{}\"}},\"b\":{{\"$ref\":\"#/components/schemas/L{}\"}}}}}},",
            i + 1,
            i + 1
        ));
        schemas.push_str(&format!(
            "\"R{i}\":{{\"type\":\"object\",\"properties\":{{\"a\":{{\"$ref\":\"#/components/schemas/R{}\"}},\"b\":{{\"$ref\":\"#/components/schemas/R{}\"}}}}}},",
            i + 1,
            i + 1
        ));
    }
    schemas
        .push_str("\"L29\":{\"type\":\"object\",\"properties\":{\"leaf\":{\"type\":\"string\"}}},");
    schemas
        .push_str("\"R29\":{\"type\":\"object\",\"properties\":{\"leaf\":{\"type\":\"string\"}}}");

    let spec = r##"{
        "openapi": "3.1.0",
        "paths": {
            "/diamond": {
                "post": {
                    "operationId": "diamond",
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "$ref": "#/components/schemas/L0",
                                    "properties": {
                                        "a": {"$ref": "#/components/schemas/R1"},
                                        "b": {"$ref": "#/components/schemas/R1"}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        "components": {"schemas": {%SCHEMAS%}}
    }"##
    .replace("%SCHEMAS%", &schemas);

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    assert_eq!(doc.paths.len(), 1);
    let body = doc.paths[0].operations[0]
        .operation
        .request_body
        .as_ref()
        .expect("body");
    assert_eq!(body.properties.len(), 2);
}

/// Go `TestParseOpenAPISpec_ResolutionBudgetExceeded`. Inline sibling
/// descriptions make overlapping merges bypass pair caching.
#[test]
fn parse_openapi_spec_resolution_budget_exceeded() {
    let mut schemas = String::new();
    for i in 0..14 {
        schemas.push_str(&format!(
            "\"L{i}\":{{\"type\":\"object\",\"properties\":{{\"a\":{{\"$ref\":\"#/components/schemas/L{}\",\"description\":\"l\"}},\"b\":{{\"$ref\":\"#/components/schemas/L{}\",\"description\":\"l\"}}}}}},",
            i + 1,
            i + 1
        ));
        schemas.push_str(&format!(
            "\"R{i}\":{{\"type\":\"object\",\"properties\":{{\"a\":{{\"$ref\":\"#/components/schemas/R{}\",\"description\":\"r\"}},\"b\":{{\"$ref\":\"#/components/schemas/R{}\",\"description\":\"r\"}}}}}},",
            i + 1,
            i + 1
        ));
    }
    schemas
        .push_str("\"L14\":{\"type\":\"object\",\"properties\":{\"leaf\":{\"type\":\"string\"}}},");
    schemas
        .push_str("\"R14\":{\"type\":\"object\",\"properties\":{\"leaf\":{\"type\":\"string\"}}}");

    let spec = r##"{
        "openapi": "3.1.0",
        "paths": {
            "/blowup": {
                "post": {
                    "operationId": "blowup",
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "$ref": "#/components/schemas/L0",
                                    "properties": {
                                        "a": {"$ref": "#/components/schemas/R1","description":"r"},
                                        "b": {"$ref": "#/components/schemas/R1","description":"r"}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        "components": {"schemas": {%SCHEMAS%}}
    }"##
    .replace("%SCHEMAS%", &schemas);

    let err = parse_openapi_spec(spec.as_bytes())
        .err()
        .expect("budget must be exceeded");
    assert!(err.contains("complexity limit"), "{err}");
}

/// Go `TestParseOpenAPISpec_LargeEnumAndPropertyMerge`.
#[test]
fn parse_openapi_spec_large_enum_and_property_merge() {
    let mut enum_a = String::new();
    let mut enum_b = String::new();
    for i in 0..2000 {
        if i > 0 {
            enum_a.push(',');
            enum_b.push(',');
        }
        enum_a.push_str(&i.to_string());
        if i == 0 {
            enum_b.push_str("1999.0");
        } else {
            enum_b.push_str(&(i + 10000).to_string());
        }
    }

    let mut props_base = String::new();
    for i in 0..1000 {
        if i > 0 {
            props_base.push(',');
        }
        props_base.push_str(&format!("\"p{i}\":{{\"type\":\"string\"}}"));
    }
    let mut props_overlay = String::from("\"p0\":{\"enum\":[\"ok\"]}");
    for i in 1000..1999 {
        props_overlay.push_str(&format!(",\"p{i}\":{{\"type\":\"integer\"}}"));
    }

    let spec = r##"{
        "openapi": "3.1.0",
        "paths": {
            "/large": {
                "post": {
                    "operationId": "largeMerge",
                    "parameters": [
                        {
                            "name": "choice",
                            "in": "query",
                            "schema": {
                                "$ref": "#/components/schemas/EnumA",
                                "enum": [%ENUM_B%]
                            }
                        }
                    ],
                    "requestBody": {
                        "content": {
                            "application/json": {
                                "schema": {
                                    "$ref": "#/components/schemas/PropsBase",
                                    "properties": {%PROPS_OVERLAY%}
                                }
                            }
                        }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "EnumA": {"type": "number", "enum": [%ENUM_A%]},
                "PropsBase": {"type": "object", "properties": {%PROPS_BASE%}}
            }
        }
    }"##
    .replace("%ENUM_A%", &enum_a)
    .replace("%ENUM_B%", &enum_b)
    .replace("%PROPS_OVERLAY%", &props_overlay)
    .replace("%PROPS_BASE%", &props_base);

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    assert_eq!(doc.paths.len(), 1);
    let op = &doc.paths[0].operations[0].operation;
    assert_eq!(op.parameters.len(), 1);
    assert_eq!(op.parameters[0].schema["enum"], json!([1999]));

    let rb = op.request_body.as_ref().expect("request body");
    assert_eq!(rb.properties.len(), 1999);
    assert_eq!(rb.properties[0].name, "p0");
    assert_eq!(rb.properties[0].schema["enum"], json!(["ok"]));
    assert_eq!(rb.properties[1998].name, "p1998");
}

/// Go `TestParseOpenAPISpec_PathItemRefWithLocalSiblings`.
#[test]
fn parse_openapi_spec_path_item_ref_with_local_siblings() {
    for oas_version in ["3.0.3", "3.1.0"] {
        let spec = r##"{
                "openapi": "%VERSION%",
                "info": {"title": "PathItem Ref Siblings", "version": "1.0.0"},
                "paths": {
                    "/items/{id}": {
                        "$ref": "#/components/pathItems/SharedItem",
                        "parameters": [
                            {"name": "filter", "in": "query", "schema": {"type": "string"}}
                        ],
                        "post": {
                            "operationId": "createItem",
                            "requestBody": {
                                "content": {
                                    "application/json": {
                                        "schema": {
                                            "type": "object",
                                            "properties": {"name": {"type": "string"}}
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                "components": {
                    "pathItems": {
                        "SharedItem": {
                            "parameters": [
                                {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}
                            ],
                            "get": {
                                "operationId": "getItem",
                                "responses": {"200": {"description": "ok"}}
                            }
                        }
                    }
                }
            }"##
        .replace("%VERSION%", oas_version);

        let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
        assert_eq!(doc.paths.len(), 1);
        assert_eq!(doc.paths[0].path, "/items/{id}");

        let ops = &doc.paths[0].operations;
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].method, "GET");
        assert_eq!(ops[0].operation.operation_id, "getItem");
        assert_eq!(ops[0].operation.parameters.len(), 2);
        assert_eq!(ops[0].operation.parameters[0].name, "id");
        assert_eq!(ops[0].operation.parameters[1].name, "filter");

        assert_eq!(ops[1].method, "POST");
        assert_eq!(ops[1].operation.operation_id, "createItem");
        assert_eq!(ops[1].operation.parameters.len(), 2);
        assert_eq!(ops[1].operation.parameters[0].name, "id");
        assert_eq!(ops[1].operation.parameters[1].name, "filter");
        let rb = ops[1]
            .operation
            .request_body
            .as_ref()
            .expect("request body");
        assert_eq!(rb.properties.len(), 1);
        assert_eq!(rb.properties[0].name, "name");
    }
}

/// Go `TestParseOpenAPISpec_SkipsNonPathKeysInPathsObject`.
#[test]
fn parse_openapi_spec_skips_non_path_keys_in_paths_object() {
    let spec = r##"{
        "openapi": "3.1.0",
        "info": {"title": "Paths Filter", "version": "1.0.0"},
        "paths": {
            "x-metadata": {
                "get": {
                    "operationId": "extensionOp",
                    "responses": {"200": {"description": "ignored"}}
                }
            },
            "@evil.example/steal": {
                "get": {
                    "operationId": "badPathOp",
                    "responses": {"200": {"description": "ignored"}}
                }
            },
            "/items": {
                "get": {
                    "operationId": "listItems",
                    "responses": {"200": {"description": "ok"}}
                }
            }
        }
    }"##;

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    assert_eq!(doc.paths.len(), 1);
    assert_eq!(doc.paths[0].path, "/items");
    assert_eq!(doc.paths[0].operations.len(), 1);
    assert_eq!(
        doc.paths[0].operations[0].operation.operation_id,
        "listItems"
    );
}

/// Go `TestParseOpenAPISpec_LongRefChainMemoryAndBudget` — subtest 1: a
/// pure ref chain succeeds linearly.
#[test]
fn parse_openapi_spec_pure_ref_chain_succeeds() {
    let mut schemas = String::new();
    for i in 0..499 {
        schemas.push_str(&format!(
            "\"P{i}\":{{\"$ref\":\"#/components/schemas/P{}\"}},",
            i + 1
        ));
    }
    schemas.push_str("\"P499\":{\"$ref\":\"#/components/schemas/Leaf\"},");
    schemas.push_str("\"Leaf\":{\"type\":\"integer\",\"enum\":[1,2]}");

    let spec = r##"{
            "openapi": "3.1.0",
            "info": {"title": "Linear Ref Chain", "version": "1.0.0"},
            "paths": {
                "/chain": {
                    "get": {
                        "operationId": "getChain",
                        "parameters": [
                            {"name": "p", "in": "query", "schema": {"$ref": "#/components/schemas/P0"}}
                        ],
                        "responses": {"200": {"description": "ok"}}
                    }
                }
            },
            "components": {"schemas": {%SCHEMAS%}}
        }"##
    .replace("%SCHEMAS%", &schemas);

    let doc = parse_openapi_spec(spec.as_bytes()).expect("parse");
    assert_eq!(doc.paths.len(), 1);
    let params = &doc.paths[0].operations[0].operation.parameters;
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].schema["type"], json!("integer"));
    assert_eq!(params[0].schema["enum"], json!([1, 2]));
}

/// Go `TestParseOpenAPISpec_LongRefChainMemoryAndBudget` — subtest 2:
/// chained sibling copies over a large base hit the budget.
#[test]
fn parse_openapi_spec_chained_sibling_copies_hit_budget() {
    let mut base_props = String::new();
    for i in 0..1000 {
        if i > 0 {
            base_props.push(',');
        }
        base_props.push_str(&format!("\"p{i}\":{{\"type\":\"string\"}}"));
    }

    let mut schemas = String::new();
    for i in 0..699 {
        schemas.push_str(&format!(
            "\"C{i}\":{{\"$ref\":\"#/components/schemas/C{}\",\"properties\":{{\"p0\":{{\"description\":\"d\"}}}}}},",
            i + 1
        ));
    }
    schemas.push_str("\"C699\":{\"type\":\"object\",\"properties\":{");
    schemas.push_str(&base_props);
    schemas.push_str("}}");

    let spec = r##"{
            "openapi": "3.1.0",
            "info": {"title": "Chained Copies", "version": "1.0.0"},
            "paths": {
                "/chain-copy": {
                    "post": {
                        "operationId": "chainCopy",
                        "requestBody": {
                            "content": {
                                "application/json": {
                                    "schema": {"$ref": "#/components/schemas/C0"}
                                }
                            }
                        }
                    }
                }
            },
            "components": {"schemas": {%SCHEMAS%}}
        }"##
    .replace("%SCHEMAS%", &schemas);

    let err = parse_openapi_spec(spec.as_bytes())
        .err()
        .expect("budget must be exceeded");
    assert!(err.contains("complexity limit"), "{err}");
}

/// Go `TestOutputLimits` (`limit_test.go`).
#[test]
fn output_limits() {
    let cases: Vec<(&str, String, i64, String)> = vec![
        ("below limit", "abc".into(), 4, "abc".into()),
        ("exact limit", "abcd".into(), 4, "abcd".into()),
        (
            "disabled",
            "a".repeat(MAX_OUTPUT_SIZE as usize + 1),
            0,
            "a".repeat(MAX_OUTPUT_SIZE as usize + 1),
        ),
        (
            "custom limit",
            "abcde".into(),
            4,
            "abcd\n\n[Output truncated: exceeded 4 byte limit]".into(),
        ),
        (
            "UTF-8 boundary",
            "aéz".into(),
            2,
            "a\n\n[Output truncated: exceeded 2 byte limit]".into(),
        ),
        (
            "UTF-8 first rune",
            "éz".into(),
            1,
            "\n\n[Output truncated: exceeded 1 byte limit]".into(),
        ),
    ];
    for (name, input, limit, want) in cases {
        let output = limit_output(&input, limit);
        assert_eq!(output, want, "{name}");
        // Go `utf8.ValidString(output)`: trivially true for a Rust String.
        assert!(std::str::from_utf8(output.as_bytes()).is_ok(), "{name}");
    }
    assert_eq!(
        limit_output(&"a".repeat(MAX_OUTPUT_SIZE as usize + 1), MAX_OUTPUT_SIZE),
        format!(
            "{}\n\n[Output truncated: exceeded 30,000 character limit]",
            "a".repeat(MAX_OUTPUT_SIZE as usize)
        )
    );
}

/// Go `TestConfiguredResponseLimits` (`limit_test.go`): the configured
/// `max_output_bytes` flows through `CreateToolSet` into the handler.
#[tokio::test]
async fn configured_response_limits() {
    let body = format!(
        r##"{{"padding":"{}","types":["electric"],"stats":[35,55,40,50,50,90]}}"##,
        "x".repeat(MAX_OUTPUT_SIZE as usize + 100)
    );
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/openapi.json"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_string(PET_STORE_SPEC),
        )
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/pets"))
        .and(query_param("error", "yes"))
        .respond_with(ResponseTemplate::new(400).set_body_string(&body))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .and(path("/pets"))
        .respond_with(ResponseTemplate::new(200).set_body_string(&body))
        .mount(&srv)
        .await;

    let cases: Vec<(&str, Option<i64>, String)> = vec![
        ("default", None, limit_output(&body, MAX_OUTPUT_SIZE)),
        ("custom", Some(100), limit_output(&body, 100)),
        ("disabled", Some(0), body.clone()),
        ("larger", Some(body.len() as i64), body.clone()),
    ];
    for (name, limit, want) in cases {
        let toolset = Toolset {
            url: format!("{}/openapi.json", srv.uri()),
            allow_private_ips: Some(true),
            max_output_bytes: limit,
            ..Default::default()
        };
        let ts = OpenApiToolSet::create_tool_set(&Context::background(), &toolset, test_expander())
            .await
            .expect("create");
        let tools_list = ts.tools(&Context::background()).await.expect("tools");

        let result = call_tool(tool_by_name(&tools_list, "listPets"), "{}")
            .await
            .expect("call");
        assert!(!result.is_error, "{name}: {}", result.output);
        assert_eq!(result.output, want, "{name}");

        let result = call_tool(
            tool_by_name(&tools_list, "listPets"),
            r##"{"error":"yes"}"##,
        )
        .await
        .expect("call");
        assert!(result.is_error, "{name}");
        assert_eq!(result.output, format!("HTTP 400: {want}"), "{name}");

        if limit == Some(0) {
            let parsed: Value = serde_json::from_str(&want).unwrap();
            assert!(parsed.get("types").is_some(), "{name}");
            assert!(parsed.get("stats").is_some(), "{name}");
        }
    }
}

/// Build a bare handler for the direct-seam limit tests (Go constructs
/// `openAPIHandler` directly).
fn limit_test_handler(base_url: String, max_output_bytes: i64) -> OpenApiHandler {
    OpenApiHandler {
        base_url,
        path: "/".to_string(),
        method: "GET".to_string(),
        headers: BTreeMap::new(),
        timeout: ssrf::DEFAULT_TOOL_HTTP_TIMEOUT,
        max_output_bytes,
        allow_private_ips: true,
        expander: None,
    }
}

/// Go `TestDisabledOutputCutoffRetainsHTTPBodyCap` (`limit_test.go`).
#[tokio::test]
async fn disabled_output_cutoff_retains_http_body_cap() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("x".repeat((1 << 20) + 1)))
        .mount(&srv)
        .await;

    let handler = limit_test_handler(srv.uri(), 0);
    let result = handler
        .call_tool(&Context::background(), HashMap::new())
        .await
        .expect("call");
    let prefix = "[WARNING: Response truncated at 1MB limit]\n";
    assert!(
        result.output.starts_with(prefix),
        "{}",
        &result.output[..40]
    );
    assert_eq!(result.output.len(), prefix.len() + (1 << 20));
}

/// Go `TestHTTPBodyCapPreservesUTF8Boundary` (`limit_test.go`).
#[tokio::test]
async fn http_body_cap_preserves_utf8_boundary() {
    let body = format!("{{\"padding\":\"{}é\"}}", "x".repeat((1 << 20) - 12 - 1));
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(&body))
        .mount(&srv)
        .await;

    for limit in [0i64, 1 << 20] {
        let handler = limit_test_handler(srv.uri(), limit);
        let result = handler
            .call_tool(&Context::background(), HashMap::new())
            .await
            .expect("call");
        // Go `utf8.ValidString(result.Output)`: trivially true for a String.
        assert!(std::str::from_utf8(result.output.as_bytes()).is_ok());
        assert_eq!(
            result.output,
            format!(
                "[WARNING: Response truncated at 1MB limit]\n{}",
                &body[..(1 << 20) - 1]
            )
        );
    }
}

/// Go `recordingHeaderExpander`: counts calls and resolves every value to
/// the fixed pair.
struct RecordingExpander {
    calls: AtomicUsize,
}

#[async_trait]
impl HeaderExpander for RecordingExpander {
    async fn expand(
        &self,
        _ctx: &Context,
        text: &str,
        _values: &HashMap<String, String>,
    ) -> String {
        text.to_string()
    }

    async fn expand_map(
        &self,
        _ctx: &Context,
        _values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        HashMap::from([("Authorization".to_string(), "resolved".to_string())])
    }
}

/// Go `TestNilExpander` (`expander_test.go`). Go's two nil-expander forms
/// (untyped nil, typed `*js.Expander(nil)`) are the port's single
/// `Option::None`; Go's empty-map panic becomes a panic on non-empty
/// headers (see the module docs).
#[tokio::test]
async fn nil_expander() {
    // Go cases "nil"/"typed nil" with a nil map: no headers to expand →
    // empty result, no panic.
    let handler = limit_test_handler("https://example.com".to_string(), MAX_OUTPUT_SIZE);
    let expanded = handler.expand_headers(&Context::background()).await;
    assert!(expanded.is_empty());

    // Go subtest "nonempty map": the port panics when a typed-nil expander
    // meets headers that actually need expansion.
    let handler = OpenApiHandler {
        headers: BTreeMap::from([("Authorization".to_string(), "template".to_string())]),
        ..limit_test_handler("https://example.com".to_string(), MAX_OUTPUT_SIZE)
    };
    let handle = tokio::spawn(async move { handler.expand_headers(&Context::background()).await });
    assert!(
        handle.await.is_err(),
        "expanding headers without an expander must panic"
    );
}

/// Go `TestHeaderExpanderAtCallSite` (`expander_test.go`): the expander
/// runs once per tool call, not at tool-creation time; the spec fetch uses
/// the raw template header.
#[tokio::test]
async fn header_expander_at_call_site() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/spec"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_string(PET_STORE_SPEC),
        )
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("content"))
        .mount(&srv)
        .await;

    let expander = Arc::new(RecordingExpander {
        calls: AtomicUsize::new(0),
    });
    let tool = OpenApiToolSet::new(
        &format!("{}/spec", srv.uri()),
        BTreeMap::from([("Authorization".to_string(), "template".to_string())]),
        OpenApiOptions {
            allow_private_ips: true,
            expander: Some(expander.clone()),
            ..Default::default()
        },
    );
    let list = tool.tools(&Context::background()).await.expect("tools");
    assert_eq!(expander.calls.load(Ordering::SeqCst), 0);

    let pet = tool_by_name(&list, "listPets");
    for _ in 0..2 {
        let result = call_tool(pet, "{}").await.expect("call");
        assert!(!result.is_error, "{}", result.output);
    }
    assert_eq!(expander.calls.load(Ordering::SeqCst), 2);

    // Go's in-handler assertions: the spec fetch carried the raw template
    // header, the operation calls carried the resolved one.
    let reqs = srv.received_requests().await.expect("recording enabled");
    assert!(!reqs.is_empty());
    for r in &reqs {
        let auth = r.headers.get("Authorization").and_then(|v| v.to_str().ok());
        if r.url.path() == "/spec" {
            assert_eq!(auth, Some("template"));
        } else {
            assert_eq!(auth, Some("resolved"));
        }
    }
}
