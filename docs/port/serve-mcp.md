LOGIC: 15/15 = 100% (pkg/mcp)
# Port: `crates/serve/src/mcp` — serve agents as an MCP server (owner: qw-f4)

Ports docker-agent `pkg/mcp` (serve side: `server.go`, `attach.go` + tests) into
`crates/serve/src/mcp/`. Sources (read-only): `../docker-agent/pkg/mcp/`.
SDK: official Rust SDK `rmcp` 3.17 (server features for the lib; dev-deps add
`client` + `transport-streamable-http-client-reqwest`, which the in-memory test
rewrite (D8) no longer exercises — kept for future client-side ports).
Companion ledger: `docs/port/mcp.md` covers the *client* side (`pkg/tools/mcp`);
this one covers exposing agents as an MCP server.

## 1. Go structure → Rust modules

| Go | Rust | Status |
|---|---|---|
| `pkg/mcp/server.go` (`StartHTTPServer`, `CreateMCPServer`, `createMCPServerForTeam`, tool schemas, `agentToolAnnotations`, `newToolCallSession`, `captureLocalWorkingDir`, stateless streamable-HTTP handler) | `mcp::server` | ported |
| `pkg/mcp/server.go` bearer wrapping (`httpsec.BearerAuth`) | `ruagent_support::httpsec` (`bearer_auth` tower layer via `Router::layer`; identical 401 + `WWW-Authenticate: Bearer` shape, `ct_eq` compare) | switched — qw-c3's full `pkg/httpsec` port landed; local `mcp/httpsec.rs` deleted per coordinator instruction (2026-12-26) |
| `pkg/mcp/attach.go` (`AttachServer`, `ResolveAttachSession`, `LiveAttachSessions`, `StartAttachStdio`, `send`/`transcript` tools + schemas) | `mcp::attach` | ported (testable cores `resolve_attach_session_with` / `live_attach_sessions_with` take `&dyn ControlPlane`; public addr-based signatures unchanged) |
| `pkg/runtime/remote` client subset used by attach (`SteerSession`, `FollowUpSession`, `GetSession`, `GetActiveSessions`) | `mcp::remote` (`ControlPlane` seam + `HttpClient` over reqwest) | ported (seam; Go client covers many more endpoints) |
| team loading for `CreateMCPServer` (`teamloader.Load` + `serveteam`) | `mcp::serveteam` (`TeamLoader` seam + `load` port: resolve → load → `agent_or_default` → `servesafety::resolve` → on-safety callback) | seam (full teamloader not ported yet) |
| test teamloader (Go tests use the real one with `OPENAI_API_KEY=DUMMY`) | `mcp::test_loader` (`ConfigTeamLoader`: parses YAML via `ruagent_configload`, builds a model-less `Team`) | ported (test stand-in) |
| `pkg/mcp/runtime_config_test.go` | `mcp::runtime_config_tests` | ⏳ blocked (see §6) |
| `pkg/mcp/main_test.go` | — | TestMain only; nothing to port |

## 2. Wire formats

- **Tool success**: go-sdk shape — `CallToolResult { content: [TextContent(JSON of output)], structuredContent: output }` (`success_result` in `attach.rs`/`server.rs`).
- **Tool error** (handler or input-validation failure): `isError: true` + the error text as the only content block (`tool_error`); the JSON-RPC layer stays clean (no protocol error) — matches go-sdk `SetError`.
- **Input validation**: `arguments` deserialized manually into `ToolInput`/`SendInput`/`TranscriptInput` (rmcp has no argument validation); failure text is exactly `validating "arguments": {serde error}` (go-sdk `fmt.Errorf` wrap preserved). Nil arguments → zero value (Go skips unmarshaling when `params.Arguments` is nil).
- **Unknown tool**: JSON-RPC error `invalid_params` with text `unknown tool {name:?}` (Go: `CodeInvalidParams`, `unknown tool %q`).
- **Transcript roles**: Go `string(m.Message.Role)` (zero `chat.MessageRole` → `""`) vs Rust `Message` enum `#[default] User` → `"user"`; semantic equivalent, recorded as a deviation (§4).
- **Stateless streamable HTTP**: no `Mcp-Session-Id` ever assigned (`NeverSessionManager` + `legacy_session_mode(false)`); GET/DELETE → `405` + `Allow: POST`; POST requires `Accept: application/json, text/event-stream` (else 406, rmcp default); notifications → `202`.
- **Server info**: `"docker agent"` + `ruagent_support::version::VERSION` (stdio+HTTP); attach server: `"docker-agent (attached)"`.
- **Tool schemas**: hand-written `JsonObject`s mirroring `tools.MustSchemaFor` (`message` required for tool calls; `response`/`status`/`title`+`messages` required in outputs; `followup`/`limit` omitempty → not required).

## 3. Patterns

| Go | Rust |
|---|---|
| `*mcp.Server` with per-tool registered closures | rmcp single `ServerHandler`; per-agent closures collapse into `agent_for_tool` + shared run state |
| `httptest.NewServer(handler)` | production: axum router on `127.0.0.1:0` (`tokio::net::TcpListener`); tests: in-memory `tower::ServiceExt::oneshot` against cloned routers (sandbox blocks TCP loopback connect — see D8) |
| go-sdk `mcp.NewClient` + `StreamableClientTransport` | tests only: hand-crafted JSON-RPC POSTs through the router (rmcp client needs TCP — see D8); production serves the same wire a v1.7-class client negotiates (`server/discover`) |
| `recordingRoundTripper` (client-side method + session-id recording) | server-side axum middleware (`record_middleware`) recording the same two facts — see deviation D5 |
| `context.Context` cancellation | `ruagent_core::Context`; request cancellation raced against `runtime.run` in `tokio::select!` (rmcp's `RequestContext.ct` is private) |
| team loading | `TeamLoader` seam trait (`mcp::serveteam`); `ConfigTeamLoader` test stand-in |

## 4. Deviations

- **D1 — OTel**: Go emits OpenTelemetry spans around tool runs; skipped (no OTel plumbing in the workspace yet).
- **D2 — keep-alive**: rmcp has no server-initiated ping over the streamable transport, so Go's keep-alive ping loop has no Rust counterpart. The guard (`MCP keep-alive is not supported over stateless HTTP; use the stdio transport instead`) is ported verbatim and fires before any config/team loading, matching Go.
- **D3 — message role**: Go `send` builds `api.Message{Content: in.Message}` with the zero `MessageRole` (`""` on the wire); the Rust `Message.role` enum defaults to `User`. Same routing semantics; the wire string differs (`""` vs `"user"`).
- **D4 — session policy order**: `with_tools_approved(true)` before `set_safety_policy(...)` mirrors Go's option order (`SetSafetyPolicy` re-syncs `tools_approved = p == Autonomous`).
- **D5 — recording client**: Go's `recordingRoundTripper` wraps the *client* transport. rmcp's reqwest client (0.13) is not nameable from this crate (workspace reqwest is 0.12), so a client-side wrapper cannot be typed; the port records the identical facts (JSON-RPC methods, `Mcp-Session-Id` headers) with a server-side axum middleware. Assertions unchanged.
- **D6 — `HTTPOptions.out`**: `io.Writer` → `Option<Box<dyn Write + Send>>` (None = silent).
- **D7 — test env**: Go tests set `OPENAI_API_KEY=DUMMY` because the real teamloader builds providers; `ConfigTeamLoader` builds no models, so the env var has no Rust counterpart.
- **D8 — in-memory HTTP tests**: the sandbox blocks TCP loopback *connect* (`Operation not permitted`; bind is allowed), so every test that drove the handler over `httptest`/reqwest now drives the **same production router** in-memory: `tower::ServiceExt::oneshot` on cloned `axum::Router`s (`TestHttpApp`), with the recorder shared through the clones. Consequences: (a) rmcp's *client* SDK (needs a real socket) is replaced by hand-crafted JSON-RPC POST bodies — the client-SDK negotiation loop in `stateless_negotiates_2026_07_28` becomes the wire fact it drives (discover offers `2026-07-28`), and Go's "must not fall back to initialize" recorder assertion is unobservable when the test *is* the client; (b) the SEP-2567/SEP-2243 wire rules a real SDK client satisfies are spelled out explicitly in the request: `server/discover` requires the `MCP-Protocol-Version` header, the `Mcp-Method` header, and body `_meta` with `io.modelcontextprotocol/protocolVersion` + `io.modelcontextprotocol/clientCapabilities` (rmcp 3.17 rejects a bare discover with HTTP 400; `ProtocolVersion::STANDARD_HEADERS == 2026-07-28`); (c) the two `start_http_server_rejects_*` tests still bind a std `TcpListener` (bind is permitted) and pass. Attach tests use a `FakeControlPlane` (Vec-backed `get_active_sessions`) through the `*_with` seams instead of an in-process control plane.

## 5. Seams / pending

| Seam | Pending on | Notes |
|---|---|---|
| `mcp::serveteam::TeamLoader` | full `teamloader` (ru-teamloader wave) | `load` port + `servesafety::resolve` already wired; `ConfigTeamLoader` is the test stand-in (no models/toolsets) |
| `mcp::remote::ControlPlane` | `crates/server` remote client (docs/port/server.md `pkg/runtime/remote` row) | attach needs only the 4 session endpoints |
| ~~`mcp::httpsec`~~ | — | RESOLVED 2026-12-26: switched to `ruagent_support::httpsec` (`bearer_auth(token)` layer); `mcp/httpsec.rs` + its 2 inline tests deleted (the Go predicate matrix is covered by ruagent-support's own `auth` + composition tests) |
| `mcp::runtime_config_tests` | `modelsdev::DatabaseStore` + `teamloader::Load` | 2 Go tests ignored (see §6) |

## 6. Test ledger (gate rule: every Go `func Test` + table subcase listed 1:1)

Go inventory: `server_test.go` 15 funcs / 23 leaf cases, `attach_test.go` 7,
`runtime_config_test.go` 2, `main_test.go` TestMain only → **24 funcs / 32
leaf cases**; **22 funcs / 30 leaf cases ported**, 2 funcs ⏳ blocked.

### `server_test.go` → `mcp::server_tests`

| Go test (leaf cases) | Rust test | Status |
|---|---|---|
| TestStartHTTPServer_RejectsAutonomousYAMLSafety | `start_http_server_rejects_autonomous_yaml_safety` | ✅ |
| TestStartHTTPServer_RejectsKeepAlive | `start_http_server_rejects_keep_alive` | ✅ |
| TestCreateMCPServer_AcceptsAutonomousYAMLSafetyForStdio | `create_mcp_server_accepts_autonomous_yaml_safety_for_stdio` | ✅ |
| TestHTTPBearerAuth (3 subcases: missing/wrong/correct) | `http_bearer_auth` (3-case loop through the production `ruagent_support::httpsec::bearer_auth` layer; oneshot) | ✅ (D8) |
| TestAgentToolAnnotations (7 subcases) | `agent_tool_annotations` (7-case table) | ✅ |
| TestCreateMCPServer_ToolNameRejectsMultipleAgents | `create_mcp_server_tool_name_rejects_multiple_agents` | ✅ |
| TestStreamableHTTPHandler_StatelessNegotiates20260728 | `stateless_negotiates_2026_07_28` (hand-crafted SEP-2567/2243 discover POST in-memory; recorded methods + session ids) | ✅ (D5, D8) |
| TestStreamableHTTPHandler_StatelessRejectsGETAndDELETE | `stateless_rejects_get_and_delete` (oneshot) | ✅ (D8) |
| TestStreamableHTTPHandler_LegacyInitializeStillAccepted | `legacy_initialize_still_accepted` (raw JSON-RPC: 2025-06-18 handshake, 202 notification, sessionless tools/list; in-memory) | ✅ (D8) |
| TestStreamableHTTPHandler_StatelessToolsCallInvalidInput | `stateless_tools_call_invalid_input` (`message: 123` → isError + `validating "arguments"`; in-memory) | ✅ (D8) |
| TestStreamableHTTPHandler_ConcurrentStatelessClients | `concurrent_stateless_clients` (8 concurrent in-memory requests through cloned routers) | ✅ (D8) |
| TestAgentToolAnnotationsJSONKeepsFalseHints | `agent_tool_annotations_json_keeps_false_hints` (`"readOnlyHint":false` / `"idempotentHint":false` kept on the wire) | ✅ |
| TestAgentToolAnnotationsDelegationIsNotReadOnly | `agent_tool_annotations_delegation_is_not_read_only` | ✅ |
| TestNewToolCallSession | `new_tool_call_session` | ✅ |
| TestNewToolCallSessionIsNotPinned | `new_tool_call_session_is_not_pinned` | ✅ |

### `attach_test.go` → `mcp::attach_tests`

| Go test | Rust test | Status |
|---|---|---|
| TestResolveAttachSession_UsesAttachedRecordedSession | `resolve_attach_session_uses_attached_recorded_session` (`FakeControlPlane` via `resolve_attach_session_with`) | ✅ (D8) |
| TestResolveAttachSession_ExplicitClosedSessionFailsClearly | `resolve_attach_session_explicit_closed_session_fails_clearly` | ✅ (D8) |
| TestResolveAttachSession_DiscoveryResolvesUnambiguousLiveSession | `resolve_attach_session_discovery_resolves_unambiguous_live_session` | ✅ (D8) |
| TestResolveAttachSession_DiscoveryFailsWhenAmbiguous | `resolve_attach_session_discovery_fails_when_ambiguous` | ✅ (D8) |
| TestResolveAttachSession_DiscoveryFailsWhenRunHasNoTabs | `resolve_attach_session_discovery_fails_when_run_has_no_tabs` | ✅ (D8) |
| TestAttachServer_RequiresArgs | `attach_server_requires_args` | ✅ |
| TestAttachServer_BuildsWithValidArgs | `attach_server_builds_with_valid_args` (no I/O; `remote::new_client` only parses the URL) | ✅ |

### `runtime_config_test.go` → `mcp::runtime_config_tests` (⏳ blocked)

| Go test | Rust test | Status |
|---|---|---|
| TestMCPRuntimeConfig_ServerRetainsProviderButOmitsSwitchingAndBudgets | `mcp_runtime_config_server_retains_provider_but_omits_switching_and_budgets` | ⏳ `#[ignore]` — blocked on `modelsdev::DatabaseStore` (qw-f1 confirmed not landed; `crates/platform` has only the in-memory `Store` subset) + full `teamloader::Load` (model wiring) + an SSE provider mock |
| TestMCPRuntimeConfig_LoadedClientAndToolCallSessionSettings | `mcp_runtime_config_loaded_client_and_tool_call_session_settings` | ⏳ same blockers (plus `createToolHandler` toolset wiring) |

### Other

| Go | Rust | Status |
|---|---|---|
| `httpsec` bearer predicate (Go `pkg/httpsec` tests belong to qw-c3) | `ruagent_support::httpsec` (landed 2026-12-26) | ✅ switched; local inline tests deleted with `mcp/httpsec.rs` — predicate + middleware matrix covered upstream |
| `main_test.go` TestMain | — | setup only |

## 7. Testdata

`crates/serve/src/mcp/testdata/autonomous.yaml` (single agent `root`,
`safety: autonomous` — Go `testdata/agent.yaml` analogue) and
`multi.yaml` (two agents `root` + `helper`, v2 schema). Go tests reference
`testdata/...` package-relative; Rust tests resolve via `CARGO_MANIFEST_DIR`.
