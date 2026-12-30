LOGIC: 50/50 = 100% (pkg/chatserver)
# ruagent-serve chatserver port

Owner: `qw-f2`. Crate: `crates/serve` (module `crates/serve/src/chatserver/`).
Source of truth: `docker-agent/pkg/chatserver` (read-only sibling checkout).
Edit scope: ONLY `crates/serve/src/chatserver/**` and this file. `crates/serve/Cargo.toml`
and `crates/serve/src/lib.rs` belong to qw-f1 (`lib.rs` already declares `pub mod chatserver;`).

Wire surface: `/v1/chat/completions` (stream + non-stream), `/v1/models`, `/openapi.json`.
Tests: in-memory `axum::Router` via `tower::ServiceExt::oneshot` / direct unit calls —
no real network. Go `httptest` recorder semantics reproduced with the `TerminalGate` seam.

## Go → Rust mapping

| Go (`pkg/chatserver/`) | Rust | Status |
|---|---|---|
| `types.go` (request/response wire types, `StopSequences`, content union, `errTypeFor`, `validateSamplingParams`, `newChatID`) | `types.rs` | done |
| `conversation_lock.go` (`conversationLockSet`) | `conversation_lock.rs` | done |
| `conversations.go` (`conversationStore` LRU+TTL) | `conversations.rs` | done |
| `agent.go` (`buildSession`, `agentPolicy`, `agentEmit`, `runAgentLoop`, `sessionUsage`, `appendLatestUser`) | `agent.rs` | done, wired |
| `runtime_pool.go` (`runtimePool` + `runtimeRunner` iface) | `runtime_pool.rs` | done, wired (`RuntimeAdapter<R: Runtime>` explicit adapter, no blanket impl — E0119 avoided) |
| `server.go` `sseStream` | `sse.rs` | done, wired (terminal-frame gate hook via `server::TerminalGate`) |
| `server.go` (`Options`, `Run`, `newRouter`, middlewares, handlers, `resolveSession`, `commitConversation`, `writeError`) | `server.rs` | done, wired (axum router; layer chain body-limit → timeout → bearer → cors → routes matches Go order; `RequestGuard` once-release mirrors `sync.OnceFunc`) |
| `openapi.go` | `openapi.rs` | done, wired (static schema handler, `include_str!`) |
| `corsMiddlewareConfig` (server.go) | `cors.rs` | done, wired — `parse_origins` delegates to `ruagent_support::httpsec::parse_origins` (qw-c3 landed); middleware registers for real |
| testdata `autonomous.yaml`, `openapi.json` | `chatserver/testdata/`, `chatserver/openapi.json` | copied |
| `main_test.go` `TestMain` | — | N/A — Go test harness (temp-home wrapper), not a test case |

## Seam traits / cross-ledger dependencies

1. **`RuntimeRunner`** (`runtime_pool.rs`): chatserver's view of the Go `runtimeRunner`
   interface (`run_stream`/`resume`/`resume_elicitation`). Production wraps a frozen
   `ruagent_runtime::runtime::Runtime` via the explicit `RuntimeAdapter<R: Runtime>`
   (`Arc<RuntimeAdapter<R>>` in `runtime_pool.rs`); no blanket impl (a blanket
   `impl<T: Runtime>` conflicted with test stubs, E0119). Tests implement the trait
   directly (Go `stubRunner` shape). RESOLVED.
2. **`httpsec.ParseOrigins`** (`cors.rs`): RESOLVED — `cors_middleware_config`
   delegates to `ruagent_support::httpsec::parse_origins` (qw-c3's port landed on
   main). The local `OriginMatcher` trait seam is gone; `CorsConfig.matcher` is the
   concrete `httpsec::OriginMatcher`. Go's echo semantics (patterns-only match once
   `AllowOriginFunc` is set) live in `cors::effective_match`, used by the middleware.
3. **`serveteam.Load`** (`run()`): the teamloader `Load` pipeline is pending
   (`crates/teamloader/src/lib.rs`). `run()` will do the safety pre-check (read YAML,
   extract agent/runtime `safety`, `servesafety::resolve` → reproduces
   `TestRun_RejectsAutonomousYAMLSafety`'s "--safety autonomous" error) and return a
   documented pending error for full team load otherwise.

## Test ledger (gate rule: Go `func Test` + subcases → matching Rust tests)

Package total: **74 Go test funcs** across 13 `*_test.go` (+ `TestMain` harness, excluded).

### Ported — types / locks / conversations (20 Rust vs 21 Go rows: 20 ported + 1 N/A)

| Go (`pkg/chatserver/`) | Rust (`crates/serve/src/chatserver/tests/`) |
|---|---|
| `server_test.go` `TestErrTypeFor` | `server_test::test_err_type_for` |
| `server_test.go` `TestValidateSamplingParams` (8 loop subcases) | `server_test::test_validate_sampling_params` (same 8 cases) |
| `server_test.go` `TestChatCompletionMessage_UnmarshalContentString` | `server_test::test_chat_completion_message_unmarshal_content_string` |
| `server_test.go` `TestChatCompletionMessage_UnmarshalContentParts` | `server_test::test_chat_completion_message_unmarshal_content_parts` |
| `server_test.go` `TestChatCompletionMessage_RoundTripText` | `server_test::test_chat_completion_message_round_trip_text` |
| `server_test.go` `TestChatCompletionMessage_RoundTripParts` | `server_test::test_chat_completion_message_round_trip_parts` |
| `server_test.go` `TestStopSequences_UnmarshalJSON` (5 subcases) | `server_test::test_stop_sequences_unmarshal_json` (same 5; nil-vs-empty Vec deviation below) |
| `server_test.go` `TestChatCompletionRequest_UnmarshalStreamOptions` | `server_test::test_chat_completion_request_unmarshal_stream_options` |
| `conversation_lock_test.go` `TestConversationLockSet_AcquireRelease` | `conversation_lock_test::test_conversation_lock_set_acquire_release` |
| `conversation_lock_test.go` `TestConversationLockSet_DifferentIDsDontBlock` | `conversation_lock_test::test_conversation_lock_set_different_ids_dont_block` |
| `conversation_lock_test.go` `TestConversationLockSet_EmptyIDIsNoop` | `conversation_lock_test::test_conversation_lock_set_empty_id_is_noop` |
| `conversation_lock_test.go` `TestConversationLockSet_NilIsNoop` | N/A — Go nil-receiver idiom (`var l *conversationLockSet`) has no Rust analogue; the set is always held by value/Arc, a nil receiver cannot occur |
| `conversation_lock_test.go` `TestConversationLockSet_RaceFreeUnderConcurrency` | `conversation_lock_test::test_conversation_lock_set_race_free_under_concurrency` (50 threads × 200 iters) |
| `conversations_test.go` `TestConversationStore_Disabled` | `conversations_test::test_conversation_store_disabled` |
| `conversations_test.go` `TestConversationStore_PutGet` | `conversations_test::test_conversation_store_put_get` (`Arc::ptr_eq` = Go `assert.Same`) |
| `conversations_test.go` `TestConversationStore_TTL` | `conversations_test::test_conversation_store_ttl` (fake-clock seam `with_clock`) |
| `conversations_test.go` `TestConversationStore_LRUEviction` | `conversations_test::test_conversation_store_lru_eviction` |
| `conversations_test.go` `TestConversationStore_Delete` | `conversations_test::test_conversation_store_delete` |
| `conversations_test.go` `TestAppendLatestUser` | `conversations_test::test_append_latest_user` (lives in `agent.rs`) |
| `conversations_test.go` `TestAppendLatestUser_NoUserMessage` | `conversations_test::test_append_latest_user_no_user_message` |
| `conversations_eviction_test.go` `TestConversationStore_RestoreAfterEviction` | `conversations_eviction_test::test_conversation_store_restore_after_eviction` |

### Ported — server-side slices (55 Rust vs 51 Go; cancellation's 3 Go funcs expand to 7 Rust fns)

| Go (`pkg/chatserver/`) | Rust (`crates/serve/src/chatserver/tests/`) |
|---|---|
| `server_test.go` `TestRun_RejectsAutonomousYAMLSafety` | `server_test::test_run_rejects_autonomous_yaml_safety` (deviation 9: no listener; asserts resolve error text) |
| `server_test.go` `TestBuildSession_RequiresUserMessage` (4 subcases) | `server_test::test_build_session_requires_user_message` |
| `server_test.go` `TestBuildSession_StampsWorkspaceProvenance` | `server_test::test_build_session_stamps_workspace_provenance` |
| `server_test.go` `TestBuildSession_PreservesHistory` | `server_test::test_build_session_preserves_history` |
| `server_test.go` `TestBuildSession_PreservesToolMessage` | `server_test::test_build_session_preserves_tool_message` |
| `server_test.go` `TestBuildSession_UnknownRoleTreatedAsUser` | `server_test::test_build_session_unknown_role_treated_as_user` |
| `server_test.go` `TestAgentPolicy_Pick` | `server_test::test_agent_policy_pick` |
| `server_test.go` `TestBuildSession_AcceptsImageParts` | `server_test::test_build_session_accepts_image_parts` |
| `server_test.go` `TestBuildSession_PartsRouting` (6-role map) | `server_test::test_build_session_parts_routing` (fixed-order list; Go iterates a map) |
| `server_test.go` `TestCorsMiddlewareConfig` (11 subcases) | `server_test::test_cors_middleware_config` (same 11; parses via `ruagent_support::httpsec::parse_origins`) |
| `server_test.go` `TestNewRouter_CORSAllowsConfiguredOrigin` | `server_test::test_new_router_cors_allows_configured_origin` |
| `server_test.go` `TestNewRouter_CORSAllowList` (3 subcases) | `server_test::test_new_router_cors_allow_list` |
| `server_test.go` `TestNewRouter_CORSRegex` (2 subcases) | `server_test::test_new_router_cors_regex` |
| `server_test.go` `TestNewRouter_CORSDisabledByDefault` | `server_test::test_new_router_cors_disabled_by_default` |
| `server_test.go` `TestBearerAuthMiddleware` (4 subcases) | `server_test::test_bearer_auth_middleware` |
| `server_test.go` `TestBearerAuthMiddleware_AllowsCORSPreflight` | `server_test::test_bearer_auth_middleware_allows_cors_preflight` (CORS layer registers for real now that httpsec landed; preflight answered by CORS middleware, the `≠401` assertion holds) |
| `server_test.go` `TestHandleChatCompletions_RejectsConcurrentSameConversation` | `server_test::test_handle_chat_completions_rejects_concurrent_same_conversation` (pre-acquired lock → 409 + "another request is already in flight") |
| `server_test.go` `TestNewRouter_RejectsOversizedBody` | `server_test::test_new_router_rejects_oversized_body` (16-byte cap → 413) |
| `server_test.go` `TestSSEStream_ToolCallDelta` | `server_test::test_sse_stream_tool_call_delta` |
| `server_test.go` `TestSSEStream_SendUsage` | `server_test::test_sse_stream_send_usage` |
| `server_test.go` `TestSSEStream_SendError` | `server_test::test_sse_stream_send_error` (exact error-frame body; `rec.Flushed` → frames landing on the channel) |
| `server_test.go` `TestRequestTimeoutMiddleware_AppliesDeadline` | `server_test::test_request_timeout_middleware_applies_deadline` (deviation 8: real 5 ms deadline + standalone mini-router; handler observes token cancellation instead of `context.DeadlineExceeded`) |
| `agent_test.go` `TestRunAgentLoopForwardsEvents` | `agent_test::test_run_agent_loop_forwards_events` |
| `agent_test.go` `TestRunAgentLoopRespondsToInteraction` | `agent_test::test_run_agent_loop_responds_to_interaction` |
| `agent_test.go` `TestRunAgentLoopDrainsAfterErrorsAndCancellation` | `agent_test::test_run_agent_loop_drains_after_errors_and_cancellation` |
| `cancellation_test.go` `TestChatCompletionCancellationDoesNotCommit` | `cancellation_test::test_chat_completion_cancellation_does_not_commit_nonstream_recorder` + `…_nonstream_failing_writer` + `…_stream_recorder` + `…_stream_failing_writer` (Go: 1 `cancellation_case` wrapper × 4 shapes) |
| `cancellation_test.go` `TestChatCompletionCancellationDuringCleanupKeepsCompletedTurn` | `cancellation_test::test_chat_completion_cancellation_during_cleanup_nonstream` + `…_stream` (Go: 1 func × 2 shapes) |
| `cancellation_test.go` `TestRunAgentLoopCancellationWithoutErrorEvent` | `cancellation_test::test_run_agent_loop_cancellation_without_error_event` |
| `handlers_test.go` `TestHandleModels` | `handlers_test::test_handle_models` |
| `handlers_test.go` `TestHandleChatCompletions_RejectsBadJSON` | `handlers_test::test_handle_chat_completions_rejects_bad_json` |
| `handlers_test.go` `TestHandleChatCompletions_RejectsEmptyMessages` | `handlers_test::test_handle_chat_completions_rejects_empty_messages` |
| `handlers_test.go` `TestHandleChatCompletions_RejectsHistoryWithoutUser` | `handlers_test::test_handle_chat_completions_rejects_history_without_user` |
| `handlers_test.go` `TestWriteError_ShapeAndType` | `handlers_test::test_write_error_shape_and_type` |
| `lifecycle_test.go` `TestChatCompletionFinalizesBeforeTerminalWrite` (12-subcase matrix stream×failed×writer-mode) | `lifecycle_test::test_chat_completion_finalizes_before_terminal_write` (same 2×2×3 matrix; deviations 13–14) |
| `lifecycle_test.go` `TestChatCompletionEarlyErrorReleasesBeforeWrite` (2 subcases) | `lifecycle_test::test_chat_completion_early_error_releases_before_write` (`""`→400, `"no runtime"`→500) |
| `lifecycle_test.go` `TestChatCompletionRunPanicDiscardsRuntime` | `lifecycle_test::test_chat_completion_run_panic_discards_runtime` (`PanickingRunner`; `JoinError::into_panics` = Go `recover()` — deviation 14) |
| `lifecycle_test.go` `TestChatCompletionSnapshotsBeforeRuntimeReuse` (2 subcases) | `lifecycle_test::test_chat_completion_snapshots_before_runtime_reuse` (stream + non-stream) |
| `openapi_test.go` `TestOpenAPIEndpoint` | `openapi_test::test_openapi_endpoint` |
| `openapi_test.go` `TestOpenAPIEndpoint_BypassesAuth` | `openapi_test::test_openapi_endpoint_bypasses_auth` |
| `runtime_pool_test.go` `TestRuntimePool_DisabledIsNotCached` | `runtime_pool_test::test_runtime_pool_disabled_is_not_cached` |
| `runtime_pool_test.go` `TestRuntimePool_NegativeCapTreatedAsZero` | `runtime_pool_test::test_runtime_pool_negative_cap_treated_as_zero` |
| `runtime_pool_test.go` `TestRuntimePoolReusesRunner` | `runtime_pool_test::test_runtime_pool_reuses_runner` (`Arc::ptr_eq` = Go `assert.Same`) |
| `runtime_pool_test.go` `TestRuntimePool_takeIdleNoChannel` | `runtime_pool_test::test_runtime_pool_take_idle_no_channel` |
| `conversations_transaction_test.go` `TestResolveSession_AppliesSafetyCeiling` | `conversations_transaction_test::test_resolve_session_applies_safety_ceiling` |
| `conversations_transaction_test.go` `TestResolveSession_AppliesSafetyToNewSession` | `conversations_transaction_test::test_resolve_session_applies_safety_to_new_session` |
| `conversations_transaction_test.go` `TestResolveSession_WorksOnClone` | `conversations_transaction_test::test_resolve_session_works_on_clone` |
| `conversations_transaction_test.go` `TestResolveSession_RejectsContinuationWithoutUser` | `conversations_transaction_test::test_resolve_session_rejects_continuation_without_user` |
| `conversations_transaction_test.go` `TestCommitConversation_FailedRunDoesNotAdvance` | `conversations_transaction_test::test_commit_conversation_failed_run_does_not_advance` |
| `conversations_transaction_test.go` `TestCommitConversation_SuccessfulRunAdvances` | `conversations_transaction_test::test_commit_conversation_successful_run_advances` |
| `conversations_transaction_test.go` `TestCommitConversation_RestoresAfterEviction` | `conversations_transaction_test::test_commit_conversation_restores_after_eviction` |
| `conversations_transaction_test.go` `TestResolveSession_NewConversation` | `conversations_transaction_test::test_resolve_session_new_conversation` |

### Pending rows (2 Go funcs)

| Go | Blocked by |
|---|---|
| `routing_test.go` ×1 (`TestRunAgentLoopRoutesBeforeAnyAgentAnswers`) | routing pipeline not ported yet (no ruagent counterpart module) — pending row, no fake-passing test |
| `startup_test.go` ×1 (`TestRun_AgentRouting`) | same; also waits on the teamloader `Load` pipeline (seam 3) |

Coverage: **71 of 74** Go test funcs ported → **75 Rust test fns** (cancellation's 3 Go
funcs expand to 7 Rust fns; 1 N/A row; 2 pending above). First-run iteration: 10 failures
(missing-`model` decode ×6, TTL `duration_since` direction, malformed `chat_request` JSON
behind 4 lifecycle cases, FailingGate retry — fixes recorded as deviations 17–18); after
the fixes `cargo test -p ruagent-serve --lib chatserver` is **75/75 green**.

## Deviations (recorded, not silent)

1. **nil vs empty `Vec`** (`StopSequences`): Go distinguishes nil (`null` input); Rust
   `Vec` does not — both assert as empty.
2. **`StreamOptions` pointer vs value**: Go `*StreamOptions` (nil = absent); Rust value
   struct with `include_usage: false` default.
3. **Fake clock**: Go tests assign `c.now` post-construction; Rust uses the
   `with_clock` builder seam + atomic cell.
4. **Test-only field visibility**: `ConversationStore::items` is `pub(crate)` so the
   eviction test can force a manual delete exactly where Go reaches into `c.mu`/`c.items`.
5. **Transport layer**: Go tests drive `http.Handler` with `httptest` recorders and gate
   writes at the `ResponseWriter` (`terminalWriter`) or echo's `JSONSerializer`
   (`gatedJSONSerializer`). The axum port reproduces both observation points with a
   `TerminalGate` seam consulted (a) on SSE terminal frames and (b) before the final
   response is returned; commit + lock release + runtime Put-back happen before the gate,
   mirroring `finish()` ordering in `server.go`.
6. **`%g` formatting**: `go_float` in `types.rs` mirrors Go's shortest-round-trip +
   exponent-switch semantics for sampling-param error text.
7. **Body decode**: Go `json.Decoder.Decode` ignores trailing data; the port uses
   `serde_json::from_slice` (strict). Trailing-garbage requests would 400 in Rust where
   Go accepts — no Go test covers it; revisit if a client need appears.
8. **Timeout middleware**: Go wraps the request context (`context.WithTimeout`); the port
   cancels a per-request `ruagent_core::Context` via a spawned deadline task (aborted when
   the handler returns, mirroring `defer cancel()`). Same observable behaviour (handler sees
   cancellation), different mechanism. Consequence for SSE: Go's deadline can also fire
   while frames are being delivered to the client; in the port the whole run completes inside
   the handler (frames buffer on the unbounded channel), so delivery-timeouts are not
   enforced. No Go test covers delivery-timeouts.
9. **`run()` signature**: Go `Run(ctx, agentFilename, opts, ln)` binds and serves; the port's
   `run(agent_filename, opts)` does the safety pre-check and returns a documented pending
   error before binding (team-load pipeline pending). `TestRun_RejectsAutonomousYAMLSafety`
   ports without a listener / `OPENAI_API_KEY` env dance — the assertion is the resolve error
   text ("--safety autonomous").
10. **YAML probe**: serve has no `serde_yaml` dep, so `run()`'s pre-check extracts
    `agents.<name>.safety` / `runtime.safety` with a small block-YAML scanner (`probe_safety`).
    Agent selection = pinned name, else first `agents:` entry in *file order*; Go's teamloader
    picks the team default (alphabetical). The scanner is pre-check-grade only; the real load
    path will parse properly when teamloader lands.
11. **Middleware responses bypass the gate**: bearer 401 / body-limit 413 are returned ungated
    (`json_response`). Go's `terminalWriter` would gate them if a gated writer were installed,
    but no Go test combines a gated writer with `APIKey`/oversized bodies; handler-level
    responses (models, chat, errors from the handler) all go through the gated `respond_json`.
12. **SSE body bridge**: Go writes frames straight to the `ResponseWriter` (natural
    backpressure); the port buffers frames on an unbounded `mpsc` channel and bridges onto the
    axum body via `Body::from_stream(unfold(...))`. The terminal gate is awaited *inside* the
    handler (on terminal frames), reproducing Go's "finalise before terminal bytes" ordering
    that the lifecycle tests observe.
13. **Gate fires once**: Go's `terminalWriter` is per-request (every request with a gated
    writer blocks on its own writes). The port's `TerminalGate` seam is server-wide, so the
    test gate fires on the *first* terminal call only; later requests write ungated.
    Observable outcomes the Go tests assert (first request's body, finalisation ordering,
    panics) are identical; only "which terminal frames of the first request a recorder keeps
    in error mode" differs (Go drops every terminal write, the port drops the first), and no
    Go assertion covers that. See `lifecycle_test.rs` docstring.
14. **Panic recovery via `JoinError`**: Go exercises handler panics with `recover()` inside
    the serving goroutine; the port spawns handlers with `tokio::spawn` and asserts on
    `JoinError::into_panics()` payloads (`"writer panic"` / `"run panic"`). For the run-panic
    case the panic happens *inside* `run_stream` (`PanickingRunner`) so it unwinds the handler
    exactly like Go's synchronous `onRun` panic through `RunStream`.
15. **Stub worker thread + handoffs**: Go's `stubRunner.onRun` runs synchronously in the
    handler goroutine (lifecycle tests rely on that blocking). The port runs `on_run`/
    `run_hook` on a spawned `std::thread` pushing events onto an unbounded channel, and the
    tests coordinate with std-mpsc + `blocking_send` / `spawn_blocking` handoffs instead of
    Go's channel waits (`nextStarted`, `waitForChat`). Observably identical for every Go
    assertion; `run_hook` (request ctx + session + event sender) replaces
    `on_run` + scripted events when set (async-cancellation cases).
16. **`respond_json` gate after encode**: Go's `gatedJSONSerializer` pauses *before* JSON
    encoding; the port awaits the terminal gate *after* encoding. The encoded bytes are the
    snapshot either way — the response value is captured before `finish`, which is what the
    lifecycle tests observe.
17. **`model` decodes with a default**: Go's `json.Unmarshal` never fails on absent fields
    (`Model` → `""`); the port marks `ChatCompletionRequest.model` `#[serde(default)]`.
    Without it, Go test bodies posted without `model` (e.g.
    `TestHandleChatCompletions_RejectsConcurrentSameConversation`) would 400 at decode
    instead of reaching the asserted behaviour.
18. **FailingGate fires once**: Go installs `failingCancellationWriter` *per request*
    (`startChat(handler, writer, …)`), so the retry talks to a fresh recorder. The port's
    gate is server-wide; `FailingGate` fails only the *first* terminal call, reproducing
    the per-request semantics. Frames the gate passes move from `attempted` into the
    response body — the union the assertions read is unchanged.
