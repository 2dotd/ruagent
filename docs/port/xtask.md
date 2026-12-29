LOGIC: 13/36 Go source files = 36% (all repo-structure/data-safety cops, the runner and gotestreport; the other 23 files are Go-concurrency/Go-idiom/bubbletea cops and Go-toolchain wasm scripts, intentionally not migrated — see triage below)

# `crates/xtask` — port of docker-agent `lint/` and `scripts/*`

Owner: ru-tooling (wave 7). Binary `xtask` (`publish = false`), run with
`cargo run -p xtask -- <cmd>` (a `cargo xtask` alias needs a root
`.cargo/config.toml`; not added to keep the root untouched).

| Go | Rust | Command |
|---|---|---|
| `lint/` (rubocop-go cops, `go run ./lint`) | `src/lint/` (syn-based cops) | `xtask lint [--strict] [path...]` |
| `scripts/gotestreport` | `src/gotestreport.rs` | `xtask gotestreport -out FILE < events.json` |
| `scripts/wasmpack` | dropped (see below) | — |
| `scripts/wasmsmall` | dropped (see below) | — |

## Migrated vs left out

Migrated: the cop framework (scopes, test-file and `#[cfg(test)]` skipping,
`lint:allow`, baseline), the 9 cops that guard repo structure and data
safety, the whole-repo check (run by `cargo test -p xtask`), and
`scripts/gotestreport`.

Left out on purpose: Go-concurrency, Go-visibility and bubbletea cops (the
Rust type system, borrow checker or clippy covers them), the rubocop-go
shared idiom cops (clippy), and `scripts/wasmpack`/`wasmsmall` (they fix Go
toolchain artefacts that rustc does not produce).

## Lint: patterns (Go → Rust)

- `cop.Func{Meta, Scope, Run}` → `trait Cop { name, severity, scope, run }`.
- `cop.Pass` → `Pass { path, src, file: syn::File, root }`; `p.Reportf` → `p.report(line, msg)`.
- `p.IsTestFile()` → `is_test_path` (`tests/`, `benches/`, `*_test(s).rs`,
  `tests.rs`, `testutil.rs`) **plus** stripping `#[cfg(test)]` / `#[test]`
  items before a cop runs (Rust keeps unit tests in the same file).
- `cop.UnderDir` / `cop.OnlyFile` → `under_dir` / path equality in `scope`.
- `coptest.Run[Named]` → `run_named(cop, root, path, src)` in tests.
- `//rubocop:disable Lint/X` → `lint:allow(Lint/X)` on the line or the line above.
- Integration run (`task lint`) → the `repo_is_lint_clean` unit test, so
  `cargo test` enforces the cops on the whole tree.
- Offenses that live in crates owned by other agents are listed in
  `crates/xtask/lint-baseline.txt` (rubocop todo-file pattern): `xtask lint`
  and `repo_is_lint_clean` fail only on offenses not in it. `--strict`
  ignores the baseline.

## Lint: cop triage ledger

| Go cop | Decision | Rust / reason |
|---|---|---|
| ConfigVersionsRegistered | ported | `config_versions_registered`: `legacy` `parsers!`/`upgraders!` tables cover `0..=LAST`; `versions()` registers `latest` |
| ConfigVersionBoundary | adapted into ConfigVersionsRegistered | the bridge rule ("final hop migrates the highest frozen version") is the `upgraders!` table check; the import rule is enforced by the Rust module system (`legacy` is a module the default loader only reaches through `with_versions`) |
| ConfigVersionImport | dropped | Rust frozen versions are data tables in one module, not one package per version importing the previous one; there is no import chain to break |
| ConfigPackageName, ConfigVersionConstant | dropped | no per-version packages/`const Version` in the Rust layout (version number is the table key) |
| ConfigLatestTagConsistency | dropped | Go `json`/`yaml` struct tags can disagree; serde uses one attribute set for both formats |
| HookConfigSync | dropped (owned elsewhere) | `crates/config` hook-event ↔ `HooksConfig` sync is covered by the config crate's own tests (`hook_events.rs`) |
| HookBuiltinsRegistered | ported | `hook_builtins::HookBuiltinsRegistered` on `crates/hooks/src/builtins/mod.rs`; `snapshot.rs`/`keep_awake.rs` exempt as in Go |
| HookBuiltinsDocumented | ported | schema half always; the `docs/configuration/hooks/index.md` half only when that file exists (docker-agent docs site is not in this repo) |
| ToolsetSchemaRegistrySync | ported | `default_toolset_creators()` keys ↔ `agent-schema.json` `Toolset` type enums |
| StatePathViaPathsPackage | ported | `".cagent"` literals outside `ruagent_support::paths` |
| AtomicStateWrite | ported | `fs::write` (std/tokio) of `serde_json`/`serde_yaml` output → use `atomicfile` |
| HTTPClientTransport | adapted | `reqwest::Client::new()/default()` and `reqwest::get` (default client) outside httpclient/oauthflow/fake/desktop |
| ToolArgumentsViaAIJSON | ported | `serde_json::from_*` on `<x>.function.arguments` outside model/tui |
| EnvironmentVariablePrefix | ported | unpaired `CAGENT_*` literals |
| OTelTracerName | dropped | no OpenTelemetry tracer instrumentation in the Rust workspace (`tracing` spans have no tracer-name scope) |
| RuntimeSessionScoped | dropped | Go needs a `GetSessionID` method per event struct; Rust `Event` is one enum and `session_id` access is a single exhaustive `match` checked by the compiler |
| SessionStateAccessors | dropped | Go-visibility rule; Rust field privacy (`pub(crate)`) enforces it at compile time |
| TUIViewPurity | dropped | `View()` mutation; Rust render fns take `&self`, so the borrow checker enforces purity |
| TUIKeyBindings, TUIAnimationDuration | dropped | bubbletea-specific (`KeyPressMsg.String`, tick counters); the ratatui port has no equivalent API |
| ChannelDirection | dropped | Go channel capabilities; Rust splits `Sender`/`Receiver` by type |
| SplitGoroutineLifetime (disabled in Go too), BoundedCommandPipeLifetime, DrainRunStreamBeforeRelease, ExclusiveStreamLease | dropped | Go goroutine/channel/pipe lifetime analyses; tokio tasks, `JoinHandle`, owned receivers and `Drop` cover these by construction |
| SilentLimitedRead | dropped | `io.LimitReader` truncation; Rust reads are bounded via explicit `take()` + length checks reviewed per crate, and the inter-procedural flow analysis has no cheap syn equivalent |
| rubocop-go shared cops (`NewLint*`: wrap errors, maps/slices helpers, slog, WaitGroup.Go, …) | dropped | Go-idiom cops; `clippy -D warnings` is the Rust analogue |

## Lint: test ledger (Go `lint/*_test.go`, 95 funcs, one row each)

| Go file | Go test | Rust test | Status | Notes |
|---|---|---|---|---|
| atomic_state_write_test.go | TestAtomicStateWriteFlagsMarshalledData | `atomic_write_flags_marshalled_data` | ported |  |
| atomic_state_write_test.go | TestAtomicStateWriteFlagsMarshalDirectly | `atomic_write_flags_marshal_directly` | ported |  |
| atomic_state_write_test.go | TestAtomicStateWriteAllowsNonMarshalledData | `atomic_write_allows_non_marshalled_data` | ported |  |
| atomic_state_write_test.go | TestAtomicStateWriteAllowsTests | `atomic_write_allows_tests` | ported |  |
| atomic_state_write_test.go | TestSave | — | skipped | fixture: Go source inside the TestAtomicStateWriteAllowsTests snippet, not a test |
| atomic_state_write_test.go | TestAtomicStateWriteAllowsAtomicfilePackage | `atomic_write_allows_atomicfile_package` | ported |  |
| benchmark_test.go | BenchmarkLintRepository | — | skipped | benchmark of a Go-only cop / the Go program loader; no Rust counterpart (Rust repo run is the `repo_is_lint_clean` test) |
| benchmark_test.go | BenchmarkChannelDirection | — | skipped | benchmark of a Go-only cop / the Go program loader; no Rust counterpart (Rust repo run is the `repo_is_lint_clean` test) |
| benchmark_test.go | BenchmarkBoundedCommandPipeLifetime | — | skipped | benchmark of a Go-only cop / the Go program loader; no Rust counterpart (Rust repo run is the `repo_is_lint_clean` test) |
| benchmark_test.go | BenchmarkSilentLimitedRead | — | skipped | benchmark of a Go-only cop / the Go program loader; no Rust counterpart (Rust repo run is the `repo_is_lint_clean` test) |
| bounded_command_pipe_lifetime_test.go | TestBoundedCommandPipeLifetime | — | skipped | Go-concurrency cop dropped: os/exec pipe Start/Wait ordering; tokio Child owns its pipes |
| bounded_command_pipe_lifetime_test.go | TestBoundedCommandPipeLifetimeScope | — | skipped | Go-concurrency cop dropped: os/exec pipe Start/Wait ordering; tokio Child owns its pipes |
| bounded_command_pipe_lifetime_test.go | TestBoundedCommandPipeLifetimeSkillsRunCommand | — | skipped | Go-concurrency cop dropped: os/exec pipe Start/Wait ordering; tokio Child owns its pipes |
| bounded_command_pipe_lifetime_test.go | TestBoundedCommandPipeLifetimeSuppressions | — | skipped | Go-concurrency cop dropped: os/exec pipe Start/Wait ordering; tokio Child owns its pipes |
| channel_direction_cache_test.go | TestChannelDirectionPositionKeys | — | skipped | Go-concurrency cop dropped: Rust splits Sender/Receiver by type |
| channel_direction_cache_test.go | TestChannelDirectionEscapeTypeCache | — | skipped | Go-concurrency cop dropped: Rust splits Sender/Receiver by type |
| channel_direction_cache_test.go | TestChannelDirectionRepeatedEscapes | — | skipped | Go-concurrency cop dropped: Rust splits Sender/Receiver by type |
| channel_direction_test.go | TestChannelDirection | — | skipped | Go-concurrency cop dropped: Rust splits Sender/Receiver by type |
| channel_direction_test.go | TestChannelDirectionPackagesAndTests | — | skipped | Go-concurrency cop dropped: Rust splits Sender/Receiver by type |
| channel_direction_test.go | TestBoth | — | skipped | fixture: Go source inside the TestChannelDirectionPackagesAndTests snippet, not a test |
| channel_direction_test.go | TestChannelDirectionScopes | — | skipped | Go-concurrency cop dropped: Rust splits Sender/Receiver by type |
| channel_direction_test.go | TestChannelDirectionBridge | — | skipped | Go-concurrency cop dropped: Rust splits Sender/Receiver by type |
| channel_direction_test.go | TestChannelDirectionInvalidTests | — | skipped | Go-concurrency cop dropped: Rust splits Sender/Receiver by type |
| channel_direction_test.go | TestChannelDirectionRepeatedInterfaceUses | — | skipped | Go-concurrency cop dropped: Rust splits Sender/Receiver by type |
| config_versions_registered_test.go | TestConfigVersionsRegistered | `config_versions_registered` | adapted | Rust versions are `parsers!`/`upgraders!` tables, not vN dirs |
| config_versions_registered_test.go | TestConfigVersionBoundary | — | skipped | cop dropped: Rust module privacy keeps legacy versions out of the default loader |
| config_versions_registered_test.go | TestConfigVersionBridge | `config_version_tables_must_agree` | adapted | final-hop bridge = upgraders table reaches LAST with matching fns |
| config_versions_registered_test.go | TestConfigVersionImportFrozenChainAndLatestBoundary | — | skipped | cop dropped: no per-version packages/import chain in Rust |
| configpath_test.go | TestVersionFromImport | — | skipped | helper for Go `pkg/config/vN` import paths; no such paths in Rust |
| drain_run_stream_before_release_test.go | TestDrainRunStreamBeforeRelease | — | skipped | Go-concurrency cop dropped: an mpsc Receiver is owned; dropping it is the release |
| drain_run_stream_before_release_test.go | TestDrainRunStreamBeforeReleaseSkipsTests | — | skipped | Go-concurrency cop dropped: an mpsc Receiver is owned; dropping it is the release |
| drain_run_stream_before_release_test.go | TestDrainRunStreamBeforeReleaseImportedRuntime | — | skipped | Go-concurrency cop dropped: an mpsc Receiver is owned; dropping it is the release |
| environment_variable_prefix_test.go | TestEnvironmentVariablePrefixFlagsUnpairedLegacyName | `env_prefix_flags_unpaired_legacy_name` | ported |  |
| environment_variable_prefix_test.go | TestEnvironmentVariablePrefixAllowsLegacyAlias | `env_prefix_allows_legacy_alias` | ported |  |
| environment_variable_prefix_test.go | TestEnvironmentVariablePrefixRequiresMatchingAlias | `env_prefix_requires_matching_alias` | ported |  |
| environment_variable_prefix_test.go | TestEnvironmentVariablePrefixAllowsInternalAskpassVariables | `env_prefix_allows_internal_askpass_variables` | ported |  |
| environment_variable_prefix_test.go | TestEnvironmentVariablePrefixIgnoresNonEnvironmentStrings | `env_prefix_ignores_non_environment_strings` | ported |  |
| exclusive_stream_lease_test.go | TestExclusiveStreamLease | — | skipped | Go-concurrency cop dropped: borrow checker forbids aliasing a returned reader with a field |
| exclusive_stream_lease_test.go | TestExclusiveStreamLeaseSkipsTests | — | skipped | Go-concurrency cop dropped: borrow checker forbids aliasing a returned reader with a field |
| exclusive_stream_lease_test.go | TestExclusiveStreamLeaseResolvesImports | — | skipped | Go-concurrency cop dropped: borrow checker forbids aliasing a returned reader with a field |
| hook_builtins_documented_test.go | TestHookBuiltinsInSchema | `hook_builtins_in_schema_names` | ported |  |
| hook_builtins_documented_test.go | TestHookBuiltinsInReference | `hook_builtins_in_reference_names` | ported |  |
| hook_builtins_registered_test.go | TestHookBuiltinsRegistered | `hook_builtins_registered` | ported |  |
| http_client_transport_test.go | TestHTTPClientTransportFlagsBareClient | `http_flags_bare_client` | ported |  |
| http_client_transport_test.go | TestHTTPClientTransportFlagsClientWithTimeoutOnly | `http_flags_default_client_and_shortcut` | adapted | Go: client with only a Timeout; Rust analogue: `Client::default()` / `reqwest::get` |
| http_client_transport_test.go | TestHTTPClientTransportAllowsClientWithTransport | `http_allows_explicit_builder` | adapted | Go: explicit Transport; Rust analogue: `Client::builder()` chain |
| http_client_transport_test.go | TestHTTPClientTransportAllowsHTTPClientPackage | `http_allows_httpclient_package` | ported |  |
| http_client_transport_test.go | TestHTTPClientTransportAllowsTests | `http_allows_tests` | ported |  |
| http_client_transport_test.go | TestFoo | — | skipped | fixture: Go source inside the TestHTTPClientTransportAllowsTests snippet, not a test |
| http_client_transport_test.go | TestHTTPClientTransportAllowsFakePackage | `http_allows_fake_package` | ported |  |
| otel_tracer_name_test.go | TestOTelTracerNameFlagsCagent | — | skipped | cop dropped: no OpenTelemetry tracers in the Rust workspace |
| otel_tracer_name_test.go | TestOTelTracerNameFlagsLocalAppName | — | skipped | cop dropped: no OpenTelemetry tracers in the Rust workspace |
| otel_tracer_name_test.go | TestOTelTracerNameAllowsVersionAppName | — | skipped | cop dropped: no OpenTelemetry tracers in the Rust workspace |
| otel_tracer_name_test.go | TestOTelTracerNameFlagsWrongName | — | skipped | cop dropped: no OpenTelemetry tracers in the Rust workspace |
| otel_tracer_name_test.go | TestOTelTracerNameRunnerAllowsRootAppName | — | skipped | cop dropped: no OpenTelemetry tracers in the Rust workspace |
| registrations_test.go | TestCopRegistrations | `registrations_are_unique` | adapted | registry is `lint::cops()` |
| session_state_accessors_test.go | TestSessionStateAccessors | — | skipped | dropped: Go-visibility rule; Rust field privacy enforces it at compile time |
| shared_cops_test.go | TestOutsideFrozenConfig | `test_path_detection` | adapted | scope helpers (`is_test_path`, `under_dir`) instead of the frozen-config regexp |
| silent_limited_read_test.go | TestSilentLimitedRead | — | skipped | dropped: io.LimitReader truncation analysis is inter-procedural Go SSA; no syn equivalent |
| silent_limited_read_test.go | TestSilentLimitedReadFileCanGrowAfterStat | — | skipped | dropped: io.LimitReader truncation analysis is inter-procedural Go SSA; no syn equivalent |
| silent_limited_read_test.go | TestSilentLimitedReadResponseBodyHonorsContentLength | — | skipped | dropped: io.LimitReader truncation analysis is inter-procedural Go SSA; no syn equivalent |
| silent_limited_read_test.go | TestSilentLimitedReadScope | — | skipped | dropped: io.LimitReader truncation analysis is inter-procedural Go SSA; no syn equivalent |
| silent_limited_read_test.go | TestSilentLimitedReadFetchAndStore | — | skipped | dropped: io.LimitReader truncation analysis is inter-procedural Go SSA; no syn equivalent |
| silent_limited_read_test.go | TestSilentLimitedReadSuppressions | — | skipped | dropped: io.LimitReader truncation analysis is inter-procedural Go SSA; no syn equivalent |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetime | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetimeAcrossFiles | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetimeSkipsTestsAndGenerated | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetimeSuppressions | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetimeResolvesImports | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetimeAdversarial | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetimeDiamond | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetimeReview | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetimeReviewPermutation | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| split_goroutine_lifetime_test.go | TestSplitGoroutineLifetimeReviewGenericPermutation | — | skipped | Go-concurrency cop dropped (disabled in Go too): tokio JoinHandle/Drop own task lifetime |
| state_path_via_paths_package_test.go | TestStatePathViaPathsPackageFlagsHardcodedCagent | `state_path_flags_hardcoded_cagent` | ported |  |
| state_path_via_paths_package_test.go | TestStatePathViaPathsPackageFlagsDirectDotCagent | `state_path_flags_direct_dot_cagent` | ported |  |
| state_path_via_paths_package_test.go | TestStatePathViaPathsPackageAllowsPathsPackage | `state_path_allows_paths_package` | ported |  |
| state_path_via_paths_package_test.go | TestStatePathViaPathsPackageAllowsTests | `state_path_allows_tests` | ported |  |
| state_path_via_paths_package_test.go | TestStatePathViaPathsPackageIgnoresUnrelatedStrings | `state_path_ignores_unrelated_strings` | ported |  |
| tool_arguments_via_aijson_test.go | TestToolArgumentsViaAIJSONFlagsJSONUnmarshal | `tool_args_flags_json_unmarshal` | ported |  |
| tool_arguments_via_aijson_test.go | TestToolArgumentsViaAIJSONFlagsAliasedImports | `tool_args_flags_aliased_imports` | ported |  |
| tool_arguments_via_aijson_test.go | TestToolArgumentsViaAIJSONAllowsSharedDecoder | `tool_args_allows_shared_decoder` | ported |  |
| tool_arguments_via_aijson_test.go | TestToolArgumentsViaAIJSONFlagsFunctionArgumentsShape | `tool_args_flags_function_arguments_shape` | ported |  |
| tool_arguments_via_aijson_test.go | TestToolArgumentsViaAIJSONIgnoresOrdinaryJSON | `tool_args_ignores_ordinary_json` | ported |  |
| toolset_schema_registry_sync_test.go | TestToolsetSchemaRegistrySyncFlagsMissingSchema | `toolset_sync_flags_both_directions` | adapted | Go only checks "no panic"; Rust checks both directions against a temp schema |
| toolset_schema_registry_sync_test.go | TestToolsetSchemaRegistrySyncIgnoresOtherFiles | `toolset_sync_ignores_other_files` | ported |  |
| toolset_schema_registry_sync_test.go | TestToolsetRegistryKeysExtraction | `toolset_registry_keys_extraction` | ported |  |
| tui_animation_duration_test.go | TestTUIAnimationDuration | — | skipped | dropped: bubbletea tick-counter rule; ratatui port has no equivalent API |
| tui_key_bindings_test.go | TestTUIKeyBindingsFlagsNamedKeyStringCases | — | skipped | dropped: bubbletea KeyPressMsg.String rule; no equivalent in the crossterm port |
| tui_key_bindings_test.go | TestTUIKeyBindingsFlagsModifiedNamedKeyStringCases | — | skipped | dropped: bubbletea KeyPressMsg.String rule; no equivalent in the crossterm port |
| tui_key_bindings_test.go | TestTUIKeyBindingsAllowsRuneKeyStringCases | — | skipped | dropped: bubbletea KeyPressMsg.String rule; no equivalent in the crossterm port |
| tui_key_bindings_test.go | TestTUIKeyBindingsFlagsNamedKeyComparisons | — | skipped | dropped: bubbletea KeyPressMsg.String rule; no equivalent in the crossterm port |
| tui_key_bindings_test.go | TestTUIKeyBindingsAllowsRuneKeyComparisons | — | skipped | dropped: bubbletea KeyPressMsg.String rule; no equivalent in the crossterm port |
| tui_key_bindings_test.go | TestTUIKeyBindingsAllowsNonStringSwitches | — | skipped | dropped: bubbletea KeyPressMsg.String rule; no equivalent in the crossterm port |
| tui_key_bindings_test.go | TestTUIKeyBindingsIgnoresFilesOutsideTUI | — | skipped | dropped: bubbletea KeyPressMsg.String rule; no equivalent in the crossterm port |

Rust-only tests (no Go counterpart): `atomic_write_binding_is_function_scoped`, `http_ignores_unrelated_client_types`, `config_versions_ignores_other_files`, `hook_builtins_documented_reports_schema_gaps`, `allow_marker_suppresses_offense`, `baseline_filters_known_offenses`, `repo_is_lint_clean` (the Go `task lint` integration run).

Totals: 95 Go funcs (91 `Test*`, 4 `Benchmark*`): 29 ported, 7 adapted, 59 skipped with reason (3 of them are fixture snippets, not tests).

## Baseline (offenses in other crates, at port time)

`lint-baseline.txt` lists them; each needs a fix in the owning crate:
- HTTPClientTransport: `hooks/builtins/unload.rs` (intentional loopback client — should get a `lint:allow`), `platform/modelsdev/internal/gen.rs`, `platform-ext/remote/mod.rs`, `server/remote/client.rs`.
- AtomicStateWrite: `platform/modelsdev/internal/gen.rs` (generator — Go exempts these with a disable comment).
- StatePathViaPathsPackage: `leantui/shims/history.rs`, `tui/history.rs`.
- ToolArgumentsViaAIJSON: `runtime/toolexec/dispatcher.rs` (`hooks_input_for` decodes `tool_input` leniently with `.ok()`); `tools/builtin/shell/script_shell.rs:105` (added by 557592e after the cop landed; Go `script_shell.go:224` uses `tools.UnmarshalToolArguments`, so this is a real deviation for the tools owner).
- ToolsetSchemaRegistrySync: schema types `background_jobs, datetime, git, lsp, mcp, open_url, rag, script, session_context` are not yet in `default_toolset_creators()`.

## Deviations

- Cops are syntactic (syn), not type-checked like rubocop-go's program
  loader: e.g. ToolArgumentsViaAIJSON matches the `.function.arguments`
  field shape (as Go's `FlagsFunctionArgumentsShape` test also does), and
  HTTPClientTransport resolves `Client` only through `reqwest::` paths or a
  `use reqwest::Client` import.
- The repo check runs inside `cargo test -p xtask` instead of a separate CI task.

## scripts/gotestreport

Straight port: tee raw events to `-out`, buffer output per package and per
root test, print only output of failing/unfinished tests plus package-level
lines, write the "Go test timing" summary to `$GITHUB_STEP_SUMMARY` (append)
or stderr. Errors are joined like Go `errors.Join` (one per line).

| Go test | Rust test | Status |
|---|---|---|
| TestRunBuffersInterleavedPackagesAndPreservesFailedOutput | `run_buffers_interleaved_packages_and_preserves_failed_output` | ported |
| TestRunGroupsInterleavedParallelRootFailures | `run_groups_interleaved_parallel_root_failures` | ported (exact-output assert subsumes Go's per-block attribution loop) |
| TestRunPreservesPackageFailureWithoutTestFailure | `run_preserves_package_failure_without_test_failure` | ported |
| TestRunPreservesBackgroundPanicWithoutTestFailure | `run_preserves_background_panic_without_test_failure` | ported |
| TestRunFlushesTruncatedPackagesAtEOF | `run_flushes_truncated_packages_at_eof` | ported |
| TestRunWritesStepSummaryAndReturnsParseErrors | `run_writes_step_summary_and_returns_parse_errors` | ported |
| TestReportIncludesOnlyTerminalTimingsAndSortsThem | `report_includes_only_terminal_timings_and_sorts_them` | ported |
| TestProcessReportsWriteFailure | `process_reports_write_failure` | ported |
| TestProcessReportsLiveOutputWriteFailure | `process_reports_live_output_write_failure` | ported (both subcases) |
| — | `pipe_in_names_is_escaped` | added |

## scripts/wasmpack and scripts/wasmsmall

| Go file | Go test | Status | Reason |
|---|---|---|---|
| wasmpack/main_test.go | TestPackRebuildsTheTableAtStart | skipped | dropped: removes Go's `runtime.findfunctab` (Go wasm linker artefact); rustc/LLVM emits no such table, size work is opt-level/LTO/wasm-opt |
| wasmpack/main_test.go | TestPackedModuleInstantiatesToTheSameMemory | skipped | dropped: removes Go's `runtime.findfunctab` (Go wasm linker artefact); rustc/LLVM emits no such table, size work is opt-level/LTO/wasm-opt |
| wasmpack/main_test.go | TestPackLeavesOtherModulesAlone | skipped | dropped: removes Go's `runtime.findfunctab` (Go wasm linker artefact); rustc/LLVM emits no such table, size work is opt-level/LTO/wasm-opt |
| wasmpack/main_test.go | TestSplitStaysWithinTheSegmentLimit | skipped | dropped: removes Go's `runtime.findfunctab` (Go wasm linker artefact); rustc/LLVM emits no such table, size work is opt-level/LTO/wasm-opt |
| wasmpack/main_test.go | TestSplitOfAnEmptyImage | skipped | dropped: removes Go's `runtime.findfunctab` (Go wasm linker artefact); rustc/LLVM emits no such table, size work is opt-level/LTO/wasm-opt |
| wasmpack/main_test.go | TestLEB128 | skipped | dropped: removes Go's `runtime.findfunctab` (Go wasm linker artefact); rustc/LLVM emits no such table, size work is opt-level/LTO/wasm-opt |
| wasmsmall/main_test.go | TestSmallProfileDependencies | skipped | dropped: patches Go SDK module sources into a `small.mod`; the Rust small profile is Cargo features on `crates/wasm` |
| wasmsmall/unions_test.go | TestLazySource | skipped | dropped: patches Go SDK module sources into a `small.mod`; the Rust small profile is Cargo features on `crates/wasm` |
| wasmsmall/unions_test.go | TestLazySourceRejectsUnexpectedInit | skipped | dropped: patches Go SDK module sources into a `small.mod`; the Rust small profile is Cargo features on `crates/wasm` |

Totals for scripts: 9 Go tests ported (10 Rust tests); 9 dropped with reason.
