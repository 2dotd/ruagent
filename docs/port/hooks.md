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

Status: P = ported, A = adapted, S = skipped. Rust paths are relative to `crates/hooks/src`.

### pkg/hooks

| Go test | Rust test | Status |
|---|---|---|
| hooks_test.go: TestHookGetTimeout, TestConfigIsEmpty, TestInputToJSON, TestOutputShouldContinue, TestOutputIsBlocked, TestNewExecutor, TestExecutorNilConfig, TestCompiledMatcherMatchTool | `tests::hooks_test::{hook_get_timeout, config_is_empty, input_to_json, output_should_continue, output_is_blocked, new_executor, executor_nil_config, compiled_matcher_match_tool}` | P |
| hooks_test.go: TestExecutePreToolUse{WithEchoCommand,BlockingExitCode,NoMatchingHooks,WithJSONOutput,FailsClosedOnNonzeroExit}, TestExecute{PostToolUse,SessionStart,SessionEnd,OnUserInput,Stop,Notification} | same names in snake_case | P |
| hooks_test.go: TestExecuteStopReceivesResponseContent, TestExecuteNotificationReceivesLevel | `execute_stop_receives_response_content`, `execute_notification_receives_level` | P (return early without jq on unix) |
| hooks_test.go: TestExecuteHooksWithContextCancellation, TestExecutePostToolUseDoesNotFailClosedOnError | same | A: parent cancelled by a task after 100ms instead of `WithTimeout` |
| hooks_test.go: TestPlainStdoutBecomesAdditionalContext, TestExecuteBeforeCompaction{AllowedByDefault,BlocksWithExitCode2,SurfacesSummary}, TestExecuteAfterCompactionIsObservational, TestInputCompactionFieldsSerialize | same | P |
| hooks_test.go: TestExecuteBeforeCompactionFirstSummaryWins | same | P (asserts "first": aggregation is in config order) |
| aggregate_test.go (6 tests) | `tests::aggregate_test::*` | P |
| builtin_test.go: TestRegisterBuiltinValidation | `register_builtin_validation` | A: nil-function case not representable |
| builtin_test.go: 8 remaining tests | `tests::builtin_test::*` | P |
| contracts_test.go: TestEventContractsMatchConfigurationAndSchema | `event_contracts_match_configuration_and_schema` | A: fills every event via `add_hooks` instead of reflection; reads `../docker-agent/agent-schema.json`, skips if absent |
| contracts_test.go: TestStrictOutputContractCapabilities, TestEventContractsDoNotSurfaceUnusedContext | same | P |
| contract_widening_test.go (10 tests) | `tests::contract_widening_test::*` | P |
| dedup_test.go: TestHookIdentityIncludesEveryField | same | A: exhaustive destructure replaces reflection |
| dedup_test.go: 6 remaining tests | `tests::dedup_test::*` | P |
| dispatch_test.go: TestExecutorHasIsGeneric | `executor_has_is_generic` | P |
| failure_test.go: TestHookFailurePolicyMatrix, TestStrictHookOutputProtocol, TestStrictHookRejectsWrongEventAndUnsupportedOutput, TestUnsupportedBlockOutputsWarn, TestOutputEventNameIsCompatibilityMetadata | same | P |
| failure_test.go: TestHiddenToolInputWithholdsHookErrors | same | A: tracing capture subscriber replaces slog capture |
| failure_test.go: TestHiddenToolInputKeepsHookTextOffTheSpan | same | A: visible-input half not ported (no hook text on spans, deviation 7) |
| failure_test.go: TestInvalidDispatchInput | `invalid_dispatch_input` | A: nil input not representable; unknown event ported |
| handler_test.go: TestExecutorHandlerErrorPreservesStderr | same | A: handler returns `Ok` with stderr + exit -1 (deviation 6) |
| handler_test.go: 9 remaining tests | `tests::handler_test::*` | P |
| evaluator_handler_test.go: TestEvaluatorHandlerRejectsMissingEvaluator, TestEvaluatorHandlerRejectsInvalidResults, TestEvaluatorHandlerForwardsOnlyToolStateAndContext, TestEvaluatorHandlerPropagatesCancellation, TestEvaluatorHookExecutorFailsClosed | same | A: Option lookup, nil result via `evaluator_outcome(None)`, error-text checks |
| evaluator_handler_test.go: 7 remaining tests | `tests::evaluator_handler_test::*` | P |
| model_handler_test.go: TestRegisterResponseShapeRejectsBadInput | same | A: nil shape not representable |
| model_handler_test.go: 13 remaining tests | `tests::model_handler_test::*` | P (`TestPreToolUseDecisionShape` renamed `pre_tool_use_decision_shape_table` to avoid shadowing the imported fn) |
| model_prompt_off_test.go: TestModelHookTemplatesDisabled | `model_hook_templates_disabled` | P (`--no-default-features`) |
| pipeline_test.go: TestPipelineFailuresKeepPriorRewriteAndRunRemainingHooks | same | A: JSON includes `"role"` (deviation 10) |
| pipeline_test.go: TestPipelineInvalidRewritePreservesDenyAndInput | — | S: needs an unserializable value (deviation 5) |
| pipeline_test.go: 10 remaining tests | `tests::pipeline_test::*` | P (timing tests use paused time) |
| prompt_file_guard_test.go (3 tests) | `tests::prompt_file_guard_test::*` | P |
| result_meta_test.go: TestPipelineResultMetadataComposesIndependentlyOfText | same | P |
| result_meta_null_test.go: TestParseStdoutJSONMetadataPresence | same | A: null clears to `None` (deviation 2) |
| routing_test.go: TestRoutingEvaluatorDecision, TestToolGuardEvaluatorBehaviorUnchangedByRoutingSupport, TestIdenticalRoutingHooksDeduplicate | same | A: nil-result row via `decide`; `is_err` for exit -1; derived `PartialEq` for `sameHook` |
| routing_test.go: 9 remaining tests | `tests::routing_test::*` | P |
| routing_gemini_test.go: TestRoutingWithGeminiEvaluatorAcceptsRoundedProbabilities | same | A: fake Gemini-like evaluator (provider unported) |
| skill_guard_test.go: TestContentGuardCommandRejectsAmbiguousJSON | same | A: last lenient check differs (deviation 4) |
| skill_guard_test.go: 5 remaining tests | `tests::skill_guard_test::*` | P |
| tool_documents_json_test.go (1 test) | `tool_documents_json_round_trip_distinguishes_nil_from_empty` | P |
| tool_phases_test.go: TestDispatchSerializationFailureBlocksPreApprovalEvents | — | S: unreachable (deviation 5) |
| tool_phases_test.go: 4 remaining tests | `tests::tool_phases_test::*` | P |
| helpers_*_test.go, main_test.go | `tests::helpers` | P (helpers; no shell warm-up needed) |
| — (new) | `tests::edge_cases_test::*` (13): command/builtin timeout, non-zero exit warn, on_error ignore/block, malformed and trailing JSON, strict plain text and unknown field, unicode stdout, builtin cancellation, unknown event, concurrent dispatches | new |
| — (new) | `template::tests` (3), `portcullis::tests` (5) | new (`interim::tests` (3) deleted with `interim.rs`) |

### pkg/hooks/builtins

| Go test | Rust test | Status |
|---|---|---|
| add_context_test.go (4), add_context_off_test.go (1) | `builtins::tests::add_context_test::*` | P; nil-input rows skipped (Rust takes `&Input`) |
| add_date (in builtins_test.go) | `builtins_test::add_date_returns_todays_date` | P |
| add_directory_listing_test.go (4) | `add_directory_listing_test::*` | P; nil-input call skipped |
| add_environment_info_test.go (1) | `add_environment_info_test::environment_info_block` | P (`TestEnvironmentInfo` renamed to avoid shadowing the module fn) |
| add_environment_info_js_test.go, limit_large_tool_results_js_test.go (2) | — | S: js/wasm only |
| add_git_diff_test.go (4), add_git_status_test.go (3), add_recent_commits_test.go (5), git_test.go (2) | `add_git_*_test::*`, `git_test::*` | P (skip without git); nil-input calls skipped; `TestIsGitRepo` renamed `is_git_repo_cases` |
| add_user_info_test.go (2) | `add_user_info_test::*` | A: env-derived expectations (deviation 11) |
| bound_tool_messages_test.go (5) | `bound_tool_messages_test::*` | P |
| builtins_test.go: Register, AddEnvironmentInfo (2), ApplyAgentDefaults (5), TransformPipelineRedactsBeforeSpillingLargeOutput | `builtins_test::*` | P |
| builtins_test.go: AddPromptFiles (6) | `builtins_test::add_prompt_files_*` | P: real `platform_ext::promptfiles` (deviation 8); the `FsPromptFiles` stand-in and `Options::with_prompt_files` are gone |
| builtins_test.go: LimitLargeToolResults (13) | `builtins_test::limit_large_tool_results_*` | A: unique session IDs instead of `TMPDIR` override |
| builtins_test.go: RegisterSnapshot (2), SnapshotControllerAutoInject (2) | `builtins_test::*` | A: fake `SnapshotManager` |
| dedup_test.go (1) | `dedup_test::agent_defaults_deduplicate_identical_hooks` | P |
| http_post_test.go (6) | `http_post_test::*` | P (wiremock, loopback `ReqwestDoer`) |
| keep_awake_test.go (3) | `keep_awake_test::*` | P (`ErrorIs` → message check) |
| limit_large_tool_results_other_test.go (2) | `limit_large_tool_results_other_test::*` | A: spill failure via a file at the spill dir |
| max_iterations_test.go (3) | `max_iterations_test::*` | P |
| redact_meta_test.go: TestRedactSecretsResultMetadata | `redact_meta_test::redact_secrets_result_metadata`, `redact_secrets_result_metadata_before_llm_call` | P: both legs (tool_response_transform and before_llm_call; the before_llm_call leg was skipped until core grew `Message.tool_result_meta`); meta is hand-built JSON of the `filesystem.NewEditFileMeta` shape (not ported) |
| redact_meta_test.go: TestRedactSecretsUnserializableResultMetadataFailsClosed | — | S: deviation 5 |
| redact_secrets_hook_boundary_test.go (3) | `redact_secrets_hook_boundary_test::*` | P (real shell stdin capture) |
| redact_secrets_test.go (22) | `redact_secrets_test::*` | P: all 22 incl. ScrubsProviderRequestContext, ScrubsCompactionRequestContext, KeepsCleanRequestContextBytes (skipped until core grew `provider_state`/`compaction`; `redact_secrets` scrubs their `request_context`) |
| safer_shell_test.go (7) | `safer_shell_test::*` | P |
| snapshot_test.go (3) | `snapshot_test::*` | A: fake manager/repo over real temp files; plus `snapshot_builtin_undo_with_real_shadow_git` against the real `platform_ext` manager (skips without git) |
| transform_json_test.go (4), unload_test.go (6) | `transform_json_test::*`, `unload_test::*` | P (wiremock); nil-input rows skipped |
| testhelpers_test.go, capture_stdin_*_test.go | `builtins::tests::support` | P (helpers) |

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
