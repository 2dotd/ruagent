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
| `tokenstore.go` | `mcp::tokenstore` | **done** (wave-1b-1; `keyringstore/` ported in qw-c3 — see `docs/port/keyringstore.md`) |
| `oauthflow/types.go` (`OAuthToken`) | `mcp::oauthflow` | **done** (wave-1b-1; rest of oauthflow wave-1b-4) |
| `oauthflow/types.go` (`AuthorizationServerMetadata`) | `mcp::oauthflow::AuthorizationServerMetadata` (aliased at crate root, as oauth_helpers.go:24) | **done** (wave-1b-2) |
| `oauth.go` helper surface (RFC 7235 parsing, RFC 9728 PRM fetch, RFC 8414 discovery, scope selection) | `mcp::oauth` | **done** (wave-1b-2; `oauthTransport` + flow drivers wave-1b-3) |
| `oauth_login.go`, `pending_oauth.go`, rest of `oauthflow/` | `mcp::oauthflow` | deferred (wave-1b-3..4; `keyringstore/` done — `docs/port/keyringstore.md`) |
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
| reconnect_test.go (5) | `toolset::tests::*` incl. `remote_start_returns_error_when_unavailable` (Go `TestRemoteStartRetriesWhenUnavailable`, remote_test uses the same stdio mock); StartableToolSet case waits on ru-tools `Startable` wrapper | ⏳ |
| cancellable_parent_test.go (4) | `cancellable_parent::tests::*` | ⏳ |
| session_client_test.go, elicitation_cancellation_test.go | `session_client::tests::*` | ⏳ |
| remote_test.go (33) | see per-test table below | ✅/🔁 16 Go accounted (15 Rust tests incl. `creator::tests::remote_toolset_from_config`) · ⏸ 17 (OAuth/backoff/enrich/unix/upstream) |
| gateway_test.go (10) | see per-test table below | ✅/🔁 all 10 accounted |
| tokenstore_factory_test.go (4), tokenstore_context_test.go (3) | see per-test table below | ✅ all 7 accounted (wave-1b-1) |
| oauth_test.go (15 of 73), protected_resource_metadata_test.go (5 of 7) | see per-test table below | ✅/🔁 all 20 accounted (wave-1b-2) · ⏸ 58 oauth + 2 PRM (wave-1b-3/4) |
| keyringstore/tokenstore_test.go (30) | `keyringstore::tests` (32: 30 ported + 2 security additions) | ✅/🔁 all accounted (qw-c3; per-test table in `docs/port/keyringstore.md`) |
| oauth_login_test.go, pending_oauth_test.go, rest of oauthflow | — | ⏸ OAuth wave-1b-4 |
| events*_test.go, tasks_test.go, skills_test.go, sse_body_test.go, standalone_sse_test.go | — | ⏸ experimental extensions |
| session_remote_test.go, session_stdio_test.go | — | ⏸ session-owned connections |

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
| TestEnrichConnectError_* (6) | — | ⏸ `enrichConnectError` |
| TestInitialize_NonInteractiveCtx…, TestInitialize_OAuthDefers…, TestOAuthHTTPClientWithHeaders_* (5) | — | ⏸ OAuth wave-1b |
| TestNewRemoteToolsetFromConfig | `creator::tests::remote_toolset_from_config` | ✅/🔁 tokenStore identity (ctx-injected store, `Arc::ptr_eq`) + URL-once expansion, call_timeout=60s, standalone_sse, allow_private_ips, header rotation initial→rotated all asserted; oauthConfig identity ⏸ wave-1b-3 |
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
| TestWithOAuthTokenStore_IsolatesSessionsForSameResource | `with_oauth_token_store_isolates_sessions_for_same_resource` | 🔁 Go also asserts `transportA.tokenStore` identity via `createHTTPClient()`; oauthTransport lands wave-1b-3. Store isolation + "override must not build the process-wide store" asserted |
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

Deferred from these two files to wave-1b-3: `TestHandleManagedOAuthFlow_ProtectedResourceMetadataHardErrorStopsFlow`
(prm_test:347) and `TestHandleUnmanagedOAuthFlow_ProtectedResourceMetadataHardErrorStopsFlow` (prm_test:379) —
both drive `oauthTransport`. Also deferred: `tokenCoversConfiguredScopes` (transport method,
1b-3) and the `callbackRedirectURLFrom`/`callbackPortFrom` accessors (no direct Go tests;
oauth_login consumers land 1b-4).

Rust-only addition: `oauth::tests::consume_quoted_string_handles_backslash_escapes`
(backslash-escape semantics have no direct Go test; Rust's char-wise handling keeps a
backslash-escaped multi-byte rune intact where Go's byte-wise copy would split it —
strictly safer, documented in the module header).

### New edge-case tests (Rust only, planned)

Real stdio server binary (`examples/stdio_test_server.rs`) and in-process rmcp
server over `tokio::io::duplex`: server crash → restart, slow initialize →
startup timeout, tool-name collisions across two toolsets, invalid input
schemas, large results (multi-MB text), `tools/list_changed` notification
during an in-flight call, call cancellation propagating `notifications/cancelled`.
