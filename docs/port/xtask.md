# `crates/xtask` — port of docker-agent `lint/` and `scripts/*`

Owner: ru-tooling (wave 7). Binary `xtask` (`publish = false`), run with
`cargo run -p xtask -- <cmd>` (a `cargo xtask` alias needs a root
`.cargo/config.toml`; not added to keep the root untouched).

| Go | Rust | Command |
|---|---|---|
| `lint/` (rubocop-go cops, `go run ./lint`) | `src/lint/` (syn-based cops) | `xtask lint [--strict] [path...]` |
| `scripts/gotestreport` | pending (next chunk) | `xtask gotestreport` |
| `scripts/wasmpack` | see ledger below | — |
| `scripts/wasmsmall` | see ledger below | — |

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

## Lint: test ledger (Go `lint/*_test.go`, 95 funcs)

| Go test(s) | Rust test | Status |
|---|---|---|
| TestStatePathViaPathsPackage{FlagsHardcodedCagent, FlagsDirectDotCagent, AllowsPathsPackage, AllowsTests, IgnoresUnrelatedStrings} | `state_path_*` (5) | ported |
| TestEnvironmentVariablePrefix{FlagsUnpairedLegacyName, AllowsLegacyAlias, RequiresMatchingAlias, AllowsInternalAskpassVariables, IgnoresNonEnvironmentStrings} | `env_prefix_*` (5) | ported |
| TestAtomicStateWrite{FlagsMarshalledData, FlagsMarshalDirectly, AllowsNonMarshalledData, AllowsTests, AllowsAtomicfilePackage} (+ `TestSave` fixture) | `atomic_write_*` (5) + `atomic_write_binding_is_function_scoped` | ported + added |
| TestToolArgumentsViaAIJSON{FlagsJSONUnmarshal, FlagsAliasedImports, AllowsSharedDecoder, FlagsFunctionArgumentsShape, IgnoresOrdinaryJSON} | `tool_args_*` (5) | ported |
| TestHTTPClientTransport{FlagsBareClient, FlagsClientWithTimeoutOnly, AllowsClientWithTransport, AllowsHTTPClientPackage, AllowsTests, AllowsFakePackage} (+ `TestFoo` fixture) | `http_*` (6) + `http_ignores_unrelated_client_types` | adapted (reqwest analogues) + added |
| TestConfigVersionsRegistered | `config_versions_registered` | adapted |
| TestConfigVersionBridge | `config_version_tables_must_agree` | adapted |
| TestConfigVersionBoundary, TestConfigVersionImportFrozenChainAndLatestBoundary, TestVersionFromImport | — | dropped (cops dropped, see triage) |
| — | `config_versions_ignores_other_files` | added |
| TestHookBuiltinsRegistered | `hook_builtins_registered` | ported |
| TestHookBuiltinsInSchema, TestHookBuiltinsInReference | `hook_builtins_in_schema_names`, `hook_builtins_in_reference_names` | ported |
| — | `hook_builtins_documented_reports_schema_gaps` | added |
| TestToolsetSchemaRegistrySync{FlagsMissingSchema, IgnoresOtherFiles}, TestToolsetRegistryKeysExtraction | `toolset_sync_ignores_other_files`, `toolset_registry_keys_extraction`, `toolset_sync_flags_both_directions` | ported (Go's "no panic on snippet" test becomes a real two-direction check) |
| TestCopRegistrations | `registrations_are_unique` | adapted |
| TestOutsideFrozenConfig | `test_path_detection` | adapted (scope helpers) |
| — | `allow_marker_suppresses_offense`, `baseline_filters_known_offenses`, `repo_is_lint_clean` | added |
| TestOTelTracerName* (5) | — | dropped (cop dropped) |
| TestChannelDirection* (10), TestSplitGoroutineLifetime* (10), TestBoundedCommandPipeLifetime* (4), TestDrainRunStreamBeforeRelease* (3), TestExclusiveStreamLease* (3), TestSilentLimitedRead* (6), TestSessionStateAccessors, TestTUIAnimationDuration, TestTUIKeyBindings* (7) | — | dropped (Go-concurrency / Go-visibility / bubbletea cops, see triage) |

Totals: 36 Go tests ported/adapted, 59 dropped with reason; 43 Rust tests.

## Baseline (offenses in other crates, at port time)

`lint-baseline.txt` lists them; each needs a fix in the owning crate:
- HTTPClientTransport: `hooks/builtins/unload.rs` (intentional loopback client — should get a `lint:allow`), `platform/modelsdev/internal/gen.rs`, `platform-ext/remote/mod.rs`, `server/remote/client.rs`.
- AtomicStateWrite: `platform/modelsdev/internal/gen.rs` (generator — Go exempts these with a disable comment).
- StatePathViaPathsPackage: `leantui/shims/history.rs`, `tui/history.rs`.
- ToolArgumentsViaAIJSON: `runtime/toolexec/dispatcher.rs` (`hooks_input_for` decodes `tool_input` leniently with `.ok()`).
- ToolsetSchemaRegistrySync: schema types `background_jobs, datetime, git, lsp, mcp, open_url, rag, script, session_context` are not yet in `default_toolset_creators()`.

## Deviations

- Cops are syntactic (syn), not type-checked like rubocop-go's program
  loader: e.g. ToolArgumentsViaAIJSON matches the `.function.arguments`
  field shape (as Go's `FlagsFunctionArgumentsShape` test also does), and
  HTTPClientTransport resolves `Client` only through `reqwest::` paths or a
  `use reqwest::Client` import.
- The repo check runs inside `cargo test -p xtask` instead of a separate CI task.
