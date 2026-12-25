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
| `builtin/mcpcatalog` | `mcp::tools::builtin::mcpcatalog` | after toolset |
| `oauth*.go`, `oauthflow/`, `pending_oauth.go`, `tokenstore*.go`, `keyringstore/` | `mcp::oauth`, `mcp::oauthflow`, `mcp::keyringstore` | deferred (wave 1b) |
| `events*.go`, `tasks*.go`, `skills*.go`, `apps.go`, `sse_body.go` (experimental extensions) | — | deferred (off by default in Go) |
| `session_remote.go`, `NewSessionToolsetCommand` (session-owned connections) | — | deferred |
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
| reconnect_test.go (5) | `toolset::tests::*` (StartableToolSet case waits on ru-tools `Startable` wrapper) | ⏳ |
| cancellable_parent_test.go (4) | `cancellable_parent::tests::*` | ⏳ |
| session_client_test.go, elicitation_cancellation_test.go | `session_client::tests::*` | ⏳ |
| remote_test.go (33) | header/sanitize/cookie/private-IP/unix/env-expansion subset in `remote::tests` | ⏳ (OAuth/backoff-gate rows ⏸) |
| gateway_test.go (10) | — | ⏸ gateway |
| oauth_test.go, oauth_login_test.go, protected_resource_metadata_test.go, pending_oauth_test.go, tokenstore_*_test.go, keyringstore, oauthflow | — | ⏸ OAuth |
| events*_test.go, tasks_test.go, skills_test.go, sse_body_test.go, standalone_sse_test.go | — | ⏸ experimental extensions |
| session_remote_test.go, session_stdio_test.go | — | ⏸ session-owned connections |

### New edge-case tests (Rust only, planned)

Real stdio server binary (`examples/stdio_test_server.rs`) and in-process rmcp
server over `tokio::io::duplex`: server crash → restart, slow initialize →
startup timeout, tool-name collisions across two toolsets, invalid input
schemas, large results (multi-MB text), `tools/list_changed` notification
during an in-flight call, call cancellation propagating `notifications/cancelled`.
