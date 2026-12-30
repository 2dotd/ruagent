LOGIC: 89/89 = 100% (pkg/evaluation, 16 source files; the evaluator judge now runs on `ruagent-model`'s `evaluator/provider` through `ProviderEvaluatorFactory`, injected by the CLI. Remaining seams: config loading/flavors via `ConfigLoader`, SQLite persistence of eval fields)
# ruagent-eval port (`pkg/evaluation` → `eval::evaluation`)

Owner: `ru-eval`. Crate: `crates/eval` (`ruagent-eval`). Go reference: `docker-agent/pkg/evaluation` (3,669 LOC, 24 test files, 157 test funcs).
Deps (all at or below `runtime`): core, config, support, platform, model, runtime.

## Structure / Go → Rust mapping

| Go file | Rust module (`crates/eval/src/evaluation/`) |
|---|---|
| `types.go` | `types.rs` (`Result` is renamed `CaseResult`, see Deviations) |
| `assertions.go` | `assertions.rs` |
| `baseline.go` | `baseline.rs` |
| `build.go`, `Dockerfile*.template` | `build.rs` (templates via `include_str!`), `reference.rs` (go-containerregistry `name` subset), `singleflight.rs` |
| `eval.go` | `eval.rs` (`Runner`, `evaluate`, container run, transcript) |
| `judge.go` | `judge.rs` |
| `judge_container.go` | `judge_container.rs` |
| `judge_evaluator.go` | `judge_evaluator.rs` (+ minimal `Evaluator` trait) |
| `judge_factory.go` | `judge_factory.rs` |
| `judge_llm.go` | `judge_llm.rs` |
| `names.go` | `names.rs` |
| `progress.go` | `progress.rs` |
| `repeat.go` | `repeat.rs` (+ `tabwriter.rs`, a Go `text/tabwriter` subset) |
| `save.go` | `save.rs` |
| `scoring.go` | `scoring.rs` |
| `structured_output.go` | `structured_output.rs` |
| `termination.go` | `termination.rs` |
| `agent_image.go` | `agent_image.rs` |
| (pkg/session eval types: `EvalCriteria`, `EvalResult`, `Evaluation`, …) | `session_ext.rs` (`EvalSession`) |
| (pkg/config `RuntimeConfig`, `Source`, `sources.Resolve`, `config.Load`, `MergeGlobalProviders`; `evaluator/provider.New`) | `runtime_config.rs` |
| (`exec.CommandContext`) | `command.rs` (`CommandRunner`, `TokioCommandRunner`) |
| (`io.Writer`) | `writer.rs` |
| (Go time/duration formatting) | `gofmt.rs` |
| `*_test.go` | `tests/*.rs` (one module per Go file group, `tests/support.rs` holds the fakes) |

## Design patterns mapping

- Interfaces → small traits: `JudgeBackend`, `Evaluator`, `EvaluatorFactory`, `AgentSource`, `ConfigLoader`, `CommandRunner`, `Writer`. Go `assert.IsType` on backends → `JudgeBackend::kind()`.
- `config.RuntimeConfig` injection points (`EnvProviderForTests`, `ProviderRegistry`) → optional fields on `RuntimeConfig`, plus `command_runner`, `config_loader` and `evaluator_factory`.
- `context.Context` → `ruagent_core::Context` (cancel token + values). `context.WithoutCancel` for the progress bar → a separate `CancellationToken` stopped after the workers finish.
- Goroutine worker pools → `futures::future::join_all` over `concurrency` worker futures sharing a `Mutex<VecDeque>`; judge checks → `buffer_unordered(concurrency)`, re-sorted by index.
- `singleflight.Group` → `singleflight::Group` (per-key `tokio::sync::OnceCell`, forgotten when done).
- `fmt.Errorf("…: %w")` / `errors.Is` / `errors.Join` → `Error::{Context, Detail, Annotated, Joined}` and `Error::is(pred)`; sentinel errors are variants (`NoBaselineEvals`, `NoCurrentEvals`, `NothingComparable`, `Canceled`).
- Every shell-out goes through `CommandRunner::run(ctx, Command{program, args, env, dir, stdin})`. `TokioCommandRunner` sends SIGINT on cancellation (unix, `libc::kill`) and kills after `wait_delay` (10 s, Go `WaitDelay`).
- JSON: struct field order = Go struct order (`preserve_order`), `omitempty` → `skip_serializing_if`, Go nil slices that encode as `null` are kept (`RunOutput.sessions`, `EvalCriteria.relevance`), `time.Time` → RFC 3339 with trimmed fraction, `time.Duration` in `EvalRun` → int64 ns, `RunOutput.duration` → Go `Duration.String()`.

## Deviations (with reasons)

1. **`EvalSession` wrapper.** `ruagent_runtime::session::Session` lacks `input_id`, `evals`, `eval_result` and `Item.evaluation`. `EvalSession` wraps it (Deref to `Session`), stores evaluation items with an anchor index, and splices everything back on (de)serialization in Go key order (`id, origin, input_id, title, evals, eval_result, messages, …`). Partial eval files (e.g. `{"evals":{…}}`) get Go zero defaults for `id`/`created_at`.
2. **SQLite store** (`save_run_sessions`): the runtime store persists the runtime session only. `input_id`, `evals`, `eval_result` and evaluation items are not stored yet; tests check SQLite copies only for what the store keeps.
3. **`Result` → `CaseResult`** (Rust `Result` alias clash). JSON is unchanged.
4. **Config loading:** `FileConfigLoader` reads the file and runs `ruagent_config::latest::parse` plus the "at least one agent must be configured" check. No version-upgrade chain, flavors or full validation until `crates/configload` exposes `config::load`. `merge_global_providers` does not drop invalid user providers (Go `ValidateProviderConfig`).
5. **Evaluator:** `Evaluator`/`EvaluatorResult`/`EvaluatorFactory` are the minimal contract; `ProviderEvaluatorFactory` adapts `ruagent_model::evaluator::provider::new` (Go `evaluatorprovider.New`) and the CLI injects it, as it injects the provider registry. Without a factory, the evaluator judge fails with "creating evaluator judge: no evaluator provider is available". `RuntimeConfig.EvaluatorOptions` is not carried over (only gateway and encrypted config).
6. **Telemetry:** `telemetry/genai.EmitEvaluationResult` → `tracing::info!(target: "gen_ai.evaluation.result", …)`.
7. **Host version:** `ruagent_support` does not export its `version` module (not declared in `lib.rs`), so `agent_image.rs` reads the same `RUAGENT_VERSION` build-time env (`dev` → `docker/docker-agent:edge`).
8. **Structured output tool name** is mirrored as `STRUCTURED_OUTPUT_TOOL_NAME` (`ruagent-tools` has no `builtin/structuredoutput`).
9. **Terminal width:** `$COLUMNS` on a TTY, else 80 (no `term.GetSize`).
10. **Container output** is collected after exit (no line streaming); parsing is the same and invalid UTF-8 is decoded lossily (Go's JSON decoder also substitutes U+FFFD).
11. **`save` (Go `Save`)** keeps the `evals/` relative path; `save_in(dir, …)` exists so tests never change the process cwd.
12. JSON value formatting differences inherent to serde: no HTML escaping of `<>&` (Go escapes them), float text may differ in exponent form.
13. `Judge::new` takes `i64` concurrency (Go `int`); `Runner::run`/`evaluate` return `(results|run, Result<()>)` because Go returns partial results together with the error.

## Deferred

- Persisting eval fields and evaluation items in SQLite (needs runtime store support).
- Real `evaluator/provider` HTTP clients; `teamloader` loading of the staged judge config (eval may not depend on teamloader).
- Flavors/version upgrades in config loading (configload).

## Missing APIs in other crates (proposals)

- `ruagent-runtime` `session::Session`: add `input_id: String` (`json:"input_id,omitempty"`, after `origin`), `evals: Option<EvalCriteria>` and `eval_result: Option<EvalResult>` (after `title`); add `Item.evaluation: Option<Evaluation>` (after `error`), `Session::add_evaluation` (dedupe by id, sync `cost` to total), and include evaluation costs in `total_cost`. Persist them in the SQLite store. The types can move from `eval::session_ext` unchanged.
- `ruagent-support`: declare `pub mod version;` in `lib.rs`.
- `ruagent-tools`: `builtin::structuredoutput::TOOL_NAME = "__structured_output__"`.
- `ruagent-configload`: `config::load(ctx, &dyn Source, opts{flavors, versions}) -> latest::Config`, `sources::resolve`, `merge_global_providers` with validation, and a `RuntimeConfig` type; then `eval::runtime_config` becomes thin adapters.
- `pkg/evaluator` + `evaluator/provider` port (wave owner TBD): implement `eval::Evaluator`/`EvaluatorFactory` or replace them.

## Test ledger (157 Go test funcs: 119 ported, 36 adapted, 2 skipped)

Rust tests live in `crates/eval/src/evaluation/tests/`; prefix `tests::<module>::`. 181 Rust tests pass (Go ports plus edge cases and unit tests for `gofmt`, `tabwriter`, `reference`).

| Go test | Rust test | Status |
|---|---|---|
| agent_image_test.go TestDefaultAgentImage | agent_image::test_default_agent_image | ported |
| TestResolvedAgentImage | agent_image::test_resolved_agent_image | ported |
| assertions_test.go TestRunAssertions | assertions::test_run_assertions | ported |
| baseline_test.go TestLoadBaseline_ReadsWhatTheEvalCommandWrites | baseline::test_load_baseline_reads_what_the_eval_command_writes | ported |
| TestLoadBaseline_RejectsAFileThatIsNotAnEvalRun | baseline::test_load_baseline_rejects_a_file_that_is_not_an_eval_run | ported |
| TestLoadBaseline_Errors | baseline::test_load_baseline_errors | ported |
| TestCompare_RejectsAnEmptyCurrentRun | baseline::test_compare_rejects_an_empty_current_run | ported |
| TestCompare_RejectsANilBaseline | baseline::test_compare_rejects_a_nil_baseline | ported |
| TestCompare_NoChangeIsNotARegression | baseline::test_compare_no_change_is_not_a_regression | ported |
| TestCompare_QualityDropRegresses | baseline::test_compare_quality_drop_regresses | ported |
| TestResultPassed_MatchesCheckResults | baseline::test_result_passed_matches_check_results | ported |
| TestCompare_ToolScoreDropBelowOneIsARegression | baseline::test_compare_tool_score_drop_below_one_is_a_regression | ported |
| TestCompare_ToleranceAbsorbsSmallDrops | baseline::test_compare_tolerance_absorbs_small_drops | ported |
| TestCompare_ImprovementIsNotARegression | baseline::test_compare_improvement_is_not_a_regression | ported |
| TestCompare_FailureRateClimbRegresses | baseline::test_compare_failure_rate_climb_regresses | ported |
| TestCompare_CostIsInformationalOnly | baseline::test_compare_cost_is_informational_only | ported |
| TestCompare_AddedAndRemovedEvalsDoNotGateOnTheirOwn | baseline::test_compare_added_and_removed_evals_do_not_gate_on_their_own | ported |
| TestCompare_AddedFailingEvalGatesViaTheAggregateRate | baseline::test_compare_added_failing_eval_gates_via_the_aggregate_rate | ported |
| TestCompare_RepeatedEvalCollapsesPessimistically | baseline::test_compare_repeated_eval_collapses_pessimistically | ported |
| TestCompare_RegressionsAreListedFirst | baseline::test_compare_regressions_are_listed_first | ported |
| TestMetricsOf_AbsentMetricsAreFlaggedNotZero | baseline::test_metrics_of_absent_metrics_are_flagged_not_zero | ported |
| TestPrintComparison | baseline::test_print_comparison (+ print_comparison_matches_go_layout) | ported |
| TestComparison_IsJSONSerializable | baseline::test_comparison_is_json_serializable | ported |
| TestCompare_AssertionRateDropRegresses | baseline::test_compare_assertion_rate_drop_regresses | ported |
| TestCompare_AssertionRateNoDropIsClean | baseline::test_compare_assertion_rate_no_drop_is_clean | ported |
| TestMetricsOf_AssertionsFlag | baseline::test_metrics_of_assertions_flag | ported |
| TestMetricsOf_RepeatMetricsPopulated | baseline::test_metrics_of_repeat_metrics_populated | ported |
| TestCompare_PassKIsInformational | baseline::test_compare_pass_k_is_informational | ported |
| build_test.go TestBuildEvalImagePinsLocalAgentDigest | build::test_build_eval_image_pins_local_agent_digest | adapted: recording `FakeRunner` replaces the POSIX fake CLI; argv/stdin asserted (runs on Windows too) |
| container_env_test.go TestContainerEnvironmentIsExplicit | container::test_container_environment_is_explicit | adapted: asserts `Command.env`/argv instead of the script's captured env |
| dockerfile_template_test.go TestDockerfileCustomTemplateParity | dockerfile_template::test_dockerfile_custom_template_parity | ported |
| TestDockerfileTemplatesRender | dockerfile_template::test_dockerfile_templates_render | ported |
| TestDockerfileTemplatesSkipInjectionWhenAgentImageEmpty | dockerfile_template::test_dockerfile_templates_skip_injection_when_agent_image_empty | ported |
| eval_judge_test.go TestEvaluateWithEvaluatorJudge | judge_factory::test_evaluate_with_evaluator_judge | adapted: fake evaluator factory instead of httptest + evaluator/provider |
| TestEvaluatorJudgeExampleRequiresJudge | judge_factory::test_evaluator_judge_example_requires_judge | adapted: inline agent/eval files instead of `examples/eval`; missing-key error from a fake factory |
| TestJudgeSourceEncryptedConfig | judge_factory::test_judge_source_encrypted_config | ported |
| eval_test.go TestEvaluatePreflightsAgentConfig | eval::test_evaluate_preflights_agent_config | adapted: fake provider registry; default file loader |
| TestEvaluateSkipsUnusedJudge | eval::test_evaluate_skips_unused_judge | adapted: fake runner/registry |
| TestRunnerRequiresJudgeForRelevance | eval::test_runner_requires_judge_for_relevance | ported |
| TestRunnerConfiguredJudgeCreationFailure | eval::test_runner_configured_judge_creation_failure | adapted: fake anthropic factory reports the missing key |
| TestToolCallF1Score | eval::test_tool_call_f1_score | ported |
| TestGetResponseSize | eval::test_get_response_size | ported |
| TestParseJudgeResponse | eval::test_parse_judge_response | ported |
| TestResultCheckResults | eval::test_result_check_results | ported |
| TestComputeSummary | eval::test_compute_summary | ported |
| TestGenerateRunName | eval::test_generate_run_name | ported |
| TestSaveRunJSON | eval::test_save_run_json | ported (+ key order/encoding checks) |
| TestSaveRunJSONCreatesDirectory | eval::test_save_run_json_creates_directory | ported |
| TestParseContainerEvents | eval::test_parse_container_events | ported |
| TestPrintSummary | eval::test_print_summary (+ print_summary_matches_go_layout) | ported |
| TestProgressBarColors | eval::test_progress_bar_colors | ported |
| TestProgressBarPrintResult | eval::test_progress_bar_print_result | ported |
| TestProgressBarCompleteCountsBasedOnCheckResults | eval::test_progress_bar_complete_counts_based_on_check_results | ported |
| TestStatusIcon | eval::test_status_icon | ported |
| TestBuildTranscript | eval::test_build_transcript | ported |
| TestBuildTranscriptPreservesToolEvidence | eval::test_build_transcript_preserves_tool_evidence | ported |
| TestMatchesAnyPattern | eval::test_matches_any_pattern | ported |
| TestRunDockerAgentInContainerCancelInterruptsDocker | container::test_run_docker_agent_in_container_cancel_interrupts_docker + container::tokio_runner_interrupts_on_cancel (unix) | adapted: fake runner observes cancellation; real SIGINT checked with an `sh` trap |
| TestRunDockerAgentInContainerHelperProcess | — | skipped: re-exec helper, not a test (replaced by the `sh` trap above) |
| TestContainerRuntimeOrDefault | container::test_container_runtime_or_default | ported |
| TestRunDockerAgentInContainerUsesConfiguredRuntime | container::test_run_docker_agent_in_container_uses_configured_runtime | adapted: fake runner, exact argv tail, setup file removal |
| TestBuildEvalImageUsesConfiguredRuntime | build::test_build_eval_image_uses_configured_runtime | adapted: fake runner |
| TestNeedsJudge | eval::test_needs_judge | ported |
| TestSanitizeEventText | eval::test_sanitize_event_text | adapted: the invalid-UTF-8 row goes through `to_valid_utf8` (Rust `&str` cannot hold invalid bytes) |
| TestTerminationFromEvent | eval::test_termination_from_event | ported |
| TestBuildTranscriptBudgetTermination | eval::test_build_transcript_budget_termination | ported |
| TestComputeRepeatMetrics_NilForSingleRun | eval::test_compute_repeat_metrics_nil_for_single_run | ported |
| TestComputeRepeatMetrics_AllPassEveryTime | eval::test_compute_repeat_metrics_all_pass_every_time | ported |
| TestComputeRepeatMetrics_FlakyEval | eval::test_compute_repeat_metrics_flaky_eval | ported |
| TestComputeRepeatMetrics_NeverPasses | eval::test_compute_repeat_metrics_never_passes | ported |
| TestComputeRepeatMetrics_MixedEvals | eval::test_compute_repeat_metrics_mixed_evals | ported |
| TestPrintSummary_WithRepeatMetrics | eval::test_print_summary_with_repeat_metrics | ported |
| TestPrintSummary_NoRepeatMetricsWhenNil | eval::test_print_summary_no_repeat_metrics_when_nil | ported |
| TestResultCheckResults_AssertionsAllPass | eval::test_result_check_results_assertions_all_pass | ported |
| TestResultCheckResults_AssertionsPartialFail | eval::test_result_check_results_assertions_partial_fail | ported |
| TestResultCheckResults_AssertionsDoNotFireWhenZero | eval::test_result_check_results_assertions_do_not_fire_when_zero | ported |
| TestComputeSummary_Assertions | eval::test_compute_summary_assertions | ported |
| TestParseContainerEventsEvaluatorSnapshot | eval::test_parse_container_events_evaluator_snapshot | ported |
| flavors_test.go TestEvalContainerForwardsOrderedFlavors | container::test_eval_container_forwards_ordered_flavors | adapted: fake runner argv |
| TestSavedEvalRecordsFlavors | save::test_saved_eval_records_flavors | ported |
| judge_container_test.go TestStageJudgeProviderLoadsInContainer | container::test_stage_judge_provider_loads_in_container | adapted: staged YAML decoded and checked; the `teamloader.LoadWithConfig` half is skipped (eval may not depend on teamloader) |
| TestStageJudgeProviderSkipsUnneededConfig | container::test_stage_judge_provider_skips_unneeded_config | ported |
| TestContainerMountsJudgeProviderWithoutCredentials | container::test_container_mounts_judge_provider_without_credentials | adapted: fake runner reads the mounted config during the call |
| TestStageJudgeProviderOmitsOverriddenCredentials | container::test_stage_judge_provider_omits_overridden_credentials | ported |
| judge_evaluator_test.go TestEvaluatorJudgeCheck | judge::test_evaluator_judge_check | ported |
| TestEvaluatorJudgeInvalidResults | judge::test_evaluator_judge_invalid_results | ported |
| TestEvaluatorJudgeErrors | judge::test_evaluator_judge_errors | adapted: `errors.Is` identity on arbitrary errors → message match (sentinels via `Error::is`) |
| TestEvaluatorJudgeUsageObserver | judge::test_evaluator_judge_usage_observer | adapted: checks context values reach the evaluator (no `evaluator.WithUsageObserver`) |
| TestRelevanceResultProbabilityJSON | judge::test_relevance_result_probability_json | ported |
| judge_factory_test.go TestCreateJudgeSelectsBackend | judge_factory::test_create_judge_selects_backend | adapted: fake registry/evaluator factory |
| TestCreateEvaluatorJudgeConfiguration | judge_factory::test_create_evaluator_judge_configuration | adapted: asserts resolved config passed to the factory instead of the HTTP payload |
| TestCreateJudgeRejectsNonBooleanEvaluator | judge_factory::test_create_judge_rejects_non_boolean_evaluator | ported |
| TestEvaluatorJudgeGateway | judge_factory::test_evaluator_judge_gateway | adapted: asserts gateway/encrypted-config options instead of HTTP headers |
| judge_llm_test.go TestLLMJudgeBackend | judge::test_llm_judge_backend | adapted: `ReplayProvider` fake (same scenarios) |
| judge_model_test.go TestCreateJudgeModelKnownProvider | judge::test_create_judge_model_known_provider | adapted: concrete providers not ported; fake factories prove the configured registry and schema are used |
| judge_test.go TestNewJudge | judge::test_new_judge | adapted: dummy provider instead of `nil` |
| TestJudge_CheckRelevance_EmptyCriteria | judge::test_judge_check_relevance_empty_criteria | ported |
| TestJudge_CheckRelevance_ContextCanceled | judge::test_judge_check_relevance_context_canceled | ported |
| TestJudgeBackendValidation | judge::test_judge_backend_validation | ported |
| TestJudgeBackendConcurrencyAndOrder | judge::test_judge_backend_concurrency_and_order | ported |
| main_test.go TestMain | — | skipped: Go temp-HOME harness; Rust tests only use temp dirs |
| mock_script_test.go TestMockCLI | container::test_mock_cli | adapted: fixture driven through the production `TokioCommandRunner`; literal argv, exit codes 7/9, stdout/stderr split and the `exec` switch pinned 1:1 (cfg(unix)) |
| progress_lifecycle_test.go TestRunnerProgressCancellationWaitsForWorker | progress::test_runner_progress_cancellation_waits_for_worker | adapted: multi-thread tokio instead of synctest |
| TestRunnerProgressJoinsFinalWrite | progress::test_runner_progress_joins_final_write | adapted: multi-thread tokio + blocking writer |
| progress_test.go TestProgressRunCancellation | progress::test_progress_run_cancellation | adapted: `start_paused` virtual time |
| TestProgressRunAlreadyCanceled | progress::test_progress_run_already_canceled | ported |
| TestProgressRunIndependentLifetimes | progress::test_progress_run_independent_lifetimes | adapted: `start_paused` |
| TestProgressRunConcurrentResults | progress::test_progress_run_concurrent_results | adapted: `start_paused`, semaphore barrier |
| TestRunnerProgressFinalOutput | progress::test_runner_progress_final_output | adapted: fake runner for the missing runtime |
| repeat_test.go TestComputeRepeatDiagnostics | repeat::test_compute_repeat_diagnostics | ported |
| TestComputeRepeatCost | repeat::test_compute_repeat_cost | ported |
| TestRepeatDiagnosticsExecutionErrors | repeat::test_repeat_diagnostics_execution_errors | ported |
| TestRepeatDiagnosticsOrdering | repeat::test_repeat_diagnostics_ordering | ported |
| TestPrintRepeatDiagnostics | repeat::test_print_repeat_diagnostics | ported (+ exact tabwriter layout) |
| TestPrintRepeatDiagnosticsNoOutliers | repeat::test_print_repeat_diagnostics_no_outliers | ported |
| TestRepeatDiagnosticsSavedJSON | repeat::test_repeat_diagnostics_saved_json | ported |
| save_evaluation_test.go TestSessionFromEventsEvaluationUsage | replay::test_session_from_events_evaluation_usage | adapted: SQLite part checks scalar cost/messages only (Deviation 2) |
| TestSessionFromEventsEvaluationUsageMalformed | replay::test_session_from_events_evaluation_usage_malformed | adapted: "unencodable" NaN row dropped (serde_json values hold no NaN) |
| TestSessionFromEventsEvaluationDeniesUsageOnlyTurn | replay::test_session_from_events_evaluation_denies_usage_only_turn | ported |
| save_replay_test.go TestSessionFromEventsParallelToolReplay | replay::test_session_from_events_parallel_tool_replay | adapted: SQLite copy checked without evaluation items |
| TestSessionFromEventsEvaluationFlushBoundaries | replay::test_session_from_events_evaluation_flush_boundaries | ported |
| TestSessionFromEventsRuntimeParallelGuards | replay::test_session_from_events_runtime_parallel_guards | adapted: hand-built LocalRuntime-shape events (tool_guard lane + modelsdev pricing deferred in runtime); both interleavings, cost 0.53, guard records survive round trips |
| TestSessionFromEventsRepeatedEvaluationDoesNotSplitNextResponse | replay::test_session_from_events_repeated_evaluation_does_not_split_next_response | ported |
| save_test.go TestSaveWithCustomFilename | save::test_save_with_custom_filename | adapted: `save_in(dir, …)` instead of `t.Chdir` |
| TestSaveRunSessions | save::test_save_run_sessions | ported |
| TestSaveRunSessionsJSON | save::test_save_run_sessions_json | ported (+ key order) |
| TestSaveRunSessionsJSONContainerRuntime | save::test_save_run_sessions_json_container_runtime | ported |
| TestSaveRunSessionsJSONAgentImage | save::test_save_run_sessions_json_agent_image | ported |
| TestSaveRunSessionsWithCost | save::test_save_run_sessions_with_cost | ported |
| TestSessionFromEvents | save::test_session_from_events | ported |
| TestSessionFromEventsTokenUsage | save::test_session_from_events_token_usage | ported |
| TestSessionFromEventsPartialTokenUsage | save::test_session_from_events_partial_token_usage | ported |
| TestParseToolCall | save::test_parse_tool_call | ported |
| TestParseToolDefinition | save::test_parse_tool_definition | ported |
| TestSessionFromEventsWithToolDefinitions | save::test_session_from_events_with_tool_definitions | ported |
| TestSessionFromEventsWithReasoningContent | save::test_session_from_events_with_reasoning_content | ported |
| TestSessionFromEventsWithPerMessageUsage | save::test_session_from_events_with_per_message_usage | ported |
| TestSessionFromEventsWithError | save::test_session_from_events_with_error | ported |
| TestSessionFromEventsWithSessionTitle | save::test_session_from_events_with_session_title | ported |
| TestInputIDPassthrough | save::test_input_id_passthrough | ported (+ key order) |
| TestSessionFromEventsBudgetTermination | save::test_session_from_events_budget_termination | ported |
| TestSessionFromEventsBudgetTerminationRepeatedEvents | save::test_session_from_events_budget_termination_repeated_events | ported |
| TestSessionFromEventsForeignMessageAddedIgnored | save::test_session_from_events_foreign_message_added_ignored | ported |
| TestSessionFromEventsBudgetTerminationMalformedFields | save::test_session_from_events_budget_termination_malformed_fields | ported |
| TestSessionFromEventsBudgetTerminationWithoutStopMessage | save::test_session_from_events_budget_termination_without_stop_message | ported |
| TestSessionFromEventsForeignEventsCannotDisturbBudgetStop | save::test_session_from_events_foreign_events_cannot_disturb_budget_stop | ported |
| TestSaveRunSessionsBudgetTerminationRoundTrip | save::test_save_run_sessions_budget_termination_round_trip | ported |
| TestSaveRunSessionsJSONBudgetTermination | save::test_save_run_sessions_json_budget_termination | ported |
| TestSessionJSONWithoutTerminationLoads | save::test_session_json_without_termination_loads | ported |
| TestSaveRunEvaluatorJudge | save::test_save_run_evaluator_judge | ported |
| structured_output_test.go TestEvalStructuredOutputUsesAcceptedFinalAnswer | replay::test_eval_structured_output_uses_accepted_final_answer | adapted: SQLite round trip without evaluation items |
| TestEvalStructuredOutputRejectsUntrustedResponses | replay::test_eval_structured_output_rejects_untrusted_responses | ported |
| TestEvalStructuredOutputDoesNotDuplicateResponses | replay::test_eval_structured_output_does_not_duplicate_responses | ported |
| TestEvalStructuredOutputFinalTurn | replay::test_eval_structured_output_final_turn | ported |
| TestEvalStructuredOutputAttributionAndCorrelation | replay::test_eval_structured_output_attribution_and_correlation | ported |
| TestEvalStructuredOutputFromRuntime | replay::test_eval_structured_output_from_runtime | adapted: hand-built runtime-shape events (structured-output lane deferred); parseContainerEvents + reconstruction round trips at priced cost 0.01 |
| TestEvalStructuredOutputSupportsAllJSONSchemaTypes | replay::test_eval_structured_output_supports_all_json_schema_types | ported |

Extra Rust edge-case tests: semver edge cases, unicode assertions, reasons text, env-var forwarding of empty/unknown names, exact container argv, container failure messages, start errors, Tokio runner stdin/env/dir/cancel, build dedup under concurrency, build failures, working dir and base image precedence, load/sort/repeat/`--only`/unknown-field rejection, full `run_single_eval` scoring, pre-build error counting, `EvalSession` null/zero-value round trip, nothing-comparable baseline, input-id keys, tabwriter/reference/gofmt units.

## Validation status

- `cargo test -p ruagent-eval`: 181 passed, 0 failed (no compiler warnings).
- `cargo clippy` / `cargo fmt`: **not run**. Neither `cargo-clippy` nor `rustfmt` is installed on this machine (chocolatey Rust without components, no rustup), and installing needs the network.
