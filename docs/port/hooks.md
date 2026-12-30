LOGIC: 159/159 Go funcs = 100% (g-config audit 2027-01: every non-test func of `pkg/hooks` + `pkg/hooks/builtins` checked against `crates/hooks`; `annotateHookSpan` completed (decision_reason, permission_allowed, modified_input, summary/transition, content-capture-gated text, `WithoutContentCapture` for hidden tool input) and snapshot `logPatch` scope/label added in this audit; snapshot session helpers `getSession`/`setTurn`/`popTurn`/`setTool`/`popTool`/`popCheckpoint`/`popHistoryTail` are inlined into `SnapshotBuiltin::with` closures). N/A, excluded: js/wasm-only `add_environment_info_js.go`, `limit_large_tool_results_js.go`, `register_runtime_small.go` (4 funcs).

# `ruagent-hooks` port notes

Owner: `ru-hooks`. Crate: `crates/hooks`. Ports `pkg/hooks` and `pkg/hooks/builtins`.
Event contracts (`pkg/hooks/events`) live in `ruagent_config::hook_events` and are reused, not copied.
Deps: core, config, platform (modelinfo), support (concurrent, safety). No dependency on `model`.

Status: **done** for the runtime API (build from config, dispatch by event, aggregate) and the round-2
interim-seam replacement. 295 tests pass (`cargo test -p ruagent-hooks`; verified on macOS, previously on
Windows) and `cargo clippy -p ruagent-hooks --all-targets` is clean for this crate (remaining warnings in
`ruagent-support`/`ruagent-platform-ext` belong to their owners). rustfmt is not adopted repo-wide (core,
config and support all differ from it), so no fmt gate applies per crate. The build has zero warnings with
default features and with `--no-default-features`.

## Public API (agreed with ru-runtime-loop)

| Go | Rust |
|---|---|
| `NewExecutor(cfg, wd, env)` / `NewExecutorWithRegistry` | `Executor::new(Option<&Config>, &str, Option<Vec<String>>)` / `Executor::with_registry(.., Option<Arc<Registry>>)` |
| `(*Executor).Dispatch(ctx, event, *Input) (*Result, error)` | `async Executor::dispatch(&self, &Context, &EventType, &mut Input) -> anyhow::Result<HookResult>` |
| `Has`, `ForWorkingDir` | `has`, `for_working_dir` |
| `EventType` consts `EventPreToolUse`, … `EventPreToolUsePreYolo` | `EventType::PRE_TOOL_USE`, … `EventType::PRE_TOOL_USE_PRE_YOLO` |
| `Input`, `Output`, `HookSpecificOutput`, `Result` | same names, snake_case fields; `Result` → `HookResult` |
| `Registry`, `NewRegistry`, `Register`, `RegisterBuiltin`, `Lookup*`, `Clone`, `DefaultRegistry` | `Registry::new`, `register`, `register_builtin`, `lookup`, `lookup_builtin`, `clone_registry`, `DEFAULT_REGISTRY` |
| `Handler`, `HandlerResult`, `HandlerEnv`, `HandlerFactory`, `BuiltinFunc`, `EnvFromContext` | `Handler` trait, same structs, `builtin_fn`, `env_from_context` |
| `ModelClient`, `NewModelFactory`, `RegisterResponseShape/Schema` | same (`new_model_factory(Option<Arc<dyn ModelClient>>)`) |
| `NewEvaluatorFactory(lookup, WithRoutingDefaults)` | `new_evaluator_factory(Option<EvaluatorLookup>, EvaluatorOptions::default().with_routing_defaults(..))` |
| `builtins.Register`, `RegisterRuntime`, `ApplyAgentDefaults`, `AgentDefaults`, `AutoInjector`, `GuardPromptFiles`, `WarnIfSaferShellConfigured`, `RegisterSnapshot`, `RegisterKeepAwake`, `BoundToolMessages`, `BoundToolResult`, `RedactJSON` | `builtins::register(&Registry, Options)`, `register_runtime`, `apply_agent_defaults(Option<Config>, &AgentDefaults) -> Option<Config>`, `AutoInjector` trait, `guard_prompt_files`, `warn_if_safer_shell_configured`, `register_snapshot(r, enabled, Arc<dyn SnapshotManager>)`, `register_keep_awake(r, enabled, Option<Acquire>)`, `bound_tool_messages`, `bound_tool_result`, `redact_json` |

## Module map

| Go file | Rust module |
|---|---|
| `types.go` | `types` |
| `config.go`, `contracts.go`, `hook_templates.go` | `config` |
| `handler.go` | `handler` |
| `executor.go`, `pipeline.go` | `executor` |
| `protocol.go` | `protocol` |
| `model_handler.go`, `shape_guard_decision.go`, `shape_pre_tool_use_decision.go` | `model_handler` |
| `model_prompt.go`, `model_prompt_off.go` | `model_prompt` (+ `template`) |
| `evaluator_handler.go`, `evaluator_routing.go` | `evaluator_handler` |
| `pkg/evaluator` (contract only) | `evaluator` (re-export of `platform::evaluator`) |
| `pkg/shellpath` | `ruagent_support::shellpath` (interim copy deleted) |
| `github.com/docker/portcullis` (subset) | `portcullis` |
| `builtins/*.go` | `builtins::*`, one module per Go file (git helpers merged into `add_git`) |

## Patterns mapped

- **Registry/factory**: hook type → `HandlerFactory` map plus builtin name → `BuiltinFunc` map (`support::concurrent::Map`). The builtin factory captures the registry's builtin table (`Arc`), replacing Go's method value `r.builtinFactory`.
- **Interfaces → traits**: `Handler`, `ModelClient`, `Evaluator`, `AutoInjector`, `SnapshotController`, plus seams `PromptFiles`, `SnapshotManager`/`SnapshotRepo`, `HttpDoer`.
- **Functional options**: `builtins::Options::with_http_post_client` (`with_prompt_files` was removed with the `PromptFiles` seam, deviation 8), `EvaluatorOptions::with_routing_defaults`.
- **context.Context**: `ruagent_core::context::Context`. The hook timeout is a `tokio::select!` against `sleep(timeout)` and parent cancellation; the handler gets a child context that is cancelled on timeout. Builtin env travels as a typed context value, like Go's `hookEnvKey`.
- **Concurrency**: non-rewrite events run hooks with `futures::join_all` (results stay in config order, like `concurrent.MapSlice`); rewrite events run sequentially (`run_pipeline`).
- **Build tags**: `docker_agent_no_hook_templates` → feature `hook-templates` (default on). js/wasm variants are not ported; `portable_builtin_names()` mirrors `RuntimeBuiltinNames`.
- **Package-level registries** (response shapes/schemas) → `LazyLock` statics preloaded with `guard_decision` and `pre_tool_use_decision`.

## Deviations

1. **`Result` → `HookResult`** so it does not shadow `std::result::Result`; internal `hookResult` → `HookRun`.
2. **Go nil vs empty**: kept with `Option` where the wire distinguishes them (`updated_input`, `updated_messages`, `updated_tool_response`, `updated_tool_documents`, `metadata`, `transition`, `continue`). `updated_tool_result_meta` uses `Some(Value::Null)` for an explicit JSON `null`. `Input.tool_input` is a plain map (omitempty makes nil and empty identical on the wire). In `rewritten_input`, a `null` metadata rewrite clears `tool_result_meta` to `None`; the next hook sees no metadata either way.
3. **Templates**: Go `text/template` is replaced by `template`, a subset (fields, pipelines, parens, `if/else if/else/with/range`, comments, trim markers, `and or not len index print printf println eq ne lt le gt ge`, plus `toJSON`/`truncate` for model prompts). No variables, `define`/`template`/`block`. Fields use Go names (`.SessionID`); nested chat messages/documents are JSON-keyed maps. `truncate` cuts on a char boundary instead of mid-rune.
4. **Strict output**: Go `DisallowUnknownFields` is emulated by checking keys of the output, `hook_specific_output`, `transition`, instruction contexts and documents (not nested chat messages). Go's case-insensitive key matching is not reproduced.
5. **No serialization-failure path**: `serde_json::Value` always serializes, so the Go "unserializable input/rewrite/meta" branches are unreachable (kept in code, untested).
6. **Handler error and result are exclusive**: `Handler::run` returns `anyhow::Result<HandlerResult>`; Go can return both. Command handlers only error on spawn failure, where Go's stdout/stderr are empty anyway.
7. **Command env**: OpenTelemetry trace-context env injection (`genai.InjectTraceContextEnv`) is not done. Tracing spans carry event, count, agent, session, allowed, exit code, decision; Go's other span attributes and GenAI content capture are not ported (no otel in the workspace yet).
8. **Interim seams** (to replace when the owning ports land; do not grow them):
   - Replaced (committed, verified): `interim` deleted, hooks use `support::shellpath`; `evaluator` re-exports `platform::evaluator`; `http_post` uses `platform::httpclient::ssrf::{new_safe_client, guard_url}`; `add_prompt_files` calls `platform_ext::promptfiles` directly (`PromptFiles` trait and `Options::with_prompt_files` removed); `snapshot` defaults to `platform_ext::snapshot` via `shadow_git_manager` (the `SnapshotManager` trait stays as a test seam, `register_snapshot_with`).
   - `builtins::unload::unload_url`: `dmrmodels.UnloadURL` → `model::provider::dmr` (still interim).
   - `builtins::keep_awake::Acquire`: the OS inhibitor (`rumpl/keepawake`) has no Rust port; the default acquire is a logged no-op.
9. **portcullis**: partial rule set (GitHub tokens with CRC32 checksum, fine-grained PAT, GitLab, Hugging Face, Docker PAT/OAT, AWS key IDs, OpenAI, Anthropic, Slack, Google API keys, Stripe, npm, JWT, PEM private keys). Upstream has ~240 rules.
10. **chat::Message**: core now has `tool_result_meta`, `provider_state`, `compaction`, and `redact_secrets` scrubs them (`request_context` only; signed content/blocks are left alone). `Message.role` is required when decoding `updated_messages` (Go defaults it).
11. **add_user_info**: username/hostname from env (`USERDOMAIN\USERNAME`/`COMPUTERNAME` on Windows, `USER`, `/etc/hostname` on unix); Go's "Full name" line is omitted.
12. **Cancellation message**: a parent cancel is reported as `cancelled: context canceled`; Go reports `timed out` when the parent context had a deadline.

## Test ledger

Status: `ported` / `adapted` / `skipped` — literal words (parity.py counts only
`ported`/`adapted` as covered; `skipped` rows keep the gap visible). Rust paths are
relative to `crates/hooks/src`.

### pkg/hooks

| Go test | Rust test | Status |
|---|---|---|
| hooks_test.go: TestHookGetTimeout, TestConfigIsEmpty, TestInputToJSON, TestOutputShouldContinue, TestOutputIsBlocked, TestNewExecutor, TestExecutorNilConfig, TestCompiledMatcherMatchTool | `tests::hooks_test::{hook_get_timeout, config_is_empty, input_to_json, output_should_continue, output_is_blocked, new_executor, executor_nil_config, compiled_matcher_match_tool}` | ported |
| hooks_test.go: TestExecutePreToolUseWithEchoCommand, TestExecutePreToolUseBlockingExitCode, TestExecutePreToolUseNoMatchingHooks, TestExecutePreToolUseWithJSONOutput, TestExecutePreToolUseFailsClosedOnNonzeroExit, TestExecutePostToolUse, TestExecuteSessionStart, TestExecuteSessionEnd, TestExecuteOnUserInput, TestExecuteStop, TestExecuteNotification | same names in snake_case | ported |
| hooks_test.go: TestExecuteStopReceivesResponseContent, TestExecuteNotificationReceivesLevel | `execute_stop_receives_response_content`, `execute_notification_receives_level` | ported (return early without jq on unix) |
| hooks_test.go: TestExecuteHooksWithContextCancellation, TestExecutePostToolUseDoesNotFailClosedOnError | same | adapted: parent cancelled by a task after 100ms instead of `WithTimeout` |
| hooks_test.go: TestPlainStdoutBecomesAdditionalContext, TestExecuteBeforeCompactionAllowedByDefault, TestExecuteBeforeCompactionBlocksWithExitCode2, TestExecuteBeforeCompactionSurfacesSummary, TestExecuteAfterCompactionIsObservational, TestInputCompactionFieldsSerialize | same | ported |
| hooks_test.go: TestExecuteBeforeCompactionFirstSummaryWins | same | ported (asserts "first": aggregation is in config order) |
| aggregate_test.go: TestAggregateTracksMostRestrictiveDecision, TestAggregateDecisionEmptyForNonPreToolUse, TestAggregateMergesPermissionRequestMetadata, TestAggregateIgnoresMetadataForUnrelatedEvent, TestAggregatePreToolUsePreYolo_MergesMetadata, TestAggregatePreToolUseDefault_IgnoresMetadata | `tests::aggregate_test::*` | ported |
| builtin_test.go: TestRegisterBuiltinValidation | `register_builtin_validation` | adapted: nil-function case not representable |
| builtin_test.go: TestExecutorDispatchesBuiltinHook, TestBuiltinHookUnknownNameIsRejected, TestBuiltinHookEmptyNameIsRejected, TestBuiltinHookHonorsWorkingDir, TestBuiltinHookWithoutWorkingDirKeepsInputCwd, TestBuiltinHookHonorsEnv, TestBuiltinHookWithoutEnvInheritsProcess, TestBuiltinHookErrorFailsClosed | `tests::builtin_test::*` | ported |
| contracts_test.go: TestEventContractsMatchConfigurationAndSchema | `event_contracts_match_configuration_and_schema` | adapted: fills every event via `add_hooks` instead of reflection; reads `../docker-agent/agent-schema.json`, skips if absent |
| contracts_test.go: TestStrictOutputContractCapabilities, TestEventContractsDoNotSurfaceUnusedContext | same | ported |
| contract_widening_test.go: TestPostToolUseBlockProducesDenyResult, TestBeforeLLMCallBlockProducesDenyResult, TestPostToolUseContinueFalseProducesDenyResult, TestUserPromptSubmitBlockProducesDenyResult, TestUserSteeringMessagesSubmitBlockProducesDenyResult, TestUserFollowupSubmitBlockProducesDenyResult, TestPreCompactBlockProducesDenyResult, TestSubagentStopReceivesAgentName, TestPermissionRequestAllowProducesPermissionAllowed, TestPermissionRequestDenyProducesDenyResult | `tests::contract_widening_test::*` | ported |
| dedup_test.go: TestHookIdentityIncludesEveryField | same | adapted: exhaustive destructure replaces reflection |
| dedup_test.go: TestExecutorDedupsIdenticalDefinitions, TestHookIdentityCollectionsAndBoundaries, TestExecutorDedupIsPerDispatchAndKeepsFirstMatch, TestExecutorRunsDistinctCommandEnvironments, TestExecutorRunsDistinctBuiltinEnvironments, TestExecutorRunsDistinctModelHooks | `tests::dedup_test::*` | ported |
| dispatch_test.go: TestExecutorHasIsGeneric | `executor_has_is_generic` | ported |
| failure_test.go: TestHookFailurePolicyMatrix, TestStrictHookOutputProtocol, TestStrictHookRejectsWrongEventAndUnsupportedOutput, TestUnsupportedBlockOutputsWarn, TestOutputEventNameIsCompatibilityMetadata | same | ported |
| failure_test.go: TestHiddenToolInputWithholdsHookErrors | same | adapted: tracing capture subscriber replaces slog capture |
| failure_test.go: TestHiddenToolInputKeepsHookTextOffTheSpan | same | adapted: visible-input half not ported (no hook text on spans, deviation 7) |
| failure_test.go: TestInvalidDispatchInput | `invalid_dispatch_input` | adapted: nil input not representable; unknown event ported |
| handler_test.go: TestExecutorHandlerErrorPreservesStderr | same | adapted: handler returns `Ok` with stderr + exit -1 (deviation 6) |
| handler_test.go: TestExecutorDispatchesToCustomHandler, TestExecutorUnregisteredTypeIsRejected, TestExecutorHandlerErrorDeniesPreToolUse, TestCommandHookUsesPerHookEnvAndWorkingDir, TestCommandHookExpandsEnvRefs, TestCommandHookDefaultsToExecutorWorkingDir, TestHookOnErrorBlockCanDenyNonFailClosedEvent, TestRegistryClone, TestRegistryClonePreservesBuiltinFactoryOverride | `tests::handler_test::*` | ported |
| evaluator_handler_test.go: TestEvaluatorHandlerRejectsMissingEvaluator, TestEvaluatorHandlerRejectsInvalidResults, TestEvaluatorHandlerForwardsOnlyToolStateAndContext, TestEvaluatorHandlerPropagatesCancellation, TestEvaluatorHookExecutorFailsClosed | same | adapted: Option lookup, nil result via `evaluator_outcome(None)`, error-text checks |
| evaluator_handler_test.go: TestNewEvaluatorFactoryRejectsInvalidConfig, TestNewEvaluatorFactoryRejectsMissingLookup, TestEvaluatorFactoryResolvesAgentScopeAtRun, TestEvaluatorHandlerPolicy, TestEvaluatorHandlerRejectsNonGuardInput, TestEvaluatorFactorySnapshotsPolicy, TestEvaluatorHookExecutorAllowIsAdvisory | `tests::evaluator_handler_test::*` | ported |
| model_handler_test.go: TestRegisterResponseShapeRejectsBadInput | same | adapted: nil shape not representable |
| model_handler_test.go: TestNewModelFactoryRejectsMissingFields, TestNewModelFactoryRejectsBadTemplate, TestNewModelFactoryRejectsUnknownSchema, TestModelHandlerRendersPromptAndForwardsContext, TestModelHandlerForwardsStructuredOutputSchema, TestModelHandlerPropagatesClientErrors, TestPreToolUseDecisionShape, TestPreToolUseDecisionShapeIsRegistered, TestLookupShapeDefault, TestRegisterResponseShapeRoundTrip, TestNilModelClientFailsAtFirstDispatch, TestPromptTemplateTruncateHelper | `tests::model_handler_test::*` | ported (`TestPreToolUseDecisionShape` renamed `pre_tool_use_decision_shape_table` to avoid shadowing the imported fn) |
| model_prompt_off_test.go: TestModelHookTemplatesDisabled | `model_hook_templates_disabled` | ported (`--no-default-features`) |
| pipeline_test.go: TestPipelineFailuresKeepPriorRewriteAndRunRemainingHooks | same | adapted: JSON includes `"role"` (deviation 10) |
| pipeline_test.go: TestPipelineInvalidRewritePreservesDenyAndInput | — | skipped: needs an unserializable value (deviation 5) |
| pipeline_test.go: TestPipelineToolInputPatchesCompose, TestPipelineMessagesCompose, TestPipelineToolResponseComposesAndPreservesEmptyRewrite, TestPipelineToolDocumentsCompose, TestPipelineToolInputEmptyPatch, TestPipelineNoRewrite, TestNonTransformEventsRemainConcurrent, TestPipelineTimeoutDoesNotCancelNextHook, TestPipelineModelJudgeSeesRewrittenInput | `tests::pipeline_test::*` | ported (timing tests use paused time) |
| prompt_file_guard_test.go: TestPromptFileGuardProtocol, TestPromptFileGuardModel, TestPromptFileGuardTimeout | `tests::prompt_file_guard_test::*` | ported |
| result_meta_test.go: TestPipelineResultMetadataComposesIndependentlyOfText | same | ported |
| result_meta_null_test.go: TestParseStdoutJSONMetadataPresence | same | adapted: null clears to `None` (deviation 2) |
| routing_test.go: TestRoutingEvaluatorDecision, TestToolGuardEvaluatorBehaviorUnchangedByRoutingSupport, TestIdenticalRoutingHooksDeduplicate | same | adapted: nil-result row via `decide`; `is_err` for exit -1; derived `PartialEq` for `sameHook` |
| routing_test.go: TestControlEventProtocol, TestControlOutputIsStrictEvenWhenHookIsPermissive, TestTransitionRejectedOnObservationalEvents, TestConflictingTransitionsBlock, TestRoutingMetadataSurvivesAggregation, TestRoutingEvaluatorHonoursProviderProbabilityTolerance, TestRoutingEvaluatorTerminalErrorsDoNotFallBack, TestRoutingEvaluatorProjectionAndMetadata, TestRoutingEvaluatorHandlerConfiguration | `tests::routing_test::*` | ported |
| routing_gemini_test.go: TestRoutingWithGeminiEvaluatorAcceptsRoundedProbabilities | same | adapted: fake Gemini-like evaluator (provider unported) |
| skill_guard_test.go: TestContentGuardCommandRejectsAmbiguousJSON | same | adapted: last lenient check differs (deviation 4) |
| skill_guard_test.go: TestSkillGuardExplicitVerdicts, TestSkillGuardModel, TestGuardDecisionOtherEvents, TestSkillGuardTimeout, TestGuardDecisionRejectsAmbiguousJSON | `tests::skill_guard_test::*` | ported |
| tool_documents_json_test.go: TestToolDocumentsJSONRoundTripDistinguishesNilFromEmpty | `tool_documents_json_round_trip_distinguishes_nil_from_empty` | ported |
| tool_phases_test.go: TestDispatchSerializationFailureBlocksPreApprovalEvents | — | skipped: unreachable (deviation 5) |
| tool_phases_test.go: TestToolInputTransformComposesPatchesAndKeepsInputEventName, TestToolInputTransformFailurePolicy, TestToolGuardAggregatesMostRestrictiveVerdict, TestToolGuardFailsClosed | `tests::tool_phases_test::*` | ported |
| helpers_*_test.go, main_test.go | `tests::helpers` | ported (helpers; no shell warm-up needed) |
| — (new) | `tests::edge_cases_test::*` (13): command/builtin timeout, non-zero exit warn, on_error ignore/block, malformed and trailing JSON, strict plain text and unknown field, unicode stdout, builtin cancellation, unknown event, concurrent dispatches | new |
| — (new) | `template::tests` (3), `portcullis::tests` (5) | new (`interim::tests` (3) deleted with `interim.rs`) |

### pkg/hooks/builtins

| Go test | Rust test | Status |
|---|---|---|
| add_context_test.go: TestAddContext, TestAddContextNoop, TestAddContextTemplateErrors, TestAddContextDispatch; add_context_off_test.go: TestAddContextHookTemplatesDisabled | `builtins::tests::add_context_test::*` | ported; nil-input rows skipped (Rust takes `&Input`) |
| add_date (builtins_test.go): TestAddDateReturnsTodaysDate | `builtins_test::add_date_returns_todays_date` | ported |
| add_directory_listing_test.go: TestAddDirectoryListingIncludesFilesAndDirs, TestAddDirectoryListingTruncatesLongList, TestAddDirectoryListingEmptyOrNoCwdIsNoop, TestAddDirectoryListingUnreadableDirIsNoop | `add_directory_listing_test::*` | ported; nil-input call skipped |
| add_environment_info_test.go: TestEnvironmentInfo | `add_environment_info_test::environment_info_block` | ported (`TestEnvironmentInfo` renamed to avoid shadowing the module fn) |
| add_environment_info_js_test.go (js/wasm build tag; same `TestEnvironmentInfo` entry point as above), limit_large_tool_results_js_test.go: TestLimitLargeToolResultsBrowserBoundsMCPResponse, TestLimitLargeToolResultsBrowserSessionEndIsNoop | — | skipped: js/wasm only |
| add_git_diff_test.go: TestAddGitDiffStatModeShowsTouchedFile, TestAddGitDiffFullModeShowsHunks, TestAddGitDiffCleanTreeIsNoop, TestAddGitDiffNoCwdOrNotARepoIsNoop; add_git_status_test.go: TestAddGitStatusReportsUntrackedFiles, TestAddGitStatusNoCwdIsNoop, TestAddGitStatusNotARepoIsNoop; add_recent_commits_test.go: TestAddRecentCommitsListsHistory, TestAddRecentCommitsHonorsLimitArg, TestAddRecentCommitsInvalidLimitFallsBack, TestAddRecentCommitsEmptyRepoIsNoop, TestAddRecentCommitsNoCwdOrNotARepoIsNoop; git_test.go: TestGitOutputUsesHookEnv, TestIsGitRepo | `add_git_*_test::*`, `git_test::*` | ported (skip without git); nil-input calls skipped; `TestIsGitRepo` renamed `is_git_repo_cases` |
| add_user_info_test.go: TestAddUserInfoEmitsHostAndUser, TestAddUserInfoIgnoresInputCwd | `add_user_info_test::*` | adapted: env-derived expectations (deviation 11) |
| bound_tool_messages_test.go: TestBoundToolResultAllowList, TestBoundToolMessagesPreservesHistoryAndPairing, TestBoundToolMessagesRequiresMatchingSavedDefinition, TestBoundToolMessagesReadFileHeadAndEmptyID, TestBoundToolResultBoundaries | `bound_tool_messages_test::*` | ported |
| builtins_test.go: TestRegisterInstallsAllBuiltins, TestAddEnvironmentInfoUsesInputCwd, TestAddEnvironmentInfoNoCwdIsNoop, TestApplyAgentDefaultsAlwaysInjectsLargeResultLimiter, TestApplyAgentDefaultsPromptFilesDepth, TestApplyAgentDefaultsInjectsExpectedEvents, TestApplyAgentDefaultsAppendsToUserHooks, TestApplyAgentDefaultsOrdersTransformsAroundRedaction, TestTransformPipelineRedactsBeforeSpillingLargeOutput | `builtins_test::*` | ported |
| builtins_test.go: TestAddPromptFilesReadsFromCwd, TestAddPromptFilesListsNestedFiles, TestAddPromptFilesDepthArgIsNotAFilename, TestAddPromptFilesUnusableDepthIsIgnored, TestAddPromptFilesMissingFileIsTolerated, TestAddPromptFilesNoArgsIsNoop | `builtins_test::add_prompt_files_*` | ported: real `platform_ext::promptfiles` (deviation 8); the `FsPromptFiles` stand-in and `Options::with_prompt_files` are gone |
| builtins_test.go: TestLimitLargeToolResultsStoresFullOutputAndReturnsTailNotice, TestLimitLargeToolResultsPreservesUTF8Tail, TestLimitLargeToolResultsCleansSessionTempDir, TestLimitLargeToolResultsNoopsForInternalCategory, TestLimitLargeToolResultsCapsExternalToolCategories, TestLimitLargeToolResultsTriggersOnLineCount, TestLimitLargeToolResultsNoopsForSmallOutput, TestLimitLargeToolResultsReadFileKeepsHeadWithRangedReadNotice, TestLimitLargeToolResultsReadFileContinuationRespectsRequestedStartLine, TestLimitLargeToolResultsReadFileSingleLongLineDoesNotSuggestLoopingRead, TestLimitLargeToolResultsReadFileHeadPreservesUTF8, TestLimitLargeToolResultsShellKeepsTail, TestLimitLargeToolResultsMCPReadFileKeepsTail | `builtins_test::limit_large_tool_results_*` | adapted: unique session IDs instead of `TMPDIR` override |
| builtins_test.go: TestRegisterSnapshotInstallsBuiltin, TestRegisterSnapshotDisabledStillExposesController, TestSnapshotControllerAutoInjectWiresFourEvents, TestSnapshotControllerAutoInjectDisabledIsNoop | `builtins_test::*` | adapted: fake `SnapshotManager` |
| dedup_test.go: TestAgentDefaultsDeduplicateIdenticalHooks | `dedup_test::agent_defaults_deduplicate_identical_hooks` | ported |
| http_post_test.go: TestHTTPPostSendsBodyToURL, TestHTTPPostEmptyBodyIsAllowed, TestHTTPPostNoOpWithoutURL, TestHTTPPostSwallowsErrors, TestHTTPPostRejectsNonHTTPSchemes, TestHTTPPostHonoursContextCancellation | `http_post_test::*` | ported (wiremock, loopback `ReqwestDoer`) |
| keep_awake_test.go: TestKeepAwakeLifecycle, TestKeepAwakeFailure, TestKeepAwakeRegistration | `keep_awake_test::*` | ported (`ErrorIs` → message check) |
| limit_large_tool_results_other_test.go: TestLimitLargeToolResultsSpillFailure, TestLimitLargeToolResultsBackgroundStatusAndFullLog | `limit_large_tool_results_other_test::*` | adapted: spill failure via a file at the spill dir |
| max_iterations_test.go: TestMaxIterationsTripsAfterLimit, TestMaxIterationsNoOpWithoutValidLimit, TestMaxIterationsIgnoresIncompleteInput | `max_iterations_test::*` | ported |
| redact_meta_test.go: TestRedactSecretsResultMetadata | `redact_meta_test::redact_secrets_result_metadata`, `redact_secrets_result_metadata_before_llm_call` | ported: both legs (tool_response_transform and before_llm_call; the before_llm_call leg was skipped until core grew `Message.tool_result_meta`); meta is hand-built JSON of the `filesystem.NewEditFileMeta` shape (not ported) |
| redact_meta_test.go: TestRedactSecretsUnserializableResultMetadataFailsClosed | — | skipped: deviation 5 |
| redact_secrets_hook_boundary_test.go: TestConfiguredCommandHookReceivesRedactedToolDocuments, TestFinalRedactionPassSurvivesExplicitRedactorEntry, TestExplicitRedactorCopyingLeadingPassNameRunsInPlace | `redact_secrets_hook_boundary_test::*` | ported (real shell stdin capture) |
| redact_secrets_test.go: TestRedactSecretsScrubsTopLevelStringValue, TestRedactSecretsReturnsNilWhenNothingChanged, TestRedactSecretsHandlesNilAndEmptyInputs, TestRedactSecretsWalksNestedStructures, TestRedactSecretsIsRegistered, TestApplyAgentDefaultsInjectsRedactSecrets, TestRedactSecretsScrubsOutgoingMessages, TestRedactSecretsBeforeLLMCallNoOpOnCleanMessages, TestRedactSecretsBeforeLLMCallScrubsToolCallArguments, TestRedactSecretsScrubsToolOutput, TestRedactSecretsToolOutputNoOpOnCleanResponse, TestRedactSecretsToolOutputIgnoresNonStringResponse, TestRedactSecretsScrubsToolDocuments, TestRedactSecretsScrubsToolDocumentStringFields, TestRedactSecretsToolDocumentsNoOpOnCleanAttachments, TestRedactSecretsLenientOnUnsupportedEvent, TestRedactSecretsToolInputTransformEndToEnd, TestRedactSecretsBeforeLLMCallScrubsProviderRequestContext, TestRedactSecretsBeforeLLMCallScrubsCompactionRequestContext, TestRedactSecretsBeforeLLMCallKeepsCleanRequestContextBytes, TestRedactSecretsBeforeLLMCallScrubsDocumentsWithoutMutatingHistory, TestRedactSecretsCleanAndBinaryDocuments | `redact_secrets_test::*` | ported: all 22 incl. ScrubsProviderRequestContext, ScrubsCompactionRequestContext, KeepsCleanRequestContextBytes (skipped until core grew `provider_state`/`compaction`; `redact_secrets` scrubs their `request_context`) |
| safer_shell_test.go: TestSaferShell_LabelsWithoutVerdict, TestSaferShell_AcceptsCommandAliasKey, TestSaferShell_LabelsBackgroundJobCommand, TestSaferShell_NoOpForNonShellTool, TestSaferShell_NoOpUnderWrongEvent, TestSaferShell_NilInputIsNoOp, TestSaferShell_MissingCommandLabelsUnknown | `safer_shell_test::*` | ported |
| snapshot_test.go: TestSnapshotBuiltinUndoSurvivesStreamEnd, TestSnapshotBuiltinListAndReset, TestSnapshotBuiltinResetKeepBeyondHistoryIsNoop | `snapshot_test::*` | adapted: fake manager/repo over real temp files; plus `snapshot_builtin_undo_with_real_shadow_git` against the real `platform_ext` manager (skips without git) |
| transform_json_test.go: TestTransformJSON, TestTransformJSONErrors, TestTransformJSONNoop, TestTransformJSONPipeline; unload_test.go: TestUnloadBuiltin_Registered, TestUnload_PostsToDefaultEndpoint, TestUnload_HonoursOverrideUnloadAPI, TestUnload_FiltersPerElement, TestUnload_NoOpInputs, TestUnload_SwallowsServerErrors | `transform_json_test::*`, `unload_test::*` | ported (wiremock); nil-input rows skipped |
| testhelpers_test.go, capture_stdin_*_test.go | `builtins::tests::support` | ported (helpers) |

## Follow-ups for other owners

- core: `#[serde(default)]` on `Message.role`.
- model: `dmrmodels::unload_url`, then delete `builtins::unload::unload_url`.
- Runtime: call `register_snapshot` with the real data dir.

## Remaining work

State at stop: the round-1 and round-2 interim-seam edits are **committed and verified**. The blocking
`MessageStreamResponse` field error in `crates/model` was fixed by its owner; `ruagent-hooks` now builds
clean and all tests pass.

1. **Verify the hooks build** — DONE. `cargo test -p ruagent-hooks`: 295 passed, 0 failed.
   `cargo clippy -p ruagent-hooks --all-targets`: clean for this crate. The round-2 files
   (`builtins/{http_post,add_prompt_files,snapshot,redact_secrets,add_environment_info,mod}.rs`,
   `evaluator.rs`, `handler.rs`, `lib.rs`, deleted `interim.rs`) and their tests all compile and pass; no
   test references the removed `Options::with_prompt_files`/`FsPromptFiles` any more. The ledger rows
   (AddPromptFiles, redact_meta, redact_secrets Scrubs* rows) are updated to match.
2. **`support::path` interim copies** (Go `pkg/path`) — RESOLVED (DEDUPE, 2026-12-26). `crates/support/src/path` is canonical (1:1 with `pkg/path/*_test.go`): `tools::support::{path,shellpath}` re-export it (`main` 813babe); `tools::support::{fsx,ignore}` re-export the canonical agentsignore matcher (ef5d6f9); `platform::environment::{expand,path_util}` adjudicated — `normalize_env_refs`/`expand_home_dir` re-exported, while `os_expand`/`shell_name` (os.Expand/getShellName with the async mapping) and `validate_path_in_directory` (returns `PathBuf`, rooted-volume Windows join) stay local with documented reasons; `cli::compat::path` was already a re-export. One documented deviation: the canonical `expand_env` keeps shell special vars (`$*` etc.) literal where Go `os.Expand` maps them through the env. Remaining gap: Go `pkg/fsx` `WalkFiles` has no Rust port anywhere, and the `crates/support/src/fsx.rs` header wrongly claims it lives in `ruagent-tools::support::fsx`.
3. **`platform-ext::skills`** (Go `pkg/skills`): not started.
4. **`platform::attachment`** (Go `pkg/attachment`): not started. ru-memory-model's `DocumentConverter` seam is waiting for it.
5. **`toolinstall` leftovers, `keepawake`, `evaluator/provider`**: not checked.
6. **Interim seams still in hooks**: `builtins::unload::unload_url` (to be replaced by the model dmr port) and the `keep_awake` no-op acquire (no Rust inhibitor exists).
7. **Toolchain gate**: clippy is clean for `ruagent-hooks` (`--all-targets`). rustfmt is not adopted
   repo-wide (core, config and support also differ from it), so there is no per-crate fmt gate; do not run
   `cargo fmt` on hooks alone, it would desync the crate from the rest of the tree.
