LOGIC: 109/109 = 100% (pkg/a2a + a2astore + pushsender; by-design N/A: `lock_windows.go` tryLock/isLockHeld, `private_windows.go` ownerOnlyACL (unix-only port))
# ruagent-a2a port

Owner: `qw-d4`. Crate: `crates/a2a`.
Source of truth: `docker-agent/pkg/a2a` + the a2a-go v2.6.0 SDK surface it exercises
(`github.com/a2aproject/a2a-go/v2@v2.6.0`: `a2a/`, `internal/jsonrpc`, `internal/sse`, `errordetails/`).
Deps: core, runtime, teamloader, tools, platform, support, configload + rusqlite (bundled), uuid, axum, tower-http, chrono, base64, url, regex, futures.

Landed so far: skeleton (`Cargo.toml`, `lib.rs`), module 1 (`error`, `types`, `jsonrpc`,
`sse`, `seam`, `ctx`), support module `gourl`, module 2 (`a2astore`), module 3 (`pushsender`),
module 4 (`approval`), module 5 (`executor_wrapper`), module 6 (`adapter`), module 7
(`server` — slices 1–4: `routable_addr`, `corsMiddlewareConfig`, `bearerAuthMiddleware`,
`RunOptions`/`TaskDeps`, `run`, `recoverInterruptedTasks`, `failAbandonedTask`, agent-card
build, `newServer`).
module 8 (`handler` — POST `/invoke` JSON-RPC dispatch: a2asrv handler + taskexec +
taskupdate subset, with the tool-approval interceptor wired; end-to-end approval flows in
`approval_flow_test.rs`).
Pending: the 8 `server_invoke_test.go` funcs (Module 7 ledger).

## Go → Rust mapping

| Go | Rust | Status |
|---|---|---|
| a2a-go `a2a/core.go` (Message, Task, TaskStatus, Artifact, events, StreamResponse, requests) | `types.rs` | done (serde wire names 1:1 vs struct tags; `Part` untagged-enum codec via `PartVisitor`) |
| a2a-go `a2a/agent.go`, `push.go` (AgentCard, AgentInterface, AgentCapabilities, AgentExtension, AgentSkill, PushConfig, PushAuthInfo) | `types.rs` | done (security requirements/schemes kept as raw `Value` pass-through) |
| a2a-go `a2a/errors.go` + `errordetails/` (ErrorInfo, Typed details, 17 sentinels) | `error.rs` | done |
| a2a-go `internal/jsonrpc` (envelope, RpcError, IsValidID, decode-error classification) | `jsonrpc.rs` | done |
| a2a-go `internal/sse` (headers, data frames, keep-alive, event parsing) | `sse.rs` | done |
| docker-agent `pkg/httpsec` (ParseOrigins, BearerAuth, validateOrigin) | `seam::httpsec` = re-export of `ruagent_support::httpsec` (qw-c3, `f0fcc87`) | done — provisional `HttpSec`/`FallbackHttpSec`/local `OriginMatcher` removed; server wires the support crate |
| a2asrv `Ctxt` (typed context subset used by a2a) | `ctx.rs` | done (subset) |
| Go `net/url` semantics used by `a2astore.validateConfig` + `httpsec.validateOrigin` | `gourl.rs` | done — see Deviations |
| `pkg/a2a/a2astore` (`lock.go`, `lock_unix.go`, `private_unix.go`, `push.go`, `tasks.go`) | `a2astore/` (`mod`, `lock`, `private`, `push`, `tasks`) | done (Unix only) |
| `pkg/a2a/pushsender/sender.go` | `pushsender` | pending |
| `pkg/a2a/approval*.go` (`approval.go`, `approval_reply.go`, `approval_extension.go`) | `approval.rs` | done (registry, reply validation, extension metadata; hooks invoked by executor_wrapper/adapter when they land) |
| `pkg/a2a/executor_wrapper.go` | `executor_wrapper` | pending |
| `pkg/a2a/adapter*.go` | `adapter` | pending |
| a2a-go `a2asrv` (`handler.go`, `intercepted_handler.go`, `jsonrpc.go`, `agentexec.go`) + `internal/taskexec` (local manager, promise, execution handler, subscription) + `internal/taskupdate` + `internal/eventpipe` + `a2aevent` apply | `handler.rs` | done (subset `pkg/a2a` uses — Module 8) |
| `pkg/a2a/server*.go` + a2asrv handler | `server` | done for `newServer` (POST `/invoke` wired to `handler`); — slices 1–4: `routable_addr` (+ private `split_host_port` mirroring `net.SplitHostPort`), `corsMiddlewareConfig` (tower-http `CorsLayer`), `bearerAuthMiddleware` (axum guard over `httpsec::request_authorized`), `RunOptions`, `TaskDeps`, `run` (serveteam.Load inlined: source resolve + `load_with_config` + agent selection + `servesafety::resolve`; store open/recover/serve/shutdown), `recoverInterruptedTasks`, `failAbandonedTask` (abandon handler), agent-card build, `newServer` (Echo → axum `Router`, card route + middleware stack); POST `/invoke` JSON-RPC dispatch (a2asrv handler) pending |
| testdata YAMLs | `crates/a2a/tests/testdata/*.yaml` | copied byte-identical (md5 verified) |

## Test ledger (gate rule: Go `func Test` + subcases → matching Rust tests)

### Module 2 — `a2astore` (24 Rust vs 19+2-subcase Go; Windows file N/A)

| Go (`pkg/a2a/a2astore/`) | Rust (`crates/a2a/src/a2astore/`) |
|---|---|
| `lock_test.go` `TestNewRejectsStoreInUse` | `tests::new_rejects_store_in_use` (+ extra `lock::tests::lock_is_exclusive_per_directory` covering exclusivity & release-on-drop directly) |
| `private_unix_test.go` `TestStoreFilesAreOwnerOnly` | `tests::store_files_are_owner_only` + `private::tests::prepare_private_tightens_permissions` |
| `private_unix_test.go` `TestNewRejectsSymlinkedDir` | `tests::new_rejects_symlinked_dir` + `private::tests::prepare_private_rejects_symlinked_dir` |
| `private_windows_test.go` `TestStoreFilesAreOwnerOnly` (2 subcases) | N/A — Windows-only (LockFileEx); port targets Unix, deviation below |
| `push_test.go` `TestSaveGeneratesIDAndRoundTrips` | `push::tests::save_generates_id_and_round_trips` |
| `push_test.go` `TestSavePreservesProvidedIDAndAuth` | `push::tests::save_preserves_provided_id_and_auth` |
| `push_test.go` `TestSaveUpsertsExistingConfig` | `push::tests::save_upserts_existing_config` |
| `push_test.go` `TestGetMissingReturnsNotFound` | `push::tests::get_missing_returns_not_found` |
| `push_test.go` `TestListMultipleAndEmpty` | `push::tests::list_multiple_and_empty` |
| `push_test.go` `TestDeleteIsIdempotent` | `push::tests::delete_is_idempotent` |
| `push_test.go` `TestDeleteAll` | `push::tests::delete_all` |
| `push_test.go` `TestValidationErrors` (t.Run ×8 map cases) | `push::tests::validation_errors` (same 8 cases; wire-parse via `gourl`) |
| `push_test.go` `TestPersistenceAcrossReopen` | `push::tests::persistence_across_reopen` |
| `push_test.go` `TestReturnedConfigIsCopy` | `push::tests::returned_config_is_copy` (owned values ⇒ copy by construction) |
| `tasks_test.go` `TestTaskCreateGetRoundTrip` | `tasks::tests::task_create_get_round_trip` |
| `tasks_test.go` `TestTaskOwnershipIsMasked` | `tasks::tests::task_ownership_is_masked` |
| `tasks_test.go` `TestTaskUpdateVersioning` | `tasks::tests::task_update_versioning` |
| `tasks_test.go` `TestTaskListFiltersAndPaginates` | `tasks::tests::task_list_filters_and_paginates` |
| `tasks_test.go` `TestFailInterrupted` | `tasks::tests::fail_interrupted` |
| `tasks_test.go` `TestTaskPersistenceAcrossReopen` | `tasks::tests::task_persistence_across_reopen` |
| — (Go `DirFor` untested) | extra: `tests::dir_for_appends_suffix` |
| — (Go `sqliteFiles` untested) | extra: `private::tests::sqlite_files_lists_sidecars` |

### Module 1 — wire types / errors / jsonrpc / sse / seam / ctx (48 Rust vs 25 Go funcs + subcases; 45 after the httpsec seam cleanup)

Go-side sources are the SDK's own tests (the types are hand-rolled serde mirrors of the
Go struct tags) plus docker-agent `pkg/httpsec` for the seam:

| Go | Rust |
|---|---|
| errordetails `TestErrorDetailsJSONCodec` (+2 subcases) | `error::tests::{error_info_round_trip, error_info_with_metadata_round_trip, typed_missing_at_type_defaults_to_struct, typed_non_string_at_type_kept_and_defaults_to_struct, typed_serialize_does_not_mutate_source, error_info_meta_merges_into_existing_detail}` + extras `kind_code_reason_table_consistent`, `a2a_error_display_prefers_message` |
| `a2a/json_test.go` `TestContentPartsJSONCodec` (+`…UnknownType`) | `types::tests::{part_text_round_trip_flattened, part_data_round_trip, part_raw_is_base64_on_the_wire, part_with_filename_and_media_type, part_empty_url_skipped_on_serialize, part_requires_exactly_one_content}` |
| `a2a/json_test.go` `TestTaskState`, `TestMessageRole` | `types::tests::{task_state_wire_strings, message_role_wire_strings}` |
| `a2a/json_test.go` `TestAgentCardParsing` | `types::tests::agent_interface_defaults_protocol_version` (card wire names incl. `protocolBinding`/`protocolVersion` camelCase) |
| `a2a/json_test.go` `TestSecurityScheme*`, `TestSecurityRequirements*` | covered by raw `Value` pass-through fields (no behavior to mirror; noted as deviation) |
| `a2a/event_json_test.go` `TestEventJSON`, `TestEventMarshalJSON`, `TestUnmarshalEventJSON` (×2), `TestEventMarshalUnmarshalRoundtrip` | `types::tests::{stream_response_single_key_wrapper, stream_response_rejects_zero_and_two_events, send_message_result_serializes_as_stream_response, task_serialization_omits_empty_collections, new_submitted_task_fills_ids, list_tasks_request_omits_unspecified_status_and_zeroes, send_message_request_config_key, push_config_wire_names}` |
| `a2a/metadata_test.go` `TestMetadataCarrierImplementation` | `types::tests::uuid_ids_are_v7_strings` + metadata `Option<Map>` attrs (extra: `service_params_lowercases_keys`) |
| `internal/jsonrpc` `TestJSONRPCError`, `TestFromJSONRPCError` (+4 subcases) | `jsonrpc::tests::{to_jsonrpc_error_maps_kind_to_code_and_details, to_jsonrpc_error_keeps_extra_details_and_meta, from_jsonrpc_error_round_trip, from_jsonrpc_error_lenient_data_shapes, plain_error_becomes_internal_error, server_request_id_validity, decode_error_classification}` |
| `internal/sse` `TestSSE_Success`, `TestSSE_LargePayload`, `TestSSE_MultiLineDataFieldsJoined`, `TestSSE_NoSpaceCompatibility` | `sse::tests::{data_frame_shape, parse_single_event, parse_joins_multiline_data, parse_no_space_after_colon, parse_body_sync_helper, parse_flushes_at_eof_without_trailing_blank, parse_no_empty_events, parse_skips_comments_and_id_lines}` |
| `pkg/httpsec` `TestParseOrigins` (14 cases), `TestBearerAuth` (5 cases) | covered by `crates/support/src/httpsec` (qw-c3): `origin::tests::go_*` (all 14 Go cases 1:1 + net/url edge tables), `auth::tests::bearer_authorized_table` (all 5 Go subcases 1:1); the 3 provisional `seam::tests::fallback_*` are removed with `FallbackHttpSec` |
| — | extra: `ctx::tests::{ctxt_builders, user_message_joins_text_parts}`, `gourl::tests::go_url_parse_cases` |

Validation state: `cargo test -p ruagent-a2a` → **72 passed, 0 failed**;
`cargo clippy -p ruagent-a2a --all-targets --no-deps -- -D warnings` → clean.

### Module 3 — `pushsender` (15 Rust vs 15 Go funcs; Go subcases kept in-table)

Go sources: `pkg/a2a/pushsender/sender.go` (433L) + `sender_test.go` (515L, exactly
15 `func Test`). All 15 Rust tests are inline in `crates/a2a/src/pushsender.rs`
(`mod tests`); no Go test omitted.

| Go (`pkg/a2a/pushsender/sender_test.go`) | Rust (`crates/a2a/src/pushsender.rs` `mod tests`) |
|---|---|
| `TestDeliversInOrderWithHeaders` | `tests::delivers_in_order_with_headers` (axum webhook; order + token/auth/content-type headers + JSON body) |
| `TestSendPushDoesNotBlockOnSlowWebhook` | `tests::send_push_does_not_block_on_slow_webhook` (gated slow webhook; send returns before delivery) |
| `TestQueueFullDropsAndLogs` | `tests::queue_full_drops_and_logs` (queue-size-1 + gate; drop logged, no secret in log) |
| `TestQueueFullKeepsFinalEvents` | `tests::queue_full_keeps_final_events` (full queue; final evicts oldest intermediate, all finals land) |
| `TestGuardedSenderBypassesProxy` | `tests::guarded_sender_bypasses_proxy` (env proxy set; guarded sender still reaches webhook) |
| `TestBlocksPrivateTargets` | `tests::blocks_private_targets` (7 loopback/private/link-local/CGNAT/6to4 targets → `BlockedTarget`) |
| `TestIsBlockedIP` (34 `t.Run` table cases) | `tests::is_blocked_ip` (same 34 cases in one table assert; `%zone` stripped — std `IpAddr` has no zones, Go `netip` does; classification unaffected) |
| `TestDeliveryErrorsRedactURL` | `tests::delivery_errors_redact_url` (blocked + DNS targets log `scheme://host` only) |
| `TestDeliveryErrorsRedactMalformedRedirect` | `tests::delivery_errors_redact_malformed_redirect` (`%zz` Location → redacted hop target, raw Location never logged) |
| `TestRedirectsStayOnRegisteredOrigin` (4 subcases: cross host, cross port, https→http, scheme-relative) | `tests::redirects_stay_on_registered_origin` (3 live-server subcases + `https→http` pinned via direct `same_origin` unit assert — TLS redirector needs a test certificate; deviation below) |
| `TestRedirectWithinOriginKeepsCredentialsDropsReferer` (2 subcases: 307, 308) | `tests::redirect_within_origin_keeps_credentials_drops_referer` (POST+body replayed, token+Bearer kept, no Referer) |
| `TestRedirectDroppingBodyFails` (3 subcases: 301, 302, 303) | `tests::redirect_dropping_body_fails` (Go would replay as bodiless GET → port fails with `MethodRedirect`, target never reached) |
| `TestDeliveryErrorsRedactReasonPhrase` | `tests::delivery_errors_redact_reason_phrase` (raw-TCP server sends custom reason phrase w/ secrets; log keeps only status code) |
| `TestSendAfterCloseIsDropped` | `tests::send_after_close_is_dropped` (close → send; zero webhook hits) |
| `TestRedactURL` | `tests::redact_url` (userinfo/port kept on host, path/query dropped; relative + `%zz` → `<invalid url>`) |

Extra (no Go counterpart): none — every Go test maps 1:1.

Validation state: `cargo test -p ruagent-a2a` → **87 passed, 0 failed** (72 prior +
15 pushsender); `cargo clippy -p ruagent-a2a --all-targets --no-deps -- -D warnings` → clean.

### Module 4 — `approval` (8 Rust vs 15 Go funcs + subcases; 4 server flows + 19 flow tests → Module 8)

Go sources: `pkg/a2a/approval.go` (590L), `approval_reply.go` (131L),
`approval_extension.go` (64L). Test sources: `approval_test.go` (522L, exactly 15
`func Test`) + `approval_flow_test.go` (19 `func Test`, all end-to-end
`TestServer_ToolApproval_*` → Module 8 harness). The 8 Rust unit
tests are inline in `crates/a2a/src/approval.rs` (`mod tests`).

| Go (`pkg/a2a/approval_test.go`) | Rust (`crates/a2a/src/approval.rs` `mod tests`) |
|---|---|
| `TestApprovalRegistry_BoundToTaskAndCall` | `tests::approval_registry_bound_to_task_and_call` |
| `TestApprovalRegistry_RunContextKeepsValuesAndServerLifetime` | `tests::approval_registry_run_context_keeps_server_lifetime` (lifetime assertions only — Rust tokens carry no values, deviation below; + disabled-registry edge assert) |
| `TestApprovalRegistry_CloseWaitsForRuntimes` | `tests::approval_registry_close_waits_for_runtimes` (50ms negative + 5s positive via one pinned-deadline closer reuse) |
| `TestApprovalRegistry_ParkAfterCloseAbandons` | `tests::approval_registry_park_after_close_abandons` (`ReasonCollector` handler; reason lands only after `end_handoff`) |
| `TestValidateReply` (16 `t.Run` subcases) | `tests::validate_reply_cases` (same 16: 15 loop cases + the "null part" subcase pinned at the wire layer — Rust `Part` cannot be null, the codec rejects the message at decode time; well-formed-message parse asserted alongside) |
| `TestResumeDecision` (3 table + 1 explicit `t.Run` = 4 subcases) | `tests::resume_decision_cases` (same 4; `#[test]`, sync) |
| `TestDecodeToolArgs` (7 table cases) | covered by reference: `crates/runtime/src/toolapproval.rs` `tests::decode_args_cases` (not duplicated; `""` shares the trim→empty branch its `"  "` case asserts) |
| `TestInputRequiredEvent`, `TestInputRequiredEvent_MalformedArgsStillSurfacesCall` | deferred → `adapter` (re-mapped during the Module 5 port: `inputRequiredEvent` is `approval.go:554`, an ADK-shaped event yielded at `adapter.go:280` — the wrapper never builds INPUT_REQUIRED events. Assertions land on the adapter's emitted event: author, long-running call IDs, function-call part with decoded / nil args) |
| `TestApprovalInterceptor_ActivatesExtensionOnlyWhenEnabled` | `tests::approval_interceptor_activates_extension_only_when_enabled` (both `enabled` values; the interceptor is wired into `new_server` via `handler::A2aHandler`) |
| `TestApprovalInterceptor_CancelResult` | `tests::approval_interceptor_cancel_result` (genuine failure, shared fallback for 2 requests on not-cancelable + queue-closed errors, fallback dropped, later cancel not reusing it) |
| `TestServer_ToolApproval_{Approve,Reject,Cancel,DisabledDeniesInsteadOfParking}` | Module 8 (`approval_flow_test.rs`) |
| `approval_flow_test.go` ×19 `TestServer_ToolApproval_*` | Module 8 (`approval_flow_test.rs`) |

Extra (no Go counterpart): none — every Go test maps 1:1, is covered by reference, or is
a documented deferral above (8 + 1 + 6 = 15; the 4 server flows are Module 8).

Validation state: `cargo test -p ruagent-a2a` → **93 passed, 0 failed** (87 prior +
6 approval); `cargo clippy -p ruagent-a2a --all-targets --no-deps -- -D warnings` → clean.

Post-gate cleanup (httpsec seam switch, after `fbe5019`): provisional seam + 3 tests
removed → **90 passed, 0 failed**; clippy clean. See Seams below.

### Module 5 — `executor_wrapper` (13 Rust vs 6 Go funcs; no subcases)

| Go (`pkg/a2a/executor_wrapper_test.go`) | Rust (`crates/a2a/src/executor_wrapper.rs` `mod tests`) |
|---|---|
| `TestFixArtifactEvents_NilParts` | `tests::fix_artifact_events_nil_parts` (Rust `Artifact.parts` cannot be nil — `fix_artifact_item` is structurally a no-op; the test pins the wire shape the fix defended: `"parts":[]` always emitted, never omitted) |
| `TestFixArtifactEvents_WithParts` | `tests::fix_artifact_events_with_parts` |
| `TestFixArtifactEvents_NonArtifactEvent` | `tests::fix_artifact_events_non_artifact_event` (Go `assert.Same` identity → structural equality of the same event) |
| `TestFixArtifactEvents_ErrorPassthrough` | `tests::fix_artifact_events_error_passthrough` (`require.ErrorIs` → kind + message; `A2aError` has no `PartialEq`) |
| `TestFixArtifactEvents_StopsSourceWhenConsumerStops` | `tests::stops_source_when_consumer_stops` (wrapper level: the disabled-path emit closure IS the production `fixArtifactEvents`; the synchronous emit chain reproduces Go's pull-style bool — channels are push/eager, so a receiver-level test cannot) |
| `TestExecutorWrapper_Cancel` | `tests::executor_wrapper_cancel` (`testApprovals` = disabled registry → pure delegation; the inner fake emits the single Canceled update Go's ADK executor relies on) |

Go's helpers `sourceOf` + `collect` → `tests::fix_artifact_events` (test-only mirror of the
iterator adapter; production applies the same fix inside the wrapper's emit closures).

Edge cases (no Go counterpart in this file — the enabled-registry paths the
disabled-registry tests cannot reach):

| Rust test | Pins |
|---|---|
| `tests::cancel_marks_canceling_and_runs_hooks` | enabled `Cancel`: `mark_canceling` before the inner runs + `BeforeCancelEvent`/`AfterCancelEvent` hooks |
| `tests::execute_expired_resume_emits_failed` | `takeResume` failure: single FAILED event carrying `APPROVAL_EXPIRED_REASON`; inner never runs |
| `tests::execute_resume_taken_keeps_run_alive` | reply resumes the parked run; ticket handed to the inner executor; a used ticket is not drained (Go's defer) |
| `tests::execute_resume_unused_ticket_drains_run` | unused ticket → `cancel_and_drain` (run token cancelled, registry emptied) |
| `tests::final_event_suppressed_while_canceling` | gating race: the Canceled write wins, the final event is suppressed, the `AfterFinalEvent` hook still fires |
| `tests::is_final_status_matches_go` | `isFinalStatus` = terminal ∪ INPUT_REQUIRED (deliberately ≠ pushsender's terminal-only `is_final`) |
| `tests::cleanup_delegates_to_inner` | `Cleanup` settles bookkeeping (no-ops with nothing parked) and always delegates |

Wire fidelity: Go's `Artifact.Parts` / `Message.Parts` carry `json:"parts"` with no
`omitempty` (always emitted); Rust `types.rs` has plain `#[serde(default)]` on both fields
(verified during this port — no change was needed, and no existing test depended on the
omission), pinned by `fix_artifact_events_nil_parts`.

Validation state: `cargo test -p ruagent-a2a` → **103 passed, 0 failed** (90 prior +
13 executor_wrapper); `cargo clippy -p ruagent-a2a --all-targets --no-deps -- -D warnings`
→ clean.

### Module 6 — `adapter` (16 Rust vs 18 Go funcs + 14 subcases; 1 N/A, 1 deferred)

Go sources: `pkg/a2a/adapter.go` + `adapter_test.go` (3 `func Test`),
`adapter_run_test.go` (13) and `adapter_drain_test.go` (2). All 16 Rust tests are inline
in `crates/a2a/src/adapter.rs` (`mod tests`). Go asserts ADK `*adksession.Event` values;
the Rust port asserts the A2A **wire** events the merged adapter emits (module doc pins the
sequence: WORKING → partials → final → partial reset → terminal), so event counts differ
where the ADK loop and the wire lifecycle diverge (deviations below).

| Go (`pkg/a2a/*_test.go`) | Rust (`crates/a2a/src/adapter.rs` `mod tests`) |
|---|---|
| `adapter_test.go` `TestNewDockerAgentAdapter` | `tests::new_docker_agent_adapter` (team built manually — `teamloader::load` pending, see Seams) |
| `adapter_test.go` `TestNewCAgentAdapter_NonExistent` | `tests::new_cagent_adapter_non_existent` |
| `adapter_test.go` `TestContentToMessage` (5 subtests) | `tests::content_to_message` (same 5 cases via `ctx::join_text_parts`) |
| `adapter_run_test.go` `TestFakeInvocationContext_WithICDelta` | N/A — Rust has no ADK `InvocationContext` interface to fake; `ExecutorContext` is a plain struct the tests build directly (no delta-copy harness to guard) |
| `adapter_run_test.go` `TestRunDockerAgent_StreamsPartialAndFinalEvents` | `tests::run_docker_agent_streams_partial_and_final_events` (Go: 3 ADK events; wire: 5 — 2 partials + final + reset + COMPLETED; Go's Author/Content.Role/FinishReason asserts have no wire counterpart) |
| `adapter_run_test.go` `TestRunDockerAgent_ErrorEventStopsIteration` | `tests::run_docker_agent_error_event_stops_iteration` (Go: `(nil, err)` yield; wire: FAILED status w/ `agent run failed:` + `adk_is_error_message` part, then the bare-cause `Err` item) |
| `adapter_run_test.go` `TestRunDockerAgent_EmptyStreamEmitsNoFinalEvent` | `tests::run_docker_agent_empty_stream_emits_no_final_event` (stop-without-content emits no artifact; COMPLETED still finalizes) |
| `adapter_run_test.go` `TestRunDockerAgent_ConsumerStopsEarly` | `tests::run_docker_agent_consumer_stops_early` (emit `false` after first partial → only that partial, no terminal status) |
| `adapter_run_test.go` `TestRunDockerAgent_EndedInvocationStopsIteration` | `tests::run_docker_agent_ended_invocation_stops_iteration` (cancel the invocation token mid-stream → second chunk never emitted; cancellation finalizes COMPLETED, deviation below) |
| `adapter_run_test.go` `TestRunDockerAgent_NewSessionUsesA2ASettings` | `tests::run_docker_agent_new_session_uses_a2a_settings` (stored-session asserts replace Go's recording store; fixed workspace root instead of cwd) |
| `adapter_run_test.go` `TestRunDockerAgent_RejectsNonA2ASessionCollision` (3 subtests: `run`, `""`, `acp`) | `tests::run_docker_agent_rejects_non_a2a_session_collision` (same 3 origins × 2 runs; unchanged stored session is the Rust proof of Go's "no UpdateSession") |
| `adapter_run_test.go` `TestRunDockerAgent_ExplicitSafety` (4 subtests) | `tests::run_docker_agent_explicit_safety` (same 4 policies; `tools_approved == (policy == Autonomous)`) |
| `adapter_run_test.go` `TestRunDockerAgent_ResumedSessionDoesNotExceedServerSafety` | `tests::run_docker_agent_resumed_session_does_not_exceed_server_safety` (existing Autonomous + server Balanced → Balanced) |
| `adapter_run_test.go` `TestRunDockerAgent_ResumedSaferSessionIsPreserved` | `tests::run_docker_agent_resumed_safer_session_is_preserved` (existing Strict + server Autonomous → Strict) |
| `adapter_run_test.go` `TestRunDockerAgent_ResumesExistingSession` | `tests::run_docker_agent_resumes_existing_session` (Go `assert.Same` pointer identity → kept title "Existing Title") |
| `adapter_run_test.go` `TestRunDockerAgent_RuntimeCreationError` | `tests::run_docker_agent_runtime_creation_error` (Go fails on the empty team; the merged port resolves the agent first, so a model-less agent reproduces the same `failed to create runtime` prefix) |
| `adapter_drain_test.go` `TestRunDockerAgent_EarlyStopCancelsAndDrainsRuntime` (2 subtests: consumer breaks, invocation ended) | `tests::run_docker_agent_early_stop_cancels_and_drains_runtime` (same 2 subcases via a real `StallingProvider`; Go's `stream.closed` ≙ Drop-set flag that `cancel_and_drain` awaits) |
| `adapter_drain_test.go` `TestRunDockerAgent_StopsBackgroundAgentsWhenTheRunEnds` | deferred — needs the builtin agent toolset (`run_background_agent`), not ported |

Extra (no Go counterpart): none — 16 mapped + 1 N/A + 1 deferred = 18 Go funcs; all 14
Go subcases (5 + 3 + 4 + 2) kept in-table.

Validation state: `cargo test -p ruagent-a2a` → **119 passed, 0 failed** (103 prior +
16 adapter); `cargo clippy -p ruagent-a2a --all-targets --no-deps -- -D warnings` → clean.

### Module 7 — `server` (slices 1–4: 20 Rust vs 6 Go funcs + 8 subcases mapped; 8 `server_invoke_test.go` funcs deferred; 7 extra)

| Go (`pkg/a2a/server.go`, `server_test.go`, `server_invoke_test.go`) | Rust (`crates/a2a/src/server.rs`) |
|---|---|
| `routableAddr` `TestRoutableAddr` `[::]:8080` → `localhost:8080` | `tests::routable_addr_ipv6_wildcard` |
| `TestRoutableAddr` `0.0.0.0:8080` → `localhost:8080` | `tests::routable_addr_ipv4_wildcard` |
| `TestRoutableAddr` `:8080` → `localhost:8080` | `tests::routable_addr_empty_host` |
| `TestRoutableAddr` `localhost:8080` unchanged | `tests::routable_addr_localhost_unchanged` |
| `TestRoutableAddr` `127.0.0.1:8080` unchanged | `tests::routable_addr_loopback_unchanged` |
| `TestRoutableAddr` `192.168.1.1:9090` unchanged | `tests::routable_addr_private_ip_unchanged` |
| `TestRoutableAddr` `my-host:8080` unchanged | `tests::routable_addr_hostname_unchanged` |
| `TestRoutableAddr` `not-a-host-port` unchanged (SplitHostPort error) | `tests::routable_addr_no_port_unchanged` |
| — (no Go counterpart) | extra: `tests::routable_addr_empty_string` (`""` → `""`) |
| — (no Go counterpart) | extra: `tests::routable_addr_ipv6_loopback_unchanged` (`[::1]:80` — bracketed but not wildcard) |
| `TestCorsMiddlewareConfigRejectsInvalidOrigin` | `tests::cors_middleware_config_rejects_invalid_origin` |
| `TestCorsMiddlewareConfigMixedLiteralAndPattern` (2 origins × preflight + actual) | `tests::cors_middleware_config_mixed_literal_and_pattern` (real `newServer` on a live server; preflight status 200 not Go's 204 — deviation below; Go asserts only the ACAO header on the actual POST `/invoke`) |
| `TestServerSecurity` (401 + `WWW-Authenticate: Bearer` on both endpoints, 200 with token, OPTIONS preflight + ACAO + Allow-Headers) | `tests::server_security_unauthenticated_and_preflight` (real `newServer` harness: Go `newTestTaskDeps`/`serveTeam` equivalents — test team, in-memory session store, SQLite task deps, `Resolved{}`-zero policy) |
| `bearerAuthMiddleware` OPTIONS skip when no CORS middleware configured | extra: `tests::options_skips_auth_without_cors_layer` (OPTIONS reaches routing, not 401: 405 like Echo, only POST `/invoke` is registered) |
| `newServer` agent-card build (`strings.TrimSuffix(filepath.Base(...), filepath.Ext(...))` name, description fallback, skill, capabilities, invoke URL) | extra: `tests::agent_card_name_is_file_stem` + `tests::agent_card_contents` + `tests::agent_card_advertises_tool_approval_extension` (Go covers the card only implicitly via `TestServerSecurity`'s 200) |
| `server_invoke_test.go` `TestServer_InFlightTaskFailedAfterRestart` (drives the whole server; calls `recoverInterruptedTasks` directly) | extra adaptation: `tests::recover_interrupted_tasks_fails_in_flight_and_notifies` (unit level: Working task + push config → reopen store → recover → task Failed with the restart reason + webhook got the failed-status event; Go's `waitPushState` ≙ `Sender::close` drain) |
| `server_test.go` `TestRun_RejectsAutonomousYAMLSafety` | `tests::run_rejects_autonomous_yaml_safety` (drives the real `run`: `OPENAI_API_KEY=DUMMY`, v15 `testdata/autonomous.yaml` via the legacy config-version registrar, error contains `--safety autonomous`) |
| `server_test.go` `TestRun_StopsOnContextCancel` | `tests::run_stops_on_context_cancel` (drives the real `run` on a bound `TcpListener`: serves `testdata/basic.yaml`, polls the card URL until 200, cancels the token, asserts `run` returns nil; Go's goroutine ≙ `spawn_local` in a `LocalSet` — `load_with_config`'s future is not `Send`, teamloader-internal) |
| `server_invoke_test.go` remaining 8 funcs (`TestServer_ToolPolicyOverInvoke`, `TestServer_RejectsNonA2AContextCollision`, `TestServer_PushNotificationDelivered`, `TestServer_PushConfigSurvivesRestart`, `TestRun_SecondServerOnSameSessionDBLeavesLiveTasks`, `TestServer_TaskStoreScopedToSessionDB`, `TestServer_CompletesBeforeBackgroundAgentCleanup` + `startLiveTask`/`serveA2A` harnesses) | deferred — the dispatch they drive landed (Module 8); not ported in this slice |

Deviations: Go's `net.SplitHostPort` is re-implemented as a private `split_host_port`
helper covering the documented shapes (`[ipv6]:port`, `host:port`, `:port`); missing port
or extra unbracketed colons → `None` → address returned unchanged, same as Go's error path.
`filepath.Base`/`filepath.Ext` are mirrored by a manual split on `/` (Unix-only port).
Go's `ctx` in `run`/`new_server` is the `CancellationToken` bounding the approval-registry
runtimes and the serve shutdown. `run` inlines Go's `serveteam.Load` (the package is not
ported as its own unit): source resolve + `load_with_config` + agent selection +
`servesafety::resolve`; `loaded.Stop` (tool-set disposal) has no counterpart until
toolsets land in `ruagent-teamloader`. Go's `loaderdefaults.Opts()` is reduced to the
provider registry (`ruagent-model`) + legacy config versions (`ruagent-config`) — the
toolset registry, expander, code mode, toon and deferred-tools defaults are pending with
the toolsets pipeline; `Cargo.toml` gains `ruagent-model` + `ruagent-config` for those two.
Go's defers (LIFO: approvals close, push drain, A2A store close, session store close,
`loaded.Stop`) run explicitly after the serve phase in the same order; the recover-error
path skips only the approvals close, like Go. `failAbandonedTask` omits Go's
`UpdateRequest.Event`/`PrevTask` (the Rust store never reads them — see Deviations) and
logs push-list/send failures instead of returning early (the task is already persisted).

Validation state: `cargo test -p ruagent-a2a` → **139 passed, 0 failed** (137 prior +
2 un-deferred: `run_rejects_autonomous_yaml_safety`, `run_stops_on_context_cancel`);
`cargo clippy -p ruagent-a2a --all-targets --no-deps -- -D warnings` → clean.

### Module 8 — `handler` + end-to-end approval flows (23 Rust vs 4 + 19 Go funcs + 10 subcases)

Go sources: a2a-go v2.6.0 `a2asrv/{handler,intercepted_handler,jsonrpc,agentexec}.go`,
`internal/taskexec/{local_manager,execution_handler,promise,subscription}.go`,
`internal/taskupdate/{manager,final}.go`, `internal/eventpipe/local.go`,
`a2aevent/event.go` → `crates/a2a/src/handler.rs` (module doc maps each). Tests:
`pkg/a2a/approval_test.go` (4 server flows + `startApprovalServer*`/`approvalTeam`/
`requireInputRequired`/`answerToolCall` harness) and `approval_flow_test.go` (19) →
`crates/a2a/src/approval_flow_test.rs` (`#[cfg(test)]` module), all on a live
`new_server` + axum listener driven by a JSON-RPC client.

| Go | Rust (`approval_flow_test.rs`) |
|---|---|
| `TestServer_ToolApproval_Approve` | `server_tool_approval_approve` |
| `TestServer_ToolApproval_Reject` | `server_tool_approval_reject` |
| `TestServer_ToolApproval_Cancel` | `server_tool_approval_cancel` |
| `TestServer_ToolApproval_DisabledDeniesInsteadOfParking` | `server_tool_approval_disabled_denies_instead_of_parking` |
| `TestServer_ToolApproval_OtherTaskInContextCannotTakeApproval` | `server_tool_approval_other_task_in_context_cannot_take_approval` |
| `TestServer_ToolApproval_LateReplyFailsWithoutModelCall` | `server_tool_approval_late_reply_fails_without_model_call` |
| `TestServer_ToolApproval_ExpiredApprovalFailsTask` | `server_tool_approval_expired_approval_fails_task` |
| `TestServer_ToolApproval_ShutdownFailsPausedTask` | `server_tool_approval_shutdown_fails_paused_task` |
| `TestServer_ToolApproval_ShutdownDuringPauseHandoff` (2 subcases) | `server_tool_approval_shutdown_during_pause_handoff` (same 2: before/after park; `ReleasedTaskStore`/`ReleasedPushSender` wrap the deps) |
| `TestServer_ToolApproval_CancelStopsApprovedTool` | `server_tool_approval_cancel_stops_approved_tool` |
| `TestServer_ToolApproval_ApproveInContextPersistsAcrossTurns` | `server_tool_approval_approve_in_context_persists_across_turns` |
| `TestServer_ToolApproval_ApproveIsOneShot` | `server_tool_approval_approve_is_one_shot` |
| `TestServer_ToolApproval_ApproveInContextScopesShellToCommand` (5 subcases) | `server_tool_approval_approve_in_context_scopes_shell_to_command` (same 5) |
| `TestServer_ToolApproval_TextBeforeApprovalIsKept` | `server_tool_approval_text_before_approval_is_kept` |
| `TestServer_ToolApproval_InvalidDecisionKeepsTaskWaiting` | `server_tool_approval_invalid_decision_keeps_task_waiting` |
| `TestServer_ToolApproval_Extension` (disabled + enabled) | `server_tool_approval_extension` (both subcases) |
| `TestServer_ToolApproval_MalformedArgsAreShown` | `server_tool_approval_malformed_args_are_shown` |
| `TestServer_ToolApproval_RawArgsNotCarriedToNextPause` | `server_tool_approval_raw_args_not_carried_to_next_pause` |
| `TestServer_ToolApproval_ApproveToolSurvivesRestart` | `server_tool_approval_approve_tool_survives_restart` |
| `TestServer_ToolApproval_CancelDuringPauseHandoff` (3 subcases) | `server_tool_approval_cancel_during_pause_handoff` (same 3: before park / after park / after publish) |
| `TestServer_ToolApproval_CancelAfterPublishReportsCanceled` (3 subcases) | `server_tool_approval_cancel_after_publish_reports_canceled` (same 3: closed pipe ×1, shared ×2, shared on closed pipe ×2) |
| `TestServer_ToolApproval_NullPartKeepsTaskWaiting` | `server_tool_approval_null_part_keeps_task_waiting` |
| `TestServer_ToolApproval_UnscopableCommandLeavesNoToolGrant` | `server_tool_approval_unscopable_command_leaves_no_tool_grant` |

Supporting changes:
- `approval.rs`: `track` relays through a one-slot channel and stays live until the last
  event is taken (Go's unbuffered relay blocks on an unread event, which keeps shutdown
  waiting for a pause still being handed off — `ShutdownDuringPauseHandoff` depends on
  it); `PausedRun.events` is the resulting `EventStream`. A disabled registry relays too,
  uncounted. `#[cfg(test)]` accessors stand in for Go tests reading `reg.settled`,
  `reg.idle`, `reg.done`, `reg.cancelCalls`, `reg.canceled`.
- `executor_wrapper.rs` / `adapter.rs`: `cleanup` takes `Option<SendMessageResult>` (Go's
  nil result when the execution or cancel failed).
- `server.rs`: `TaskDeps` holds `Arc<dyn TaskStoreBackend>` / `Arc<dyn PushSenderBackend>`
  (tests wrap them, as Go embeds the interfaces); the task-store authenticator accepts the
  anonymous user `""` (Go's unauthenticated `a2asrv.User`), only a missing call context is
  unauthenticated; `failAbandonedTask` builds an anonymous call context like Go.
- `crates/runtime/src/session/store.rs`: the SQLite store now persists
  `Session.permissions` (Go migration 010 column `permissions TEXT DEFAULT ''`,
  `sessionPersistedFieldsOf` / `loadSession`); approve-in-context grants depend on it.
  Ported Go `TestStorePermissions`, `TestStorePermissions_NilPermissions`,
  `TestUpdateSession_Permissions` (run against both stores).

Deviations: the handler ports only what `pkg/a2a` exercises (blocking `SendMessage`,
`GetTask`, `ListTasks`, `CancelTask`, push-config methods); streaming, resubscribe, the
distributed manager, limiter, inactivity watcher and extended card answer
MethodNotFound. One subscriber per execution (no event-queue fan-out). Push sends are
fire-and-forget, so Go's push-error → failed-task path has no trigger. Go's `a2aclient`
is a minimal JSON-RPC test client; hooks block via `block_in_place` on multi-thread test
runtimes.

## Deviations

- **CORS preflight answers 200, not 204**: tower-http's `CorsLayer` responds to every
  OPTIONS preflight with `200` + the CORS headers (Echo answers `204`). Both are success
  statuses for a preflight; the ported tests assert `StatusCode::OK` where Go asserts
  `http.StatusNoContent`.
- **`newServer` instrumentation**: Go's request logger + otelhttp instrumentation have no
  counterpart (the tracing subscriber covers them). Routes and middleware order match Go
  (CORS outermost, bearer inside — Echo `e.Use` order).
- **`Access-Control-Allow-Headers` is lower-cased**: Go configures `"Authorization"`,
  `"Content-Type"`, `"Accept"` and `a2a.SvcParamExtensions` (`"A2A-Extensions"`) and Echo
  echoes them with the configured casing; the `http` crate stores `HeaderName` lower-cased,
  so tower-http emits `authorization, content-type, accept, a2a-extensions`. Header-name
  matching is case-insensitive (Fetch / RFC 7230), so browser behavior is equal; the
  ported test asserts the lower-cased substrings where Go asserts
  `Contains("Authorization")` / `Contains("A2A-Extensions")`.
- **No ADK in Rust**: docker-agent's adapter speaks `google/adk-go` events. The Rust
  `adapter`/`executor` abstraction produces A2A events directly from the ruagent runtime
  event stream (pumpEvents mapping: Module 6 ledger + adapter deviations below).
- **`gourl.rs` instead of the `url` crate for validation**: the `url` crate is WHATWG-based
  and diverges from Go `net/url` on inputs the ported validators must classify identically:
  `https:///cb` (crate host `cb`, Go `""` → missing-host error), `https://a.example.com`
  (crate path `"/"`, Go `""` → valid bare origin), `https://hook.example/%zz?sig=leak`
  (crate accepts, Go rejects `invalid URL escape`), `not a url` (crate errors, Go parses as
  relative reference with empty scheme). `gourl.rs` reimplements only the parse subset the
  validators need; `validateConfig` and `validateOrigin` consume it.
- **Windows files N/A**: `a2astore/lock_windows.go` + `private_windows.go` (LockFileEx /
  Windows ACLs) are not ported; Unix behavior only, marked in `a2astore` doc comments.
- **rusqlite is synchronous**: Go's `context.Context` cancellation has no rusqlite
  equivalent; store methods take no ctx (documented per-method). Blocking calls are short
  (local SQLite); the async server layer will call them via `spawn_blocking` where needed.
- **uuid 1.30 quirks**: `now_v4` does not exist (use `new_v4`); UUIDv7 = `now_v7`
  (`Version::SortRand`), v4 = `new_v4` (`Version::Random`). Task/push IDs generated as
  UUIDv7 strings when empty, matching Go `a2astore` behavior.
- **`UpdateRequest` without Event/PrevTask**: rusqlite `RETURNING version` covers the Go
  `(prev=0 OR version=prev)` optimistic-concurrency path; the SDK's event/notification
  fields are handled by the `server` layer when it lands.
- **TaskStatusUpdateEvent has no `final` field**: a2a-go v2.6.0's struct doesn't carry one
  (docker-agent's `isFinalStatus` is local logic); Rust mirrors the SDK exactly.
- **SecurityRequirements / SecuritySchemes** kept as raw `Value` pass-through (SDK tests for
  those types exercise marshaling we don't otherwise mirror).
- **pushsender: manual redirect loop** (`reqwest::redirect::Policy::none()` + explicit loop):
  reqwest's `Policy::custom` cannot see the status/method pair the way Go's `checkRedirect`
  does, and 301/302/303 must fail (`MethodRedirect`) rather than silently deliver the
  bodiless GET Go's `redirectBehavior` would replay. The loop reproduces
  `redirectBehavior` + `checkRedirect` ordering exactly: hop budget → same-origin →
  body-dropping. Go's `http.Client.Timeout` covers the whole chain, so the timeout wraps
  the loop, not each hop.
- **pushsender: `guardDial` has no reqwest equivalent** (Go runs it at dial time via
  `net.Dialer.Control`): IP-literal hosts are checked per request hop; hostnames go
  through `GuardResolver` (a `reqwest::dns::Resolve` filtering blocked answers, error
  carrying a marker `classify_reqwest` maps back to `BlockedTarget`). Covers DNS rebinding
  and redirect hops like Go. Guarded mode also sets `.no_proxy()` (Go `transport.Proxy = nil`);
  open mode honors the `proxy` hook else env proxies (reqwest `system-proxy` feature ≙
  Go `http.ProxyFromEnvironment`).
- **pushsender: `*slog.Logger` → `PushLogger` seam** (default: `tracing`), so tests capture
  log text without a global handler; message strings mirror Go's slog `key=value` fields.
- **pushsender: `Close(ctx)` → `close(timeout)`**: Rust has no context-cancellation value;
  the timeout plays the role of the caller's deadline, then the cancellation token aborts
  in-flight deliveries (Go cancels `baseCtx` and waits for `wg`).
- **pushsender: TLS-redirector test subcase** (Go `https` → `http` cross-origin) cannot run
  against reqwest+rustls without shipping a test certificate, so the scheme mismatch is
  pinned by a direct `same_origin` unit assertion instead of a live server.
- **pushsender: `fe80::1%eth0`** (Go `netip` zone): std `IpAddr` parsing rejects zones, so
  the test strips `%zone` before parsing; the zone never affects classification (Go
  `Unmap`s and drops it too).
- **pushsender: transport knobs** (`TLSHandshakeTimeout`, `ExpectContinueTimeout`,
  `ForceAttemptHTTP2`, idle-conn pool sizes) have no reqwest equivalents and stay at
  library defaults; every response body is drained up to `maxResponseDrain` (64 KiB) on
  every hop (Go drains the final response only — intermediate redirect bodies are net/http
  internals), which also keeps connections reusable.
- **pushsender: reqwest dependency** added to `crates/a2a/Cargo.toml`
  (`default-features = false`, features `rustls-tls, stream, http2, system-proxy` — the
  platform crate's set minus `json`, plus `system-proxy` for env-proxy parity). Not in the
  module's original approved dependency list; flagged to the manager.

- **approval: `runContext` → `CancellationToken` tree**: Go's `context.WithoutCancel` +
  `AfterFunc` becomes a token tree (run token = child of the server token), so the run
  survives the invocation that parked it and dies with the server. Rust tokens carry no
  context values, so Go's trace/baggage propagation has no counterpart (the test keeps the
  lifetime assertions).
- **approval: nil-part guard lives at the wire layer**: a2a-go decodes a JSON `null` part
  as a nil `*Part` and `validateReply` rejects it; the Rust `Part` codec rejects null parts
  at decode time, so the subcase is pinned with a wire-layer assertion inside
  `validate_reply_cases` instead.
- **approval: direct DataPart inspection instead of the ADK converter**: Go runs every
  reply part through `adka2a.ToGenAIParts` before searching; this port scans convertibility
  (`parts_convertible` mirrors the converter's error cases — empty text, undecodable
  `function_response` payload) and decodes DataParts directly. The converter is a 1:1
  reshape of `{id, name, response}`. `inputRequiredEvent` (ADK-shaped) is not ported: the
  adapter produces the INPUT_REQUIRED status update directly (lands with `adapter`).
- **approval: resume ticket + task info passed explicitly**: Go plumbs them through context
  values (`withResume`/`withTaskInfo`); `ResumeTicket` travels as an argument (task info
  already has its `ctx::Ctxt` slot).
- **approval: `PausedRun` field set**: keeps Go's `user` as `Option<String>` (task-store
  owner the abandon handler restores; Go `*a2asrv.User` ≙ `Ctxt::call_user`), omits
  `spanCtx` (span correlation goes through the tracing subscriber) and `reg` (every registry
  operation takes the registry explicitly — no back-reference).
- **approval: `track` relay breaks on send error**: Go's relay writes to an unbuffered
  channel forever and leaks (plus hangs `close`) if the consumer stops reading; this port's
  relay task exits when the consumer is gone (dropping its sender), so `close` never waits
  on a dead consumer.
- **approval: disabled registry is a valid inert instance**: Go's nil-receiver checks
  collapse into the `enabled` flag — `track` passes the stream through, `close_runtime`
  closes inline, `mark_canceling`/`begin_cancel_call` are no-ops, `close` returns at once
  (`done` pre-cancelled, `live`/`settling` zero). `park` has no Go guard either (callers
  only park when approval is active).
- **approval: `validate_reply` returns `Result<(), A2aError>`** with a scoped
  `clippy::result_large_err` allow: `A2aError` is the crate's standard protocol error and
  the `server` module will return it from every handler; boxing at the boundary would churn
  all call sites for no gain.

- **executor_wrapper: no ADK executor** — Go wraps `adka2a.Executor` (ADK SDK); Rust has no
  ADK counterpart. `AgentExecutor` is the seam trait, merging Go's `a2asrv.AgentExecutor` +
  `a2asrv.AgentExecutionCleaner` (this port has a single executor chain — adapter → wrapper
  → server — so Go's optional-cleaner detection has no consumer). The `adapter` module
  implements it over the ruagent runtime; `ExecutorWrapper` holds an `Arc<dyn AgentExecutor>`
  and implements the trait itself (Go's interface assertions ≙ the impl).
- **executor_wrapper: emit closures instead of iterators** — Go's `Execute`/`Cancel` return
  `iter.Seq2[Event, error]`; Rust passes `&mut Emit` (`dyn FnMut(Result<StreamResponse,
  A2aError>) -> bool + Send`, mirroring Go's `yield` bool — `false` = consumer stopped). An
  `Err` item is Go's `(nil, err)` yield. Each layer wraps the layer below's emit in its own
  closure (fix / gating / hooks), exactly like Go's iterator chain.
- **executor_wrapper: ctx plumbing → explicit fields** — Go's `withTaskInfo`/`withResume`
  context values become `Execution` fields (`exec_ctx`, `cancel` token ≙ Go's ctx
  cancellation, `resume` ticket); `ExecutorContext` implements `TaskInfoProvider` (Go has
  the assertion). `RelatedTasks`/`ServiceParams` are omitted (no `pkg/a2a` consumer reads
  them; the `server` module adds them back if the a2asrv handler port needs them); `User`
  (`*a2asrv.User`) narrows to the caller name (crate convention: `Ctxt::call_user`,
  `PausedRun::user`).
- **executor_wrapper: `fixArtifactEvents` is structurally a no-op** — Go replaces nil
  `Parts` with an empty slice; Rust's `Vec<Part>` cannot be nil and the wire layer rejects
  null parts, so `fix_artifact_item` has nothing to replace. The wire shape it defended
  (`"parts":[]` always emitted) lives in `types.rs`' serde attributes and the ported tests.
  Go's `slices.Contains(parts, nil)` guard in `takeResume` is unreachable for the same
  reason (same documented pattern as `validate_reply`'s null-part subcase).
- **executor_wrapper: abandoned executions** — dropping the `execute` future without
  signalling skips the unused-ticket drain (Go's defer never runs either when the goroutine
  is killed); the registry's expiry sweep (`ApprovalRegistry::evict_expired`) is the safety
  net.

- **adapter: emits the full A2A wire lifecycle itself** — Go splits the work: `adapter.go`
  pumps ADK events and `adka2a` converts them to wire events. Rust has no ADK, so
  `DockerAgentAdapter::run_docker_agent` emits the whole sequence from the runtime event
  stream: WORKING → per-chunk partial artifact updates (ephemeral id, `append=false`,
  `adk_partial=true` on event+artifact+part) → final text on a separate response id →
  partial reset (empty DataPart, `last_chunk=true`) before every terminal status →
  COMPLETED / FAILED / INPUT_REQUIRED. Consequence: the same run yields more wire events
  than Go's ADK loop (a 2-chunk run = 5 wire events vs 3 ADK events); the tests pin the
  wire sequence, not the ADK one.
- **adapter: invocation metadata omitted on the wire** — Go's `adka2a` stamps invocation
  metadata (invocation id etc.) onto every event; the merged port's `ExecutorContext` has
  no invocation-id slot (the server slice owns the wire envelope), so events carry only
  task/context ids.
- **adapter: cancellation finalizes COMPLETED** — Go's ADK pump simply stops when the
  invocation ends (no terminal event from the adapter itself). The merged port keeps
  finalization: after cancel-and-drain it emits the partial reset + COMPLETED (pinned by
  the `ended_invocation` test and the drain subcases).
- **adapter: INPUT_REQUIRED handoff deferred** — the adapter emits the INPUT_REQUIRED
  status update when the approval registry parks a run, but the park/resume-ticket flow
  (Go's `HandleInputRequired` path) is verified end-to-end in the server slice.
- **adapter: stored-session asserts replace the recording store** — Go's `recordingStore`
  counted `UpdateSession` calls because Go's in-memory store skipped `NonInteractive`; the
  Rust `InMemorySessionStore` persists `non_interactive`/`tools_approved`/`working_dir`/
  `safety_policy` via serde, so tests assert the stored session after the run. Go's
  `assert.Same` (resumed, not recreated) ≙ the kept title.
- **adapter: runtime-creation error reproduced with a model-less agent** — Go leaves the
  agent out of the team so `runtime.New` fails on the empty team; the merged port resolves
  the agent from the team first, so the test uses an agent without a model
  (`LocalRuntime::build` → "agent root has no valid model") behind the identical
  `failed to create runtime` prefix.
- **adapter: drain tests use a real `Provider`** — Go's `stallingProvider` hands out a
  stream parked on `ctx.Done()`; the Rust `StallingProvider` implements the crate's
  `Provider` trait and parks on the model-call context's cancellation token. Go's
  `stream.closed` ≙ a Drop-set flag that `cancel_and_drain` awaits before the adapter
  returns.
- **adapter: team built manually** — `teamloader::load` is pending (seam: `TeamSource`,
  qw-a1); tests construct `Team::new(vec![agent])` directly.

## Seams (upstream APIs pending — notices sent)

- `seam::TeamSource` — `teamloader::load` (qw-a1); a2a depends on the trait, not the impl.
- `seam::SessionStoreExt::get_session_by_origin` — **landed on main** (`77fbf71`, qw-d1):
  empty id → "session ID cannot be empty"; unknown id OR origin mismatch →
  "session not found: <id>". `seam::is_session_not_found` keys off that text; adapter will
  wire the real store when it lands.
- ~~`seam::HttpSec`~~ — **resolved**: qw-c3 landed `ruagent_support::httpsec`
  (`f0fcc87`). The provisional `HttpSec` trait, `FallbackHttpSec`, local
  `OriginMatcher`/`validate_origin`/`subtle` are removed from `seam.rs`,
  replaced by `pub use ruagent_support::httpsec` (one import path for server
  wiring). The 3 provisional `seam::tests::fallback_*` go with it — Go
  `TestParseOrigins`/`TestBearerAuth` coverage lives in
  `crates/support/src/httpsec` (14+5 cases 1:1 + edge tables). `regex` is
  dropped from `crates/a2a/Cargo.toml` (no remaining users in the crate).
