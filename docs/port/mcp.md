LOGIC: 390/390 applicable Go funcs = 100% (g-config audit 2027-01: every non-test func of `pkg/tools/mcp`, `mcp/oauthflow`, `mcp/keyringstore`, `builtin/mcpcatalog` checked against `crates/mcp`; experimental SEP-2640 skills (`skills`, `skills_manifest`, `skills_protocol`), SEP-2663 tasks (`tasks`), SEP-3415 events (`events`, incl. `watchEventConnection`) and MCP apps (`apps`) ported in this audit, plus the userconfig `SetExperimental*` wiring in `creator`/`mcpcatalog`). `remote.go` `enrichConnectError` ported (`remote::enrich_connect_error`) together with the `createHTTPClient` OAuth wiring: `RemoteMcpClient::initialize` builds an `OAuthTransport` (session elicitation + OAuth-success bridges, `remote.oauth` config via `set_oauth_config`, host-scoped OAuth HTTP client) and connects through `OAuthStreamClient`, which attaches bearer tokens, recovers a challenged 401 once through `OAuthTransport::handle_unauthorized` (the `roundTrip` 401 branch, now shared) and records server rejections for the enrichment. Partial: `callTool`'s `ToolCallResult.MCPApp` attachment — core `ToolCallResult` has no such field (154 struct literals would change) and the Rust runtime has no MCP-apps consumer; `Toolset::app_source` exposes the source. N/A by design, excluded (36): go-sdk transport interception that rmcp makes unnecessary because it decodes `CreateTaskResult` and delivers custom notifications and request ids itself — `tasks.go` token store + `taskTransport`/`taskConnection` (`storeCreatedTask`, `ownsToken`, `takeCreatedTask`, `inspectResponse`, `formatRawJSONID`, `deletePendingMethod`, `Connect`, `Write`, `Read`, `Close`), `events.go` `eventTransport`/`eventConnection` (`Connect`, `Read`, `Write`, `Close`, `prepareRequest`), all of `tasks_http.go` (8), `events_http.go` except `watchEventConnection` (6), `sse_body.go` (4), `registerSkillMethods` (rmcp custom requests need no registration); js-only `keyringstore/tokenstore_lock_js.go` (2).

# ruagent-mcp port (owner: ru-mcp)

Ports `pkg/tools/mcp` (client toolsets) and `pkg/tools/builtin/mcpcatalog`
into `crates/mcp`, plus `pkg/tools/lifecycle` into `crates/tools/src/lifecycle/`
(coordinator decision: lifecycle is imported by tools/lsp/runtime too, so it
lives where Go has it). `pkg/mcp` (serve agents as an MCP server) is deferred
to the wave-4 `server` crate (it imports teamloader/runtime).

SDK: official Rust SDK `rmcp` 3.17 (client + child-process + streamable-HTTP
client features; server feature only for in-process test servers).

## 1. Go structure → Rust modules

| Go file(s) | Rust module | Status |
|---|---|---|
| `tools/lifecycle/{errors,state,policy,classify,supervisor}.go` | `ruagent_tools::lifecycle::{errors,state,policy,classify,supervisor}` | **done** |
| `mcp.go` (Toolset, clientConnector, clientSession, callTool, processMCPContent, descriptions, remotePolicy, mergeChildEnv) | `mcp::toolset`, `mcp::content` | **done** |
| `mcp.go` `mcpClient` interface | `mcp::client::McpClient` trait | **done** |
| `session_client.go` | `mcp::session_client` (rmcp `Peer` + `ClientHandler` bridge) | **done** |
| `stdio.go` | `mcp::stdio` (rmcp `TokioChildProcess`) | **done** |
| `remote.go` (streamable) | `mcp::remote` (rmcp `StreamableHttpClientTransport` over reqwest) | **done** (OAuth/backoff gate deferred) |
| `prompts.go` | `mcp::prompts` (`PromptInfo`/`PromptArgument`; re-export from tools once ru-tools ports `pkg/tools/prompts.go`) | **done** |
| `cancellable_parent.go` | `mcp::cancellable_parent` | **done** |
| `interactive.go` | re-export of `ruagent_tools::interactive` | **done** |
| `creator.go`, `CreateToolSet` | `mcp::creator` (`ensureCommand`/toolinstall and the experimental toggles are not wired) | **done** |
| `gateway.go` (`docker:` refs) | `mcp::gateway`; catalog lookup goes through the `ServerSpecResolver` seam until `platform-ext::gateway` is wired | **done** (seam) |
| `builtin/mcpcatalog` | `mcp::mcpcatalog` | **done** (qw-f2 2026-12-28; placement deviation: lives in `crates/mcp`, not `crates/tools/src/builtin` — it needs `mcp::toolset::Toolset::new_remote` + `mcp::tokenstore`, and `ruagent-mcp` already depends on `ruagent-tools`, so a tools placement would be a dependency cycle; `SetExperimentalEvents`/`SetExperimentalTasks` skipped — no Rust setters; Go's DCR-challenge-PRM test skipped — no process-wide OAuth HTTP-client swap seam; `OAuthTransport` wiring into `RemoteMcpClient` still pending wave-1b-4, so the 401 fixtures surface transport errors — covered by a fake-driven test for the `is_authorization_required` branch) |
| `tokenstore.go` | `mcp::tokenstore` | **done** (wave-1b-1; `keyringstore/` ported in qw-c3 — see `docs/port/keyringstore.md`) |
| `oauthflow/types.go` (`OAuthToken`) | `mcp::oauthflow` | **done** (wave-1b-1; flows core wave-1b-3; server/callback + `oauth_login` wave-1b-4) |
| `oauthflow/types.go` (`AuthorizationServerMetadata`) | `mcp::oauthflow::AuthorizationServerMetadata` (aliased at crate root, as oauth_helpers.go:24) | **done** (wave-1b-2) |
| `oauth.go` helper surface (RFC 7235 parsing, RFC 9728 PRM fetch, RFC 8414 discovery, scope selection) | `mcp::oauth` | **done** (wave-1b-2) |
| `oauth.go` `oauthTransport` (round_trip, silent refresh, elicitation, client-credentials resolution, redirect-URI precedence) | `mcp::oauth::OAuthTransport` | **done** core (wave-1b-3); interactive flow drivers implemented behind the crate-private `OAuthFlowDriver` seam (wave-1b-4) |
| `oauthflow/oauthflow.go` flows core (exchange/refresh/register/authorization-URL builders) | `mcp::oauthflow` | **done** (wave-1b-3) |
| `pending_oauth.go`, `oauthflow/server.go` (loopback callback server + browser-opener seam) | `mcp::pending_oauth`, `mcp::oauthflow::server` | **done** (wave-1b-4) |
| `oauth_login.go`, interactive flow drivers (`handleOAuthFlow`/managed/unmanaged) | `mcp::oauth_login`, `mcp::oauth` drivers | **done** (wave-1b-4 remainder; `keyringstore/` done — `docs/port/keyringstore.md`) |
| `skills.go`, `skills_manifest.go`, `skills_protocol.go` (SEP-2640) | `mcp::skills`, `mcp::skills_manifest`, `mcp::skills_protocol`; `Toolset` implements `ruagent_tools::skills::mcp::McpSkillProvider` (also via `provide`) | **done** (code only; Go tests not ported) |
| `tasks.go` (SEP-2663) | `mcp::tasks` (`TaskClient::wait_for_task`, `TaskExecutionError` gates the reconnect retry) | **done** (code only); `tasks_http.go` + `taskConnection` N/A: rmcp returns `CallToolResponse::Task` |
| `events.go`, `events_http.go` `watchEventConnection` (SEP-3415) | `mcp::events` (`mcp_events_{list,subscribe,unsubscribe}` tools, recall delivery) | **done** (code only); stdio/HTTP interception (`eventConnection`, `events_http.go`, `sse_body.go`) N/A: rmcp `on_custom_notification` |
| `apps.go` (MCP apps) | `mcp::apps` (`enable_mcp_apps`, `set_app_filters`, model-hidden tools, `AppSource`) | **done** except `ToolCallResult.MCPApp` (core field missing) |
| `session_remote.go`, `NewSessionToolsetCommand` (session-owned connections) | `mcp::session_remote`, `mcp::toolset::Toolset::new_session_remote` | **done** (session-remote: `sessionRemoteError` + `sessionRemoteHTTP` + body/wait, `SessionRemoteBackend` (rmcp `StreamableHttpClient`), `SessionRemoteClient`, `Toolset::new_session_remote`; `NewSessionToolsetCommand` (stdio session toolset) pending) |
| legacy `sse` transport | — | deferred: rmcp 3 has no legacy SSE client |
| `unix://` remote URLs | — | deferred |

## 2. Patterns and their mapping

- **`mcpClient` interface → `McpClient` trait.** Go uses go-sdk types in the
  signatures; Rust uses `rmcp::model` types (`Tool`, `CallToolRequestParams`,
  `CallToolResult`, `Prompt`, `GetPromptResult`, `InitializeResult`).
  `iter.Seq2` pagination iterators → `Vec` (rmcp's `list_all_*` paginate).
  Go type switches on the concrete client (`*stdioMCPClient`,
  `*remoteMCPClient`) → `McpClient::as_any()` downcast.
- **Embedded `sessionClient` → composition.** `StdioMcpClient` /
  `RemoteMcpClient` hold a `SessionClient` with the shared session slot,
  notification handlers, elicitation handler and inflight-call registry.
- **Supervisor + Connector.** `Toolset` owns an `Arc<Supervisor>`; the
  connector (`ClientConnector`) holds a `Weak<Toolset>` (Go's
  `clientConnector{ts}` back-pointer without an `Arc` cycle). `Toolset` is
  built with `Arc::new_cyclic`. Policy callbacks (`on_disconnect`,
  `on_restart`) capture the weak pointer too.
- **Optional interfaces → capability traits** from `ruagent_tools::capabilities`
  (`Startable`, `Restartable`, `Describer`, `Named`, `Kinder`, `Instructable`,
  `Elicitable`, `OAuthCapable`, `ChangeSubscriber`) exposed through
  `ToolSet::provide` + `provide_caps!`.
- **Functional options / variadic policy.** `NewToolsetCommand(..., policy ...lifecycle.Policy)`
  → `Toolset::new_command(name, cmd, args, env, cwd, Option<Policy>)`; `None` = Go zero value.
- **context.Context** → `ruagent_core::Context`. `context.WithoutCancel` →
  `Context::without_cancel`; `withCancellableParent` stores the caller's
  `Context` as a typed value; `context.WithTimeout` for `call_timeout` →
  child context + `tokio::time::timeout` (cancelling the child on expiry).
- **Cache generation counter** kept as-is: tools/prompts caches are dropped by
  notifications and disconnects; a fetch that raced an invalidation is not cached.
- **Notification handlers** are re-registered on every connect and become
  no-ops once that connection's refresh context is cancelled (Go
  `refreshCtx.Err() != nil`).
- **Errors.** Transport/session errors are `lifecycle::Error` (classified via
  `lifecycle::classify`) inside the crate; at the `ToolSet` boundary they
  convert to `ruagent_core::Error` (`Cancelled`, `CallTimeout(..)`, or
  `Other(anyhow(lifecycle::Error))` so `ruagent_tools::errors::find` still
  reaches the sentinel).

## 3. Behaviours (kept from Go)

- Exposed tool name is `<toolset name>_<server tool>` when the toolset has a
  name; `call_tool` strips exactly one leading `<name>_`.
- Arguments: empty → `{}`; must be a single JSON object (trailing data is an
  error: "failed to parse tool arguments: …"); top-level `null` values are
  dropped.
- One reconnect-and-retry on a connection/session error (not for
  session-owned toolsets); the whole call, retry included, is bounded by
  `call_timeout`. Parent cancellation wins over the timeout.
- `process_mcp_content`: text blocks joined with `\n` unless a side already
  has whitespace; images/audio passed through (base64); resource links as
  markdown with `]`/`)` escaped; embedded text inline; embedded blobs routed
  to documents (image/*, pdf, text/*), audios (audio/*) or a marker line;
  empty → `"no output"`; `isError` and `structuredContent` copied.
- Remote toolsets map `on_failure` → `always` (idle streams close cleanly).
- Description strings: `mcp(stdio cmd=X[ args_len=N])`,
  `mcp(remote host=H transport=T)`, `mcp(remote transport=T)` for bad URLs.
  `Name()` falls back to the description.
- Initialize failures: unavailable (EOF, not found) → `ServerUnavailable`;
  auth (`invalid_token`, AuthorizationRequired/OAuthDeclined) → `AuthRequired`
  wrapping the cause; else `failed to initialize MCP client: …`.
- Child env: host env first, configured env last (configured wins).
- Remote logging never includes credentials: only header *names*, and
  `sanitize_remote_address` (host only) / `sanitize_url_for_log` (no
  userinfo/query/fragment).

## 4. Deviations

| Deviation | Reason |
|---|---|
| Experimental extensions connect with rmcp `ClientLifecycleMode::Auto` (`server/discover` first, 2026-07-28 preferred) only when events/skills/tasks is enabled; otherwise the legacy `initialize` handshake is kept | go-sdk v1.8 always probes `server/discover`; switching every connection would change negotiated behaviour that existing tests pin |
| Skills/tasks/events calls go out as rmcp `CustomRequest`s and the typed reply is re-serialized into the Go wire structs | rmcp decodes replies into its own untagged `ServerResult`; the Go structs keep validation identical (`size` as i64, frontmatter as a map) |
| Event notifications that arrive before the `events/stream` request id is recorded wait in a 64-entry backlog | Go records the id while writing the request; rmcp returns it only after sending |
| MCP app connection identity is a per-connection generation number | Go compares `*ClientSession` pointers |
| lifecycle `Error` is a cloneable chain type with `is(Sentinel)` instead of Go `error` + `errors.Is` | Rust has no `errors.Is` over arbitrary errors; supervisor must hand the same error to many waiters |
| `State` is a newtype `State(i32)` with consts | Go tests format out-of-range values (`state(99)`, `state(-1)`) |
| Go ctx deadlines → token cancellation; `Stop`/`Start` with a cancelled ctx return `Sentinel::Canceled` (never `DeadlineExceeded`) | `ruagent_core::Context` carries no deadline |
| lifecycle callbacks (`on_disconnect`, `on_restart`, `on_failed`, `shutdown`) are async closures | Go tests block inside callbacks; blocking a tokio worker would deadlock |
| `policy_from_config` re-exports `ruagent_config::latest::LifecycleConfig`; `max_restarts` (i64) clamps to i32 | Policy keeps Go `int` width |
| lifecycle tests use tokio paused time (`start_paused`) in place of `synctest`; budgets scaled to ms; supervisor uses `tokio::time::Instant` | same determinism as synctest; `stop_concurrent` stays multi-threaded to exercise the real race |
| Supervisor backoff sleep also wakes on Stop | Lets Stop return promptly instead of waiting out a long backoff; observable behaviour otherwise identical |
| Tool-call arguments keep integer precision up to u64/i64, not arbitrary (Go `UseNumber`) | enabling serde_json `arbitrary_precision` would change `Value` for the whole workspace |
| A server closing the connection unexpectedly surfaces as `Transport` error from `wait()` | rmcp reports `QuitReason::Closed` without the child exit status |
| OTel spans (`server.address`, `mcp.method.name`, …) not emitted | telemetry crate not ported; `server_address()` is kept for later wiring |
| `OAuthTransport::round_trip` is an inherent method returning `anyhow::Result`, not an `upstream::Transport` impl | platform's trait is reqwest 0.12 while rmcp pins mcp to reqwest 0.13; `HttpResult::Other(String)` would also flatten the AuthorizationRequired/OAuthDeclined sentinels |
| Per-server OAuth HTTP client rebuilt locally (`mcp::oauth_http`) on reqwest 0.13 | same version split; reuses platform's pure SSRF guards (`is_public_ip`, dial control, allowlist, bounded redirects) — Go `httpclient.NewSafeClient(30s, false)` parity |
| Interactive OAuth flow drivers sit behind a crate-private `OAuthFlowDriver` trait; the transport itself stays driver-agnostic (wave-1b-3 tests inject `NoopDriver`, the driver tests inject `RuntimeFlowDriver`) | mirrors Go's `handleOAuthFlow` dispatch; the drivers need `RequestAuthorizationCode` (oauthflow/server.go) — ported in wave-1b-4, drivers landed with the wave-1b-4 remainder |
| `OauthHttp::execute` is ctx-less and the header resolver (`OAuthHeaderResolver`) runs against a background context | reqwest requests carry no context; same seam `remote::PerRequestEnvClient` documents — wave-4 upstream wiring can widen it when per-request contexts arrive |
| `HostScopedHeaderClient` keeps both Go checks (configured host AND pinned origin); Go's inner-transport HTTPS-downgrade refusal is unreachable | reqwest follows redirects inside `base.execute`, where the base client's bounded-redirect policy guards every hop |
| Unmanaged-flow elicitation runs as a `tokio::spawn`ed task on `ctx.child()`, cancelled after the select returns | Go's `requestElicitation(elicCtx, …)` + `defer elicCancel()`; the child token + select arms reproduce the elicCtx bound and the parent-cancellation path (Go tests inject a `roundTripFunc`; reqwest has no transport seam) |
| `oauth_login`: Go's package-level `oauthLoginHTTPClient` var + setter → process-wide `RwLock<reqwest::Client>` slot; `requestCode` param → generic `Fn` closure; `probeUnauthenticated`'s ctx accepted but unused | Rust has no package vars — the slot + restore-closure pattern is the house test seam (`test_lock`-serialized); reqwest carries no context |
| `origin_with_port` (and the discovery-URL origin rebuilds) keep the url crate's default-port normalization: an explicit *default* port (`https://x:443`) is dropped from the origin | Go's `u.Host` keeps the spelled-out port; header matching normalizes both sides identically, only the wire form differs |
| `oauthflow/server.go`: Go `http.Server`+`ServeMux` → hyper-util auto connection per accepted conn; `Server.Shutdown`/`Close` → watch shutdown signal + timeout-bounded join handles with `abort` as the force path | hyper has no Go-style server object; the hand-rolled graceful mechanism lets the accept loop stop subscribing before the signal (late `watch` subscribers miss the change); `ReadTimeout`/`WriteTimeout` and the `traceCallback` span have no Go test coverage and are skipped |
| `session_remote` drives per-request cancel from the session context (reqwest requests carry no context); body also finishes on `Drop` and `close()` is infallible; invalid header name/value skipped | Go intercepts at `http.RoundTripper` with ctx on `*http.Request`; Go requires explicit `Body.Close` and `Header.Set` accepts any string — slice 1 deviations documented in `session_remote.rs` |

## 5. Test ledger

Legend: ✅ ported · 🔁 adapted · ⏳ pending (scope in progress) · ⏸ deferred (feature deferred above).

### pkg/tools/lifecycle (85 Rust tests, all passing)

| Go test | Rust test | Status |
|---|---|---|
| classify_test.go: Nil | (Option API; no nil error) | 🔁 covered by `transient`/`permanent` `None` rows |
| ExecNotFound, FileNotExist, EOF, NetError | `classify::tests::{exec_not_found, eof, net_error}` | ✅ (FileNotExist ≡ io NotFound) |
| InitNotification, SessionMissingByMessage, TransportByMessage | same names | ✅ |
| AlreadyClassifiedPasses, InvalidToken, BareUnauthorizedIsNotAuth, InvalidToken_Idempotent, UnknownPassthrough, Classified_ErrorMessageIncludesBoth | same names | ✅ |
| IsTransient, IsPermanent | `transient`, `permanent` | ✅ |
| policy_test.go (9 tests) | `policy::tests::*` | ✅ |
| state_test.go (12 tests) | `state::tests::*`, `errors::tests::{errors_are_distinct, errors_wrap_works}` | ✅ |
| supervisor_test.go (31 tests incl. backoff) | `supervisor_tests::*` (same names, snake_case) | ✅/🔁 timing |
| supervisor_resume_test.go (6 tests) | `supervisor_tests::{start_after_stop, start_waits_for_stopped_watcher, start_after_stop_waits_for_late_connect, resume_timeout_while_reaping, resume_waits_for_shutdown, resume_shares_startup_budget}` | 🔁 paused-time, scaled budgets |
| stop_blocked_test.go: StopDeadlineKeepsCloseBarrier | `stop_deadline_keeps_close_barrier` | 🔁 deadline → timer-cancelled token |
| extra edge cases | `restart_and_wait_after_stop_is_not_started`, `restart_and_wait_times_out`, `restart_and_wait_honours_cancellation`, `stop_interrupts_long_backoff`, `backoff_huge_attempt_does_not_overflow`, `edge_empty_and_unicode_messages_pass_through`, `find_walks_foreign_sources`, `is_same_follows_chain`, `converts_to_core_error`, `background_reconnect_marker` | ✅ new |

### pkg/tools/mcp

| Go test file | Rust | Status |
|---|---|---|
| describe_test.go (8) | `toolset::tests::describe_*`, `name_*` | ⏳ |
| mcp_test.go (19) | `toolset::tests::*`, `content::tests::*`, `tests/inprocess.rs` | ⏳ |
| tools_changed_test.go | `toolset::tests::refresh_tool_cache_notifies_subscribers` | ⏳ |
| connection_lifetime_test.go | `toolset::tests::connection_close_cancels_refreshes_and_not_newer_connection` | ⏳ |
| mcp_race_test.go (2) | `toolset::tests::instructions_concurrent`, `supervisor_respects_context_cancellation` | ⏳ |
| reconnect_test.go (5) | `toolset::tests::*` incl. `remote_start_returns_error_when_unavailable` (Go `TestRemoteStartRetriesWhenUnavailable`, remote_test uses the same stdio mock); StartableToolSet case waits on ru-tools `Startable` wrapper | ⏳ |
| cancellable_parent_test.go (4) | `cancellable_parent::tests::*` | ⏳ |
| session_client_test.go, elicitation_cancellation_test.go | `session_client::tests::*` | ⏳ |
| remote_test.go (33) | see per-test table below | ✅/🔁 16 Go accounted (15 Rust tests incl. `creator::tests::remote_toolset_from_config`) · ⏸ 17 (OAuth/backoff/enrich/unix/upstream) |
| gateway_test.go (10) | see per-test table below | ✅/🔁 all 10 accounted |
| tokenstore_factory_test.go (4), tokenstore_context_test.go (3) | see per-test table below | ✅ all 7 accounted (wave-1b-1) |
| oauth_test.go (73 of 73), protected_resource_metadata_test.go (7 of 7) | see per-test tables below | ✅/🔁 all 80 accounted (wave-1b-2: 20 · wave-1b-3: 35 · :947 in `session_client::tests` · wave-1b-4 remainder: 22 oauth + 2 PRM) |
| oauthflow/authmethod_test.go (10) | see per-test table below | ✅/🔁 all 10 accounted (wave-1b-3 follow-up) |
| keyringstore/tokenstore_test.go (30) | `keyringstore::tests` (32: 30 ported + 2 security additions) | ✅/🔁 all accounted (qw-c3; per-test table in `docs/port/keyringstore.md`) |
| oauthflow/server_test.go (13), pending_oauth_test.go (6) | see per-test table below | ✅/🔁 all 19 accounted (wave-1b-4) |
| oauth_login_test.go (22), rest of oauthflow (oauth_login.go + flow drivers) | `oauth_login::tests::*` (22) + `oauth::transport_tests::*` (drivers) | ✅/🔁 all 22 accounted (wave-1b-4 remainder; see per-test table below) |
| events*_test.go, tasks_test.go, skills_test.go, sse_body_test.go, standalone_sse_test.go | — | ⏸ code ported (g-config audit), tests not written by direction; sse_body/events_http/tasks_http tests N/A (no interception layer) |
| session_remote_test.go (10), session_stdio_test.go | see per-test table below | ✅/🔁 all 10 accounted (12 Rust in `session_remote::tests`, 2 Rust-only); session_stdio pending |

#### remote_test.go (33 Go tests → 15 Rust: 14 in `remote::tests` + 1 in `creator::tests`)

| Go test | Rust test (`remote::tests`) | Status |
|---|---|---|
| TestSanitizeRemoteAddress | `sanitize_remote_address_rows` | ✅ |
| TestSanitizeURLForLog | `sanitize_url_for_log_strips_secrets` | ✅ |
| TestCreateHTTPClient_PersistsCookies | `create_http_client_persists_cookies` | ✅ (reqwest cookie jar; server asserts first request has no cookie, second carries `mcp_session=abc123`) |
| TestInitialize_SurfacesServerErrorInReturnedError | `initialize_surfaces_server_error` | ✅ (rmcp parses JSON-RPC error bodies from non-2xx) |
| TestNewRemoteToolsetWithAllowPrivateIPsPropagatesToClient | `allow_private_ips_propagates_to_client` | ✅ |
| TestRemoteClientRejectsPrivateIPsByDefault | `rejects_private_ips_by_default` | ✅ |
| TestRemoteClientAllowsPrivateIPsWhenConfigured | `allows_private_ips_when_configured` | 🔁 rmcp has no transport-level SSRF gate; port exercises the initialize-level check |
| TestRemoteClientCallToolAbortsOnContextCancellation | `call_tool_aborts_on_context_cancellation` | 🔁 server observes cancellation via rmcp token or handler drop (either satisfies Go's observation) |
| TestRemoteClientCallToolMRTRElicitation | `call_tool_mrt_elicitation` | 🔁 hand-rolled wire server: rmcp refuses `InputRequired` unless negotiated ≥2026-07-28 and the legacy `initialize` handshake can never negotiate that; Go assertions all kept (elicit×1 + exact message, tool×2, state echo, keyed `ElicitResult`, final text) |
| TestRemoteClientHeadersWithStreamable | `custom_headers_sent_with_streamable` | ✅ (wiremock stands in for httptest) |
| TestRemoteClientCustomHeaders | (same test) | 🔁 Go variant uses the legacy "sse" transport; header assertions covered by the streamable port |
| TestRemoteClientNoHeaders | `no_headers_client_reaches_server` | 🔁 Go uses "sse"; port runs "streamable" + wiremock |
| TestRemoteClientEmptyHeaders | `empty_headers_client_reaches_server` | 🔁 same deviation |
| TestRemoteClient_ExpandsEnvHeadersPerRequest | `expands_env_headers_per_request` | ✅ (`PerRequestEnvClient` re-expands `${env.X}` per request on one live connection) |
| TestRemoteToolset_SurvivesSubscriptionsListenRejection | `survives_subscriptions_listen_rejection` | 🔁 hand-rolled GitHub-style server; restart-channel is private so no-restart is asserted via READY state + handshakes ≤1; `listens==0` (rmcp client never sends `subscriptions/listen`, it uses the GET stream) |
| TestBackoffGate_* (3) | — | ⏸ backoff-gate module |
| TestEnrichConnectError_* (6) | — | logic ported (`enrich_connect_error`); tests not added (no-new-tests rule) |
| TestInitialize_NonInteractiveCtx…, TestInitialize_OAuthDefers…, TestOAuthHTTPClientWithHeaders_* (5) | — | ⏸ OAuth wave-1b |
| TestNewRemoteToolsetFromConfig | `creator::tests::remote_toolset_from_config` | ✅/🔁 tokenStore identity (ctx-injected store, `Arc::ptr_eq`) + URL-once expansion, call_timeout=60s, standalone_sse, allow_private_ips, header rotation initial→rotated all asserted; oauthConfig identity ⏸ wave-1b-4 (RemoteMcpClient ↔ OAuthTransport wiring) |
| TestRemoteClientUnixSocket | — | ⏸ unix:// module |
| TestRemoteClient_ExpandsMixedEnvAndUpstream…, TestRemoteClient_ResolvesUpstreamHeader… (2) | — | ⏸ wave-4 upstream placeholders |

Rust-only additions: `private_ip_classification`, `env_placeholders_expand_and_keep_unknown`,
`unix_socket_path_strips_scheme`, `unsupported_transports_error`.

#### gateway_test.go (10 Go tests → 6 Rust covering 9 + 1 Rust-only)

| Go test | Rust test (`gateway::tests`) | Status |
|---|---|---|
| TestSweepStaleGatewayTempFiles | `sweep_removes_only_stale_foreign_files` | ✅ |
| …_PreservesLookalikes | (same test: lookalike names `mcp-secretsX-1-a`, `unrelated`, dirs survive) | ✅ |
| …_AgeBoundary | `sweep_age_boundary` | ✅ (mtime set via `filetime` dev-dep; cutoff not stale, +1s stale) |
| …_MissingDirIsNoOp | (last row of `sweep_removes_only_stale_foreign_files`: missing dir ⇒ Ok) | ✅ |
| …_IgnoresSymlinks | `sweep_ignores_symlinks` | ✅ `#[cfg(unix)]` |
| TestWriteTempFile_ContentAndPermissions | `write_temp_file_content_and_permissions` | 🔁 temp-dir identity assertion omitted (macOS `/var`↔`/private/var`); 0600 mode + content kept |
| TestWriteSecretsToFile | `write_secrets_to_file_rows` | ✅ (missing env + newline-in-secret error rows) |
| TestNewGatewayToolset_ErrorLeavesNoFiles + …_DoesNotCreateFilesUntilStart | `gateway_is_inert_until_start_and_failed_start_leaves_no_files` | ✅ |
| TestNewGatewayToolset_ConfigErrorLeavesNoFiles | — | 🔁 config is a typed `serde_json::Value`; the marshal-failure path cannot occur, the "leaves no files" invariant is covered by the row above |

Rust-only addition: `parse_names` (temp-name parsing table).

#### tokenstore_factory_test.go (4) + tokenstore_context_test.go (3) → 7 Rust (wave-1b-1)

| Go test | Rust test (`tokenstore::tests`) | Status |
|---|---|---|
| TestDefaultTokenStore_ReturnsSameInstance | `default_token_store_returns_same_instance` | ✅ (`Arc::ptr_eq`; Go compares interface values) |
| TestSetDefaultTokenStoreFactory_UsesFactory | `set_default_token_store_factory_uses_factory` | ✅ |
| TestSetDefaultTokenStoreFactory_NilFallsBackToInMemory | `set_default_token_store_factory_nil_falls_back_to_in_memory` | 🔁 Go type-asserts `*InMemoryTokenStore`; Rust uses `as_any().downcast_ref` (deviation: trait escape hatch mirroring `McpClient::as_any`) |
| TestSetDefaultTokenStoreFactory_PanicsAfterStoreCreated | `set_default_token_store_factory_panics_after_store_created` | 🔁 Go `recover()` ↔ `catch_unwind` |
| TestWithOAuthTokenStore_IsolatesSessionsForSameResource | `with_oauth_token_store_isolates_sessions_for_same_resource` | 🔁 Go also asserts `transportA.tokenStore` identity via `createHTTPClient()`; OAuthTransport core landed wave-1b-3, client wiring lands wave-1b-4. Store isolation + "override must not build the process-wide store" asserted |
| TestWithOAuthTokenStore_SharedOverrideIsSharedWithinTeam | `with_oauth_token_store_shared_override_is_shared_within_team` | ✅ |
| TestWithOAuthTokenStore_DefaultUnchanged | `with_oauth_token_store_default_unchanged` | 🔁 Go resolves the default store eagerly at construction; Rust resolves lazily on first `token_store()` access (deviation) — identity asserts identical, incl. nil-override + exported-constructor rows |

Rust-only addition: `oauthflow::tests::is_expired_matches_go_semantics` (zero-expiry + 30s-margin
`IsExpired` semantics; Go exercises these via the flows in wave-1b-3).

Serialization: Go package tests run serially; Rust runs in parallel → shared static test mutex +
`reset_default_store` guard (port of Go `resetDefaultStore` incl. `t.Cleanup` restore semantics).
Lazy default resolution keeps every other test in the crate off the process-wide store.

#### oauth.go helpers → oauth_test.go subset (15 of 73) + protected_resource_metadata_test.go (5 of 7) → 20 Rust + 1 Rust-only (wave-1b-2)

Test servers: axum mux on an ephemeral loopback port stands in for Go's
`httptest.Server`; Go's `srv.Client()` ↔ `reqwest::Client::new()`; handlers that embed the
server URL receive the bound origin via a router factory (Go closures capture `srv.URL`).

| Go test | Rust test | Status |
|---|---|---|
| TestOAuthTokenClientCredentials_JSONRoundTrip (oauth_test.go:353) | `oauthflow::tests::oauth_token_client_credentials_json_round_trip` | 🔁 Go asserts the credential fields; epoch-f64 `ExpiresAt` round-trips through serde |
| TestOAuthTokenClientCredentials_OmittedWhenEmpty (oauth_test.go:390) | `oauthflow::tests::oauth_token_client_credentials_omitted_when_empty` | ✅ |
| TestExtractServerMessage (oauth_test.go:967) | `oauth::tests::extract_server_message` | ✅ (400-byte cap truncates at a char boundary, not mid-rune like Go's byte slice) |
| TestResourceMetadataFromWWWAuth_PrefersResourceMetadataParam (oauth_test.go:1136) | `resource_metadata_from_www_auth_prefers_resource_metadata_param` | ✅ |
| TestResourceMetadataFromWWWAuth_FallsBackToLegacyResourceParam (oauth_test.go:1147) | `resource_metadata_from_www_auth_falls_back_to_legacy_resource_param` | ✅ |
| TestMetadataDiscoveryURLs (oauth_test.go:1326) | `metadata_discovery_urls` | ✅ |
| TestGetAuthorizationServerMetadata_RFC8414PathAware (oauth_test.go:1393) | `get_authorization_server_metadata_rfc8414_path_aware` | 🔁 axum stands in for httptest |
| TestGetAuthorizationServerMetadata_AppendFormStillWorks (oauth_test.go:1428) | `get_authorization_server_metadata_append_form_still_works` | 🔁 |
| TestGetAuthorizationServerMetadata_NonFatalCandidateStatus (oauth_test.go:1457) | `get_authorization_server_metadata_non_fatal_candidate_status` | 🔁 |
| TestGetAuthorizationServerMetadata_AllUnreachableSurfacesError (oauth_test.go:1489) | `get_authorization_server_metadata_all_unreachable_surfaces_error` | 🔁 |
| TestGetAuthorizationServerMetadata_All404FallsBackToDefaults (oauth_test.go:1507) | `get_authorization_server_metadata_all_404_falls_back_to_defaults` | 🔁 |
| TestSelectDCRScopes (oauth_test.go:3315) | `select_dcr_scopes` | ✅ |
| TestChallengeScopesFromWWWAuth (oauth_test.go:3367) | `challenge_scopes_from_www_auth` | ✅ |
| TestResourceMetadataFromWWWAuth_IgnoresQuotedValueFalsePositive (oauth_test.go:3429) | `resource_metadata_from_www_auth_ignores_quoted_value_false_positive` | ✅ |
| TestParseAuthParams_MultiChallenge (oauth_test.go:3472) | `parse_auth_params_multi_challenge` | ✅ incl. the token68 `=`-padding limitation pin (Go asserts the misread key `ywxhzgrpbjpvcgvuc2vzyw1l` is empty + Len 2) |
| TestFetchProtectedResourceMetadata (protected_resource_metadata_test.go:20) | `fetch_protected_resource_metadata` | 🔁 Go's wantErr `invalid character` ↔ serde_json `line 1 column N`; assertions use anyhow `Debug` (full cause chain) to mirror Go's `err.Error()` chain walk |
| TestFetchProtectedResourceMetadata_RuntimeFallbackDisabled (prm_test:116) | `fetch_protected_resource_metadata_runtime_fallback_disabled` | ✅ |
| TestFetchProtectedResourceMetadata_FallbackCandidatesTriedInOrderAfter404 (prm_test:152) | `fetch_protected_resource_metadata_fallback_candidates_tried_in_order_after_404` | ✅ order + methods recorded via `Arc<Mutex<Vec>>` (Go's plain slices are safe because its requests are sequential) |
| TestFetchProtectedResourceMetadata_FallbackHardStopsAndExhaustion (prm_test:201) | `fetch_protected_resource_metadata_fallback_hard_stops_and_exhaustion` | 🔁 same decode-error wording deviation |
| TestFetchProtectedResourceMetadata_NotFoundIsHardError (prm_test:308) | `fetch_protected_resource_metadata_not_found_is_hard_error` | ✅ |

#### oauth.go `oauthTransport` core + oauthflow.go flows core → 35 Rust tests (wave-1b-3)

All in `oauth::transport_tests` (flows core is exercised through the transport-level
tests plus direct calls). The three interactive flow drivers
(`handleOAuthFlow`/`handleManagedOAuthFlow`/`handleUnmanagedOAuthFlow`) need
`RequestAuthorizationCode` (oauthflow/server.go) → wave-1b-4; these tests inject the
crate-private `OAuthFlowDriver` seam with a `NoopDriver`. Decline latching asserts via
`chain_has::<OAuthDeclinedError>` (walks the anyhow cause chain like Go's
`errors.As`).

| Go test | Rust test | Status |
|---|---|---|
| TestExchangeCodeForToken_PreservesClientCredentials (oauth_test.go:41) | `exchange_code_for_token_preserves_client_credentials` | 🔁 axum stands in for httptest |
| TestRefreshAccessToken_PreservesClientCredentials (:80) | `refresh_access_token_preserves_client_credentials` | 🔁 |
| TestRefreshAccessToken_SendsEmptyClientIDWhenNotStored (:419) | `refresh_access_token_sends_empty_client_id_when_not_stored` | 🔁 |
| TestExchangeCodeForToken_SlackNestedResponse (:458) | `exchange_code_for_token_slack_nested_response` | ✅ |
| TestExchangeCodeForToken_SlackOkFalse (:508) | `exchange_code_for_token_slack_ok_false` | ✅ |
| TestExchangeCodeForToken_MissingAccessToken (:532) | `exchange_code_for_token_missing_access_token` | ✅ |
| TestExchangeCodeForTokenWithResourceSendsResource (:1284) | `exchange_code_for_token_with_resource_sends_resource` | ✅ |
| TestRegisterClient_GrantTypesIncludeRefreshToken (:2271) | `register_client_grant_types_include_refresh_token` | ✅ |
| TestBuildAuthorizationURL (:2820) | `build_authorization_url` | ✅ |
| TestGetValidToken_UsesStoredCredentialsForRefresh (:126) | `get_valid_token_uses_stored_credentials_for_refresh` | 🔁 |
| TestGetValidToken_RefreshKeepsNegotiatedBasic (:210) | `get_valid_token_refresh_keeps_negotiated_basic` | 🔁 |
| TestGetValidToken_UsesStoredAuthServerForRefresh (:280) | `get_valid_token_uses_stored_auth_server_for_refresh` | 🔁 |
| TestGetValidToken_DiscardsTokenWhenScopesNoLongerCovered (:718) | `get_valid_token_discards_token_when_scopes_no_longer_covered` | ✅ |
| TestGetValidToken_ReturnsTokenWhenScopesSatisfied (:752) | `get_valid_token_returns_token_when_scopes_satisfied` | ✅ |
| TestGetValidToken_AcceptsDiscoveredWideScopesWhenNoneConfigured (:784) | `get_valid_token_accepts_discovered_wide_scopes_when_none_configured` | ✅ |
| TestGetValidToken_LeavesLegacyTokenAlone (:813) | `get_valid_token_leaves_legacy_token_alone` | ✅ |
| TestGetValidToken_ConfiguredScopeNormalizationMatchesDCRSelection (:848) | `get_valid_token_configured_scope_normalization_matches_dcr_selection` | ✅ |
| TestOAuthTransport_DoesNotForwardBearerAcrossOrigins (:552) | `does_not_forward_bearer_across_origins` | ✅ reqwest 0.13 strips Authorization on host/port/scheme change natively |
| TestOAuthTransport_RetryFailureExposesResponseBody (:593) | `retry_failure_exposes_response_body` | 🔁 calls `round_trip_impl(…, is_retry=true)` to pin Go's retry path directly |
| TestOAuthTransport_NonRetryFailureExposesResponseBody (:662) | `non_retry_failure_exposes_response_body` | 🔁 |
| TestOAuthTransport_NonInteractiveCtxSkipsElicitation (:898) | `non_interactive_ctx_skips_elicitation` | 🔁 asserts `chain_has::<AuthorizationRequiredError>` |
| TestRoundTrip_ServerInvalidTokenEvictsAndRefreshes (:2414) | `round_trip_server_invalid_token_evicts_and_refreshes` | 🔁 |
| TestRoundTrip_ServerInvalidToken_RefreshFails_DefersWhenNonInteractive (:2446) | `round_trip_server_invalid_token_refresh_fails_defers_when_non_interactive` | 🔁 store re-populated between requests so the 30s refresh backoff can't mask the second `/token` hit |
| TestRoundTrip_ServerInvalidToken_NoRefreshToken_NonInteractive (:2516) | `round_trip_server_invalid_token_no_refresh_token_non_interactive` | 🔁 |
| TestRoundTrip_ConcurrentInvalidToken_RefreshesOnce (:2602) | `round_trip_concurrent_invalid_token_refreshes_once` | 🔁 six concurrent round_trips → `/token` hit exactly once |
| TestRoundTrip_Bare401WithAttachedTokenUnchanged (:2650) | `round_trip_bare_401_with_attached_token_unchanged` | 🔁 bare 401 returned as-is, stored token untouched, `tokenCalls == 0` |
| TestOAuthTransportAllowPrivateIPsControlsOAuthClient (:1017) | `allow_private_ips_controls_oauth_client` | 🔁 Go's TestMain swaps the package default client; here the safe client is built explicitly (`http_client_for_allow_private_ips(false)`) and the auth server is addressed by `localhost` hostname — IP literals bypass the DNS resolver by design (platform ssrf guard split), documented deviation |
| TestUnmanagedRedirectURI_PerToolsetTakesPrecedence (:2308) | `unmanaged_redirect_uri_per_toolset_takes_precedence` | ✅ |
| TestResolveClientCredentials_NoDCR_PromptsUser (:2919) | `resolve_client_credentials_no_dcr_prompts_user` | 🔁 |
| TestResolveClientCredentials_DCRFails_PromptsUser (:2958) | `resolve_client_credentials_dcr_fails_prompts_user` | 🔁 |
| TestResolveClientCredentials_ExplicitClientID_ConfiguredOnly (:3000) | `resolve_client_credentials_explicit_client_id_configured_only` | 🔁 |
| TestResolveClientCredentials_PromptDeclined (:3053) | `resolve_client_credentials_prompt_declined` | 🔁 `chain_has::<OAuthDeclinedError>` + message contains "dynamic client registration" |
| TestResolveClientCredentials_PromptMissingClientID (:3082) | `resolve_client_credentials_prompt_missing_client_id` | 🔁 error mentions `client_id` |
| TestResolveClientCredentials_NoElicitationBridgeDefersAuth (:3117) | `resolve_client_credentials_no_elicitation_bridge_defers_auth` | 🔁 no bridge → `AuthorizationRequiredError` |
| TestResolveClientCredentials_DCRSuccess_ScopeSelection (:3547) | `resolve_client_credentials_dcr_success_scope_selection` | 🔁 scope priority configured > challenge > PRM > absent; `scope` field omitted entirely when none selected |

Also accounted: `TestRequestElicitation_NoHandlerReturnsAuthRequired` (oauth_test.go:947)
lives in `session_client::tests::request_elicitation_without_handler_defers_auth` (the
elicitation bridge, not the transport).

#### oauthflow auth-method → oauthflow/authmethod_test.go (10) → 10 Rust (wave-1b-3 follow-up)

All in `oauthflow::tests`; an axum capturing server (per-request Authorization header +
parsed form/JSON body) stands in for Go's `httptest.NewServer` with capture vars.

| Go test | Rust test | Status |
|---|---|---|
| TestRegisterClientHonorsServerAuthMethod (authmethod_test.go:14) | `register_client_honors_server_auth_method` | 🔁 axum stands in for httptest |
| TestRegisterClientAsksForBasicWhenThatIsAll (:44) | `register_client_asks_for_basic_when_that_is_all` | 🔁 |
| TestRegisterClientOmittedMetadataUsesBasic (:69) | `register_client_omitted_metadata_uses_basic` | 🔁 |
| TestRegisterClientOmittedResponseIsBasic (:94) | `register_client_omitted_response_is_basic` | 🔁 RFC 7591 omitted-response-means-basic |
| TestExchangeUsesBasicWhenRegisteredThatWay (:119) | `exchange_uses_basic_when_registered_that_way` | 🔁 |
| TestExchangePostsSecretByDefault (:147) | `exchange_posts_secret_by_default` | 🔁 Go's in-handler assertions ↔ post-hoc capture inspection |
| TestBasicAuthEncodesReservedCharacters (:170) | `basic_auth_encodes_reserved_characters` | 🔁 expected Basic header pinned as a literal base64 (Go computes it with `url.QueryEscape`); JSON round-trip via serde; exchange/refresh separated by `grant_type` |
| TestNoneOmitsClientSecret (:228) | `none_omits_client_secret` | 🔁 |
| TestLegacyEmptyMethodStillPostsSecret (:269) | `legacy_empty_method_still_posts_secret` | 🔁 legacy fixture omits `token_type` — needed `#[serde(default)]` on `OAuthToken::access_token`/`token_type` for Go's lenient decode parity |
| TestUnsupportedAuthMethodIsRejected (:300) | `unsupported_auth_method_is_rejected` | 🔁 anyhow `Debug` (full cause chain) ↔ Go's `err.Error()`; all 3 rejection paths |

Rust-only addition: `oauth::tests::consume_quoted_string_handles_backslash_escapes`
(backslash-escape semantics have no direct Go test; Rust's char-wise handling keeps a
backslash-escaped multi-byte rune intact where Go's byte-wise copy would split it —
strictly safer, documented in the module header).

#### oauth.go flow drivers + header transport → oauth_test.go remainder (22) + prm_test (2) → 22 Rust in `oauth::transport_tests` + 2 in `oauth_http::tests` (wave-1b-4 remainder)

Driver tests stand axum servers up in place of Go's `roundTripFunc` fakes
(the Rust base is a concrete `reqwest::Client` — no transport seam to
inject); `RuntimeFlowDriver` replaces Go's real `handleOAuthFlow`
dispatch, and `ElicitCaptured` mirrors Go's `elicitCaptured` (records the
request, replies with a fixed payload or a test-supplied async `replyFn`).
`newUnmanagedOAuthTestServer` (oauth_test.go:1536) becomes an axum fixture
serving PRM + AS metadata + DCR + token + the 401-then-Bearer MCP endpoint.

| Go test | Rust test | Status |
|---|---|---|
| TestOAuthTransportCoalescesConcurrentAuthorization (oauth_test.go:1158) | `oauth_transport_coalesces_concurrent_authorization` | 🔁 two axum servers (MCP endpoint + auth server); Go's entered/finish close-broadcasts → take-once oneshot slots |
| TestUnmanagedOAuthFlow_DriveFlow_ExchangesCodeForToken (:1634) | `unmanaged_oauth_flow_drive_flow_exchanges_code_for_token` | 🔁 form/Basic-auth/PKCE capture asserted post-hoc from the axum server |
| TestInitialize_CustomHeadersReachOAuthDiscovery (:1706) | `initialize_custom_headers_reach_oauth_discovery` | 🔁 production header wiring (creator.rs) still staged — drives `round_trip` against the host-scoped client the wiring will use |
| TestUnmanagedOAuthFlow_ElicitationDeclineReturnsSentinel (:1742) | `unmanaged_oauth_flow_elicitation_decline_returns_sentinel` | 🔁 |
| TestUnmanagedOAuthFlow_ElicitationDeclineLatchesAgainstConcurrentRoundTrips (:1789) | `unmanaged_oauth_flow_elicitation_decline_latches_against_concurrent_round_trips` | 🔁 |
| TestUnmanagedOAuthFlow_DriveFlow_RejectsStateMismatch (:1851) | `unmanaged_oauth_flow_drive_flow_rejects_state_mismatch` | 🔁 |
| TestUnmanagedOAuthFlow_DriveFlow_AcceptsLegacyAccessTokenReply (:1886) | `unmanaged_oauth_flow_drive_flow_accepts_legacy_access_token_reply` | 🔁 |
| TestUnmanagedOAuthFlow_LegacyMode_NoAuthorizeURLInElicitation (:1925) | `unmanaged_oauth_flow_legacy_mode_no_authorize_url_in_elicitation` | 🔁 |
| TestUnmanagedOAuthFlow_LegacyMode_RejectsCodeStateReply (:1965) | `unmanaged_oauth_flow_legacy_mode_rejects_code_state_reply` | 🔁 |
| TestUnmanagedOAuthFlow_DriveFlow_AcceptsDirectCallback (:2000) | `unmanaged_oauth_flow_drive_flow_accepts_direct_callback` | 🔁 `deliver_pending_oauth_callback` stands in for the deeplink relay |
| TestUnmanagedOAuthFlow_DriveFlow_DirectCallbackError (:2086) | `unmanaged_oauth_flow_drive_flow_direct_callback_error` | 🔁 |
| TestUnmanagedOAuthFlow_DriveFlow_AbortsOnParentCtxCancellation (:2156) | `unmanaged_oauth_flow_drive_flow_aborts_on_parent_ctx_cancellation` | 🔁 `with_cancellable_parent` reproduces Connect's WithoutCancel split; `lifecycle::Error` ↔ `context.Canceled` |
| TestUnmanagedOAuthFlow_DriveFlow_TimesOutWhenNoReplyArrives (:2227) | `unmanaged_oauth_flow_drive_flow_times_out_when_no_reply_arrives` | 🔁 per-transport 200ms `wait_timeout` (no global mutation); Go's `<-ctx.Done()` reply block → `pending()` (leaked task reaped at runtime shutdown) |
| TestRoundTrip_FirstContact401Unchanged (:2567) | `round_trip_first_contact_401_unchanged` | 🔁 |
| TestRoundTrip_ConcurrentInvalidToken_NoRefresh_StickyDecline (:2715) | `round_trip_concurrent_invalid_token_no_refresh_sticky_decline` | 🔁 |
| TestUnmanagedOAuthFlow_DriveFlow_NoDCR_UsesPromptedCredentials (:3137) | `unmanaged_oauth_flow_drive_flow_no_dcr_uses_prompted_credentials` | 🔁 |
| TestManagedOAuthFlow_NoDCR_PromptsForCredentialsThenHonorsConsentDecline (:3234) | `managed_oauth_flow_no_dcr_prompts_for_credentials_then_honors_consent_decline` | 🔁 drives `handle_managed_oauth_flow` directly (Go's consent decline lands before RequestAuthorizationCode — no browser) |
| TestUnmanagedOAuthFlow_DriveFlow_DCRSuccess_ScopesPropagate (:3634) | `unmanaged_oauth_flow_drive_flow_dcr_success_scopes_propagate` | 🔁 |
| TestHandleManagedOAuthFlow_DCRSuccess_ConfiguredScopesWinOverChallengeAndPRM (:3728) | `handle_managed_oauth_flow_dcr_success_configured_scopes_win_over_challenge_and_prm` | 🔁 |
| TestHandleManagedOAuthFlow_DCRSuccess_EndToEndScopeEquality (:3860) | `handle_managed_oauth_flow_dcr_success_end_to_end_scope_equality` | 🔁 fake browser opener via `set_browser_opener_for_testing` under `test_lock` (process-wide slot); `deliver_fake_callback` hits the flow's real loopback server |
| TestOAuthHTTPClientWithHeaders_StripsDefaultPort (:1088) | `oauth_http::tests::client_with_headers_strips_default_port` | 🔁 |
| TestHostScopedHeaderTransport_NormalizesRequestPort (:1103) | `oauth_http::tests::host_scoped_headers_attach_only_on_matching_origin` | 🔁 Go's two `roundTripFunc` markers → two real loopback servers observing the wire header (off-origin requests never carry it); the :443-normalisation point is asserted on `host_matches` directly (no transport seam) |
| TestHandleManagedOAuthFlow_ProtectedResourceMetadataHardErrorStopsFlow (prm_test.go:347) | `handle_managed_oauth_flow_protected_resource_metadata_hard_error_stops_flow` | 🔁 |
| TestHandleUnmanagedOAuthFlow_ProtectedResourceMetadataHardErrorStopsFlow (prm_test.go:379) | `handle_unmanaged_oauth_flow_protected_resource_metadata_hard_error_stops_flow` | 🔁 |

`tokenCoversConfiguredScopes` landed in wave-1b-3 (covered by the
`get_valid_token_*` scope tests above); the `callbackRedirectURLFrom`/`callbackPortFrom`
accessors have no direct Go tests (the oauth_login consumers below cover them).

#### oauth_login.go → oauth_login_test.go (22 of 22) → 22 Rust (`oauth_login::tests`, wave-1b-4 remainder)

Same names, snake_case. Fixtures: axum stand-ins for Go's httptest servers;
the browser opener is swapped via `set_browser_opener_for_testing` and the
login HTTP client via `set_oauth_login_http_client_for_testing`, both
`test_lock`-serialized (process-wide slots — Go's fakeBrowserOpener is
likewise not parallel-safe). `ruagent_config::latest::Remote` has no
`Default`, so remotes are built through a local `test_remote(url, oauth)`
helper. `origin_with_port` keeps the url crate's default-port normalization
(deviation table above).

| Go test | Rust test (`oauth_login::tests`) | Status |
|---|---|---|
| TestProbeUnauthenticated (oauth_login_test.go:29) | `probe_unauthenticated` | 🔁 ctx param accepted, unused (reqwest carries no context) |
| TestProtectedResourceMetadataCandidates (:82) | `protected_resource_metadata_candidates_selector` | 🔁 |
| TestProtectedResourceMetadataPathInsertionURL (:136) | `protected_resource_metadata_path_insertion_url` | 🔁 |
| TestResolveStandaloneClientCredentials (:178) | `resolve_standalone_client_credentials` | 🔁 |
| TestCallbackConfigAccessors (:306) | `callback_config_accessors` | 🔁 |
| TestReserveCallbackListener (:339) | `reserve_callback_listener` | 🔁 |
| TestPerformOAuthLogin_DefaultCallback_UsesLoopbackRedirect_EndToEnd (:373) | `perform_oauth_login_default_callback_uses_loopback_redirect_end_to_end` | 🔁 fake browser opener + `deliver_fake_callback` against the real loopback server |
| TestPerformOAuthLogin_CallbackPort_UsesConfiguredPort_EndToEnd (:443) | `perform_oauth_login_callback_port_uses_configured_port_end_to_end` | 🔁 |
| TestPerformOAuthLogin_CallbackPortAlreadyInUse_HardErrors (:515) | `perform_oauth_login_callback_port_already_in_use_hard_errors` | 🔁 |
| TestPerformOAuthLogin_CallbackRedirectURL_SubstitutedPlaceholderReachesEverySurface_EndToEnd (:576) | `perform_oauth_login_callback_redirect_url_substituted_placeholder_reaches_every_surface_end_to_end` | 🔁 |
| TestPerformOAuthLogin_CallbackPortWithExplicitClient_EndToEnd (:659) | `perform_oauth_login_callback_port_with_explicit_client_end_to_end` | 🔁 |
| TestPerformOAuthLogin_ChallengeResourceMetadataAuthoritative_EndToEnd (:738) | `perform_oauth_login_challenge_resource_metadata_authoritative_end_to_end` | 🔁 |
| TestPerformOAuthLogin_PathInsertionThenOriginRootFallback_EndToEnd (:821) | `perform_oauth_login_path_insertion_then_origin_root_fallback_end_to_end` | 🔁 |
| TestPerformOAuthLogin_ProtectedResourceMetadataHardError_StopsFlow (:897) | `perform_oauth_login_protected_resource_metadata_hard_error_stops_flow` | 🔁 |
| TestPerformOAuthLogin_ExplicitClientCredentials_NoDCR (:964) | `perform_oauth_login_explicit_client_credentials_no_dcr` | 🔁 |
| TestPerformOAuthLogin_NoDCR_NoExplicitCredentials_HardErrorsWithoutPrompting (:1040) | `perform_oauth_login_no_dcr_no_explicit_credentials_hard_errors_without_prompting` | 🔁 |
| TestPerformOAuthLogin_DCRFails_HardErrorsWithoutPrompting (:1088) | `perform_oauth_login_dcr_fails_hard_errors_without_prompting` | 🔁 |
| TestPerformOAuthLogin_ChallengedResourceMetadata404_HardStopsFlow (:1145) | `perform_oauth_login_challenged_resource_metadata_404_hard_stops_flow` | 🔁 |
| TestPerformOAuthLogin_ResourceOnlyChallenge_FallsBackToPathInsertion_EndToEnd (:1201) | `perform_oauth_login_resource_only_challenge_falls_back_to_path_insertion_end_to_end` | 🔁 |
| TestPerformOAuthLogin_DCRSuccess_EndToEndScopeEquality (:1268) | `perform_oauth_login_dcr_success_end_to_end_scope_equality` | 🔁 |
| TestPerformOAuthLogin_ChallengeScopePrecedenceOverDistinctPRMScopes_EndToEnd (:1369) | `perform_oauth_login_challenge_scope_precedence_over_distinct_prm_scopes_end_to_end` | 🔁 |
| TestPerformOAuthLogin_PRMResourceDiffersFromRemoteURL_ResourceIsRemoteURLVerbatim (:1453) | `perform_oauth_login_prm_resource_differs_from_remote_url_resource_is_remote_url_verbatim` | 🔁 `resourceIndicator = serverURL` verbatim |

#### oauthflow/server.go + pending_oauth.go → 19 Rust (wave-1b-4)

Callback-server tests drive the flow's own loopback HTTP server with a
reqwest client (Go `httptest` client ↔ reqwest; no real browser — the
`BrowserOpener` seam is injected, and the production opener is never
reached by tests). Go's `(&net.ListenConfig{}).Listen` closure seam maps
to the pre-bound `tokio::net::TcpListener`/listener-double the
`request_authorization_code_with` generic takes (mirroring Go's
`RequestAuthorizationCodeOnListenerForTesting`).

| Go test | Rust test (`oauthflow::server::tests`) | Status |
|---|---|---|
| TestBuildRedirectURI (server_test.go:22, 5 rows) | `build_redirect_uri_rows` | ✅ |
| TestRequestAuthorizationCodeSuccess (:81) | `request_authorization_code_success` | 🔁 reqwest stands in for the httptest client; port-release + redirect-URI substitution asserted |
| TestRequestAuthorizationCodeOccupiedPort (:108) | `request_authorization_code_occupied_port` | ✅ |
| TestRequestAuthorizationCodeFailuresReleasePort (:121, 4 subtests) | `request_authorization_code_failures_release_port` | 🔁 rows; Go `ErrorIs(errors.New(kind))` ↔ `FlowFailure` chain match; `context.Canceled` ↔ lifecycle `Sentinel::Canceled` |
| TestRequestAuthorizationCodeCanceledBeforeBinding (:160) | `request_authorization_code_canceled_before_binding` | 🔁 Go asserts the listen closure is never called; Rust's canceled-ctx early return precedes the bind by construction |
| TestCallbackHandlerResults (:171, 5 rows) | `callback_handler_results` | ✅ (`handle_callback` driven directly with the raw query, as the unit tests do; duplicate → 409 + channel empty) |
| TestCallbackHandlerRejectsBeforeStatePublished (:209) | `callback_handler_rejects_before_state_published` | ✅ |
| TestCallbackHandlerConcurrentDuplicates (:218) | `callback_handler_concurrent_duplicates` | 🔁 32 `std::thread`s stand in for goroutines (handler is sync) |
| TestRequestAuthorizationCodeServeFailureCancelsPrepare (:246) | `request_authorization_code_serve_failure_cancels_prepare` | 🔁 Go closes the real listener; the `ClosableListener` double cancels a token (accept → io error, socket released when the accept task drops the listener) |
| TestRequestAuthorizationCodeConcurrentRuns (:271) | `request_authorization_code_concurrent_runs` | ✅ 8 concurrent flows |
| TestRequestAuthorizationCodeForcesIdleConnectionClosed (:303) | `request_authorization_code_forces_idle_connection_closed` | 🔁 incomplete HTTP request pins the conn; 20ms shutdown budget → abort; read resolves EOF/error, never timeout |
| TestRequestAuthorizationCodeWaitsForResponseWrite (:332) | `request_authorization_code_waits_for_response_write` | 🔁 `DelayedWriteListener`/`DelayedWriteStream` doubles stand in for `delayedWriteListener`/`delayedWriteConn`; flow must not return before the response write drains |
| TestRequestAuthorizationCodeCanceledTransferredListener (:409) | `request_authorization_code_canceled_transferred_listener` | ✅ |
| pending_oauth_test.go (6) | `pending_oauth::tests::*` (same names) | ✅ register/deliver, unknown state, empty state, duplicate, one-shot, unregister |

Rust-only: `CallbackListener` is an associated-type trait (Go's
`net.Listener` interface is dynamic); the `Io` associated type lets the
delayed-write double wrap the accepted stream. Go's
`TestRequestAuthorizationCodeForcesIdleConnectionClosed` reads the idle
conn after the flow returns; the Rust port does the same via a captured
`TcpStream` slot.

#### session_remote.go → session_remote_test.go (10 of 10) → 12 Rust tests

Slice 1 (`sessionRemoteError` + `sessionRemoteHTTP` + body/wait):

| Go test | Rust test (`session_remote::tests`) | Status |
|---|---|---|
| TestSessionRemoteHTTPBodyCancellationAndOrigin (session_remote_test.go:259) | `http_body_cancellation_and_origin` | 🔁 axum hold-server stands in for httptest; origin/userinfo/fragment checks, cancel-while-reading, close→wait drain, post-wait Canceled, error sanitization |
| — (Rust-only edge) | `literal_headers_are_stamped_and_replace` | literal headers override caller's same-name header |
| — (Rust-only edge) | `dropping_body_finishes_request` | RAII Drop net drains `wait` (Go requires explicit Close) |

Toolset slice (`SessionRemoteClient` + `SessionRemoteBackend` + `Toolset::new_session_remote`):

| Go test | Rust test (`session_remote::tests`) | Status |
|---|---|---|
| TestSessionRemoteLifetimeAndLiteralHeaders | `lifetime_and_literal_headers` | 🔁 streamable arm only (Go also runs "sse"); real rmcp server via axum `fallback_service`; literal `Authorization` echoed per request, `owner` cookie must echo the request's `X-Session`, Start-then-cancel keeps both toolsets serving |
| TestSessionRemoteCancelsSetup | `cancels_setup` | 🔁 "initialize" phase only; the "headers"/"endpoint" phases are legacy-SSE specific and the "subscription" phase drives the unported events extension |
| TestSessionRemoteRejectsAuthRedirectsAndDiscoveredOrigins | `rejects_auth_redirects` | 🔁 401 + redirect arms on "streamable"; the "endpoint"/"userinfo" arms drive the legacy SSE endpoint-event flow. Origin-pinned redirects never fetch the target; errors carry no query/header secrets; exactly one request |
| TestSessionRemotePrivateNetworkPolicy | `private_network_policy` | 🔁 Go dials "sse" and the guard rejects at dial time; this port's guard is the pre-dial literal/localhost check in `initialize` (mirrors `RemoteMcpClient::check_private_ip`), so the arm runs "streamable" against 127.0.0.1 and asserts zero requests |
| TestSessionRemoteCloseDeadlineAndNoReconnect | `close_deadline_and_no_reconnect` | 🔁 streamable arm only; blocking tool, Stop under a caller deadline, in-flight call joins, post-Stop calls fail without touching the server |
| TestSessionRemoteLegacyDelete | `legacy_delete` | 🔁 hand-rolled server answers GET 405: rmcp starts a GET stream listener after a legacy initialize carrying a session id (version 2025-11-25 < 2026-07-28) and tolerates 405; go-sdk sends no GET, so Go's server has no such arm. Both DELETE arms: graceful (session-id header asserted) and stalled (deadline) |
| TestSessionRemoteFailedSubscriptionCleanup | `failed_connection_cleans_up_without_reconnect` | 🔁 rescoped: `subscriptions/listen` is the events extension (unported), and rmcp treats post-handshake request failures as request failures, not connection failures. The portable failure point is the handshake itself — a server that accepts `initialize` but rejects `notifications/initialized` kills the worker after the session is established. Asserts: Start fails, never Ready, Stop drains, no reconnect, request count stable. Go's `http.closed` drain flag and the broken stream's dead request ctx have no observable hook here (initialize's error arm drains through `http.wait()` instead) |
| TestSessionRemoteDoesNotResumeInterruptedStream | `does_not_resume_interrupted_stream` | 🔁 deviations: Go's catch-all POST arm is 405, which also hits `notifications/initialized` — go-sdk tolerates that, but rmcp fails the handshake on any POST error — so the catch-all is 202. The initialize reply carries no `Mcp-Session-Id` (as in Go), which also keeps rmcp's GET listener from ever starting; a resumable SSE stream ending before its RPC result must not be resumed (gets == 0) |
| TestSessionRemoteStartAfterStop | `start_after_stop` | 🔁 streamable arm only; 3× start/call/stop cycles |

Design notes and deviations:

- **Handshake mode**: `SessionClient::connect_with_ct` uses `Handler(...).serve_with_ct(transport, ct)` —
  default legacy initialize-first, no `server/discover`. Hand-rolled test servers must answer
  `initialize` with protocolVersion `2025-11-25` (echoing a `2026-07-28` push would move the client
  into standard-headers mode). Go servers' `server/discover` arms stay unused.
- **Cancellation split**: Go has two lifetimes — the HTTP wrapper's (`sessionRemoteHTTP.ctx`) and the
  connection's (what `sessionClient.Close`/`conn.Close()` cancels); `forceClose`'s `cancel()` hits the
  wrapper's only after the SDK session is closed, so go-sdk's session-deletion DELETE still passes the
  wrapper's gate. The port reproduces the split with `connect_with_ct(transport, lifetime.cancel.child_token())`:
  closing the service cancels the child (lifetime stays alive for the cleanup DELETE); cancelling
  `lifetime` (force close, parent watcher) also cancels the service.
- **Backend**: `SessionRemoteBackend` implements rmcp's `StreamableHttpClient` (RPITIT — plain
  `async fn`, not `#[async_trait]`); POST/GET/DELETE classification mirrors rmcp's reqwest backend
  verbatim. `error_for_status()` becomes `UnexpectedServerResponse("HTTP {status}")` (no URL leak).
  `NeverRetry` is `#[non_exhaustive]` in rmcp, so Go's `MaxRetries: -1` uses a local `NoSseRetry`
  (`SseRetryPolicy` returning `None`); `StreamableHttpResponseLimits` is `#[non_exhaustive]` and is
  mutated via `Default`. `.build()` errors wrap as `lifecycle::Error::foreign` (rmcp's own backend
  has `E = reqwest::Error` there).
- **Transport config**: `reinit_on_expired_session = false` (rmcp default is true; Go's go-sdk never
  re-initializes). rmcp 3 has no standalone-SSE toggle (Go `DisableStandaloneSSE: true`).
- **Private network**: production `Toolset::new_session_remote` is guarded (pre-dial
  literal/localhost check, message "failed to connect to MCP server: refusing to connect to private
  address {host} (set allow_private_ips to permit)"); `#[cfg(test)] new_session_remote_unguarded`
  injects `oauth_http::session_remote_client(&url, false)` and skips the check.
- **Stop deadline**: Go's `Supervisor.Stop` returns `context.DeadlineExceeded` on caller deadline;
  `supervisor.stop` reports caller cancellation as the `Canceled` sentinel — asserted as such in
  `legacy_delete`'s stall arm.
- **Error mapping**: `sessionRemoteError`'s `CodeMethodNotFound` branch belongs to the toolset layer;
  events/skills/tasks branches of Go's `initialize` are skipped (extensions unported).
- **teamloader**: no teamloader test ports here — Go's teamloader never constructs session-remote
  toolsets (only `pkg/acp/mcp.go` calls `NewSessionRemoteToolset`); the existing teamloader suite
  passes unchanged.

### New edge-case tests (Rust only, planned)

Real stdio server binary (`examples/stdio_test_server.rs`) and in-process rmcp
server over `tokio::io::duplex`: server crash → restart, slow initialize →
startup timeout, tool-name collisions across two toolsets, invalid input
schemas, large results (multi-MB text), `tools/list_changed` notification
during an in-flight call, call cancellation propagating `notifications/cancelled`.
