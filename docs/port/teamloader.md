# ruagent-teamloader

Ports docker-agent `pkg/teamloader` (team loader) plus `bootstrap`, `creator`,
`embeddedchat`, `codingharness`, `internal/serveteam`.
Owner: qw-a1 (herdr `qw-a1`).

## Layout (Go → Rust)

| Go file | Rust module | Status |
|---|---|---|
| `diff.go` | `src/diff.rs` | ported |
| `expander.go` | `src/expander.rs` | ported (async deviation, see below) |
| `filter.go` | `src/filter.rs` | ported |
| `readonly.go` | `src/readonly.rs` | ported |
| `instructions.go` | `src/instructions.rs` | ported |
| `model_override.go` | `src/model_override.rs` | ported |
| `registry.go` | `src/registry.rs` | ported (async creators) |
| `cache.go` | `src/cache.rs` | ported (`resolve_cache_path` + `build_agent_cache` against `platform::cache`) |
| `skill_loading.go` | `src/skill_loading.rs` | ported (const) |
| `strict.go` | pending | needs `loadOptions` + provider/toolset registries wired into `Load` |
| `teamloader.go` (pure helpers: `compactionThresholdForAgent` :876, `configUsesCatalogRefs` :1216, `configNameFromSource` :1240; `loadOptions` seam :46-232, `LoadResult` :208, `inheritOptions` :1363; `expander.go` `WithExpander` :29) | `src/loader.rs` | ported (`LoadResult.team` pending pipeline) |
| `teamloader.go` `LoadWithConfig` front half (:271-379: clone, working-dir, config load, encrypted-config adoption, provider/hook merge, evaluator/hook validation, models.dev store, model overrides, strict audit, skill gate, first-available snapshot) | `src/loader.rs` `prepare_config` / `PreparedConfig` | ported (staged: `pub(crate)` until `Load` calls it) |
| `teamloader.go` (Load pipeline, :384+) | pending (`loader`) | blocked gaps listed below |
| `toolsets/`, `defaults/` | `src/toolsets/` (catalog only) | catalog ported earlier; rest pending |

## Deviations from Go (documented)

1. **Async creators / expander.** Go `ToolsetCreator` and `Expander` are
   synchronous; ruagent toolset constructors and `environment::Provider::get`
   are async, so `ToolsetCreator` returns a `BoxFuture` and `Expander` methods
   are `async`. Signatures otherwise identical.
2. **`Commands` nil.** Go `ExpandCommands(nil)` returns nil; ruagent
   `Commands` has no nil, so an empty set is returned.
3. **Registry real-creator tests.** Go `registry_test.go` builds the registry
   with real shell/backgroundjobs/mcp/fetch/lsp creators. Those live in other
   crates (owned by other agents); the Rust tests cover registry semantics
   with fake creators. The Go-named real-creator tests are ledgered PENDING
   below and can be added once `ruagent-mcp`/builtin creator APIs stabilise.
4. **`Error::Other`.** Go `fmt.Errorf("unknown toolset type: %s", …)` maps to
   `ruagent_core::Error::Other(anyhow!(…))` (displays without prefix).
5. **`prepare_config` staged deviations** (teamloader.go:271-379):
   - otel span attributes (`cagent.teamloader.agent_count`/`model_count`,
     :305-310) skipped — no otel plumbing in the staged port.
   - `gateway.Prefetch` kick-off (:364-366) deferred: latency-only
     optimization whose consumer (toolset creation) lives in the blocked-back
     half; re-add with the `ruagent-platform-ext` dep when that lands.
   - Per-agent `hooks.Validate()`: Go calls it on a possibly-nil
     `*HooksConfig` (nil `Events()` is empty); Rust skips `None`, equivalent.
   - `firstAvailableSelectors` Go `map[string]bool` → `BTreeSet<String>`
     (only true entries are ever inserted).

## Cross-crate gaps blocking the full `Load` port (message coordinator)

- `configload`: model resolution — `ResolveFirstAvailableModels`,
  `PreferLocalDMRModels`, `ResolveModelAliases`, `ValidateContextWindows`,
  `ValidateContextWindowCaps`, `AutoModelConfig`. (Re-verified available
  2026-12-25: `load` + `LoadOptions` (flavors/versions),
  `apply_model_overrides`, `requires`/`Requirements::check`, `Feature`,
  `merge_global_providers`, `merge_agent_hooks`, `RuntimeConfig::clone_config`,
  `Source`/`DynSource`/`EncryptedConfigSource`, `models_dev_store` — all
  consumed by `prepare_config` (:271-379), which is ported; the remaining
  blockers start at teamloader.go:384.)
- ~~`model`: `dmrmodels`~~ DONE — ported at
  `crates/model/src/provider/dmr/dmrmodels/` (docker/list/resolve/unload);
  `provider::factory::Registry` (new/empty/has/types) and
  `provider::options::Opt` are available and used by the seam.
- `runtime` `AgentBuilder`: `with_add_prompt_files(_depth)`, `with_commands`,
  `with_evaluators`, `with_structured_output`, `with_stream_idle_timeout`,
  `with_cache`, `with_harness`, `with_title_model`, `with_compaction_model`,
  `with_routing`, `with_force_handoff`, `with_owned_tool_sets`,
  `with_working_dir_factory`, `with_safety`; `Team`: `WithEvaluators`,
  `WithPermissions`, `WithAgentConfigs`, `WithRuntimeSafety`, `Dispose`.
- `tools`: handoff/transfertask/deferred toolset impls (only name constants
  exist); codemode; js expander (`pkg/js`) — optional, `WithExpander` stays
  pluggable. (`pkg/cache` is DONE — ported as `ruagent_platform::cache` on
  main, commit 0159e42; `build_agent_cache` now uses it. Shell creator is
  DONE — `ShellToolSet` impls core `ToolSet` and
  `registry::tests::create_tool_shell_real_creator` wires it; the remaining
  `DefaultToolsetCreators` modules — a2a, api, agent, file, mcpcatalog,
  modelpicker, openapi, rag, mcp — are still pending.)
- `skills` (glm-c4): `Skill` type + `LoadWithWarningsFromDir` for
  `filterSkillsByName`/inline skills. (WIP observed 2026-12-26:
  `crates/tools/src/skills/` holds expand/frontmatter/http/local modules,
  uncommitted.)

## Test ledger

Status: P = ported, A = adapted (see note), D = deferred (blocked).
Rust tests live beside the code (`#[cfg(test)]` modules).

| Go test (file) | Rust test | Status |
|---|---|---|
| `diff_test.go` `TestDiffToolsets_NoChanges` | `diff::tests::diff_toolsets_no_changes` | P |
| `TestDiffToolsets_Added` | `diff_toolsets_added` | P |
| `TestDiffToolsets_Removed` | `diff_toolsets_removed` | P |
| `TestDiffToolsets_Changed` | `diff_toolsets_changed` | P |
| `TestDiffToolsets_PreservesOrder` | `diff_toolsets_preserves_order` | P |
| `TestToolsetIdentity_NamedFirst` | `toolset_identity_named_first` | P |
| `TestToolsetIdentity_RefCommandRemoteFallback` | `toolset_identity_ref_command_remote_fallback` | P |
| `TestToolsetSignature_StableAcrossEqualValues` | `toolset_signature_stable_across_equal_values` | P |
| `TestToolsetSignature_DifferentForDifferentValues` | `toolset_signature_different_for_different_values` | P |
| `expander_test.go` `TestEnvExpander` | `expander::tests::env_expander` | P |
| `TestEnvExpanderMap` | `env_expander_map` | P |
| `filter_test.go` `TestWithToolsFilter_NilToolNames` | `filter::tests::with_tools_filter_nil_tool_names` | P |
| `TestWithToolsFilter_EmptyNames` | `with_tools_filter_empty_names` | P |
| `TestWithToolsFilter_PickOne` | `with_tools_filter_pick_one` | P |
| `TestWithToolsFilter_PickAll` | `with_tools_filter_pick_all` | P |
| `TestWithToolsFilter_NoMatch` | `with_tools_filter_no_match` | P |
| `TestWithToolsFilter_ErrorFromInner` | `with_tools_filter_error_from_inner` | A (asserts message text; core::Error has no ErrorIs) |
| `TestWithToolsFilter_CaseSensitive` | `with_tools_filter_case_sensitive` | P |
| `TestWithToolsFilter_InstructablePassthrough` | `with_tools_filter_instructable_passthrough` | P |
| `TestWithToolsFilter_NonInstructableInner` | `with_tools_filter_non_instructable_inner` | P |
| `TestWithNoToolsFilter_HidesAllTools` | `with_no_tools_filter_hides_all_tools` | P |
| `TestWithNoToolsFilter_PreservesInstructions` | `with_no_tools_filter_preserves_instructions` | P |
| `TestWithNoToolsFilter_NonInstructableInner` | `with_no_tools_filter_non_instructable_inner` | P |
| (extra) exclude filter | `with_tools_exclude_filter_drops_listed`, `…_empty_names_returns_inner` | A (Go has no exclude test; wrapper ported for parity) |
| (extra) unwrap/capability reachability | `filters_unwrap_to_inner`, `instructable_capability_reachable_through_wrapper` | A |
| `readonly_test.go` `TestWithReadOnlyFilter_Disabled` | `readonly::tests::with_read_only_filter_disabled` | P |
| `TestWithReadOnlyFilter_KeepsOnlyReadOnly` | `…_keeps_only_read_only` | P |
| `TestWithReadOnlyFilter_NoReadOnlyTools` | `…_no_read_only_tools` | P |
| `TestWithReadOnlyFilter_InstructablePassthrough` | `…_instructable_passthrough` | P |
| `instructions_test.go` `TestWithEmptyInstructions` | `instructions::tests::with_empty_instructions` | P |
| `TestWithInstructions_replace` | `with_instructions_replace` | P |
| `TestWithInstructions_add` | `with_instructions_add` | P |
| `model_override_test.go` `TestWithModelOverride_Empty` | `model_override::tests::with_model_override_empty` | P |
| `TestWithModelOverride_SetsModelOnTools` | `…_sets_model_on_tools` | P |
| `TestWithModelOverride_DoesNotMutateOriginal` | `…_does_not_mutate_original` | P |
| `TestWithModelOverride_Unwrap` | `…_unwrap` | P |
| `TestWithModelOverride_Instructions` | `…_instructions` | P |
| `registry_test.go` `testToolsetRegistry` + `TestCreateShellTool` | `registry::tests::create_tool_shell_real_creator` | A (Go's helper wires 5 real creators — shell/background_jobs/mcp/fetch/lsp; only shell is ported in `ruagent-tools` so far, so the test registers shell via a test-local adapter mirroring Go `shell.Creator` (`builtin/shell/creator.go:15`) until the tools agent lands the production creator API. Fake-creator tests below cover registry semantics meanwhile) |
| `TestCreateBackgroundJobsTool` | — | D (`backgroundjobs` in `ruagent-tools` is name-constants only; needs its `CreateToolSet` port) |
| `TestCreateMCPTool_CommandNotFound_CreatesToolsetAnyway` | — | D (needs `ruagent-mcp` creator API) |
| `TestCreateMCPTool_BareCommandNotFound_CreatesToolsetAnyway` | — | D (same) |
| `TestCreateMCPTool_WorkingDir_ReachesSubprocess` | — | D (same) |
| `TestCreateMCPTool_RelativeWorkingDir_ResolvedAgainstAgentDir` | — | D (same) |
| `TestCreateMCPTool_NonexistentWorkingDir_ReturnsError` | — | D (same) |
| `TestCreateLSPTool_WorkingDir_ReachesHandler` | — | D (needs lsp creator) |
| `TestCreateMCPTool_RefRemote_WorkingDir_ReturnsError` | — | D (needs mcp + test catalog) |
| `TestCreateMCPTool_RefRemote_NoWorkingDir_Succeeds` | — | D (same) |
| (extra) registry semantics | `registry::tests::{create_tool_unknown_type, create_tool_wraps_with_name, create_tool_falls_back_to_type_as_name, has_reports_registered_types, default_registry_is_empty, creator_adapter_ignores_arguments, creator_from_toolset_adapter_passes_declaration}` | A |
| `cache_test.go` `TestBuildAgentCache_pathTraversalRejected` | `cache::tests::build_agent_cache_path_traversal_rejected` | P |
| `TestBuildAgentCache_disabled` (nil + disabled) | `cache::tests::build_agent_cache_disabled` | P |
| `TestBuildAgentCache_inMemory` | `cache::tests::build_agent_cache_in_memory` | P |
| `TestBuildAgentCache_relativePath` | `cache::tests::build_agent_cache_relative_path` | A (also asserts the file is actually persisted, per the Go comment's intent) |
| `TestBuildAgentCache_absolutePath` | `cache::tests::build_agent_cache_absolute_path` | P |
| (extra) `resolveCachePath` cases | `cache::tests::resolve_cache_path_*` (9 tests: empty/absolute/relative/dot-segments/parent-clean/traversal/deep-traversal/parent-itself/sibling-prefix) | A (Go only tests traversal via buildAgentCache; full path-resolution semantics covered directly) |
| `skill_loading.go` (no Go test) | — | n/a (const only; a tautological `assert!` was removed as it trips `clippy::assertions_on_constants` and tests nothing) |
| `teamloader_test.go` `TestCompactionThresholdResolution` (7 subtests, :698) | `loader::tests::compaction_*` — 7 ported subtests + 2 extra (`compaction_first_matching_model_wins`, `compaction_unknown_model_skipped`) | A (Go drives it through `Load`; the Rust tests drive `compaction_threshold_for_agent` directly since `Load` is blocked) |
| `teamloader_test.go` Load-level threshold wiring | — | D (needs `Load`) |
| `teamloader.go` `configNameFromSource` (:1240) — no Go test exists | `loader::tests::config_name_*` (11 tests; SHA-256 prefixes pinned, incl. `""`/`.`/`..` → `default`, dotfiles, trailing slash, collision + determinism) | A (extra edge cases) |
| `teamloader.go` `configUsesCatalogRefs` (:1216) — no Go test exists | `loader::tests::catalog_refs_*` (6 tests: nil/empty/agent-ref/agent-no-ref/top-ref/top-no-ref) | A (extra edge cases) |
| `teamloader.go` `loadOptions` + `With*` opts (no direct Go tests; exercised through `Load`) | `loader::tests::{load_options_default_is_go_zero_value, load_options_new_matches_go_load_defaults, load_options_default_expander_is_env_expander, with_working_dir_and_replacing_lists, with_provider_registry_none_keeps_default, with_strict_appends_features_across_calls, with_model_options_appends_across_calls, with_expander_replaces_factory, inherit_options_copies_shared_fields_only, load_result_constructs_with_empty_maps}` (10) | A (pins builder/inherit/default semantics; Load-level coverage stays D) |
| `teamloader.go` `LoadWithConfig` front half (:271-379, exercised through `Load` in Go) | `loader::tests::prepare_*` (8: `prepare_loads_minimal_config`, `prepare_working_dir_override`, `prepare_adopts_encrypted_config_from_source`, `prepare_applies_model_overrides`, `prepare_strict_rejects_provider_missing_from_registry`, `prepare_snapshots_first_available_selectors`, `prepare_invalid_yaml_errors`, `prepare_merges_global_providers`) | A (Go drives the front half through `Load`; the Rust tests drive `prepare_config` directly with the same config shapes — strict YAML mirrors `strict_test.go` `strictYAML`, first_available mirrors `teamloader_test.go` selector tests) |
| `strict_test.go` Load-level strict tests (7 top-level + 4 subtests) | — | D (needs full `Load`; the provider-audit slice is covered by `prepare_strict_rejects_provider_missing_from_registry`) |

## Validation

- `cargo test --offline -p ruagent-teamloader`
- `cargo clippy --offline -p ruagent-teamloader --all-targets`

(Shared `target/`; no private `CARGO_TARGET_DIR` — disk-space directive from
the coordinator/manager, Dec 2026.)

## Test count

111 unit tests pass (105 from the phase-1 + cache + loader + registry modules,
6 pre-existing servesafety/toolsets-catalog tests), 0 failed, 1 ignored
doctest. Clippy clean for this crate (`--no-deps -- -D warnings`),
re-verified 2026-12-26 after the `prepare_config` increment (an earlier
transient `ruagent-support`/`ruagent-model` break from concurrent agent
work resolved on its own; this crate's changes were not involved).
(Per-module: cache 14, diff 9, expander 2, filter 16, instructions 3,
loader 44, model_override 5, readonly 4, registry 8.)
