LOGIC: 233/233 applicable Go funcs = 100% (pkg/agui + pkg/jsonpatch, 13 source files; 235 total). By-design N/A, excluded (2): `errFlusher` (echo/otelhttp writer unwrapping; axum surfaces write errors directly), `routeHandler`'s `otelhttp` wrapping (no OTel SDK). `handleRun` now passes `WithResponseCacheBypass` (`RunSetup.response_cache_bypass` → `LocalRuntimeBuilder::with_response_cache_bypass`, fed by `PerRunContext::bypasses_cache`) and sets `Session.continues_turn` for answer-only runs; `WithModelsDevFallback(embedded.Snapshot)` is the Rust runtime's default (no store → embedded snapshot), and `WithTracer` has no runtime option (the Rust runtime has no OTel tracer seam).
# Port ledger: `pkg/agui` → `crates/serve/src/agui`

Port of docker-agent `pkg/agui` (the AG-UI protocol server) plus its
`pkg/jsonpatch` dependency into `ruagent-serve`.

## Ground rules

- Reference (read-only): `../docker-agent/pkg/agui/`, `../docker-agent/pkg/jsonpatch/`.
- Wire fidelity: Go JSON field names, AG-UI event discriminators, SSE framing
  and terminal-event semantics are preserved exactly.
- Tests: in-memory, no real network or model providers; Go test cases are
  ported 1:1 (function-level when the Go test is server-level and the
  aggregator/validator logic is what it checks).
- Every Go `func Test` (and table subcase) of a ported file must have a 1:1
  matching Rust test here, or an explicit deferral reason (coordinator gate).
- Validation: `cargo test -p ruagent-serve`,
  `cargo clippy -p ruagent-serve --all-targets`.

## Module status

| Rust module | Go source | Status |
|---|---|---|
| `jsonpatch` | `pkg/jsonpatch/{value,patch}.go` | **done** (9/9 tests) |
| `events` | ag-ui Go SDK `pkg/core/events/{token_usage,state_events}.go` | **done** (16 tests; more SDK types arrive with server) |
| `version` | `agui/version.go` | **done** (3 tests; the server half of `TestVersion_EveryRunStartedDeclaresIt` deferred → `server.rs`) |
| `usage` | `agui/usage.go` | **done** (4 tests; terminal-events half in `translator.rs`; server halves deferred → `server.rs`) |
| `transforms` | `pkg/runtime/transforms.go` (seam) | **done** (seam; no direct Go tests) |
| `context` | `agui/context.go` | **done at unit level** (5 tests; server halves deferred) |
| `content` | `agui/content.go` | **done** (22 tests; no Go test file covers it directly — `attachments_test.go` is server-level, mapped below) |
| `input` | `agui/input.go` | **partial** — `ResumeEntry` (+`ElicitationAnswer` decode) done; full input decoding in progress |
| `elicitationform` | `pkg/elicitationform/form.go` | **done** (19 tests over Go's 6 test funcs; `jsonschema` not in the lockfile, hand-rolled validator per mgr-f) |
| `frontend_tools` | `agui/frontend_tools.go` | **done at unit level** (10 tests; session-record half; server methods + `matchToolResults` deferred) |
| `state` | `agui/state.go` | **done at unit level** (36 tests; server halves deferred) |
| `approval` | `agui/approval.go` | **done at unit level** (8 tests; registry/server halves deferred) |
| `elicitation` | `agui/elicitation.go` | **done at unit level** (11 tests; server sinks deferred) |
| `translator` | `agui/translator.go` | **done** (13 tests: 12/12 `translator_test.go` + the terminal-events half of `TestTranslator_UsageOnTerminalEvents`; `validateSequence` deferred — no Rust SDK) |
| `sse` | ag-ui Go SDK `pkg/encoding/sse/writer.go` | **done** (12 tests; docker-agent uses only `NewSSEWriter`/`WithLogger`/`WriteEvent`) |
| `server` | `agui/server.go` | **done** — `handleRun`/`resolveSession` (stored-thread retries via `nextPrompt`/`freshMessages`/batches, `hideRejectedPrompts`, `movePromptToEnd`, `checkMedia`, frontend tools + tool results via `matchToolResults`/`storeAnswers`/`trackCalls`), `resumeRun` (`noPendingInterrupt`, `checkNoNewMessage`, grant persistence, state/context reset), abandoned interrupts (`writeAbandoned`), interrupt hold window, runtime transforms (pause gate, context, state) through `transforms::into_runtime`, CORS patterns + loopback Host guard |
| `server/test_helpers` | `agui/helpers_test.go` | **ported, unregistered** — server-independent scripted provider, stream builders, wire/SSE helpers and renderer; waits for `server.rs` before a `mod` line |

## Test ledger

### `jsonpatch` — Go `pkg/jsonpatch/patch_test.go` (9 tests, no subcases)

| Go test | Rust test |
|---|---|
| `TestClientAgreement` | `agui::jsonpatch::tests::client_agreement` |
| `TestKeyOrderAndNumbers` | `agui::jsonpatch::tests::key_order_and_numbers` |
| `TestNonObjectDocuments` | `agui::jsonpatch::tests::non_object_documents` |
| `TestApplyIsAtomic` | `agui::jsonpatch::tests::apply_is_atomic` |
| `TestApplyLimit` | `agui::jsonpatch::tests::apply_limit_test` |
| `TestApplyErrors` | `agui::jsonpatch::tests::apply_errors` |
| `TestParseOperations` | `agui::jsonpatch::tests::parse_operations_test` |
| `TestDecode` | `agui::jsonpatch::tests::decode_test` |
| `TestEqual` | `agui::jsonpatch::tests::equal_test` |

Conformance fixtures: `crates/serve/src/agui/testdata/{cases,client}.json`
(copied from `pkg/jsonpatch/testdata/`, `include_str!`). `TestClientAgreement`
verifies `apply_inner`'s tracked size equals `encode(out).len()` exactly for
every fixture.

### `events` — ag-ui Go SDK `events/token_usage.go` + `events/state_events.go` + the SDK event set

No `docker-agent` `*_test.go` covers the SDK types directly; the Rust tests
derive from the SDK's struct tags, `Validate()` and the Go SDK
constructor defaults (`~/go/pkg/mod/github.com/ag-ui-protocol/ag-ui/sdks/community/go`):

| Rust test | Covers |
|---|---|
| `agui::events::tests::token_usage_json_names_and_omits` | camelCase wire names, `omitempty` shape, round-trip |
| `agui::events::tests::token_usage_validate_refuses_negative` | SDK `Validate()` negative refusal |
| `agui::events::tests::interrupt_wire_camel_case_and_omits_empty` | `types.Interrupt` wire shape: camelCase, `omitempty` incl. the empty metadata map (SDK `core/types`) |
| `agui::events::tests::state_snapshot_event_wire` | `StateSnapshotEvent` wire (raw snapshot text kept exact) |
| `agui::events::tests::state_delta_event_wire_omits_unset_fields` | `StateDeltaEvent` wire + `omitempty` |
| `agui::events::tests::event_enum_serializes_variants_untagged` | `Event` untagged enum: every variant's `type` discriminator |
| `agui::events::tests::state_delta_event_validate_refuses_invalid` | SDK `StateDeltaEvent.Validate()` |
| `agui::events::tests::json_patch_operation_round_trip` | `JsonPatchOperation` wire + round-trip |
| `agui::events::tests::run_event_wires` | RUN_STARTED/RUN_FINISHED wire (incl. the version-wrapped `RunStarted`) |
| `agui::events::tests::run_error_wire_omits_an_absent_code_and_run_id` | RUN_ERROR `omitempty` |
| `agui::events::tests::custom_event_always_carries_a_value` | CUSTOM `value` presence |
| `agui::events::tests::text_message_event_wires` | TEXT_MESSAGE_START/CONTENT/END wire |
| `agui::events::tests::reasoning_event_wires` | REASONING_* wire |
| `agui::events::tests::tool_call_event_wires` | TOOL_CALL_START/ARGS/END/RESULT wire (RESULT hardcodes `role: "tool"`, per the Go SDK constructor) |
| `agui::events::tests::step_event_wires` | STEP_STARTED/FINISHED wire |
| `agui::events::tests::event_enum_round_trips_untagged` | `Event` round-trip through the untagged enum |

### `version` — Go `agui/version.go`, tests in `conformance_test.go`

| Go test | Rust test |
|---|---|
| `TestVersion_InputDeclaration` | `agui::version::tests::input_declaration` (function-level) |
| `TestVersion_LongDeclarationIsCut` | `agui::version::tests::long_declaration_is_cut` |
| `TestVersion_EveryRunStartedDeclaresIt` | wire half: `agui::version::tests::run_started_carries_the_declaration` (the `run_started_event()` wrapper carries `protocolVersion`, field order last, as Go's embedded-then-own marshaling); server half (new/resume/abandoned runs all declare it) **deferred** → `server.rs` |

### `usage` — Go `agui/usage.go`, tests in `conformance_test.go`

| Go test | Rust test |
|---|---|
| `TestTranslator_UsageOnTerminalEvents` | summing half: `agui::usage::tests::terminal_sum_per_provider_and_model` (incl. sub-agent, snapshot-only and evaluator events); terminal-events half: `agui::translator::tests::usage_on_terminal_events` (RUN_FINISHED/RUN_ERROR/cancelled carry the usage; no response sends no `usage` key) |
| `TestTranslator_UsageNeverNegative` | `agui::usage::tests::never_negative` (clamp + SDK `validate()`) |
| `TestTranslator_UsageOmitsUnreportedCounts` | `agui::usage::tests::omits_unreported_counts` (the JSON shapes, incl. no-entry); runtime wire half **deferred** → `server.rs` |
| `TestUsage_Compaction` | `agui::usage::tests::compaction_and_evaluation_counted` (compaction/evaluator summing); server half **deferred** → `server.rs` |
| `TestUsage_SubAgentsAndResume` | **deferred** → `server.rs` (sub-agent summing already covered by `terminal_sum_per_provider_and_model`) |
| `TestUsage_OnRunError` | **deferred** → `server.rs` |
| `TestUsage_ServerFallbackHops` | **blocked** — needs `MessageUsage.Attempts` (absent from the Rust runtime; see deviations) + the anthropic test server |

### `transforms` — seam over `pkg/runtime/transforms.go`

`MessageTransform` is a runtime-private contract with no `docker-agent` unit
tests of its own (its behaviour is tested through `state`/`approval`/`context`
tests, mapped below). The Rust seam (`TransformInput`, `MessageTransform`,
`SharedTransform`) exists because the Rust runtime has not ported the
transform chain yet (deviation in `crates/runtime/src/runtime/fallback.rs`).

### `context` — Go `agui/context.go`, tests in `conformance_test.go` + `server_test.go`

| Go test | Rust test |
|---|---|
| `TestContext_Bounds` | `agui::context::tests::bounds` (function-level: count, entry size, total, escaped-bytes counting) |
| `server_test.go` "mistyped context" case | `agui::context::tests::shape_refusals` (null/object/string, non-object entries, non-string fields, unknown props ignored) |
| — (derived) | `agui::context::tests::marshal_matches_go_escaping` (Go `json.Marshal` HTML + U+2028/29 escaping, verified against a Go run) |
| `TestContext_RedactedFromRequestLogs` | transform half covered by `agui::context::tests::transform_shows_context_once` (single closing tag, escaped value, other sessions); `attachment.RedactPayloads` half **blocked** — `pkg/attachment` not ported |
| `TestContext_NotInNativeCompaction` | compaction-skip half covered by `transform_shows_context_once`; server half **deferred** → `server.rs` |
| `TestContext_ReplacedOnResume` | unit half covered by `agui::context::tests::resume_replaces_and_cache_bypasses`; server half **deferred** |
| `TestContext_BypassesResponseCache` | unit half (`bypass_cache`) covered by `resume_replaces_and_cache_bypasses`; server half: `handleRun` now installs the bypass (`RunSetup.response_cache_bypass`); E2E test not added (no-new-tests rule) |
| `TestContext_ShownOnEveryCallNotStored` | transform half covered by `transform_shows_context_once` (after instructions, unstored, escaped); sub-agent/server halves **deferred** |
| `TestContext_NotInStoredProviderState` | **deferred** — needs the anthropic test server and provider request-state replay |
| `TestContext_NotGivenToHarness` | **deferred** — needs the harness driver infrastructure |
| `TestContext_NotLogged` | **deferred** → `server.rs` (log capture) |

### `state` — Go `agui/state.go`, tests in `agui/state_test.go` (27 tests)

`TestStateTools_InvalidArguments` is a 23-subcase table; each subcase is a
Rust test named after it (`agui::state::tests::<subcase>`).

| Go test | Rust test |
|---|---|
| `TestStateTools_InvalidArguments` (23 subcases) | 23 × `agui::state::tests::{update_not_json, update_not_an_object, update_no_patch, update_empty_patch, update_patch_object, update_null_operation, update_unknown_op, update_missing_value, update_bad_pointer, update_missing_from, update_prototype, update_oversize_result, update_no_state, set_oversize_state, set_not_json, set_not_object, update_bad_move, update_failed_test, update_index_past_end, update_remove_root, update_stringified_junk, update_too_many, update_oversize_step}` |
| `TestStateTools_StringifiedPatch` | `agui::state::tests::state_tools_stringified_patch` |
| `TestSharedState_ResetRebasesUnstreamedChanges` | `agui::state::tests::shared_state_reset_rebases_unstreamed_changes` (full port, incl. the dropped-notice transform half) |
| `TestSharedState_DroppedNoticeEnds` | `agui::state::tests::shared_state_dropped_notice_ends` (full port) |
| `TestSharedState_UnsetStateStartsWithASnapshot` | `agui::state::tests::shared_state_unset_state_starts_with_a_snapshot` (full port) |
| `TestState_SetStreamsSnapshot` | state half: `agui::state::tests::state_set_streams_snapshot` (snapshot text, key order, event wire); SSE framing half **deferred** → `server.rs` |
| `TestState_UpdateStreamsDeltaBeforeResult` | state half: `agui::state::tests::state_update_streams_delta`; SSE/ordering + stored-history halves **deferred** → `server.rs` |
| `TestState_SetNullMeansEmpty` | state half: `agui::state::tests::state_set_null_means_empty`; SSE half **deferred** |
| `TestState_SnapshotFallback` | state half: `agui::state::tests::state_snapshot_fallback` (null value, root replace, delta); SSE half **deferred** |
| `TestState_NonObjectStates` | `agui::state::tests::state_non_object_states` (state half; the shown-to-model half **deferred** → `server.rs`) |
| `TestState_NumbersAndKeyOrderRoundTrip` | state half: `agui::state::tests::state_numbers_and_key_order_round_trip` (exact number text through patch + delta); raw-SSE half **deferred** |
| `TestState_PatchThatDoesNotApplyChangesNothing` | tool half: `agui::state::tests::state_patch_that_does_not_apply_changes_nothing`; SSE half **deferred** |
| `TestState_SeveralStateCallsInOneTurnFail` | tool half: `agui::state::tests::state_several_state_calls_in_one_turn_fail` (one-state-call refusal, nothing applied); SSE half **deferred** |
| `TestState_AbsentOrNullStateIsEmpty` | **deferred** → `server.rs` (input-state decoding; the unset-snapshot mechanics are covered by `shared_state_unset_state_starts_with_a_snapshot`) |
| `TestSharedState_UnwrittenChangesStreamAgain` | **deferred** → `translator.rs` (needs `translator.interrupt`/`delivered`) |
| `TestState_UpdateStreamsDeltaBeforeResult` stored-history half, `TestState_DisabledIgnoresStateWithAWarning`, `TestState_DisabledAcceptsAnOversizeState`, `TestState_OversizeInputIsRefused`, `TestState_ReusedCallIDs`, `TestState_ResumeReplacesTheParkedState`, `TestState_NotGivenToSubAgents`, `TestState_NameCollisions`, `TestState_NoValueInLogs`, `TestState_SDKClientConsumesStateEvents`, `TestState_RedactedFromRequestLogs`, `TestState_ResumeWithoutStateStartsFromEmpty`, `TestState_NameCheckToleratesListingFailure`, `TestState_NameCheckKeepsRegularToolsWhenACatalogFails`, `TestState_FailedFlushKeepsTheChange` | **deferred** → `server.rs` / `translator.rs` (server-level: SSE framing, RunOptions, resume flows, sub-agent isolation, name checks, log redaction — the redaction half also needs `pkg/attachment`, qw-d3; `TestState_SDKClientConsumesStateEvents` needs the Node SDK client, see deviations) |
| `TestStateTools_OpenAISchemaTakesAnyJSON` (`state_schema_test.go`) | **deferred** — needs the OpenAI client's strict-schema conversion against an httptest server and `jsonschema-go`'s resolver; the schema shape itself is fixed by the port (`set_state_schema`/`update_state_schema` mirror the Go maps, keys in Go's marshaling order) |

Wire types for the state events (`StateSnapshotEvent`, `StateDeltaEvent`,
`JsonPatchOperation`, `Event`) live in `agui/events.rs` with SDK-derived
tests (`state_snapshot_event_wire`,
`state_delta_event_wire_omits_unset_fields`,
`event_enum_serializes_variants_untagged`,
`state_delta_event_validate_refuses_invalid`,
`json_patch_operation_round_trip`); no `docker-agent` test file covers the
SDK types directly.

### `elicitationform` — Go `pkg/elicitationform/form_test.go` (6 tests → 19)

`TestParse` and `TestValidate` are tables; each subcase is a Rust test.
The validator is hand-rolled (`regex` crate) because `jsonschema-go` has no
Rust counterpart in the lockfile (verified against jsonschema-go v0.4.3:
format is annotation-only, `integer` accepts int or float with fract()==0,
`minLength`/`maxLength` count code points).

| Go test | Rust tests |
|---|---|
| `TestParse` | 8 × `agui::elicitationform::tests::{parse_accepts_the_profile, parse_not_an_object, parse_no_properties, parse_nested_object, parse_credential_field, parse_credential_title, parse_unknown_keyword, parse_oversized}` |
| `TestValidate` | 6 × `agui::elicitationform::tests::{validate_accepts_full_and_minimal_answers, validate_missing_required, validate_wrong_type, validate_below_minimum, validate_undeclared_field, validate_oversized}` |
| `TestValidURL` | `valid_url_accepts_http_and_https`, `valid_url_rejects` |
| `TestOAuthFlow` | `oauth_flow_detects_oauth_metadata` |
| `TestCredentialField` | `credential_field_matches_credential_names` |
| `TestSafeNumbers` | `safe_numbers_round_trips` |

### `elicitation` — Go `agui/elicitation_test.go` (23 tests → 11 + deferrals)

The Go tests are server-level (a parked run, SSE frames, resume flow); the
Rust tests cover the unit mechanics they run through. Server halves are
deferred to `server.rs` (parkedRun/sinks/eviction), as noted.

| Go test | Rust test / deferral |
|---|---|
| `TestElicitation_FormAnswered` | interrupt half: `interrupt_advertises_the_form_schema` (reason, metadata mode, `expiresAt`, responseSchema `allOf` if/then); SSE/resume half **deferred** → `server.rs` |
| `TestElicitation_DeclinedAndCancelled` | mapping half: `result_maps_answers_to_mcp_results` (decline/cancel/accept); server half **deferred** |
| `TestElicitation_URLMode` | pending half: `new_pending_uses_url_mode` (metadata url, no content property, unsafe URL refused); resume half **deferred** |
| `TestElicitation_InvalidAnswerLeavesTheRunParked` | refusal half: `check_validates_answers_against_the_form` + `decode_refuses_unknown_fields` + `decode_refuses_bad_action_and_content` (the same payload refusals); parked-half **deferred** |
| `TestElicitation_ParallelCalls` | **deferred** → `server.rs` (queue mechanics: `queue_bounds_and_lifecycle`) |
| `TestElicitation_WithToolApproval` | **deferred** → `server.rs` (approval+elicitation in one turn) |
| `TestElicitation_Declined` | credential half: `new_pending_refuses_credential_forms`; disabled/unsafe-url/oauth refusals **deferred** (policy lives with the server sinks) |
| `TestElicitation_OtherSessionsAreDeclined` | **deferred** → `server.rs` (`onElicitation` sink session check) |
| `TestElicitation_RetiredBeforeThePause` | **deferred** → `server.rs` (tool retirement before park) |
| `TestElicitation_RetiredWhileParked` | **deferred** → `server.rs` (`not_answerable` refusal is ported: `agui::approval::tests::not_answerable_names_the_interrupt`) |
| `TestElicitation_RetiredWhileParkedThenExpired` | **deferred** → `server.rs` (evictExpired) |
| `TestElicitation_BackgroundAgentDeclinedWithNote` | **deferred** → `server.rs` (background-agent sink) |
| `TestElicitation_Expired` | **deferred** → `server.rs` (evictExpired + resume refusal) |
| `TestElicitation_OutputBeforeThePause` | **deferred** → `server.rs` (result-before-interrupt ordering) |
| `TestElicitation_NewMessageWhileParked` | **deferred** → `server.rs` (409 conflict) |
| `TestElicitation_Shutdown` | **deferred** → `server.rs` (drain on shutdown) |
| `TestElicitation_ResumeWithoutTheFlag` | **deferred** → `server.rs` (RunOptions flag check) |
| `TestElicitation_RetiredWhileResuming` | **deferred** → `server.rs` (late-retirement refusal) |
| `TestElicitation_RetiredAfterAnotherAnswer` | **deferred** → `server.rs` (dropped-answer warning) |
| `TestElicitation_AnswerDeliveredOnce` | queue lifecycle half: `queue_bounds_and_lifecycle` (add/take/retire/isRetired); `parkedRun.answerElicitations`/`checkResume` half **deferred** → `server.rs` |
| `TestElicitation_RetiredBeforeTheOtherAnswers` | **deferred** → `server.rs` (first-refusal stops the resume) |
| `TestStream_QueuedElicitationJoinsTheApprovalRound` | **deferred** → `server.rs` (stream loop joins the queue round) |
| `TestPauseGate_HoldsOnlyTheRunSession` | `agui::approval::tests::pause_gate_holds_the_run_session_until_resume` + `pause_gate_hold_wakes_on_cancellation` (full port, incl. the cancellation release) |

Rust-only decode tests (`decode_accepts_action_and_content`,
`decode_accepts_a_bare_action`) pin `ElicitationAnswer`'s wire shape; their
Go counterparts are the boundary checks inside
`TestElicitation_InvalidAnswerLeavesTheRunParked`.

### `approval` — Go `agui/approval_test.go` (21 tests → 8 + deferrals)

| Go test | Rust test / deferral |
|---|---|
| `TestApproval_ApprovedCallRunsInTheResumedRun` | **deferred** → `server.rs` (resumed run runs the call) |
| `TestApproval_RejectedAndCancelledCallsDoNotRun` | decision mapping: `resume_request_maps_the_decision` (reject/cancel reasons); run half **deferred** |
| `TestApproval_ApproveInContextGrantsTheThread` | grant mapping: `resume_request_maps_the_decision` (`approve_tool` with the grant); store half **deferred** |
| `TestApproval_GrantNotStoredLeavesTheRunParked` | **deferred** → `server.rs` |
| `TestApproval_EvictionDrainsRunsIndependently` | **deferred** → `server.rs` (approvals registry) |
| `TestApproval_UnscopableCommandOffersNoGrant` | interrupt half: `interrupt_advertises_the_decision_without_a_grant` (decision enum without grant, no grant metadata) + `approval_check_validates_decisions_and_grants` ("offers no grant", allowed-decision refusal); execution/store half **deferred** |
| `TestApproval_InterruptShowsRawArguments` | interrupt half: `interrupt_advertises_the_decision_without_a_grant` (`metadata.arguments` raw, undecoded); wire half covered by `agui::translator::tests::tool_call_variants` (raw ARGS delta) |
| `TestApproval_InvalidResumeLeavesTheRunParked` | refusal half: `approval_check_validates_decisions_and_grants` + `bad_resume_carries_status_400` (status/text); parked half **deferred** |
| `TestApproval_ThreadsCannotResolveEachOther` | **deferred** → `server.rs` (registry keying) |
| `TestApproval_ExpiredInterrupt` | **deferred** → `server.rs` (evictExpired; `expiresAt` on the interrupt is ported: `interrupt_advertises_the_decision_without_a_grant`) |
| `TestApproval_CancellingAnExpiredInterruptAnswersItsCalls` | **deferred** → `server.rs` |
| `TestApproval_AnswerPastExpiresAtIsRefused` | **deferred** → `server.rs` (expiry check lives with the registry) |
| `TestApproval_ResumeRacesEviction` | **deferred** → `server.rs` |
| `TestApproval_ShutdownAndRestart` | **deferred** → `server.rs` |
| `TestApproval_NoParkingAfterShutdown` | **deferred** → `server.rs` |
| `TestApproval_DisabledStillDenies` | **deferred** → `server.rs` (RunOptions flag) |
| `TestApproval_TwoCallsInOneTurn` | **deferred** → `server.rs` |
| `TestApproval_TwoCallsInOneTurnSecondExpires` | **deferred** → `server.rs` |
| `TestApproval_ToolAskingWhileItRuns` | **deferred** → `server.rs` |
| `TestApproval_BatchWithAToolAskingWhileItRuns` | **deferred** → `server.rs` |
| `TestStream_HeldInterruptDoesNotWaitForAToolAsking` | **deferred** → `server.rs` (stream loop; the gate itself is ported, see `TestPauseGate_HoldsOnlyTheRunSession` above) |

Rust-only: `not_answerable_names_the_interrupt` pins the Go
`notAnswerable` error text (the elicitation-retirement refusal).

### `frontend_tools` — Go `agui/frontend_tools_test.go` (40 tests → 10 + deferrals)

The Go tests drive a real server (client policies, handoff/routing, restart,
storage failures); the Rust tests cover the unit mechanics of
`CallRecord`/`Answers`/`pending_frontend_calls`. The remaining 34 are
server-level and **deferred** to `server.rs`.

| Go test | Rust test / deferral |
|---|---|
| `TestFrontendTools_CallIsLeftToTheClient` | pending-detection half: `pending_calls_split_on_stored_results`; policy/wire half **deferred** |
| `TestFrontendTools_LegacyThreadWithSuffixedIDs` | wire-count half: `legacy_wire_ids_counts_over_the_whole_thread`; server half **deferred** |
| `TestFrontendTools_SubAgentReusesTheCallID` | agent-scoping half: `answers_of_other_agents_do_not_make_calls_pending`; server half **deferred** |
| `TestFrontendTools_PendingCallSurvivesRestart` | record half: `mark_records_and_stored_calls_round_trip` + `call_record_omits_a_backend_call_flag` (`client_executed` is `skip`); restart half **deferred** |
| `TestFrontendTools_RefusedCallIsNotPending` | record-precedence half: `the_latest_record_wins_over_an_earlier_frontend_flag`; server half **deferred** |
| `TestFrontendTools_LegacyThreadWithUnstoredResults` | result half: `frontend_result_is_a_stored_tool_message` + `stored_calls_ignores_unreadable_records`; server half **deferred** |
| the other 34 | **deferred** → `server.rs`: error/invalid answers (2, 7, 10, 13), multi-call & server-tool mix (3, 4, 8), approval/elicitation interaction (6, 33, 34, 35), failed run & retry (11, 12, 29, 38), handoff/route/activation (19–25), expiry/cancel (26, 32), storage failures (36, 37), sub-agent policy (17), catalog/schema (39, 40), rewritten arguments (15), policy coverage (16), dropped call (28), new-thread unknown results (31), answer-before-later-call (5) |

Rust-only: `turn_agent_returns_the_last_assistant_agent` pins the Go
`turnAgent` helper; `stored_calls_ignores_unreadable_records` pins the
corrupt-records tolerance.

### `translator` — Go `agui/translator_test.go` (12 tests → 12) + conformance usage half

| Go test | Rust test |
|---|---|
| `TestTranslator_MessageBoundariesFollowMessageID` | `agui::translator::tests::message_boundaries_follow_message_id` |
| `TestTranslator_ToolCallVariants` | `tool_call_variants` |
| `TestTranslator_SubAgentReusesAnOpenCallID` | `sub_agent_reuses_an_open_call_id` |
| `TestTranslator_FinishedRunLeavesNoPendingToolCall` | `finished_run_leaves_no_pending_tool_call` |
| `TestTranslator_SubSessionEventsDoNotEndTheRun` | `sub_session_events_do_not_end_the_run` |
| `TestTranslator_TerminalEvents` (13 subcases) | `terminal_events` (table ported 1:1, incl. the `end()`-after-events cases) |
| `TestTranslator_CustomEvents` | `custom_events` |
| `TestTranslator_ErrorDoesNotEndTheRun` | `error_does_not_end_the_run` |
| `TestTranslator_UnnamedToolCallIsValid` | `unnamed_tool_call_is_valid` (the SDK encoder refusal has no Rust counterpart; the wire types carry the name, asserted as `"tool"`) |
| `TestTranslator_InterruptAndResume` | `interrupt_and_resume` |
| `TestTranslator_ResumeKeepsWireIDs` | `resume_keeps_wire_ids` |
| `TestTranslator_AbandonKeepsResultsOfCallsThatRan` | `abandon_keeps_results_of_calls_that_ran` (driven through `PausedCalls::record` directly; Go drives it via `parkedRun.cancelAndDrain()`) |
| `TestTranslator_UsageOnTerminalEvents` (conformance_test.go, terminal-events half) | `usage_on_terminal_events` |

Harness: `translate_all` = Go `translateAll` minus `validateSequence`
(**deferred** — the Rust port has no SDK sequence validator; the rendered
lines carry the same check), `render` = Go `render` (helpers_test.go):
CUSTOM events, `type`/`timestamp`/`protocolVersion`/`usage` keys dropped,
keys sorted, message IDs aliased to m1, m2, ... (`-result` kept, `-reasoning`
split off and re-appended).

### `content` — Go `agui/content.go` (no dedicated Go test file)

No `docker-agent` `*_test.go` covers `content.go` directly; the Go tests are
the server-level ones in `attachments_test.go` (21 tests, driven through a
full server with a multimodal provider). The Rust tests derive from the Go
semantics, as with the SDK wire types in `events`. The server halves map as:

| Go test (`attachments_test.go`) | Rust test / deferral |
|---|---|
| `TestAttachments_ImageReachesTheModel` | `attachments_image_part_materializes` (the part→document half); model/provider half **deferred** → `server.rs` |
| `TestAttachments_ImageOnly` | **deferred** → `server.rs` (media-only message via the server) |
| `TestAttachments_MediaKinds` | `decode_part_*` + `materialize_*` (the per-kind decoding/materialization half); provider half **deferred** |
| `TestAttachments_BatchKeepsTheOrder` | `attachments_batch_numbers_parts` (the numbering half); server half **deferred** |
| `TestAttachments_BatchNumbersPartsAcrossMessages` | `attachments_batch_numbers_parts` |
| `TestAttachments_HooksSeeTextDocuments` | **deferred** → `server.rs` (hook text) |
| `TestAttachments_TextDocumentStaysOutOfContent` | `attachments_text_only` (the text-only half); provider half **deferred** |
| `TestAttachments_UnusablePartsAreSkipped` | `attachments_skipped_part` + `decode_part_url_source` + `skip_reason_maps_errors` |
| `TestAttachments_OversizedDataIsSkipped` | promptattach bounds (its own tests); `skip_reason_maps_errors` pins the text |
| `TestAttachments_SkippedAndUsedParts` | `attachments_skipped_part` + `attachments_image_part_materializes` (the two halves) |
| `TestAttachments_TextOnlyModel` | **deferred** → `server.rs` (model modalities) |
| `TestAttachments_MediaOnlyMessageForATextOnlyModel` | **deferred** → `server.rs` |
| `TestAttachments_SurviveRestart` | **deferred** → `server.rs` (store) |
| `TestAttachments_ResentHistoryWithoutMedia` | **deferred** → `input.rs`/`server.rs` (fresh-message detection) |
| `TestAttachments_RetryKeepsThem` | **deferred** → `server.rs` |
| `TestAttachments_BlockedPromptKeepsThemFromTheModel` | **deferred** → `server.rs` |
| `TestAttachments_FrontendToolResult` | **deferred** → `server.rs` (tool-result media) |
| `TestAttachments_RequestSizeLimit` | **deferred** → `server.rs` (body limit) |
| `TestAttachments_NonPositiveRequestSizeLimit` | **deferred** → `server.rs` |
| `TestAttachments_InvalidPartChangesNothing` | `decode_part_source_refusals` + `decode_content_list_and_error_numbering` (the refusal half); store/model half **deferred** |
| `TestAttachments_MediaPartLimit` | `count_media` (the counting half; `MAX_MEDIA_PARTS` ported); server enforcement **deferred** → `server.rs` |
| `TestInterop_SDKClientSendsAttachments` | **deferred** → interop (Node SDK client decision) |

Rust-only tests pin the decode refusals (`decode_part_*`: source shapes,
MIME validation, data/URL/file sources, the retired `binary` part, the
bounded quoted unknown type), `has_content`, `materialize` (MIME/kind
match, SVG-as-text refusal, audio canonicalization/refusals, document
pass-through) and `skip_reason`/`has_prefix_fold`.

### `sse` — ag-ui Go SDK `pkg/encoding/sse/writer.go`

`docker-agent` uses only `NewSSEWriter`/`WithLogger`/`WriteEvent` (via
`server.go`'s `sseStream`); the SDK's `CustomEvent`, `WriteErrorEvent` and
content negotiation are unused and not ported. The SDK's `writer_test.go`
(12 test funcs) maps:

| Go test | Rust test / deferral |
|---|---|
| `TestSSEWriter_WriteEvent` (3 subcases) | `write_event_frames_data_line`; nil-event + encoding-error subcases **deferred** (the typed enum cannot be nil and always encodes) |
| `TestSSEWriter_WriteBytes` (5 subcases) | `write_bytes_successful`, `write_bytes_empty`, `write_bytes_escapes_newlines`, `write_bytes_write_error`; flush-error subcase **deferred** (the port leaves flushing to the caller) |
| `TestSSEWriter_WriteEventWithType` (4 subcases) | `write_event_with_type_successful`, `write_event_with_type_omits_event_line`, `write_event_with_type_write_error`; nil-writer subcase **deferred** (`&mut W` is always present) |
| `TestCreateSSEFrame` (4 subcases) | `create_sse_frame_basic`, `create_sse_frame_with_event_type`, `create_sse_frame_with_event_id`, `create_sse_frame_escapes_newlines` (full port) |
| `TestNewSSEWriter` / `TestSSEWriter_WithLogger` | **deferred** — no encoder/logger fields; logging is `tracing` (global) |
| `TestSSEWriter_WriteEventWithNegotiation` / `TestSSEWriter_WriteErrorEvent` / `TestCustomEvent` / `TestSSEWriter_Flushing` / `TestSSEWriter_HTTPFlusherFallback` / `TestGetCurrentTimestamp` | **deferred** — unused by `docker-agent`; flushing and timestamps are the caller's/wire's (the server never sets a timestamp) |

## Server end-to-end ownership (`s-4`)

The shared harness leaf is `agui/server/test_helpers.rs`, ported from
`helpers_test.go` but deliberately not declared until `server.rs` compiles.
`MockStream`, `ScriptedProvider`, `script`, `delta`, `stop`, `text`,
`tool_call`, `single_agent_team`, `user_input`, `WireEvent`,
`pending_tool_calls`, `read_events`, and `render` mirror their Go
counterparts. Server-bound `testServer`/`startServer`/`exchange`/`post`/`run`
will be added against the core's actual API after it lands; no placeholder API
is declared in the meantime. `helpers_test.go` has no `Test*` functions.

### `attachments_test.go` (22 Go tests)

Planned Rust names are under `agui::server::tests::attachments`. Existing
function-level content coverage remains listed because it is the completed
half of the same Go test; “waiting” means the full HTTP/runtime assertion is
not representable before the server and full input decoder land.

| Go test | Rust mapping / current status |
|---|---|
| `TestAttachments_ImageReachesTheModel` | `image_reaches_the_model`: content half `content::tests::attachments_image_part_materializes`; E2E waiting on server + input + modality plumbing |
| `TestAttachments_ImageOnly` | `image_only`: waiting on server + input + modality plumbing |
| `TestAttachments_MediaKinds` (8 subcases) | `media_kinds` with `pdf`, `text_document`, `json_document`, `audio`, `audio_document`, `video`, `image_data_uri`, `percent_encoded_data_uri`; decode/materialize half is in `content::tests`; provider half waiting on server + input + modality plumbing |
| `TestAttachments_BatchKeepsTheOrder` | `batch_keeps_the_order`: waiting on server + input |
| `TestAttachments_BatchNumbersPartsAcrossMessages` | `batch_numbers_parts_across_messages`: function-level half `content::tests::attachments_batch_numbers_parts`; HTTP half waiting on server + input |
| `TestAttachments_HooksSeeTextDocuments` | `hooks_see_text_documents`: blocked by the unported runtime message-transform/hook chain |
| `TestAttachments_TextDocumentStaysOutOfContent` | `text_document_stays_out_of_content`: function-level half `content::tests::attachments_text_only`; persistence/retry half waiting on server + input |
| `TestAttachments_UnusablePartsAreSkipped` (14 subcases) | `unusable_parts_are_skipped` with the Go table intact; function-level decode/materialize/skip-reason coverage is in `content::tests`; HTTP warning/redaction half waiting on server + input |
| `TestAttachments_OversizedDataIsSkipped` | `content::tests::skip_reason_maps_errors` plus promptattach bounds: complete function-level port (Go deliberately bypasses HTTP) |
| `TestAttachments_SkippedAndUsedParts` | `content::tests::{attachments_skipped_part,attachments_image_part_materializes}`: complete function-level mechanics; E2E waiting on server + input |
| `TestAttachments_TextOnlyModel` | `text_only_model`: waiting on server + input + modality plumbing |
| `TestAttachments_MediaOnlyMessageForATextOnlyModel` | `media_only_message_for_a_text_only_model`: waiting on server + input + modality plumbing |
| `TestAttachments_SurviveRestart` | `survive_restart`: waiting on server + input; SQLite store exists |
| `TestAttachments_ResentHistoryWithoutMedia` | `resent_history_without_media`: waiting on server + full fresh-message decoding |
| `TestAttachments_RetryKeepsThem` | `retry_keeps_them`: waiting on server + input |
| `TestAttachments_BlockedPromptKeepsThemFromTheModel` | `blocked_prompt_keeps_them_from_the_model`: blocked by runtime hook plumbing |
| `TestAttachments_FrontendToolResult` | `frontend_tool_result`: waiting on server + input + frontend-tool server half + modality plumbing |
| `TestAttachments_RequestSizeLimit` | `request_size_limit`: waiting on server body-limit middleware |
| `TestAttachments_NonPositiveRequestSizeLimit` | `non_positive_request_size_limit`: waiting on server body-limit middleware |
| `TestAttachments_InvalidPartChangesNothing` (2 subcases) | `invalid_part_changes_nothing`: refusal half `content::tests::{decode_part_source_refusals,decode_content_list_and_error_numbering}`; transaction half waiting on server + input |
| `TestAttachments_MediaPartLimit` (6 subcases) | `media_part_limit` with `user_messages`, `tool_results_and_user_messages`, `results_of_earlier_calls_of_the_turn`, `a_stored_prompt_and_a_new_one`, `skipped_sources`, `resume`; counting half `content::tests::count_media_and_has_content`; E2E waiting on server + input |
| `TestInterop_SDKClientSendsAttachments` | blocked: no independent AG-UI SDK client/decoder in Rust, plus modality plumbing is absent |

### `interop_test.go` (6 Go tests)

These tests specifically require a client/decoder and sequence validator the
server did not write. Re-decoding with `agui::events::Event` would weaken the
assertion and is not treated as a port.

| Go test | Rust mapping / current status |
|---|---|
| `TestInterop_SDKClientConsumesStream` | blocked: independent AG-UI SDK client and `ValidateSequence` absent |
| `TestInterop_SDKClientResolvesInterrupt` | blocked: same SDK requirement; also waits on approval server half |
| `TestInterop_ReferenceClientMovesPastAnExpiredInterrupt` | blocked: same SDK requirement; also waits on approval eviction/server half |
| `TestInterop_ReferenceClientAnswersAFrontendCall` | blocked: same SDK requirement; also waits on frontend-tool server half |
| `TestInterop_ReusedCallIDAcrossRuns` (`same turn`, `new turns`) | blocked: same SDK requirement; also waits on frontend-tool server half |
| `TestInterop_SDKClientDecodesPendingToolCalls` | blocked: independent SDK outcome decoder/validator absent |

### `ts_replay_test.go` (4 Go tests)

| Go test | Rust mapping / current status |
|---|---|
| `TestTSReplay` | blocked: `examples/ag-ui/replay/replay.mjs` and its Node package are absent from ruagent |
| `TestTSReplayAttachments` | blocked: `attachments.mjs`/Node package absent; modality plumbing also absent |
| `TestTSReplayConformance` | blocked: `conformance.mjs`/Node package absent; context transform chain also absent |
| `TestTSReplayState` | blocked: `state.mjs`/Node package absent; state server half also pending |

### `conformance_test.go` (25 Go tests)

Planned server tests are under `agui::server::tests::conformance`.

| Go test | Rust mapping / current status |
|---|---|
| `TestVersion_EveryRunStartedDeclaresIt` | `every_run_started_declares_the_version`: wire half `version::run_started_tests::run_started_carries_the_declaration`; E2E waiting on server/resume |
| `TestVersion_InputDeclaration` (6 accepted/warned + 4 refused cases) | `version::tests::input_declaration`: complete function-level port |
| `TestVersion_LongDeclarationIsCut` | `version::tests::long_declaration_is_cut`: complete function-level port |
| `TestInput_UnknownRoleIsDropped` | `unknown_role_is_dropped`: waiting on full input decoder + server |
| `TestInput_WarningsAreBounded` | `warnings_are_bounded`: waiting on full input decoder + server |
| `TestInput_WarningsLeaveRoomForNotices` | `warnings_leave_room_for_notices`: waiting on full input decoder + server/state notice |
| `TestInput_DroppedMessagesAreBoundedAtDecoding` | `dropped_messages_are_bounded_at_decoding`: waiting on full input decoder (function-level; no server needed) |
| `TestInput_UnknownPartIsSkipped` | `unknown_part_is_skipped`: content decode half exists; warning/storage half waiting on full input decoder + server |
| `TestInput_IgnoredFieldsOfAnyValue` | `ignored_fields_of_any_value`: waiting on streaming/full input decoder + server |
| `TestTranslator_UsageOnTerminalEvents` | `usage::tests::terminal_sum_per_provider_and_model` + `translator::tests::usage_on_terminal_events`: complete function-level port |
| `TestTranslator_UsageNeverNegative` | `usage::tests::never_negative`: complete function-level port |
| `TestTranslator_UsageOmitsUnreportedCounts` | `usage::tests::omits_unreported_counts`; `usage_omits_unreported_counts_on_wire` waits on server |
| `TestUsage_SubAgentsAndResume` | `usage_sub_agents_and_resume`: waiting on server/sub-agent/resume integration |
| `TestUsage_OnRunError` | `usage_on_run_error`: waiting on server runtime integration |
| `TestUsage_ServerFallbackHops` | blocked: runtime `MessageUsage` does not propagate per-hop attempts (deviation 4) |
| `TestUsage_Compaction` | `usage::tests::compaction_and_evaluation_counted`; exact server half blocked by absent native-provider compaction |
| `TestContext_ShownOnEveryCallNotStored` | transform half `context::tests::transform_shows_context_once`; E2E blocked by absent runtime transform chain |
| `TestContext_NotInStoredProviderState` | blocked: Anthropic cache-preserving request-state replay is not ported |
| `TestContext_NotGivenToHarness` | blocked: external harness driver is not ported |
| `TestContext_NotInNativeCompaction` | blocked: native-provider compaction and runtime transform chain are not ported |
| `TestContext_ReplacedOnResume` | unit half `context::tests::resume_replaces_and_cache_bypasses`; E2E blocked by runtime transform chain |
| `TestContext_BypassesResponseCache` | unit half `context::tests::resume_replaces_and_cache_bypasses`; E2E blocked by runtime transform chain/response-cache integration |
| `TestContext_Bounds` (4 bounds + 2 shape refusals) | `context::tests::{bounds,shape_refusals}`: complete function-level port |
| `TestContext_RedactedFromRequestLogs` | transform half `context::tests::transform_shows_context_once`; redaction half blocked because `attachment.RedactPayloads` is absent |
| `TestContext_NotLogged` | `context_not_logged`: blocked until the server and runtime transform chain can exercise a real context-bearing run |

## Deviations from Go

1. **jsonpatch `MAX_DEPTH` = 1000** (Go: 10000). Rust thread stacks do not
   grow like goroutine stacks; documented in `jsonpatch.rs`.
2. **jsonpatch invalid UTF-8** in strings is an error (Go replaces with
   U+FFFD); Rust strings are UTF-8 by construction.
3. **version `%.64q` truncation** backs off to a UTF-8 char boundary where Go
   truncates by bytes (identical for ASCII, which the fixtures use).
4. **usage: no fallback attempts.** Go's `MessageUsage.Attempts` (a server
   fallback spreading one response across models) has no counterpart in
   `ruagent_runtime::runtime::event::MessageUsage`; `RunUsage::add` always
   takes the no-attempts path. `TestUsage_ServerFallbackHops` stays blocked
   until the runtime grows the field.
5. **usage: evaluator seam — closed 2026-12-28 (qw-b1 slice A).** Go reads
   the typed `*session.Evaluation`; the Rust `Event::EvaluationUsage` now
   carries the typed `session::Evaluation` too, so `add_evaluation` reads
   the same `model`/`usage` fields Go reads. The nil-evaluation case is
   unrepresentable (the payload is non-optional, Go no-omitempty); the
   usage-less evaluation stays ignored.
6. **context: no redaction registration.** Go calls
   `attachment.RegisterRedaction` for the provider request logs;
   `pkg/attachment` is not ported, so `RunContext::new` registers nothing.
7. **transforms: seam.** Go's `runtime.MessageTransform` takes a
   `context.Context` (cancellation only); the seam takes a
   `tokio_util::sync::CancellationToken`. The runtime has not ported the
   transform chain; the server will register transforms once it does.
8. **context: non-object body message.** Go fails inside `json.Unmarshal`
   with the decoder's error text; the Rust check emits an explicit message
   (`decode_context`/`check_protocol_version` take a parsed `Value`).
9. **`docs/port` httpsec note (mgr-f):** `pkg/httpsec` is being ported by
   `qw-c3` into `ruagent_support::httpsec` — `server.rs` will use it, never
   duplicate it in agui.
10. **state: no redaction registration.** As deviation 6 for context: Go's
    `newSharedState` calls `attachment.RegisterRedaction`; `pkg/attachment`
    is not ported (qw-d3), so nothing is registered yet.
11. **state: transform as free function.** Go's `sharedState.transform`
    returns a closure capturing the state; the Rust `state_transform(state,
    session_id)` takes the `Arc<SharedState>` explicitly (no closure
    capture), same behaviour.
12. **state: `tools()` has no error.** Go's `stateToolSet.Tools` returns
    `([]tools.Tool, error)` but never fails; `StateToolSet::tools` returns
    the slice directly.
13. **state: `StateSnapshotEvent::validate` is near-vacuous.** The Rust
    type makes the snapshot always present (Go checks a nil `any`); only an
    empty encoding is refused, and a null snapshot stays valid, as in Go.
14. **translator: `CallRecord` lives in `frontend_tools.rs`.** Go declares
    it in `translator.go`; the Rust port declares it in the module that
    owns call recording (`agui::frontend_tools`), same fields and wire.
15. **translator: `validateSequence` not ported.** The Go SDK's sequence
    validator has no Rust counterpart; the test harness's rendered lines
    carry the same well-formedness check (recorded in the ledger).
16. **elicitation/approval: channels as Rust primitives.** Go's capacity-1
    answer channel is a `tokio::sync::Notify` (`Elicitations::ready`); the
    `PauseGate` hold waits on a `tokio::sync::watch` sender (level-triggered
    like Go's closed `resumed` channel); `badResume`/`notAnswerable` are
    `ResumeError` in `approval.rs`.
17. **events: manual `PartialEq` for raw-value types.** `RawValue` has no
    `PartialEq`; `JsonPatchOperation` and `StateSnapshotEvent` compare the
    encoded text, which is exact.
18. **content: MIME parsing via `promptattach::mediatype`.** Go uses the
    stdlib `mime.ParseMediaType`; the port uses `ruagent_platform::
    promptattach::mediatype::parse_media_type` (the Go-faithful port, made
    public by qw-d3 at `a9724bb`). A `mime`-crate stand-in was tried and
    dropped before landing: it parses `image/svg+xml` with subtype `svg`,
    losing the `+xml` suffix the SVG-as-text refusal depends on.
19. **test provider capability access.** Go's provider contract exposes
    `BaseConfig()`, which lets `scriptedProvider` declare image/PDF/audio/video
    support. Rust's `ruagent_core::provider::Provider` exposes no equivalent.
    The helper retains the exact capability value for future server tests,
    but attachment E2E tests remain blocked until production code has a real
    capability accessor; the test helper does not substitute one.

## Blocked / waiting on other modules

- `server.rs` core and its test-facing construction API (s-1): the
  server-independent helper leaf is ready but intentionally unregistered.
- `input.rs` full decoding: unblocked (`promptattach` landed, `0840e54`;
  `content.rs` done) — in progress.
- `crates/runtime` message-transform chain: `transforms` seam stands in.
- Independent AG-UI SDK decoder/sequence validator: blocks exact interop
  ports; using the server's own event enum would not test interoperability.
- `examples/ag-ui/replay` Node assets: absent from ruagent, blocking the four
  opt-in TypeScript replay tests.
