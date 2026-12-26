# ruagent-runtime port

Owner: `ru-runtime-loop` (loop, fallback, LocalRuntime, toolexec, delegation, sessiontitle, toolapproval, modelpicker). Crate: `crates/runtime`.
Deps: core, support, config, hooks, tools. Not yet wired: `crates/tools`, `crates/memory`, `crates/configload` (see "Seams").

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/compaction` | `compaction` | done |
| `pkg/session/session.go`, truncate, cap | `session` | done |
| `pkg/session/title.go` (title provenance state machine, TitleOrder, conversation extraction) | `session::title` | done (recall filter deferred: core `chat::Message` has no `Recall` field) |
| `pkg/session/branch.go` (branch/fork, title suffixes, item/sub-session clone) | `session::branch` | done |
| `pkg/session/session.go` safety policy, PermissionsConfig, ToggleYolo | `session::safety` | done |
| `pkg/session/store.go` | `session::store` (trait, InMemory, SQLite) | trait done; schema not yet Go-identical; title provenance + model-state columns, title-merge upsert CASE, `get_session_by_origin`, `update_title_state`, migration 2 (legacy-title freeze) done; SQLite `add_sub_session` = Go `saveSubSessionTx` (deduped parent reference, origin/parent conflict checks, `validateSubSessionItems`) |
| `pkg/agent` | `agent` (builder `with_*`) | core done; W1 scalar opts landed: `with_safety`, `with_add_prompt_files(_depth)`, `with_commands`, `with_stream_idle_timeout`, `with_cache`, `with_title_model`, `with_compaction_model`, `with_structured_output` (field half), `with_redact_secrets` + getters; W2 graph refs landed: `with_force_handoff`/`force_handoff()`, `Routing` (pub `allowed_agents`/`default_agent` + `allows()`) + `with_routing`/`routing()`; evaluators + structured-output tool arming deferred (see Deviations) |
| `pkg/team/team.go` | `team` | done (permissions/evaluators deferred) |
| `pkg/modelerrors`, `pkg/backoff` | `modelerrors` → adapter over `ruagent_support` (+ core `Error::Status`, `wrap`, `overflow_kind_of`) | done |
| `pkg/runtime/event.go`, `event_registry.go` | `runtime::event` | done, **frozen** |
| `pkg/runtime/streaming.go`, `xml_tool_calls.go` | `runtime::streaming` | done |
| `pkg/runtime/eventmerge` (`eventmerge.go`, `coalesce.go`) | `runtime::eventmerge` | done: `Mergeable`/`Merge`/`deltaSize` + `Coalesce`/`DefaultWindow`/`maxPendingBytes`; Go's generic `Merge[E any]` is concrete on the `Event` enum (module docs); benchmarks deferred (no `[[bench]]` harness in workspace) |
| `pkg/runtime/modelcatalog` | `runtime::modelcatalog` | wire types (`ModelChoice`, `SessionModelsResponse`) + pure helpers (`DecorateModelChoices`, `isEmbeddingModel`, `mapModelsDevProvider`, `deliverableInputModalities`) done; `Catalog`/`Config`/`Store`/`AvailableModels` + gateway/DMR discovery deferred (see Seams) |
| `pkg/runtime/payload.go` | `runtime::payload` | done: `LoadTeamRequest`/`CreateSessionRequest` wire types, serde 1:1 on Go json tags (booleans always serialized — no omitempty, pins the explicit-false contract); `json:"-"` fields omitted (no wire form yet) |
| `pkg/runtime/resume.go`, `toolexec.ResumeRequest` | `runtime::resume` | done |
| `pkg/runtime/runtime.go` `Runtime` interface | `runtime::Runtime` trait | done, **frozen**; 9 unwired Go methods landed as trait defaults (CurrentAgentToolsetStatuses, ReadSkillContent, CurrentMCPPrompts, ExecuteMCPPrompt, TitleGenerator, CycleAgentThinkingLevel, SetAgentThinkingLevel, AvailableModels, OnElicitationRequest); CurrentAgentSkillsToolset/RunSkillFork deferred (skills package not ported) |
| `pkg/runtime/contract_test.go` | `runtime::contract` (test-only module) | ported: 14/14 contract subtests + 6 default-pinning extras |
| `pkg/tools/prompts.go` | `runtime::mcp` (seam) | `PromptInfo`/`PromptArgument` wire types done; move to ruagent-tools when MCP prompt discovery ports |
| `runtime.go` `LocalRuntime`, `NewLocalRuntime`, Opts; `startup_info.go`; `persistence.go`; `pause.go`; `pricing.ComputeMessageCost`; `SetRecallHandler`/`recall` + `activeRootStreams` (loop.go `runStream`) | `runtime::local` (`LocalRuntime::builder(team)…build()`) | done (subset, see Deviations) |
| `loop.go` (`RunStream`, `runStreamLoop`, `runTurn`, `callModel`, `runTools`, `afterAnswer`, `recordAssistantMessage`, `getTools`), `continuation.go`, `tool_dispatch.go` | `runtime::run_loop` | done (subset) |
| `loop_steps.go` | `runtime::loop_steps` | done |
| `fallback.go`, `cooldown_manager.go` | `runtime::fallback`, `runtime::cooldown_manager` | done (no budget/serving-model) |
| `session_compaction.go`, `compaction_controller.go`, `compactor/compactor.go` (RunLLM) | `runtime::session_compaction` | done (direct summary call) |
| `message_queue.go` | `runtime::message_queue` | done; Go `WithRecall`/`IsRecall` → `with_recall`/`is_recall` (context flag), `RecallHandler` type added; `PendingMessageCanceler` covered by `MessageQueue::cancel` + `LocalRuntime::cancel_steer`/`cancel_follow_up` |
| `agent_delegation.go` (transfer_task, handoff, guards, newSubSession, runForwarding) | `runtime::agent_delegation` | done; background agents deferred |
| `toolexec/dispatcher.go`, `approval.go`, `permissions.go`, `loop_detector.go`, `hooks_input.go` | `runtime::toolexec` | done (subset) |
| `pkg/hooks` dispatch (`hooksExecByAgent`, `buildHooksExecutors`, `notify`) | `runtime::hooks::HookDispatcher` seam + `runtime::hooks_executor::HooksExecutors` over `ruagent_hooks::Executor` | done; wire with `LocalRuntime::builder(team).with_hooks(Arc::new(HooksExecutors::new(&team, wd, env, registry)))` |
| `pkg/toolapproval` | `toolapproval` | done |
| `pkg/sessiontitle` | `sessiontitle` | done (no provider clone options; `TitleMessageText` assistant tool-payload cut ported) |
| `pkg/modelpicker` | `modelpicker` (fzf FuzzyMatchV1 port) | done (local `ModelChoice`) |
| `pkg/plans` | `plans` (`new_service(storage)`, `Service`, `PlansError`) over `ruagent_tools::builtin::plan::Storage` | done |
| `pkg/tools/builtin/agent` (background agents), `wait.go` | — | deferred: needs background runtime derivation, worktrees |
| `pkg/hooks`, `pkg/hooks/builtins` | `crates/hooks` (ru-hooks) | other owner |

## Patterns

- Interfaces become traits: `Runtime`, `Store`, `ModelStore`, `HookDispatcher`, `Emitter`, `Approval`, `RuntimeToolHandler`, `MessageQueue`, `PermissionChecker`, `sessiontitle::Completer`.
- Functional options become builders: `LocalRuntime::builder(team).with_*()`, `Agent::builder`, `Session::new().with_*()`.
- `context.Context` → `ruagent_core::Context`; `context.WithoutCancel` → `ctx.without_cancel()`; batch cancel cause → shared `BatchCause`.
- `go runStreamLoop` + buffered channel → `tokio::spawn` + `EventSink` (unbounded). The receiver closes when the loop returns; `StreamStopped` is always the last event.
- `resumeChan` (cap 1) + `confirmationMu` → `ResumeChannel` (`mpsc(1)` + `tokio::Mutex` around the receiver); non-blocking `send`, `arm` drops stale decisions.
- Per-call runtime handlers (`transfer_task`, `handoff`) are bound per batch, like Go's caller-bound handlers in `processToolCalls`.
- Typed Go errors → `Error::Other(anyhow)` chains; classification walks the chain (support `StatusError` or core `Error::Status`).

## Frozen API

Do not change without telling the coordinator first.

### `runtime::Event` (49 wire tags, `serde(tag = "type")`)

agent_choice, agent_choice_reasoning, agent_choice_reasoning_reset, agent_info, agent_route, agent_switching, authorization_event, background_agent_status, budget_exceeded, budget_usage, elicitation_closed, elicitation_request, error, evaluation_usage, hook_blocked, hook_finished, hook_started, max_iterations_reached, mcp_app, mcp_app_result, mcp_init_finished, mcp_init_started, message_added, model_fallback, partial_tool_call, plan_changed, rag_indexing_completed, rag_indexing_progress, rag_indexing_started, routing_decision, runtime_paused, session_compaction, session_recovered, session_summary, session_title, shell, stream_started, stream_stopped, sub_session_completed, team_info, token_usage, tool_call, tool_call_confirmation, tool_call_output, tool_call_response, tool_calls_retracted, toolset_info, user_message, warning.

- Every variant except `error` and `max_iterations_reached` flattens `AgentContext { agent_name (omitempty), timestamp }`. Equality ignores `timestamp`.
- Fields added at freeze (Go JSON names, all omitempty): `stream_stopped.stream_id`; `token_usage.assistant_message_empty`; `Usage.unpriced`, `Usage.snapshot_only`, `Usage.compaction_threshold`; `session_summary.cost`, `.model`, `.usage`; `tool_call_confirmation.metadata` (map).
- Opaque until their packages land (`serde_json::Value`): budget `stop_message`/`budgets`, `evaluation`, routing `decision`, elicitation `schema`, MCP app `tool`/`result`.
- `message_added.message` is `serde(skip)` (Go `json:"-"`).
- Not yet in Rust (Go-only optional fields; will be added as omitempty fields): `agent_info.compaction_model`, `primary_context_limit`, `execution_capabilities`.

### `runtime::Runtime` trait (`crates/runtime/src/runtime/mod.rs`)

Required: `current_agent_info`, `current_agent_name`, `set_current_agent`, `current_agent_tools`, `restart_toolset`, `emit_startup_info`, `emit_agent_info`, `reset_startup_info`, `run_stream` (→ `UnboundedReceiver<Event>`), `run`, `resume(ResumeRequest)`, `resume_elicitation`, `session_store`, `summarize`, `update_session_title`.

Default methods (Go unsupported behaviour unless overridden; `LocalRuntime` overrides all but the two handlers and `close`): `permissions_info`, `steer`, `follow_up`, `queue_status`, `toggle_pause`, `set_agent_model`, `supports_model_switching`, `on_tools_changed`, `on_background_event`, `close`, `current_agent_toolset_statuses`, `read_skill_content`, `current_mcp_prompts`, `execute_mcp_prompt`, `title_generator`, `cycle_agent_thinking_level`, `set_agent_thinking_level`, `available_models`, `on_elicitation_request` (last nine landed with the contract wave).

Still to add as default methods (non-breaking, blocked): `current_agent_skills_toolset`, `run_skill_fork` — signatures need `skills::ToolSet`/`skills::RunSkillArgs`, no skills crate exists yet (see Seams).

Error texts: `ERR_UNSUPPORTED` "operation not supported by this runtime", "steer queue full", "follow-up queue full", "compaction already in progress".

## Seams (owned here until the other crates are wired)

- `runtime::hooks::HookDispatcher` + `Input`/`HookResult`/`Decision`: the subset of `ruagent_hooks` the loop uses; kept so tests can fake hooks. `HooksExecutors` adapts it onto `ruagent_hooks::Executor::dispatch(ctx, &EventType, &mut Input)` (signature confirmed with ru-hooks). Dispatch errors are logged and treated as no opinion; on_error passes the message as `notification_level=error` / `notification_message`.
- `toolexec::PermissionChecker` + `SimpleChecker` (exact and trailing-`*` names only; argument patterns ask, fail-safe). Adapter over `ruagent_tools::permissions::Checker` pending.
- `local::ModelStore` / `ModelDefinition` / `ModelCost` stand in for `modelsdev`.
- Toolset lifecycle (`StartableToolSet`, statuses, restart) from `ruagent_tools` not wired yet: `restart_toolset` errors, `ToolsetInfo` counts listed tools, `current_agent_toolset_statuses` defaults to empty.
- `runtime::mcp::PromptInfo` / `PromptArgument`: seam wire types for Go `pkg/tools/prompts.go` (Go json tags 1:1, no omitempty). The runtime owns them until `ruagent-tools` ports MCP prompt discovery; then move the types there and re-export. `current_mcp_prompts` defaults to an empty map, `execute_mcp_prompt` to Go's not-found error.
- `runtime::modelcatalog` defers Go's `Catalog` (AvailableModels, buildCatalogChoices, populateCatalogMetadata, applyCatalogMetadata, getAvailableProviders, applyConfiguredContextWindow) and `discovery_cache`/`dmr_models`/`gateway_models`: blocked on `modelsdev::Database`, `modelsdev::Model::{Family, Cost}` (ru-model/ru-platform owns modelsdev) and `config::DiscoveryAvailableProviders` (ru-config). The `Config`/`Store` traits and discovery caches land with those pieces; `DecorateModelChoices` (the part the server/TUI pickers consume today) is ported.

## Deviations

- Session is shared as `Arc<RwLock<Session>>`; no lock is held across `.await`.
- `fork_session(&Session, usize)`: Go's nil-parent error is unrepresentable (the reference is always a valid `&Session`); an empty-item clone error is likewise impossible (`Item::default` stands in for Go's error branch).
- Title recall filtering (`chat.Message.Recall`) deferred with the field itself (core is out of the runtime port's edit scope).
- Store not-found errors carry the id in the message; `session::store::is_not_found` classifies them (Go's `errors.Is(ErrNotFound)`). Likewise `is_already_exists` / `is_origin_mismatch` classify Go's `ErrAlreadyExists` / `ErrOriginMismatch` (flattened messages, not error chains).
- `SessionModelsResponse.models`: Go emits `null` for a nil slice, the Rust port emits `[]` (empty `Vec`).
- `deliverable_input_modalities` compares with `eq_ignore_ascii_case` instead of Go's Unicode `strings.EqualFold` (modalities are ASCII).
- Agent parents are `Weak` (Arc graph).
- W1 agent opts: `with_structured_output` stores the config only; Go's lazy tool-mode arming (`sync.OnceValues` → `structuredoutput.OutputTool`, `Agent.StructuredOutputTool()`) is deferred until `pkg/tools/builtin/structuredoutput` is ported — teamloader's load-time pre-compile (teamloader.go:598) stays blocked with it. `with_redact_secrets` is the field/opt/getter half; the before_llm_call transform and dispatcher tool-output scrub consumer halves belong to the transforms/dispatcher waves. Getters `commands()`/`add_prompt_files()` hand out borrows where Go hands out a mutable map/slice reference.
- Core has no Media, OpenAIResponse, ProviderState, ThoughtSignature, ServerFallback, UsageAttempts, RetryOf; streaming, fallback and recordAssistantMessage skip them.
- Loop: no routing, harnesses, response cache, durable run records, budgets, structured output, MCP apps, plan/toolset subscriptions, reprobe, per-tool model override, telemetry/OTel.
- Dispatcher: no run journal, tool_input_transform / tool_guard / preempt-yolo lanes, tool_response_transform, todo ordering, nested `RunTool`/`ConfirmAndRun`. Confirmation metadata is empty.
- Delegation: no transfer stack; transfer_task swaps nothing in the shared slot (the child is pinned) and emits AgentSwitching/AgentInfo around the child run. No subagent_stop hooks.
- Compaction: one direct summary call on the agent's model (no provider clone with MaxTokens, no sub-runtime), no native/background compaction or summary overflow retries.
- `sessiontitle`: no provider clone options (MaxTokens 128, NoThinking).
- `modelpicker`: local `ModelChoice` until `modelcatalog` lands.
- Recall path: Go's `LocalRuntime.recall` is private (its caller is the `processToolCalls` tool-recall site, not ported); the Rust port is `pub` so embedders can reach the handler path until that call site lands. The root-stream slot release rides a `Drop` guard (`RootStreamGuard`), matching Go's `defer activeRootStreams.Add(-1)` including on panic. The server seam's local `RecallFlag`/`with_recall` (crates/server/src/seams.rs) can switch to `runtime::message_queue::{with_recall, is_recall}` — cross-crate change, left to the server owner.
- `eventmerge::coalesce`: Go runs on unbuffered channels; tokio `mpsc` has no zero-capacity channel, so the output receiver uses capacity 1 (indistinguishable under the prompt-receive pattern the tests exercise). `window <= 0` returns the input receiver itself, like Go.
- Cancellation during a tool batch: like Go, the stream's reason stays the last turn's ("continue") because the loop exits at the next cancellation check.
- **clippy/fmt**: `cargo clippy -p ruagent-runtime --all-targets` is clean for every file touched by the session-title wave; pre-existing warnings remain in `modelpicker.rs`, `runtime/event.rs`, `runtime/fallback.rs`, `toolexec/permissions.rs`, `testutil.rs` (and one pre-existing `MutexGuard`-across-await in `sessiontitle.rs` tests).

## Test ledger (364 passing)

Gate rule (coordinator): for every ported Go `_test.go`, count the `func Test`s
(and table subcases) and list the matching Rust tests below; a module with
fewer tests than Go is not done.

| Go test file | Rust | Status |
|---|---|---|
| compaction_test.go | compaction/tests.rs (24) | ported (document-text case skipped) |
| session_test.go, truncate_test.go, add_message_tool_result_cap_test.go | session/tests.rs | see "Session test parity" below for the full audit; + model-state primitives (snapshot independence, override delete/history, ReplaceModelState) |
| title_test.go, branch_test.go | session/title.rs (8), session/branch.rs (8) | ported; recall-skip case deferred (no `Recall` field in core) |
| session safety_policy_test.go (15 `func Test`s) | session/safety.rs (17 = 15 1:1 + 2 extra) | 1:1: `safety_policy_is_valid`, `safety_policy_normalize`, `min_safety_policy` (20 table cases), `with_safety_policy_syncs_tools_approved`, `with_tools_approved_backfills_safety_policy`, `get_safety_policy`, `set_safety_policy_mid_session`, `set_safety_policy_empty_resets_to_legacy_default`, `with_safety_policy_empty_is_no_op`, `toggle_yolo_restores_prior_mode`, `toggle_yolo_restores_restricted`, `toggle_yolo_legacy_round_trip`, `toggle_yolo_legacy_tools_approved_session`, `toggle_yolo_explicit_set_clears_memory`, `toggle_yolo_involution`; extra: `serde_uses_go_strings`, `append_permission_allow_dedupes`. Fixed `with_safety_policy` to no-op on Legacy/empty, matching Go `WithSafetyPolicy("")` (was overwriting the --yolo backfill). |
| store_test.go, store_memory_test.go (core cases) | session/store.rs | partial: + title ownership/refinement suite (both stores), migration-034 legacy freeze (+ freeze-once gate), origin roundtrip/`get_session_by_origin`, agent-model-overrides trio; see "Store test parity" below for the `store_*_test.go` audit |
| team tests | team.rs | ported |
| agent_test.go `TestSafety`, opts_test.go `TestWithStructuredOutput` (field half) | agent.rs: safety, structured_output_field + edge scalar_opt_defaults, scalar_opt_setters_roundtrip | 1:1 (2/2 Go tests + 2 edge extras). `TestStructuredOutputTool_CompiledOnceAndResetByOpt` deferred with the builtin structuredoutput port (see Deviations); the other 2 opts_test.go funcs cover `StartableToolSet` (tools crate, already ported) |
| (no dedicated Go test: `WithForceHandoff`/`WithRouting` only exercised by team/workspace_test.go `ForWorkingDir` graph rebind, blocked) | agent.rs: force_handoff_defaults_none_and_roundtrips, routing_allows_and_defaults | extra: pins Go semantics (opts.go:193/200, agent.go:199/204/762; `Routing.Allows` = exact membership, no empty-string match). Deviation: Go's defensive `slices.Clone` in `WithRouting` is unneeded — the Rust by-value move severs the caller's handle; `routing()` borrows where Go returns a detached copy |
| streaming_test.go, xml_tool_calls_test.go | runtime/streaming/tests.rs | ported, media cases skipped |
| event_registry_test.go | runtime/event.rs | registry round-trip |
| fallback_test.go | runtime/fallback/tests.rs: build_model_chain_shapes, effective_retries_and_cooldown, idle_retry_eligibility, fallback_order, non_retryable_skips_straight_to_fallback, fallback_retries_with_backoff, primary_success_never_touches_fallback, rate_limit_with_fallbacks_skips_and_sets_cooldown, rate_limit_without_fallbacks_fails_immediately_by_default, rate_limit_opt_in_retries_same_model, retry_after_is_honoured, all_models_failed_prefix_and_error_code, idle_retry_is_one_extra_immediate_request | ported; budget idle-retry cases skipped (no budgets) |
| cooldown_manager_test.go | runtime/cooldown_manager.rs | ported + concurrency |
| message_queue_test.go | runtime/message_queue.rs | ported |
| loop_detector_test.go | runtime/toolexec/loop_detector.rs | ported |
| permissions_test.go (Decide/applyMode) | runtime/toolexec/permissions.rs | ported (table) |
| dispatcher_test.go, approval_test.go, tool_cancel_test.go (core) | runtime/toolexec/dispatcher/tests.rs | partial: client deferral, missing handlers, deny rule, stale resume, resume verdicts, EmitOutput |
| loop_steps_test.go | run_loop/tests.rs: max_iterations_non_interactive_auto_stops, max_iterations_interactive_approve_extends_reject_stops; loop_steps.rs classify_error_codes | ported |
| runtime_test.go (TestSimple, tool calls, approvals, empty turns, refusal, Run, TestRecallUsesSteerWhileRootStreamActive, TestRecallHandlerReceivesRecallProvenance) | run_loop/tests.rs: simple_conversation_event_order, run_returns_messages_and_surfaces_errors, build_requires_model, tool_round_trip_records_result_and_cost, unknown_tool_and_handler_error_become_tool_errors, empty_tool_output_is_no_output, confirmation_*, approve_tool_*, autonomous_and_non_interactive_policies, empty_response_warns_and_refusal_warns, empty_turn_warning_variants, startup_info_once_until_reset, set_current_agent_validates, messages_are_persisted_to_store, recall_uses_steer_while_root_stream_active, recall_handler_receives_recall_provenance (also pins `with_recall`/`is_recall`) | partial: ported the loop core + recall path; cases needing routing, budgets, media, structured output, MCP, skills skipped |
| compaction_trigger_test.go, overflow_compaction_test.go | run_loop/tests.rs: proactive_compaction_at_threshold, overflow_triggers_compaction_and_retry_once; session_compaction.rs | partial |
| agent_delegation_test.go | agent_delegation.rs (guards, system message, sub-session) + run_loop/tests.rs transfer_task_runs_sub_agent, transfer_task_rejects_unknown_target, handoff_switches_agent_for_next_turn | partial: background agents, worktrees, skills skipped |
| pre_tool_use_approval_test.go, hooks_wiring_test.go, before/after_llm_call_test.go, user_prompt_submit_test.go | run_loop/tests.rs: lifecycle_hooks_fire_in_order, blocking_hooks_stop_the_run, pre_tool_use_hook_can_allow_deny_or_ask, embedder_approval_answers_prompt | partial (via the HookDispatcher seam) |
| toolapproval_test.go | toolapproval.rs | ported |
| sessiontitle/generator_test.go (16), routed_cap_test.go (1) | sessiontitle.rs (11) | see "Sessiontitle test parity" below |
| modelpicker/search_test.go | modelpicker.rs | ported + unicode |
| model_switcher_test.go: TestDecorateModelChoices (1 func, 8 subtests) | runtime/modelcatalog.rs: decorate_default_marked_current_when_no_override_is_set, decorate_override_matching_a_known_choice_marks_it_current, decorate_synthesizes_choice_for_inline_override_not_in_list, decorate_appends_custom_refs_from_session_history, decorate_does_not_duplicate_custom_ref_already_in_list, decorate_non_provider_override_does_not_synthesize_a_fabricated_choice, decorate_custom_ref_matching_the_active_override_is_marked_current, decorate_does_not_mutate_the_input_slice; + 4 edge cases (decorate_dedupes_repeated_custom_refs, decorate_rewrites_stale_is_current_flags, decorate_multi_slash_ref_cuts_at_first_slash, decorate_ref_matching_is_case_sensitive) | 1:1 (8/8 subtests) + edge |
| catalog_test.go: TestIsEmbeddingModel (10 cases), TestMapModelsDevProvider (8 cases), TestCatalogMetadata_OmitsUnsupportedInputModalities | runtime/modelcatalog.rs: is_embedding_model_table, map_models_dev_provider_table, deliverable_input_modalities_filters_unsupported (infer drops video; google untouched; unknown provider zero-metadata; source never mutated) | 1:1; metadata-application part deferred (modelsdev::Model lacks Family/Cost) |
| catalog_test.go: TestGetAvailableProviders ×4, TestBuildCatalogChoices ×5; dmr_models_test.go (12 funcs); gateway_models_test.go (15 funcs) | — | deferred: modelsdev lacks Database/Family/Cost (ru-model), config lacks DiscoveryAvailableProviders (ru-config); discovery caches ride along (see Seams) |
| (wire format; Go tests it server-side) | runtime/modelcatalog.rs: model_choice_wire_format_matches_go_json_tags, model_choice_roundtrips_go_shaped_json, session_models_response_wire_format | extra: pins Go json tags (name/ref always, omitempty rest) for GET /api/sessions/:id/models |
| payload_test.go (7 func Tests) | runtime/payload.rs (8): load_team_request_round_trip, load_team_request_omits_empty_fields, load_team_request_non_serializable_fields_excluded, create_session_request_round_trip, create_session_request_omits_empty_fields, create_session_request_preserves_explicit_false_on_the_wire, create_session_request_non_serializable_fields_excluded, safety_policy_wire_uses_go_strings_and_omits_legacy | 7/7 ported + 1 extra (safety_policy wire strings + legacy omission); Go `json:"-"` fields (`Source`, `RunConfig`, `SafetyExplicit`, `GlobalPermissions`) omitted — no wire form and no Rust counterpart type; the exclusion tests pin the absent keys |
| contract_test.go (1 func Test `TestLocalRuntime_Contract`, 14 subtests via `runRuntimeContract`) | runtime/contract.rs (test-only): contract_current_agent_name_not_empty, contract_current_agent_info_carries_the_current_name, contract_set_current_agent_rejects_unknown_agents, contract_current_agent_tools_returns_slice_or_err_unsupported, contract_current_agent_toolset_statuses_does_not_panic, contract_restart_toolset_on_unknown_name_returns_error, contract_current_mcp_prompts_returns_non_nil_map, contract_execute_mcp_prompt_for_unknown_prompt_returns_error, contract_steer_accepts_a_message, contract_follow_up_accepts_a_message, contract_reset_startup_info_is_idempotent, contract_close_is_idempotent, contract_resume_on_a_fresh_runtime_is_non_blocking, contract_resume_elicitation_outside_elicitation_does_not_panic; + 6 extras pinning trait defaults (default_title_generator_is_none, default_cycle_agent_thinking_level_is_unsupported, default_set_agent_thinking_level_is_unsupported, default_available_models_is_empty, default_read_skill_content_reports_no_skills, default_on_elicitation_request_is_noop) | 1:1 (14/14 subtests) + extras; Go's remote-mirror factory not ported (no remote runtime yet); per-subtest Close cleanup omitted (no OS resources, Drop reclaims) |
| (prompts.go has no Go unit test; wire pinned here) | runtime/mcp.rs: prompt_info_wire_format_matches_go_json_tags, prompt_info_roundtrips_go_shaped_json | extra: pins Go json tags (all fields always serialize) |
| eventmerge_test.go (9 func Tests, 10 cases: `TestMergePreservesContentSessions` has text/reasoning subtests) + 2 benchmarks | runtime/eventmerge/merge_tests.rs (10 tests): merge_concatenates_agent_choice_content, merge_keeps_boundary_between_agents, merge_concatenates_partial_tool_call_arguments, merge_concatenates_tool_call_output, merge_never_joins_across_other_events, merge_preserves_content_sessions_text, merge_preserves_content_sessions_reasoning, merge_preserves_message_ids, merge_passes_through_non_delta_variants, reasoning_reset_is_ordering_barrier | 1:1 (10/10 cases; the subtest pair lands as two named tests). `TestMergeAcceptsUntypedSlices` → `merge_passes_through_non_delta_variants`: Go's `Merge[E any]` genericity exists for its untyped `[]any` events; the Rust `Event` enum already is the untyped container, so the same guarantee (non-delta pass-through) is pinned. Benchmarks deferred: no `[[bench]]` harness in the workspace; the O(N) `push_str`-per-chunk build is structural in `merge`. Go's `assert.Same` → `assert_eq` (Rust events are value types, moved through unchanged) |
| coalesce_test.go (10 func Tests) | runtime/eventmerge/coalesce_tests.rs (10 tests): coalesce_disabled_returns_input, coalesce_forwards_first_delta_immediately, coalesce_merges_deltas_within_window, coalesce_flushes_before_other_events, coalesce_keeps_parallel_tool_calls_apart, coalesce_flushes_pending_on_close, coalesce_flushes_early_when_pending_is_large, coalesce_drains_input_once_context_is_done, coalesce_preserves_content_and_order, coalesce_flushes_reasoning_before_reset | 1:1. Go `synctest` → tokio paused clock (`start_paused`, `advance`=sleep, `settle`=yields standing in for `synctest.Wait`, `try_recv` standing in for the non-blocking receives). `TestCoalesceDisabledReturnsInput` asserts channel identity in Go; Rust receivers are not comparable, so the same guarantee is pinned behaviourally (window ≤ 0 forwards without merging). `TestCoalesceDrainsInputOnceContextIsDone` drains any residual buffered event before asserting the close: Go's unbuffered `out` can hold none, the capacity-1 port can hold one (see Deviations) — found by a 15× flake loop, fixed test-side |
| plans/service_test.go, json_test.go | plans.rs (9): list/sort/metadata, get+create+errors, content cap, update preserve/conflict/force, set_status+delete, export (no-replace, force, dir, temp cleanup), concurrent single winner, publish_no_replace, JSON shapes | ported; symlink cases not ported (Windows dev box) |
| tools/builtin/agent/*_test.go | - | deferred (see mapping) |
| hooks wiring | runtime/hooks_executor.rs (3) | adapter mapping + no-hooks agent |

Edge cases beyond Go: cancellation while waiting for confirmation, during a slow tool and during fallback backoff; concurrent sessions on one runtime; steer + follow-up in one run; queue-full errors; stale resume decisions; core `Error::Status` classification; unicode in title truncation and model search.

## Store test parity (`pkg/session/store_*_test.go` → `session/store.rs`)

Gate counts (Go `func Test` per file → matching Rust tests in `store.rs` `mod tests`):

| Go file (func Tests) | Rust tests | Status |
|---|---|---|
| store_attributes_test.go (7) | — | DEFERRED (mgr-d): Rust `Summary` has no `attributes` field |
| store_close_test.go (1) `CloseWaitsForInFlightConnection` | — | not representable: rusqlite `Mutex<Connection>`, no pooled checkout to wait on |
| store_compaction_test.go (5) | `persist_compaction_stores_resulting_cost`, `persist_compaction_missing_row_upserts_across_stores`, `sqlite_persist_compaction_rolls_back_metadata_when_summary_insert_fails`, `sqlite_persist_compaction_snapshots_concurrent_metadata` (adapted: churn on clone, stores take `&Session`); + existing `compaction_summary_and_tokens_persist` | 4/5 ported; `TestCompactionSnapshotKeepsIndependentMetadata` covers Go-internal `compactionSessionSnapshot` — no Rust counterpart fn (snapshot = `Session::clone`, deep by construction); Rust `persist_compaction` cannot mutate the caller (`&Session`), documented in test |
| store_evaluation_test.go (4) | — | DEFERRED (mgr-d): `Evaluation`/`add_evaluation` not in Rust |
| store_memory_test.go (8) | `sqlite_from_connection_runs_migrations` (adapted), `sqlite_from_connection_round_trip_with_messages`, `in_memory_add_session_normalizes_imported_prompt_identity` (adapted: stored copy), `session_origin_cannot_change`, `add_session_rejects_conflicting_origin`, existing `session_origin_round_trip_and_lookup`, `concurrent_add_message_ids_unique` | 6/8 ported; `FromDB_NilDB` not representable (rusqlite `Connection` not nullable); `Migration23_LegacySummaryRowsReadAsZeroCost` not representable (baseline schema always has `cost`, no migration replay — see mapping deviations) |
| store_messageid_race_test.go (1) | existing `concurrent_add_message_ids_unique` (20 concurrent adds both stores + message count) | covered |
| store_persisted_fields_test.go (3) | `session_persisted_fields_of_defaults`, `session_persisted_fields_of_populated_values`, `session_persisted_fields_of_empty_maps_and_slices_use_defaults` (all adapted: encoding inlined in `upsert_meta`, pinned via raw stored columns; `PermissionsJSON` has no Rust column) | 3/3 ported (adapted) |
| store_subsession_test.go (8 func Tests; subtests: ExistingRow ×2, Rollback ×2, RejectsConflictingRow ×3, RejectsIncompleteSnapshot ×2) | `sqlite_add_sub_session_rollback` (both trigger stages), `sqlite_add_sub_session_new_row_rollback`, `sqlite_add_sub_session_after_compaction` (adapted), `sqlite_add_sub_session_existing_row` (both subtests), `sqlite_add_sub_session_nested_existing_rows`, `sqlite_add_sub_session_rejects_conflicting_row` (all 3 conflicts), `sqlite_add_sub_session_concurrent_completion`, `sqlite_add_sub_session_rejects_incomplete_snapshot` (both subtests), existing `sub_session_is_embedded_and_reloaded` | 8/8 ported (B1 landed) |
| store_update_message_test.go (1) | `stores_update_message_is_scoped_to_session` | 1/1 ported |

Production fixes landed with this wave (mgr-d decision 2026-12-26): **B2** `persist_compaction` upserts a missing session row and persists the canonical resulting cost (Go `applyCompaction`/snapshot INSERT … ON CONFLICT tokens+cost); **B3** SQLite `update_session` rejects origin reclassification (`ErrOriginMismatch`); **B4** InMemory `add_session` normalizes imported prompt identities (`withPromptID` UUID, on the stored copy); **B5** `upsert_meta` persists `Session.parent_id` when no explicit parent row is given (Go `addSessionTx`).

**B1 LANDED** (`qw-d1`): SQLite `add_sub_session` now mirrors Go `AddSubSession`/`saveSubSessionTx`/`validateSubSessionItems`/`subSessionItemKey`: empty-ID checks; a missing child row is inserted from the snapshot; an existing row must keep its origin (`ErrOriginMismatch`) and already belong to the parent (`ErrAlreadyExists`); stored history not covered by the snapshot is refused (`ErrAlreadyExists` — a stale completion can never erase independently persisted work; forward-scan key matching like Go's `next` cursor, subsession items keyed by child id, everything else by item JSON — Go's `Message.ID` zeroing is a no-op since that field is `json:"-"`/`#[serde(skip)]`); then metadata upsert, item-table replacement from the snapshot at explicit positions, nested sub-session items recursing through the same flow, and the parent reference inserted only when absent (`WHERE NOT EXISTS`), so repeated/concurrent completions never duplicate items. New helpers: `err_already_exists`, `is_already_exists`, `is_origin_mismatch`; `insert_item` split into a position wrapper + `insert_item_at`; `load_session`'s item loop extracted as `load_items` (shared with validation). Remaining deviations: (d) Go mutates the caller's `sub.ParentID` post-commit — the Rust `Store::add_sub_session` takes `&Session` and does not (pinned in the trait doc; reload to observe the link); the parent-existence check is a Rust addition (Go's SQLite store does not check, but its dangling reference would violate the foreign key anyway — Rust reports not-found instead); Go wraps insert errors with `%w` context while the Rust port surfaces the underlying error directly (the rollback tests assert the raw trigger message), semantic errors are flattened like the rest of the store.

## Session test parity (`pkg/session/{session,truncate,add_message_tool_result_cap}_test.go` → `session/tests.rs`)

Gate counts (Go `func Test` per file → matching Rust tests; `session/tests.rs` now 43 tests):

| Go file (func Tests) | Rust tests | Status |
|---|---|---|
| session_test.go (23) | `new_generates_v4_uuid`, `trim_messages_with_tool_calls_never_orphans`, `get_messages_with_tool_calls_balanced`, `get_messages_with_summary` (also Go `TestSummaryMessageContentMatchesGetMessages`: exact `summary_message_content` assertion added), `last_summary_most_recent_wins` (also the non-empty half of Go `TestGetMessagesAndLastSummary`), `get_messages_and_last_summary_empty` (empty half), `get_messages_instructions_are_cache_controlled`, `add_message_strips_cache_control` (+ `add_message_strips_request_assembly_marks` for Go `addMessageLocked`'s TurnScoped/Unstored clearing), `get_messages_extras_are_turn_scoped` (Go `TestGetMessages_ExtrasAreTurnScoped`), `get_messages_cache_control_with_summary_and_extras`, `get_last_user_messages`, `message_unmarshal_agent_name_compat`, `sanitize_tool_calls_cases` (+ `sanitize_drops_orphan_and_duplicate_results`), `get_messages_sanitizes_orphaned_tool_calls`, `transfer_task_prompt_excludes_parents`, `normalize_message_content_table`, `compaction_input_cases`, `embedded_sub_session_cost`, `get_all_errors_in_item_order`, `usage_only_does_not_consume_history_limit` | 21/23 ported; deferred: `TestEvalCriteriaUnmarshalJSON` (**B7**, mgr-d: `EvalCriteria` type absent from Rust) and `TestGetMessages_CacheControl` (tool-set instructions not wired into invariant system messages — documented deviation `session/mod.rs:11-12`; the cache-control marking itself is covered by `get_messages_instructions_are_cache_controlled` + `get_messages_cache_control_with_summary_and_extras`) |
| truncate_test.go (2) | `approximate_tokens_table` (Go `TestApproximateTokens`), `truncate_old_tool_content_cases` (Go `TestTruncateOldToolContent`, + integration `get_messages_max_old_tool_call_tokens`) | 2/2 ported |
| add_message_tool_result_cap_test.go (16) | tests 1–7 → `add_message_tool_result_cap_cases` (default-preserved, negative-disables, caps-at-ingestion, keeps-head-and-tail, boundary-unchanged, preserves-UTF8, non-tool-untouched); 8 → `add_message_max_tool_result_tokens_syncs_multi_content_text`; 9 → `add_message_max_tool_result_tokens_syncs_one_duplicate_and_bounds_identical_extra_text`; 10 → `add_message_max_tool_result_tokens_caps_inline_text_document`; 11 → `add_message_max_tool_result_tokens_does_not_mutate_caller_document` (adapted: Go's `NotSame` pointer check has no counterpart — Rust messages are owned values); 12 → `add_message_max_tool_result_tokens_bounds_aggregate_across_documents`; 13–16 → `truncate_middle_out_tiny_caps`, `truncate_middle_out_never_grows_short_input`, `truncate_middle_out_full_marker_when_budget_allows`, `truncate_middle_out_compact_fallback`; extra `cap_syncs_multi_content_duplicate` | 16/16 ported |

Production fixes landed with this wave:

- **B6** (mgr-d approved): `cap_tool_result_content` + `tool_result_textual_bytes` now model Go's inline-document handling — document `InlineText` counts toward the aggregate byte budget, is middle-out capped, copy-on-write (caller's document never mutated), and `Size` tracks the kept text (Go `capToolResultContent`, session.go).
- **B8a**: `Session::add_message` clears `turn_scoped` + `unstored` alongside `cache_control` (Go `addMessageLocked`: transcripts never carry request-assembly marks).
- **B8b**: `get_messages_and_last_summary` marks copies of caller-supplied extras `turn_scoped = true` (Go `getMessages`, session.go:2773-2780); the caller's messages stay untouched.

## Sessiontitle test parity (`pkg/sessiontitle/{generator,routed_cap}_test.go` → `sessiontitle.rs`)

Gate counts (17 Go `func Test`s → `sessiontitle.rs` `mod tests`, now 11 fns; several Go tests map into one Rust table/loop test):

| Go test | Rust test(s) | Status |
|---|---|---|
| `TestNilGenerator` | `no_candidates_is_none` | partial: Rust `Option` encodes eligibility at construction (`New(vec![])`/`from_completers(vec![])` → `None` asserted); Go's callable nil receiver returning `("", nil)` is unrepresentable |
| `TestGenerateOnceUsesTitleHeadroomAndClearsStructuredOutput` | — | DEFERRED: provider clone/options stack (`MaxTokens=128`, StructuredOutput cleared, NoThinking, GeneratingTitle) — documented deviation `sessiontitle.rs:3-5` |
| `TestGenerator_Generate_FallsBackOnStreamCreateError` / `…FallsBackOnRecvError` / `…FallsBackOnEmptyOutput` | `falls_back_on_create_recv_and_empty_errors` (3-script loop: create fail, stream error, empty title; asserts fallback title + call counts) | 3/3 ported |
| `TestGenerator_Generate_AllModelsFail_ReportsEachModel` | `all_fail_reports_each_model` (aggregate prefix + per-model tags + leaf errors; + empty-user-messages → `""`) | ported |
| `TestNew_ImageOutputCandidateFallsThroughOnFailure` | `image_output_candidate_falls_through_on_failure` | ported (adapted: Rust `Provider` has no output-capability config; the failing candidate pins the same New-eligibility + fallthrough invariant) |
| `TestNew_AllImageOutputCandidatesRemainEligible` | `all_image_output_candidates_remain_eligible` | ported (adapted as above) |
| `TestNew_NoUsableCandidates_ReturnsNil` / `TestNewFromCompleters_NoUsableCandidates_ReturnsNil` | `no_candidates_is_none` | 2/2 ported |
| `TestNew_KeepsUndeclaredAndExplicitFalseCandidates` | `keeps_undeclared_and_explicit_false_candidates` | ported (adapted: capability declarations unrepresentable; pins order-keeping + untried candidate never called) |
| `TestGenerator_Generate_Completer` / `…CompleterFallsBackAndReportsEachFailure` | `completers_and_refinement_support` (system prompt + numbered user messages; aggregate prefix; per-completer error tags; failing→working fallthrough with call counts) | 2/2 ported |
| `TestGeneratorCloneFailuresExhaustCandidates` | — | DEFERRED: `RebuildProvider`/`ErrNoRebuilder` clone stack (same deviation as above) |
| `TestGenerator_GenerateAutoCapsAtMaxAutoCandidates` | `generate_auto_caps_candidates` (cap → error + untouched third candidate; uncapped `generate` reaches it) | ported |
| `TestGenerator_RefineBoundsContextAndParsesKeepOrReplacement` | `refine_keep_or_replace` (KEEP normalization, replacement, empty-current no-op, `Original request` anchor, recent user/assistant turns, tool-message exclusion `MUST_NOT_APPEAR`) + `completers_and_refinement_support` (completers don't support refinement) + `bounding_and_sanitizing` (`parse_refine_response` backtick/KEEP) | ported |
| `TestGenerateOnceHonorsRoutedTokenCap` (routed_cap_test.go) | — | DEFERRED: httptest + openai registry + routing rules + `options.WithMaxTokens` stack; `max_completion_tokens=256`/`reasoning_effort=none` assertions need the provider stack absent from Rust core |

Tally: 17 Go → 13 ported/covered, 4 deferred (`TestNilGenerator` nil-receiver aspect, headroom/structured-output, clone-failures, routed-token-cap — all provider clone/options-stack deviations).

## Skipped Go runtime tests (and why)

Ported equivalents above cover the loop core. These `pkg/runtime/*_test.go` files are skipped because the feature they test is not ported (their packages are missing in Rust):

- Routing (`routing*_test.go`, `agent_router_test.go`, `force_handoff_test.go`, `with_agent_model_test.go`): pkg/runtime routing + evaluators.
- Budgets (`budget*_test.go`, `compaction_budget_test.go`, `native_compaction_budget_test.go`, `server_fallback_budget_test.go`, `empty_response_cost_test.go`, `fallback_billing_evidence_test.go`, `fallback_pricing_test.go`, `attempt_cost_test.go`, `cost_test.go`, `service_tier_cost_test.go`, `routing_pricing_test.go`): pkg/budget, modelsdev pricing tiers, UsageAttempts.
- Durable runs, journal, resume handshake (`durable_test.go`, `toolexec/journal_test.go`, `resume_handshake_test.go`, `stream_retry_persistence_test.go`, `stream_checkpoint_test.go`): RunStore and answer-draft checkpoints.
- Media / artifacts (`generated_media_*`, `materialize_generated_media_test.go`, `media_escape_test.go`, `image_*`, `strip_*`, `artifacts/*`): core has no media deltas.
- Provider-specific state (`openai_*`, `claude5_*`, `gemini_finish_reason_test.go`, `provider_state_test.go`, `runtime_response_api_test.go`, `server_fallback_test.go`, `reasoning_reset_test.go`, `chat_completions_*`, `native_compaction_test.go`): OpenAIResponse/ProviderState/ServerFallback fields absent in core.
- Structured output (`structured_output_test.go`, `schema_enforcement_test.go`): structured-output tool mode.
- Elicitation, OAuth, MCP apps, MCP prompts (`elicitation*_test.go`, `oauth_noninteractive_test.go`, `codemode_events_test.go`, `toolset_events_test.go`, `toolsetstatus_test.go`, `ontoolschanged_race_test.go`, `extra_toolsets_test.go`, `openai_tool_search_integration_test.go`, `tool_catalog_test.go`, `client_tools_test.go`): elicitation bridge, MCP, toolset lifecycle not wired.
- Skills, prompt files, commands, harnesses (`skill_*`, `prompt_file_guard_test.go`, `prompt_announcement_test.go`, `commands_test.go`, `command_*`, `harness*_test.go`): skills/harness/commands packages.
- Background agents, worktrees, live sessions (`background_*`, `live_sessions_test.go`, `toolexec/todo_order_test.go`, `todo_test.go`, `plan_events_test.go`, `think_test.go`): tools/builtin/agent, worktree, todo/plan/think builtins.
- Model switching/catalog (`model_switcher_test.go`, `model_picker_test.go`, `modelcatalog/*`, `lazy_model_store_test.go`, `model_context_test.go`, `catalog_fallback_test.go`): modelcatalog + provider registry.
- Other: `cache_test.go` (response cache builtin), `telemetry_test.go`, `session_span_test.go`, `fallback_span_test.go` (OTel), `remote/*`, `wire/*` (remote runtime, server crate), `eventmerge/*`, `inspection` (later waves), `context_breakdown_test.go`, `transforms*_test.go` (message transforms), `background_compaction_test.go`, `compaction_model_integration_test.go`, `compaction_unknown_window_test.go` (dedicated compaction model / background compaction), toolexec `tool_phases*`, `tool_document_redaction_test.go`, `result_meta*`, `shell_grant_test.go`, `confirm_test.go`, `permissions_test.go` command-grant cases (tool_input_transform/tool_guard lanes, ConfirmAndRun, argument-pattern checker).