LOGIC: 26/26 Go source files = 100% (pkg/teamloader 12, teamloader/toolsets 2, teamloader/defaults 1, servesafety 1, bootstrap 1, creator 1, embeddedchat 2 + internal/serveteam 1 (ported in ruagent-serve), codingharness 5; partial files count half). No by-design N/A items; deviations listed in the audit below.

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
| `cache.go` | `src/cache.rs` | ported (`resolve_cache_path` + `build_agent_cache` against `platform::cache`; the teamloader.go:495-501 `Load` wiring landed in `load::load_with_config`) |
| `skill_loading.go` | `src/skill_loading.rs` | ported (const) |
| `strict.go` `checkResolvedModels` (:17) | `src/loader.rs` `check_resolved_models` | ported (staged: `pub(crate)`; the call site landed with the model-resolution stage — `resolve_models` runs it under `load_opts.strict` (teamloader.go:419); the `Load` body has since landed as staged `load::load_with_config` (which calls `resolve_models`) — the fn takes Go's injected `autoModel` closure as a param; `auto_model_config` has landed in configload) |
| `teamloader.go` `disposalRegistry` (:1399) + `disposeCreatedTools` (:1415) | `src/loader.rs` `DisposalRegistry` / `dispose_created_tools` | ported — live: `agentToolOptions` (:887) runs inside `load::agent_tool_options` for every load and workspace rebuild (skills half included), so created toolsets are rollback-disposed on any factory error (pinned by `load::tests::workspace_construction_rollback`). Go's `context.WithTimeout(context.WithoutCancel(ctx), 5s)` → `Context::without_cancel` + `tokio::time::timeout`; `Cargo.toml` gains `tokio` (features `time`) as a prod dep for the budget |
| `teamloader.go` (pure helpers: `compactionThresholdForAgent` :876, `configUsesCatalogRefs` :1216, `configNameFromSource` :1240; `loadOptions` seam :46-232, `LoadResult` :208, `inheritOptions` :1363; `expander.go` `WithExpander` :29) | `src/loader.rs` | ported (`LoadResult.team` pending pipeline) |
| `teamloader.go` `LoadWithConfig` front half (:271-379: clone, working-dir, config load, encrypted-config adoption, provider/hook merge, evaluator/hook validation, models.dev store, model overrides, strict audit, skill gate, first-available snapshot) | `src/loader.rs` `prepare_config` / `PreparedConfig` | ported (staged: `pub(crate)` until `Load` calls it) |
| `teamloader.go` model-resolution stage (:381-421: `ResolveFirstAvailableModels`, `PreferLocalDMRModels`, `ResolveModelAliases`, `ValidateContextWindows`, `ValidateContextWindowCaps`, `CheckRequiredEnvVars`, strict `checkResolvedModels` call) | `src/loader.rs` `resolve_models` | ported (staged: `pub(crate)` until `Load` calls it; returns Go's `dmrFallbackSelectors` for the not-yet-wired `getModelsForAgent` consumers (:510/:760); deviations 8 — hardcoded `dmrmodels.ListModels` → `Option<&dyn DmrModelLister>` seam, `autoModel` `sync.OnceValue` → injected closure) |
| `teamloader.go` `getToolsForAgent` (:960) + `wrapToolset` (:1158) + `withToon` (:1175) | `src/loader.rs` `get_tools_for_agent` / `wrap_toolset` / `apply_toon` + `AppFilters` trait | ported (staged: `pub(crate)` until `Load` calls it; transfertask/handoff appends omitted, see deviation 6) |
| `teamloader.go` skills helpers (`inlineSkills` :1058, `overrideWithInlineSkills` :1083, `forkSkillToolSets` :1104, `filterSkillsByName` :1189) | `src/loader.rs` `inline_skills` / `override_with_inline_skills` / `fork_skill_tool_sets` / `filter_skills_by_name` | ported (staged: `pub(crate)` until `Load` calls them) |
| `teamloader.go` model factory cluster (`agentModelFactory` :714, `getModelsForAgent` :740, `getFallbackModelsForAgent` :784, `getTitleModelForAgent` :815, `getCompactionModelForAgent` :846; `defaultMaxTokens` :44) | `src/loader.rs` `build_model_provider` / `get_models_for_agent` / `get_fallback_models_for_agent` / `get_title_model_for_agent` / `get_compaction_model_for_agent` + `ModelEnvBridge` + `DEFAULT_MAX_TOKENS` | ported (live in `load::load_with_config`; `auto` and DMR fallback-selector provider failures are wrapped in `AutoModelFallbackError` with the cause retained) |
| `teamloader.go` (Load pipeline, :245-714) | `load::load_with_config` | **staged**: prepare_config + resolve_models + per-agent options, agent cache (:495-501, `build_agent_cache` → `AgentBuilder::with_cache`), harness agents (:503-508, `harness_config_for`), models, fallback/title/compaction models, toolsets + the skills toolset half of `agentToolOptions` (:911-940 — `load_with_warnings_from_dir` + filter/inline/fork-skill-toolsets + `SkillsToolSet` wrapped in `StartableToolSet`; qw-b1, 2026-12-27), assembled in `load::agent_tool_options`; working-dir factory install (Go :574-591: `AgentBase` + `to_builder`, `agent_tool_options` re-run per workspace with `require_tools` — so workspace rebuilds get the skills half too — self-install through a per-agent `OnceLock<WorkingDirFactory>` holder; Rust agents are immutable where Go patches `rebuilt.workingDirFactory`), sub_agents/handoffs/force_handoff/routing, permissions, `LoadResult`. Evaluators landed 2026-12-28 (qw-b1 slice B): Go :424-435/:487/:696 — every definition is built once per load (`def.resolve(&cfg.providers)` + `evaluator_provider::new` with `evaluator_opts(run_config, load_opts)` shared with `resolve_models`), the resulting map goes to EVERY agent (`AgentBase::evaluators`, `to_builder` → `with_evaluators`) and to the team (`with_evaluators(Some(..))`), so a loaded agent never falls back to the team scope; errors wrap `evaluator {name:?}: {e}`. The MCP-skills half of `agentToolOptions` (:942-951) landed with the g-cli audit: under `experimental.mcp_skills`, every `McpSkillProvider` found in the agent's toolsets (`graph::find_all`) is attached to the skills toolset, which is created empty when the agent declared no skills. Agents are built children-first; cyclic sub_agents/handoffs are rejected (Go wires them after construction) |
| `teamloader.go` external-agent flow (`resolveAgentRefs` :1259, `loadExternalAgent` :1313, `inheritOptions` :1363, depth helpers :1379-1397) | `src/external.rs` `ExternalResolver` (`preload`/`resolve_refs`/`lookup`/`take_appended` + `load_external_agent`) | ported (staged: `pub(crate)`; cache keyed by ref string, name-collision check, depth guard, `rename_default_agent` build-time rename — see deviation 9) |
| `toolsets/`, `defaults/` | `src/toolsets/` | catalog + `creators.rs` ported (staged: `default_toolset_creators` registers the eighteen types with real `ruagent-tools` impls — full list and dates in the pending-modules note under the ledger; wired into `run_exec.rs` `LoadOptions`); rest pending (see the pending-modules note under the ledger) |
| `pkg/creator/agent.go` + `instructions.txt` | `src/creator.rs` + `src/creator/instructions.txt` | ported (`load`/`build_instructions`/`append_custom_provider_instructions`/`build_creator_config_yaml`); Go's `loaderdefaults.Opts()` full toolset registry + JS expander + code-mode/toon/deferred not ported — registry is now `toolsets::new_default_toolset_registry()` (eighteen types as of qw-f3 2026-12-28 — see the pending-modules note under the ledger), legacy config versions + default provider registry + env expander kept; `build_instructions` async (Rust env provider is async); custom-provider guidance says `ruagent models --provider` where Go says `docker agent models --provider` (binary renamed) |

## Deviations from Go (documented)

1. **Async creators / expander.** Go `ToolsetCreator` and `Expander` are
   synchronous; ruagent toolset constructors and `environment::Provider::get`
   are async, so `ToolsetCreator` returns a `BoxFuture` and `Expander` methods
   are `async`. Signatures otherwise identical.
2. **`Commands` nil.** Go `ExpandCommands(nil)` returns nil; ruagent
   `Commands` has no nil, so an empty set is returned.
3. **Registry real-creator tests.** Go `registry_test.go` builds the registry
   with real shell/backgroundjobs/mcp/fetch/lsp creators. shell, background_jobs
   and mcp are wired for real in `registry::tests`
   (`testutil::shell_creator`, `testutil::background_jobs_creator` and
   `testutil::mcp_creator` — the `ruagent-mcp` creator API has stabilised,
   closing the seven `TestCreateMCPTool_*` rows, and the `ruagent-tools`
   backgroundjobs port closed `TestCreateBackgroundJobsTool`); fetch gained
   a real creator in slice 5 (2026-12-28, `toolsets::creators::fetch_creator`
   — Go has no `TestCreateFetchTool` row to close); lsp is name-constants
   only in `ruagent-tools`, so the Go-named tests needing it stay `blocked`
   below (blockers ledgered per row) and registry semantics stay covered by
   fake creators meanwhile.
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
6. **`getToolsForAgent` slice deviations** (teamloader.go:960-1184):
   - `transfertask.New()` / `handoff.New()` appends for `sub_agents` /
     `handoffs` (:1043-1048) omitted — `ruagent-tools`' `transfertask` /
     `handoff` modules are name-constants only. Re-add (marked `TODO(port)`
     in `loader.rs`) once those toolsets land; no Go teamloader test covers
     the appends, and the only production caller (`Load`) is blocked anyway.
   - Go's anonymous interface `interface{ SetAppFilters(names []string,
     readOnly bool) }` (:1159) → named `loader::AppFilters` trait, downcast
     via `graph::as_::<dyn AppFilters>` (same unwrap-chain semantics as
     `tools.As`). Placed in teamloader (not `ruagent-tools` like `Mergeable`)
     because tools cannot depend on teamloader; move it to a shared crate
     when the MCP toolset (Go's only implementor, `pkg/tools/mcp/apps.go:39`)
     is ported. No ruagent toolset implements it today → faithful no-op.
   - `DeferredFactory` returns `Arc<dyn DeferredToolSet>` instead of Go's
     bare interface value: the collector is appended to the
     `Arc<dyn ToolSet>` list via trait upcasting, which a `Box<dyn _>`
     cannot join. Seam refined before first production use.
   - `loadOptions.toolsetRegistry` is always set by Go's `Load`; the ruagent
     builder only leaves it `None` via `Default`, so `get_tools_for_agent`
     bails with a clear error instead of a nil-deref panic.
   - `slog.WarnContext` fields `type`/`ref` → `toolset_type`/`toolset_ref`
     (`type` is a Rust keyword); message and semantics unchanged.
   - Seam-missing error messages keep Go's shape with the ruagent builder
     method named: e.g. `toolset defer needs LoadOptions::with_deferred_tools
     (e.g. deferred.New from pkg/tools/builtin/deferred)`.
7. **Model factory cluster deviations** (teamloader.go:714-875):
    - Go `agentModelFactory` returns a closure; Rust exposes
      `build_model_provider` as an async helper fn with the same parameters
      (an async closure borrowing `ctx` does not return cleanly, and the
      factory captures nothing mutable, so per-call evaluation is
      equivalent). Go resolves the models.dev store once outside the
      closure; Rust calls `RuntimeConfig::models_dev_store()` per build —
      the OnceLock cache makes the results identical.
    - The platform env provider must bridge to the model crate's mirror
      `environment::Provider` trait: `ModelEnvBridge` (same pattern as
      `rag::seams::PlatformEnv`).
    - `AutoModelFallbackError` wrapping for `auto` / DMR-fallback selector
      failures (:768-772) is live: `get_models_for_agent` marks both paths,
      wraps provider construction failures in configload's
      `AutoModelFallbackError`, and retains the original error as `cause`.
      `resolve_models` supplies the DMR fallback-selector set.
    - Go returns a nil slice when no fallbacks are declared; Rust an empty
      vec (existing nil-vs-empty pattern, deviation 2).
    - `get_models_for_agent` keeps Go's 8 parameters → documented
      `clippy::too_many_arguments` allow (same as `fork_skill_tool_sets`).
    - Tests: Go drives everything through `Load` + agent wiring
      (`TitleModel()`, `TitleModels()`, `FallbackModels()`,
      `BaseConfig().ModelOptions`); the Rust tests drive the cluster fns
      directly and read `base_config().model_options`. Go's
      `assert.Same(store, …)` becomes `models_dev_store().is_some()`
      (ModelOptions fields are private with no Arc accessor; the 8192-output
      assertions already prove the test store is threaded through). The
      `TitleModels(ctx)` ordering assertions (title model first, agent
      model as fallback) are AgentBuilder wiring and stay deferred with it.
8. **`resolve_models` stage deviations** (teamloader.go:381-421):
    - Go hardcodes `dmrmodels.ListModels` in `PreferLocalDMRModels` (:393)
       and in the `autoModel` seam (:413-415); Rust takes a
       `dmr_lister: Option<&dyn DmrModelLister>` param (`None` =
       side-effect-free, per configload's injection contract). The `Load`
       body's call site passes an adapter over
       `ruagent_model::provider::dmr::dmrmodels::list_models`.
    - Go's `autoModel` is a `sync.OnceValue` lazily wrapping
       `config.AutoModelConfig`; the seam stays a plain injected closure
       (same pattern as `check_resolved_models`) until the call site wires
       it.
    - Go's `map[string]bool` selector snapshot is held as a `BTreeSet`
       (`PreparedConfig`) and re-mapped for `check_resolved_models`'
       committed signature.
    - The stage returns Go's `dmrFallbackSelectors` (:393); its only
       consumer (`getModelsForAgent` :510/:760) is not wired to it yet, so
       the return value is documentation-only until then.
    - Tests: Go has no direct tests for this stage (every Go test drives
       it through `Load`); the six Rust tests drive the staged fn directly
       with hermetic inputs — one per leg (no-op happy path, DMR-preferred
       pull, DMR no-local report, context-window rejection, missing
       credentials, strict resolved-model rejection), the last also pinning
       the :410→:419 ordering.
9. **External-agent flow deviations** (teamloader.go:1259-1400):
   - **Build-time rename (Design A).** Go's `loadExternalAgent` renames the
     imported default agent post-build via `agent.WithName` (:1300); ruagent
     `Agent` is immutable after `build()`. The port passes the parsed ref
     name through `LoadOptions::rename_default_agent` (pub(crate) field,
     cleared by `inherit_options` so nested externals never inherit it),
     builds the child's default agent under the target name, keeps
     `builders`/`built` keyed by the ORIGINAL configured names, and reorders
     `cfg.agents.0` to move the default agent to the front (only when
     renaming) so `Team::default_agent()` (root-else-first) selects it.
     Child-internal references keep resolving because the builder map is
     keyed by original names. Rejected alternatives: rewriting the child
     YAML (breaks child-internal refs) and a runtime `set_name` (frozen
     `Agent` API).
   - The wiring-loop routing check in `reject_unsupported` (load.rs) stays
     LOCAL-only: Go's equivalent loop also sees externals registered by
     earlier agents, ruagent's does not (external names are only resolvable
     through `ExternalResolver::lookup` at wiring time). `validate.rs` does
     not check routing refs, so the "unknown local agent" path is reachable
     exactly like Go's.
   - `load_external_agent` uses bare `?` on `load_with_config`/`default_agent`
     results (Go does not wrap `Load`/`DefaultAgent` errors either); the
     wiring wrap (`agent '%s': resolving sub-agents/handoffs/force_handoff:
     %w`), `loading %q: %w`, collision, depth, resolver-missing, and
     routed-import messages mirror Go 1:1. The routed-import path joins
     `result.Dispose` errors with a `tracing::warn!` (Go joins them into the
     returned error — ruagent has no dispose-failure consumer yet).
   - The tag-not-digest `slog.Warn` field `ref` → `external_ref` (`ref` is a
     Rust keyword; same pattern as deviation 6).
   - Recursion is boxed (`Box::pin`) at the `load_external_agent` →
     `load_with_config` boundary: the load → preload → load_external_agent →
     load cycle would otherwise build an infinitely-sized future. The depth
     test runs on a 64MB-stack thread — Go's goroutine stacks grow on
     demand; fixed-size test threads overflow at ~10 nested async loads.

## Cross-crate gaps blocking the full `Load` port (message coordinator)

- ~~`configload`: model resolution~~ DONE — re-verified 2026-12-26:
  `resolve_first_available_models`, `prefer_local_dmr_models`,
  `resolve_model_aliases`, `validate_context_windows`,
  `validate_context_window_caps`, `auto_model_config`,
  `AutoModelFallbackError` (type, auto.rs:140) and
  `available_providers`/`pick_dmr_model`/`cloud_provider_env_vars` are all
  exported (crates/configload is 100% ported). Together with the
  2026-12-25 re-verification (`load` + `LoadOptions` (flavors/versions),
  `apply_model_overrides`, `requires`/`Requirements::check`, `Feature`,
  `merge_global_providers`, `merge_agent_hooks`, `RuntimeConfig::clone_config`,
  `Source`/`DynSource`/`EncryptedConfigSource`, `models_dev_store` — all
  consumed by `prepare_config` (:271-379), which is ported), and the
  model-resolution stage (teamloader.go:381-421) is ported too —
  `resolve_models` (staged `pub(crate)` until `Load` calls it) — so the
  features `reject_unsupported` used to bail on have since landed:
  evaluator construction (:424-435, qw-b1 slice B 2026-12-28), `harness`
  agents, external agent refs (OCI/URL) and the skills toolset half of
  `agentToolOptions` (the skills MCP half stays BLOCKED — no ruagent-mcp
  skill API); the
  `Load` body itself has landed as staged `load::load_with_config` (the row
  above). `checkResolvedModels` (strict.go:17) is ported as
  `check_resolved_models` and runs inside `resolve_models` under
  `load_opts.strict`; the seam takes Go's injected `autoModel` closure as a
  param (Go wraps the call in a `sync.OnceValue`).
- ~~`model`: `dmrmodels`~~ DONE — ported at
  `crates/model/src/provider/dmr/dmrmodels/` (docker/list/resolve/unload);
  `provider::factory::Registry` (new/empty/has/types) and
  `provider::options::Opt` are available and used by the seam.
- ~~`runtime` `AgentBuilder`/`Team` gaps (re-verified by grep 2026-12-27):
  only `with_evaluators` / `Team::WithEvaluators` remain missing~~ DONE
  (qw-b1 slice A, 27d4073): `Agent::with_evaluators` / `Team::with_evaluators`
  landed and `load.rs` consumes both. Everything
  else on the old list had landed; `load.rs` calls it:
  `with_add_prompt_files(_depth)`, `with_commands`,
  `with_structured_output` (field half; tool arming stays deferred per
  `docs/port/runtime.md`), `with_stream_idle_timeout`, `with_cache`
  (`runtime/src/agent.rs:623`, now consumed by `load_with_config`),
  `with_harness`, `with_title_model`, `with_compaction_model`,
  `with_routing`, `with_force_handoff`, `with_owned_tool_sets`,
  `with_working_dir_factory`, ~~`with_safety`~~ DONE (agent.rs:559; the
  safety pair below drives it); `Team`: `WithEvaluators`,
  `WithPermissions`, `WithAgentConfigs`, `WithRuntimeSafety`, `Dispose`.
- `tools`: handoff/transfertask/deferred toolset impls (only name constants
  exist); codemode; js expander (`pkg/js`) — optional, `WithExpander` stays
  pluggable. (`pkg/cache` is DONE — ported as `ruagent_platform::cache` on
  main, commit 0159e42; `build_agent_cache` now uses it. Shell creator is
  DONE — `ShellToolSet` impls core `ToolSet` and
  `registry::tests::create_tool_shell_real_creator` wires it; the remaining
  `DefaultToolsetCreators` modules — a2a, api, agent, file, mcpcatalog,
  openapi, rag, mcp — are still pending (think/todo landed with
  `toolsets/creators.rs`, qw-f3 2026-12-27; modelpicker landed as
  `model_picker` via `creator_from_toolset(modelpicker.CreateToolSet)`,
  qw-f3 2026-12-28).)
  `DefaultToolsetCreators` modules — a2a, agent, file, mcpcatalog, openapi,
  `DefaultToolsetCreators` modules — a2a, agent, mcpcatalog, openapi,
  rag, mcp — are still pending (think/todo landed with
  `toolsets/creators.rs`, qw-f3 2026-12-27; modelpicker landed as
  `model_picker` via `creator_from_toolset(modelpicker.CreateToolSet)`,
  qw-f3 2026-12-28; api landed via `api_creator()` adapting `EnvExpander`
  to `ApiExpander`, qw-f3 2026-12-28).)
  to `ApiExpander`, qw-f3 2026-12-28; file landed via `file_creator()`
  wrapping `FilesystemToolSet::new_from_config`, qw-f3 2026-12-28).)
  `DefaultToolsetCreators` modules — a2a, api, agent, file, modelpicker,
  openapi, rag, mcp — are still pending (think/todo landed with
  `toolsets/creators.rs`, qw-f3 2026-12-27; mcpcatalog landed there too,
  qw-f2 2026-12-28, as `mcp_catalog` via `creator_from_toolset`).)
  `registry::tests::create_tool_shell_real_creator` wires it. The
  `DefaultToolsetCreators` registry now carries eighteen real creators:
  shell/filesystem/think/todo (with `toolsets/creators.rs`, qw-f3
  2026-12-27); modelpicker as `model_picker` via
  `creator_from_toolset(modelpicker.CreateToolSet)`; and, all qw-f3
  2026-12-28, calculator, environment, random, plan, user_prompt, memory,
  scheduler, webhook, fetch, api (adapting `EnvExpander` to `ApiExpander`),
  file (wrapping `FilesystemToolSet::new_from_config`), tasks and openapi
  (adapting `EnvExpander` to the toolset's `HeaderExpander`,
  `openapi_creator()`). The remaining twelve Go modules are still pending:
  a2a, background_agents, background_jobs, datetime, git, lsp, mcp
  (dev-dependency only — see the module docs), mcp_catalog, open_url, rag,
  script and session_context.)
- ~~`tools` skillstool (Go `pkg/tools/builtin/skills`)~~ DONE (qw-b1,
  2026-12-27) — `builtin::skills::{SkillsToolSet, PreparedSkillFork,
  RunSkillArgs}` ports `New`/`SetForkToolSets`/`PrepareForkSubSession` +
  the read_skill/read_skill_file/run_skill tools and the team-owned fork
  lifecycle; `load_with_warnings_from_dir` (+ `_with_http` injection)
  landed in `ruagent-tools::skills`; the `agentToolOptions` skills half
  (teamloader.go:886-940) is wired in `load.rs` (:280-337). BLOCKED
  remainder: `SetMCPProviders` + the MCP-skills half (:942-951) — Go
  `pkg/skills/mcp.go` `MCPSkillProvider` has no ruagent counterpart
  (`ruagent-mcp` implements no MCP skill discovery); see
  `docs/port/skills.md`. Tests: `builtin/skills/skills_tests.rs` (54,
  Go `skills_test.go`/`build_user_message_test.go`/`guard_test.go`/
  `read_file_test.go`; `mcp_skills_test.go` blocked with the half) +
  `load_skills_tests.rs` (17). ~~Also needed by `agentToolOptions`:
  a `LoadWithWarningsFromDir` warnings-returning variant~~ DONE —
  `load_with_warnings_from_dir` (Go `pkg/skills/skills.go:105`).
  ~~The error-path cleanup half (`disposeCreatedTools` :1415 +
  `disposalRegistry`) is unported but small~~ DONE — ported as
  `dispose_created_tools` / `DisposalRegistry` (staged `pub(crate)`;
  only consumer is `agentToolOptions`).
- ~~`skills` (glm-c4): `Skill` type + loaders~~ DONE — `ruagent-tools`'
  skills module ports `Skill`, frontmatter, expand, http, local and remote
  loaders (`load_local_skills*`/`load_remote_skills`), consumed by
  `filter_skills_by_name`/`inline_skills`/`override_with_inline_skills`.
  ~~Remaining gap: the warnings-returning `LoadWithWarningsFromDir` variant
  (see the skillstool row above)~~ DONE — `load_with_warnings_from_dir`
  (+ `_with_http`), consumed by the `agentToolOptions` skills half.

## Test ledger

Status: `ported` / `adapted` (see note) / `deferred` / `blocked` (a deferred
row whose blocker is a named unported gap — literal words); parity.py counts
only `ported`/`adapted` as covered. Rust tests live beside the code
(`#[cfg(test)]` modules).

| Go test (file) | Rust test | Status |
|---|---|---|
| `diff_test.go` `TestDiffToolsets_NoChanges` | `diff::tests::diff_toolsets_no_changes` | ported |
| `TestDiffToolsets_Added` | `diff_toolsets_added` | ported |
| `TestDiffToolsets_Removed` | `diff_toolsets_removed` | ported |
| `TestDiffToolsets_Changed` | `diff_toolsets_changed` | ported |
| `TestDiffToolsets_PreservesOrder` | `diff_toolsets_preserves_order` | ported |
| `TestToolsetIdentity_NamedFirst` | `toolset_identity_named_first` | ported |
| `TestToolsetIdentity_RefCommandRemoteFallback` | `toolset_identity_ref_command_remote_fallback` | ported |
| `TestToolsetSignature_StableAcrossEqualValues` | `toolset_signature_stable_across_equal_values` | ported |
| `TestToolsetSignature_DifferentForDifferentValues` | `toolset_signature_different_for_different_values` | ported |
| `expander_test.go` `TestEnvExpander` | `expander::tests::env_expander` | ported |
| `TestEnvExpanderMap` | `env_expander_map` | ported |
| `filter_test.go` `TestWithToolsFilter_NilToolNames` | `filter::tests::with_tools_filter_nil_tool_names` | ported |
| `TestWithToolsFilter_EmptyNames` | `with_tools_filter_empty_names` | ported |
| `TestWithToolsFilter_PickOne` | `with_tools_filter_pick_one` | ported |
| `TestWithToolsFilter_PickAll` | `with_tools_filter_pick_all` | ported |
| `TestWithToolsFilter_NoMatch` | `with_tools_filter_no_match` | ported |
| `TestWithToolsFilter_ErrorFromInner` | `with_tools_filter_error_from_inner` | adapted (asserts message text; core::Error has no ErrorIs) |
| `TestWithToolsFilter_CaseSensitive` | `with_tools_filter_case_sensitive` | ported |
| `TestWithToolsFilter_InstructablePassthrough` | `with_tools_filter_instructable_passthrough` | ported |
| `TestWithToolsFilter_NonInstructableInner` | `with_tools_filter_non_instructable_inner` | ported |
| `TestWithNoToolsFilter_HidesAllTools` | `with_no_tools_filter_hides_all_tools` | ported |
| `TestWithNoToolsFilter_PreservesInstructions` | `with_no_tools_filter_preserves_instructions` | ported |
| `TestWithNoToolsFilter_NonInstructableInner` | `with_no_tools_filter_non_instructable_inner` | ported |
| (extra) exclude filter | `with_tools_exclude_filter_drops_listed`, `…_empty_names_returns_inner` | adapted (Go has no exclude test; wrapper ported for parity) |
| (extra) unwrap/capability reachability | `filters_unwrap_to_inner`, `instructable_capability_reachable_through_wrapper` | adapted |
| `readonly_test.go` `TestWithReadOnlyFilter_Disabled` | `readonly::tests::with_read_only_filter_disabled` | ported |
| `TestWithReadOnlyFilter_KeepsOnlyReadOnly` | `…_keeps_only_read_only` | ported |
| `TestWithReadOnlyFilter_NoReadOnlyTools` | `…_no_read_only_tools` | ported |
| `TestWithReadOnlyFilter_InstructablePassthrough` | `…_instructable_passthrough` | ported |
| `instructions_test.go` `TestWithEmptyInstructions` | `instructions::tests::with_empty_instructions` | ported |
| `TestWithInstructions_replace` | `with_instructions_replace` | ported |
| `TestWithInstructions_add` | `with_instructions_add` | ported |
| `model_override_test.go` `TestWithModelOverride_Empty` | `model_override::tests::with_model_override_empty` | ported |
| `TestWithModelOverride_SetsModelOnTools` | `…_sets_model_on_tools` | ported |
| `TestWithModelOverride_DoesNotMutateOriginal` | `…_does_not_mutate_original` | ported |
| `TestWithModelOverride_Unwrap` | `…_unwrap` | ported |
| `TestWithModelOverride_Instructions` | `…_instructions` | ported |
| `registry_test.go` `testToolsetRegistry` + `TestCreateShellTool` | `registry::tests::create_tool_shell_real_creator` | adapted (Go's helper wires 5 real creators — shell/background_jobs/mcp/fetch/lsp; shell, background_jobs and mcp are wired for real via `testutil::{shell_creator, background_jobs_creator, mcp_creator}`, fetch since slice 5 via `toolsets::creators::fetch_creator`, lsp stays unported in `ruagent-tools`. Fake-creator tests below cover registry semantics meanwhile) |
| `TestCreateBackgroundJobsTool` | `registry::tests::create_tool_background_jobs_real_creator` | ported 2026-12-27 (qw-g4): the real creator `testutil::background_jobs_creator` wraps `BackgroundJobsToolSet::create` (`ruagent-tools`, ported from Go `backgroundjobs.go:511`); beyond Go's NoError + NotNil the five Go tool names are asserted. Creation only detects the shell and expands the env — no process is spawned |
| `TestCreateMCPTool_CommandNotFound_CreatesToolsetAnyway` | `registry::tests::create_mcp_tool_command_not_found_creates_toolset_anyway` | adapted (real `ruagent-mcp` creator via `testutil::mcp_creator` — deviation 3 updated; Go's `DOCKER_AGENT_TOOLS_DIR`/`DOCKER_AGENT_AUTO_INSTALL` toolinstall env knobs have no counterpart (ruagent wires no auto-install, `version` inert); Go's NotNil → the `Ok` + the describe assertion pins identity) |
| `TestCreateMCPTool_BareCommandNotFound_CreatesToolsetAnyway` | `registry::tests::create_mcp_tool_bare_command_not_found_creates_toolset_anyway` | adapted (same deviations as the row above) |
| `TestCreateMCPTool_WorkingDir_ReachesSubprocess` | `registry::tests::create_mcp_tool_working_dir_reaches_subprocess` | ported (Go's `tools.As[*mcp.Toolset]` → `graph::as_::<ruagent_mcp::Toolset>` — the concrete type rides the `provide(Self)` cap through the WithName wrapper; `ts.WorkingDir()` → `Toolset::working_dir()`. Lazy stdio client: no subprocess spawns) |
| `TestCreateMCPTool_RelativeWorkingDir_ResolvedAgainstAgentDir` | `registry::tests::create_mcp_tool_relative_working_dir_resolved_against_agent_dir` | ported (same seam; `workingdir::resolve` joins + cleans lexically like `filepath.Join`) |
| `TestCreateMCPTool_NonexistentWorkingDir_ReturnsError` | `registry::tests::create_mcp_tool_nonexistent_working_dir_returns_error` | ported (error text 1:1 via `workingdir::check_dir_exists`: "working_dir … does not exist") |
| `TestCreateLSPTool_WorkingDir_ReachesHandler` | — | blocked (re-audited 2026-12-27: needs the `lsp` ToolSet — Go `lsp.go` (2307 lines: JSON-RPC stdio client, supervisor, file types) + `lsp_multiplexer.go` (214) + `lsp_lifecycle.go` (287); `ruagent-tools`' lsp module is name-constants only. A tools-crate slice — the MCP rows landing did not unblock it) |
| `TestCreateMCPTool_RefRemote_WorkingDir_ReturnsError` | `registry::tests::create_mcp_tool_ref_remote_working_dir_returns_error` | adapted (Go's `catalogContext(t)` static-loader ctx seam → the adapter's explicit `CreateOpts.gateway`; test-local `TestCatalog` mirrors `main_test.go:18` `testCatalog` ("remote-server" → type remote, `https://mcp.example.com/sse`/sse). Error text 1:1 ("working_dir is not supported" + "remote server"); lazy remote client: no network) |
| `TestCreateMCPTool_RefRemote_NoWorkingDir_Succeeds` | `registry::tests::create_mcp_tool_ref_remote_no_working_dir_succeeds` | adapted (same fixture; Go's NotNil → `Ok` + describe pins `mcp(remote host=mcp.example.com transport=sse)`) |
| (extra) registry semantics | `registry::tests::{create_tool_unknown_type, create_tool_wraps_with_name, create_tool_falls_back_to_type_as_name, has_reports_registered_types, default_registry_is_empty, creator_adapter_ignores_arguments, creator_from_toolset_adapter_passes_declaration}` | adapted |
| `cache_test.go` `TestBuildAgentCache_pathTraversalRejected` | `cache::tests::build_agent_cache_path_traversal_rejected` | ported |
| `TestBuildAgentCache_disabled` (nil + disabled) | `cache::tests::build_agent_cache_disabled` | ported |
| `TestBuildAgentCache_inMemory` | `cache::tests::build_agent_cache_in_memory` | ported |
| `TestBuildAgentCache_relativePath` | `cache::tests::build_agent_cache_relative_path` | adapted (also asserts the file is actually persisted, per the Go comment's intent) |
| `TestBuildAgentCache_absolutePath` | `cache::tests::build_agent_cache_absolute_path` | ported |
| (extra) `resolveCachePath` cases | `cache::tests::resolve_cache_path_*` (9 tests: empty/absolute/relative/dot-segments/parent-clean/traversal/deep-traversal/parent-itself/sibling-prefix) | adapted (Go only tests traversal via buildAgentCache; full path-resolution semantics covered directly) |
| `skill_loading.go` (no Go test) | — | n/a (const only; a tautological `assert!` was removed as it trips `clippy::assertions_on_constants` and tests nothing) |
| `teamloader_test.go` `TestCompactionThresholdResolution` (7 subtests, :698) | `loader::tests::compaction_*` — 7 ported subtests + 2 extra (`compaction_first_matching_model_wins`, `compaction_unknown_model_skipped`) | adapted (Go drives it through `Load`; the stage-level tests drive `compaction_threshold_for_agent` directly since `Load` was blocked; the Load-level half landed this slice as `load::tests::compaction_threshold_*` — 7 tests, see the Load-wiring row) |
| `teamloader_test.go` Load-level threshold wiring | — | deferred (needs `Load`) |
| `teamloader.go` `configNameFromSource` (:1240) — no Go test exists | `loader::tests::config_name_*` (11 tests; SHA-256 prefixes pinned, incl. `""`/`.`/`..` → `default`, dotfiles, trailing slash, collision + determinism) | adapted (extra edge cases) |
| `teamloader.go` `configUsesCatalogRefs` (:1216) — no Go test exists | `loader::tests::catalog_refs_*` (6 tests: nil/empty/agent-ref/agent-no-ref/top-ref/top-no-ref) | adapted (extra edge cases) |
| `teamloader.go` `loadOptions` + `With*` opts (no direct Go tests; exercised through `Load`) | `loader::tests::{load_options_default_is_go_zero_value, load_options_new_matches_go_load_defaults, load_options_default_expander_is_env_expander, with_working_dir_and_replacing_lists, with_provider_registry_none_keeps_default, with_strict_appends_features_across_calls, with_model_options_appends_across_calls, with_expander_replaces_factory, inherit_options_copies_shared_fields_only, load_result_constructs_with_empty_maps}` (10) | adapted (pins builder/inherit/default semantics; Load-level coverage stays deferred) |
| `teamloader.go` `LoadWithConfig` front half (:271-379, exercised through `Load` in Go) | `loader::tests::prepare_*` (11: `prepare_loads_minimal_config`, `prepare_working_dir_override`, `prepare_adopts_encrypted_config_from_source`, `prepare_applies_model_overrides`, `prepare_strict_rejects_provider_missing_from_registry`, `prepare_strict_rejects_everything_unsupported_at_once`, `prepare_strict_passes_when_everything_is_enabled`, `prepare_strict_unsupported_provider_wins_over_missing_credentials`, `prepare_snapshots_first_available_selectors`, `prepare_invalid_yaml_errors`, `prepare_merges_global_providers`) | adapted (Go drives the front half through `Load`; the Rust tests drive `prepare_config` directly with the same config shapes — strict YAML mirrors `strict_test.go` `strictYAML`, first_available mirrors `teamloader_test.go` selector tests) |
| `strict_test.go`: TestLoadStrict_RejectsEverythingUnsupportedAtOnce (:53), TestLoadStrict_PassesWhenEverythingIsEnabled (:68), TestLoadNonStrict_UnknownToolsetIsOnlyAWarning (:94), TestLoadStrict_UnsupportedProviderWinsOverMissingCredentials (:199) | `load::load_strict_tests::{load_strict_rejects_everything_unsupported_at_once, load_strict_passes_when_everything_is_enabled, load_non_strict_unknown_toolset_is_only_a_warning, load_strict_unsupported_provider_wins_over_missing_credentials}` | ported 1:1 through `load_with_config` (real anthropic-only provider registry and real `ThinkToolSet`; the aggregate `UnsupportedError`, successful team construction, agent warning drain, and strict-before-credentials ordering match Go) |
| `strict_test.go` TestLoadExternalAgent_InheritsLoaderOptions (:139, 2 subtests) | `load::load_strict_tests::load_external_agent_inherits_loader_options` | adapted at Load level with no toolset/wrapper stubs: both subtests run through nested `load_with_config` using the real anthropic-only registry, real `ThinkToolSet`, real `ruagent_tools::toon::wrap`, an explicit `EnvExpander` factory, and the real source resolver path. Exact Go instruction syntax remains blocked on the missing `pkg/js.NewJsExpander` counterpart: ruagent's `Expander` API has no implementation that evaluates `${env.REGION \|\| 'nowhere'}`, so the port uses `${env.REGION}` with `REGION=eu`; it still proves strict-feature, expander, TOON, provider and toolset options are inherited by the child load. |
| `strict_test.go` `TestLoadStrict_ResolvesAutoModelProvider` (:118) | `load::load_strict_tests::load_strict_resolves_auto_model_provider` | ported 1:1 through `load_with_config`: with only `OPENAI_API_KEY`, real `auto_model_config` selects openai and the anthropic-only registry rejects the resolved provider at `agents.root.model (auto → openai/…)`. |
| `strict_test.go` `TestLoadStrict_ChecksResolvedFirstAvailable` (:221, 2 subtests) | `load::load_strict_tests::load_strict_checks_resolved_first_available` | ported 1:1 through `load_with_config`: the anthropic-only environment resolves to the registered provider and loads; openai+anthropic resolves the first candidate to openai and strict mode rejects it with the resolved-selector location. |
| — (new edge coverage, no direct Go test) | `loader::tests::check_resolved_models_skips_harness_agents`, `…_skips_providerless_first_available`, `…_records_each_auto_occurrence` | extra (harness agents skip auto resolution strict.go:35; providerless/missing first_available names skip :24-27; each `auto` occurrence in a comma list records its own location :37-45) |
| `teamloader.go` `disposalRegistry`/`disposeCreatedTools` — no direct Go test (workspace_disposal/failure tests drive them through `Load`, row above) | `loader::tests::disposal_registry_wraps_and_records_owners`, `…_propagates_creation_error`, `dispose_created_tools_closes_every_owner`, `…_empty_is_ok` | extra (owner wrapping + recording + `Has` delegation :1405; inner-failure propagation with nothing recorded :1406; every owner's `Closer` closed exactly once :1415; empty rollback. The 5s budget-exceeded branch is not directly tested — Go has no test for it either and a 5s-hang mock would slow the suite) |
| `merge_test.go` `TestGetToolsForAgent_MergesSiblingMergeableToolsets` (2 subtests) | `loader::tests::{get_tools_for_agent_single_mergeable_used_as_is, get_tools_for_agent_mergeables_merged_into_one}` | ported (Go fakes `mergeableSet`/`mergedSet`/`plainSet` + registry ported as test-local fakes with `provide_caps`; merge order, single-group-as-is and sibling identity asserted as in Go) |
| `teamloader_test.go` `TestGetToolsForAgent_ContinuesOnCreateToolError` (:84) | `loader::tests::get_tools_for_agent_continues_on_create_tool_error` | ported (Go's zero `&toolsetRegistry{}` → empty `new_toolset_registry(HashMap::new())`) |
| `teamloader_test.go` `TestGetToolsForAgent_MultipleLSPToolsetsAreCombined` (:1137), `TestGetToolsForAgent_SingleLSPToolsetNotWrapped` (:1186) | — | blocked (re-audited 2026-12-27: the generic `Mergeable` combine machinery is ported and covered by the merge rows above; the missing piece is the `lsp` ToolSet itself — Go `lsp.CreateToolSet` (lsp.go:351) + `MergeKey`/`Merge` (lsp_multiplexer.go:202-214, key "lsp"); `ruagent-tools`' lsp module is name-constants only (~2800 lines of Go: JSON-RPC stdio client, multiplexer, lifecycle). A tools-crate slice — see the `TestCreateLSPTool_WorkingDir_ReachesHandler` row) |
| `readonly_integration_test.go` `TestGetToolsForAgent_ToolsetReadOnly` (:27), `TestGetToolsForAgent_AgentReadOnly` (:52), `TestGetToolsForAgent_NoReadOnlyKeepsAllTools` (:80) | `loader::tests::{get_tools_for_agent_toolset_readonly, get_tools_for_agent_agent_readonly, get_tools_for_agent_no_readonly_keeps_all_tools}` | adapted (Go's `testToolsetRegistry` wires 5 real creators; shell and background_jobs use the real creators `testutil::{shell_creator, background_jobs_creator}` (since 2026-12-27 the background_jobs test-local fake is gone — the real toolset carries the five names + read-only annotations of `backgroundjobs.go:611-641`: list/view/wait read-only, run/stop not). mcp/fetch/lsp stay deferred) |
| `deferred_integration_test.go` `TestDeferredToolsSurviveSlowSourceStart` (:85), `TestDeferredCatalogHonoursSourceFilters` (:172) | — | blocked on two exact cross-crate production APIs; no fake collector or stage-level test is counted for these rows. (1) `ruagent_tools::builtin::deferred` exports only `TOOL_NAME_SEARCH_TOOL`/`TOOL_NAME_ADD_TOOL`; it needs the Go `deferred.ToolSet` counterpart: `new`, lazy retrying source snapshots, `search_tool`/`add_tool` handlers, activated-tool listing, and `ToolSet + Instructable + Named + Catalog`, with teamloader implementing its local `DeferredToolSet::{add_source,has_sources}` for that concrete type. This blocks both tests, including the filtered `Catalog::catalog_tools` assertion. (2) `ruagent_runtime::Agent::tools` directly calls every `ToolSet::tools`; it needs Go `ensureToolSetsAreStarted`/`collectTools` behavior using `StartableToolSet::try_start` and `try_is_available` so an in-flight source is skipped without adding a warning while the deferred collector remains listable. This blocks the slow-start test's turn-1 nonblocking/no-warning assertions. `StartableToolSet::{try_start,try_is_available}`, `Agent::drain_warnings`, TOON, and the `Catalog` capability already exist. Go `synctest` can be replaced by Tokio channels plus bounded waits once the production APIs land; fake time is not the blocker. |
| (adapted) defer branch of `getToolsForAgent` (:995-1013) | `loader::tests::{get_tools_for_agent_defer_all_hides_source_and_adds_aggregator, get_tools_for_agent_named_defer_excludes_tools, get_tools_for_agent_defer_needs_factory}` | adapted (test-local `FakeDeferred` implementing the `DeferredToolSet` seam records `add_source` and stands in for the blocked `deferred.New()`; defer_all hides the source + aggregator appended, named defer excludes, missing factory errors — mirrors the Go wiring assertions without the real package) |
| (extra) `withToon` (:1175) branches | `loader::tests::{get_tools_for_agent_toon_needs_wrap, get_tools_for_agent_applies_toon_wrap}` | adapted (missing-wrap error + wrap receives inner/spec; Go covers `toon.Wrap` itself in the toon package, not here) |
| (extra) code-mode branch (:1050-1061) | `loader::tests::{get_tools_for_agent_code_mode_needs_wrap, get_tools_for_agent_code_mode_wraps}` | adapted (missing-wrap error; agent flag and `GlobalCodeMode` both collapse to the single wrapped set) |
| (extra) `wrapToolset` app-filters step (:1159-1163) | `loader::tests::get_tools_for_agent_applies_app_filters` | adapted (test-local `AppFilterSet` fake is the only observable for the `dyn AppFilters` downcast until the MCP toolset lands; toolset- and agent-level readonly both asserted) |
| `skills_filter_test.go`: TestFilterSkillsByName_NoFilterReturnsAll, TestFilterSkillsByName_KeepsMatchingSkills, TestFilterSkillsByName_PreservesOriginalOrder, TestFilterSkillsByName_IgnoresUnknownNames, TestFilterSkillsByName_EmptyLoaded, TestFilterSkillsByName_KeepsAllDuplicateNameMatches | `loader::tests::filter_skills_by_name_*` (6); also 1:1 in `load::load_skills_tests::filter_skills_by_name_*` | ported (Go's nil-vs-empty include distinction collapses to one empty slice — same `len == 0` path; the `load_skills_tests.rs` copies are intentional file parity with `skills_filter_test.go`, see that file's header) |
| `skills_filter_test.go`: TestInlineSkills_Conversion, TestInlineSkills_Empty | `loader::tests::inline_skills_{conversion,empty}`; also 1:1 in `load::load_skills_tests::*` | ported (Go returns nil for empty defs, Rust an empty vec) |
| `skills_filter_test.go`: TestOverrideWithInlineSkills_NoInlineKeepsLoaded, TestOverrideWithInlineSkills_InlineWinsOverDiscovered, TestOverrideWithInlineSkills_DropsEveryShadowedDuplicate, TestOverrideWithInlineSkills_DisjointNamesAreConcatenated, TestOverrideWithInlineSkills_NoLoadedSkills | `loader::tests::override_with_inline_skills_*` (5); also 1:1 in `load::load_skills_tests::*` | ported |
| (adapted) `forkSkillToolSets` (:1104) | `loader::tests::fork_skill_tool_sets_builds_wraps_and_warns` | adapted (no direct Go teamloader test — only exercised through `Load`; adapted coverage: startable-wrapped built sets via `graph::as_::<StartableToolSet>`, warnings in declaration order, non-fork / toolset-less skills skipped) |
| `teamloader_test.go` `TestAgentModelTokenLimits` (:252) | `loader::tests::agent_model_token_limits` | adapted (Go drives `Load` + agent wiring; the Rust test drives the four cluster fns directly with the same YAML/store data — max_tokens 0/8192/32000/8192 plus the `WithMaxTokens(42)` override variant, both read off `base_config().model_options`; `assert.Same(store, …)` → `models_dev_store().is_some()`) |
| `teamloader_test.go` `TestTitleModelResolution`: named title model (:298), inline title model (:330), no title model (:378) | `loader::tests::{title_model_named, title_model_inline, title_model_none}` | adapted (resolution + construction via `get_title_model_for_agent` driven directly; the `TitleModels(ctx)` ordering/fallback assertions are AgentBuilder wiring — deferred with it) |
| `teamloader_test.go` `TestTitleModelResolution` (4 subtests, :294-400) | `load::load_model_resolution_tests::title_model_resolution` | adapted at Load level with every available runtime assertion: all four dedicated-title IDs and the primary model pool are checked from the built agent. Exact Go `TitleModels(ctx)` composition remains blocked on one runtime API: `ruagent_runtime::Agent` has `title_model()` and `configured_models()` but no `title_models(ctx)` method that returns the dedicated title model first and the agent models afterward (or the agent models alone when no dedicated title model). The test verifies those ordered ingredients but does not claim the missing composition call. |
| `teamloader_test.go` `TestTitleModelResolutionFromSelectedCandidate` (2 subtests, :401-474) | `load::load_model_resolution_tests::title_model_resolution_from_selected_candidate` | ported 1:1 through `load_with_config`: candidate expansion selects `fast`, resolves its nested title selector, and never requires credentials for the unused second model's title selector. Go's empty `ANTHROPIC_API_KEY` is an absent key in the hermetic map; both are unavailable to selection. |
| `teamloader_test.go` `TestCompactionModelResolution` (10 subtests, :471-696) | `load::load_model_resolution_tests::compaction_model_resolution` | ported 1:1 through `load_with_config`: named/inline, agent/model/provider precedence, named provider default, unknown-ref failure, no-model fallback state, and primary-model independence all assert on the built agent. The direct `loader::tests::compaction_model_*` tests remain lower-level edge coverage. |
| `teamloader_test.go` `TestAutoModelFallbackError` (:967) | `load::load_model_resolution_tests::auto_model_fallback_error` | adapted harness, full Load assertion: no cloud credentials selects DMR; an injected failing `DockerCli` returns Go's `unknown flag: --json` usage failure without mutating `PATH`; provider construction fails and `get_models_for_agent` returns a downcastable `AutoModelFallbackError` retaining the cause. Go uses a temporary executable on `PATH`; ruagent's production DMR API exposes `with_docker_cli`, so the assertion and production path are otherwise the same. |
| (extra) model-cluster edge cases | `loader::tests::{models_for_agent_unknown_model_bails, models_for_agent_auto_uses_auto_model_fn, models_for_agent_comma_list, fallback_model_invalid_ref_bails, fallback_models_empty_without_config, title_model_invalid_ref_bails}` | adapted (no direct Go tests — unknown/auto/comma primary refs, invalid + empty fallback refs, invalid title ref; error messages match Go 1:1) |
| `teamloader_test.go` `TestExternalDepthContext` (:1225, 3 assertions) | `loader::tests::external_depth_context` | ported 1:1 (pure context round-trip — no `Load` needed. The earlier deferral reason "Go `context.WithValue` has no ruagent `Context` equivalent" was WRONG: `Context::with_value`/`value` (crates/core/src/context.rs:33-46) are TypeId-keyed copy-on-write with same-type shadowing — exact `context.WithValue` semantics. Helpers ported staged: `MAX_EXTERNAL_DEPTH` (:1315), `ExternalDepth` newtype (:1384 — Go splits key type from int value; TypeId keying makes one newtype play both roles), `external_depth_from_context` (:1386), `context_with_external_depth` (:1393)) |
| `teamloader.go` `loadExternalAgent` depth consumption (:1313-1356: `maxExternalDepth` guard + `depth+1` recursive `Load` + circular-reference error) | `load::load_external_tests::external_depth_limit_is_enforced` | adapted (end-to-end through nested loads: 11-level chain fails at the 11th load with `maximum external agent nesting depth (10) exceeded`, resolver called 10×; runs on a 64MB-stack thread — deviation 9. Go's own depth test is the context-level `TestExternalDepthContext`, ported in loader.rs) |
| `teamloader.go` `resolveAgentRefs` (:1259-1311) + `loadExternalAgent` (:1313-1356) — no direct Go tests beyond the rows above | `load::load_external_tests::{external_reference_is_cached_per_ref_string, external_name_collision_is_rejected, imported_default_agent_is_renamed_and_internal_refs_survive, imported_first_agent_is_default_when_no_root, force_handoff_accepts_external_reference}` | extra (cache: same ref twice → resolver once + `Arc::ptr_eq` shared agent + locals-then-externals order; collision: two refs → same name rejected, only the first loads; rename (Design A): child `[lead, root, worker]` with `root` not first → default agent renamed to the parsed ref name, reordered to front, child-internal `handoffs`/`sub_agents` still resolve via original-name-keyed builders; default selection: child without `root` → first-declared agent imported under the ref name, child's other agents stay in its own team; `force_handoff` accepts external refs like `sub_agents`/`handoffs`) |
| `teamloader.go` resolver-missing guard (:1341) — no direct Go test | `load::tests::external_agent_reference_without_resolver_is_rejected` (replaces `external_agent_reference_is_not_supported_yet`) | extra (`external agent references need a source resolver: pass LoadOptions::with_source_resolver` via `{err:#}` chain — the old rejection test is updated to the new on-demand flow) |
| `teamloader_test.go` `TestIsThinkingBudgetDisabled` (:998, 9 table cases) | `loader::tests::is_thinking_budget_disabled` | adapted (the Go test lives in the teamloader package but exercises the config crate's method; Go's nil receiver becomes `budget_is_disabled(None)` — the exact `budget == nil \|\| budget.IsDisabled()` call-site pattern `ruagent-model` mirrors) |
| `teamloader_test.go` Load-wiring batch A/B: TestToolsetInstructions (:922), TestInstructionExpansion (:945), TestLoadRetainsAgentConfig (:1406), TestLoadPropagatesMaxToolResultTokens (:1436), TestLoadPropagatesStructuredOutput (:1457), TestLoadPreservesModelPolicyDefaults (:1510), TestLoadPropagatesSafetyDefaults (:1584), TestLoadRejectsInvalidSafety (:1624) | `load::tests::{toolset_instructions_reach_the_toolset, instruction_expansion_in_agent_and_toolset, retains_agent_config, propagates_max_tool_result_tokens, propagates_structured_output, model_policy_defaults_preserved, propagates_safety_defaults, rejects_invalid_safety_runtime_scope, rejects_invalid_safety_agent_scope}` | adapted (drive `load_with_config` end-to-end with a hermetic env + capturing provider registry. ToolsetInstructions registers a `fetch` creator mirroring Go's `testToolsetRegistry`; InstructionExpansion deviation: Go's `${env.ENVIRONMENT \|\| 'staging'}` uses the JS `\|\|` default syntax only `pkg/js` evaluates (deferred) — ruagent's expander resolves plain `${env.X}`, so the test sets `ENVIRONMENT=staging` explicitly; ModelPolicyDefaults captures `ModelConfig` at the factory boundary — runtime `Agent` exposes no `ModelProvider` downcast for Go's `BaseConfig()` read) |
| `teamloader_test.go` TestLoadExamples (:107), TestLoadRejectsUncompilableToolModeSchema (:1489) | — | deferred (TestLoadExamples needs the examples dir + env gathering + a static gateway loader; UncompilableToolModeSchema needs the schema-compile rejection path) |
| `teamloader_test.go` TestLoadDefaultAgent (:190), TestOverrideModel (:209, 3 subs), TestSessionCompactionKnob (:844, 3 subs) | `load::tests::{load_default_agent_succeeds, override_model_bare_spec_applies_to_every_agent, override_model_agent_prefixed_spec, override_model_unknown_agent_is_rejected, session_compaction_enabled_by_default, session_compaction_explicitly_disabled, session_compaction_explicitly_enabled}` | adapted (drive the coordinator's `load_with_config` end-to-end. TestLoadDefaultAgent: Go registers a `shell` creator (loads) and lets the unregistered `file` toolset fail as a warning; the ruagent test build registers no toolset creators, so `file`+`shell` both fail as warnings and the load still succeeds — the assertion (NoError + non-empty teams) is unchanged. Go re-homes `HOME` for alias isolation; `MapAliases` is crate-internal, so the test passes a hermetic `NoAliases` store. TestOverrideModel: Go resolves `testdata/basic.yaml` by path; the test inlines the same content as a bytes source (no testdata file added) — `version: "2"` needs `legacy::register`, wired via `with_config_versions`. TestSessionCompactionKnob: bytes source + hermetic env, direct port) |
| `teamloader_test.go` `TestLoadHarnessAgentWithoutModel` (:898) | `load::harness_tests::load_harness_agent_without_model` + 3 extra (`explicit_harness_model_wins_over_agent_model`, `harness_agent_skips_model_resolution`, `harness_agent_alongside_regular_agent`) | ported 1:1 (drives `load_with_config` through a file source; Go's `t.Setenv("OPENAI_API_KEY", "dummy")` → `env_provider_override` with `MapEnvProvider` so process env stays untouched. Extras with no Go test: explicit `harness.model` survives agent-level defaulting (:505-507), a harness agent with an unresolvable model still loads because :509 skips model resolution, harness agents are excluded from `agentDefaultModels` (:668-673) while a sibling regular agent keeps its provider) |
| `teamloader_test.go` `TestLoadWithConfig_CachePathTraversal` (:1241) | `load::tests::load_with_config_cache_path_traversal` | ported 1:1 (drives `load_with_config` with the same YAML + temp-dir working dir; Go's `t.Setenv("OPENAI_API_KEY", "dummy")` → hermetic `run_config_with_env` map; landed with the :495-501 cache wiring — `build_agent_cache` → `AgentBuilder::with_cache`) |
| (extra) `Load` cache-wiring happy path (:495-501) | `load::tests::load_wires_agent_cache_when_enabled` | extra (enabled in-memory cache lands on the agent — `Agent::cache()` is Some; `enabled: false` / absent stays None; Go covers disabled only at the `buildAgentCache` seam) |
| `config_versions_test.go` TestConfigVersionsAndExternalInheritance | `load::load_external_tests::config_versions_and_external_inheritance` | ported 1:1 (5 version cases × external on/off: default/nil/reset reject `version: '2'` with `unsupported config version: 2` — child ref resolved exactly once when external, no refs otherwise; legacy/enable accept it and the grandchild chain resolves `["example/child", "example/grandchild"]` with `team.agent("child")` present; env `ANTHROPIC_API_KEY`/`OPENAI_API_KEY` as in Go) |
| `teamloader_test.go` Load-level opts/merges batch A/B: TestLoadWithConfig_WithWorkingDirDoesNotLeak (:1272), TestLoadWithConfigModelOverridePolicyMatrix (:1313), TestWithPromptFiles (:1026), TestWithPromptFilesMergesWithConfig (:1072), TestWithPromptFilesDeduplicates (:1104), TestLoadWithConfig_GlobalProviders (:1668), TestLoadWithConfig_GlobalHooks (:1781), TestLoadWithConfig_MergesAgentGlobalAndCLIHooks (:1807), TestLoadWithConfig_WithWorkingDirIsConcurrencySafe (:1983), TestLoadWithConfig_SharedRuntimeConfigIsConcurrencySafe (:2049), TestLoadCapturesEncryptedConfigFromSource (:2099), TestLoadExplicitEncryptedConfigWins (:2122) | `load::tests::{working_dir_does_not_leak, model_override_policy_matrix, prompt_files_without_cli_override_are_empty, prompt_files_single_cli_file, prompt_files_multiple_cli_files_keep_order, prompt_files_merge_with_config, prompt_files_deduplicate_against_config, global_providers_resolve_inline_model_reference, global_providers_resolve_model_override, global_providers_missing_token_fails_preflight, global_providers_agent_file_definition_wins, global_hooks_reach_every_agent, merges_agent_global_and_cli_hooks, working_dir_is_concurrency_safe, shared_runtime_config_is_concurrency_safe, captures_encrypted_config_from_source, explicit_encrypted_config_wins}` | adapted (1:1 through `load_with_config` with hermetic envs. PolicyMatrix deviation: Go reads `BaseConfig()` off each agent's provider; runtime `Agent` has no `ModelProvider` downcast, so the port captures the resolved `ModelConfig` at the factory boundary in agent-declaration order (load.rs iterates `cfg.agents.0` serially — deterministic) and returns a Noop provider; assertion semantics unchanged. Prompt-files port covers all three Go tests plus the empty + ordering legs) |
| `anthropic_speed_test.go`: TestLoadWithConfig_AppliesUserConfigAnthropicSpeed (:26, 5 subtests), TestLoadWithConfig_RejectsInvalidUserConfigAnthropicSpeed (:63, 3 subtests) | `load::tests::{applies_user_config_anthropic_speed, rejects_invalid_user_config_anthropic_speed}` | adapted (Applies captures the resolved `ModelConfig` at the factory boundary — Go reads speed off the built client's `BaseConfig`; a capturing "anthropic" factory + `configload` provider-merge defaults make the Go assertions hold, model-level opts winning over provider-level, `default_model` feeding `auto`. Rejects uses the real `new_default_registry()` (speed validated at anthropic client construction). Its default-model subtest still asserts the message only; typed `AutoModelFallbackError` propagation is now covered through the assigned `TestAutoModelFallbackError` Load row above.) |
| `config_versions_test.go` TestConfigVersionsAndExternalInheritance (:11) | `load::tests::config_versions_matrix` | adapted, external=false half only (5 subtests default/nil/legacy/reset/enable — replace-on-set semantics of the versions opt; `version: '2'` needs `legacy::register` via `with_config_versions`, error `unsupported config version: 2`). Skipped: the external=true half — external agent refs are owned by the qw-e3 external slice; Go's `Dispose()` cleanup has no Rust counterpart (`LoadResult` owns no dispose handle) |
| `context_window_test.go`: TestLoadValidatesEffectiveContextWindows (:19, 4 cases), TestLoadValidatesInlineCompactionContextWindows (:43, 5 cases), TestLoadContextWindowOptionalCandidates (:229, 3 cases) | `load::tests::{validates_effective_context_windows, validates_inline_compaction_context_windows, context_window_optional_candidates}` | adapted (Load-level preflight via `resolve_models` → `validate_context_windows`/`validate_context_window_caps`; Go's `ErrorIs(constructed)` sentinels port as chain-contains checks on a failing dmr factory. OptionalCandidates deviation: Go's factory builds a real `openai.NewClient` after asserting base_url; the port records the base_url and returns a Noop. TestLoadValidatesEnvironmentModelContextWindowCap (:104) stays deferred — see next row) |
| `context_window_test.go` TestLoadValidatesEnvironmentModelContextWindowCap (:104) | — | deferred (Go's pipeline cap check skips env-ref model names — context_window_cap.go:28, mirrored in Rust — so the cap error only fires at Go's factory boundary: `createDirectProvider` (factory.go:124) expands `${env.MODEL}` then validates. ruagent-model's `create_direct_provider` has no such check (validation lives at the router boundary only, factory.rs:147); docs/port/model.md already defers the factory-construction integration rows until the `Registry::New` pipeline lands. Gap belongs to ruagent-model, outside this slice) |
| `context_window_test.go` TestAuxiliaryModelContextWindowValidation (:139, 3 kinds × 3 declarations) | `load::tests::auxiliary_models_unused_references_not_traversed` | adapted, partial (the "unused auxiliary is not traversed" declaration ports for all 3 kinds — fallback/title/compaction — driven through the staged `get_*_for_agent` seams with counting factories: references on an auxiliary model are not recursively constructed, 1 leaf call, no error. Skipped: the 6 "inline legacy default"/"named over cap" subtests — Go validates context-window declarations inside `createDirectProvider` (factory.go:124); ruagent-model validates only at the router boundary (`new_with_models`, factory.rs:147), so the sibling-construction leg has nothing to assert yet. Same factory-boundary gap as the cap row above; Load-level coverage exists via the pipeline preflight) |
| `evaluators_test.go`: TestLoadEvaluatorsIntegration, TestLoadEvaluatorsStrictBeforeCredentials, TestLoadBindsEmptyEvaluatorScope, TestLoadEvaluatorsInheritedHooksPreflight, TestLoadIgnoresUnusedGlobalProviderAuth, TestLoadValidatesInheritedHooks, TestLoadLayaEvaluatorExample, TestLoadEvaluatorsThroughGateway, TestImportedEvaluatorGatewayScope, TestEvaluatorPreflightEffectiveOptions (10) | `load::load_evaluators_tests::*` (1:1 names) | ported 10/10 (qw-b1 slice B, 2026-12-28). Deviations: wiremock has no in-flight handler hook, so Go's handler-internal assertions run against `received_requests()` after the fact; Rust httpclient does not stamp `X-Cagent-Session-Id` (model-level gateway deviation), session asserted indirectly; workspace `preserve_order` → `json_eq` helper sorts object keys (Go `assert.JSONEq` is order-insensitive); Go's `TestEvaluatorHookImportedAgentScope` lives in runtime — its firing half needs `processToolCalls` (qw-g1), its teamloader-side scope bindings are covered here (`load_binds_empty_evaluator_scope`, `imported_evaluator_gateway_scope`) |
| `main_test.go` TestMain | — | n/a (harness only: temp-home isolation + fake MCP catalog seeding; no test case) |
| `routing_evaluators_test.go`: TestLoadRoutingRejectsExternalTargets (:138), TestLoadRejectsRoutedImport (:157) | `load::load_external_tests::{routing_rejects_external_target_before_resolution, routed_import_is_rejected}` | adapted (written before evaluators were ported: Go's `routedConfig` binds a routing evaluator hook; the ports use a `before_agent_run` command hook to satisfy the same routing-hook requirement. The faithful evaluator-hook `routedConfig` is exercised by the `TestLoadRoutedImportKeepsItsOwnEvaluatorBindings` port below. Test 1: `allowed_agents: [child:example/imported]` → `unknown local agent` from config validation, resolver NOT called (0 calls). Test 2: routed import → `routed agents cannot be imported because their route targets are not part of the importing team`; the Go parent's own `helper` is declared and never reached) |
| `routing_evaluators_test.go`: TestLoadRoutedImportKeepsItsOwnEvaluatorBindings (:74) | `load::load_external_tests::load_routed_import_keeps_its_own_evaluator_bindings` | ported 1:1 (qw-b1 slice B, 2026-12-28): `choiceServer` → `choice_server` (wiremock, any() matcher), Go `routedConfig` → `routed_config`; imported agent keeps its own `task_route` bindings (distinct clients, parent answers "yes" from its endpoint, import answers "no" from its own, one request per server) |
| `skills_toolsets_test.go`: TestForkSkillToolsets_Resolved, TestForkSkillToolsets_AllowedToolsThreaded, TestForkSkillToolsets_ReadonlyAgentFiltersMutatingTools, TestForkSkillToolsetsOwnedUntilTeamShutdown (4) | `load::load_skills_tests::{fork_skill_toolsets_resolved, fork_skill_toolsets_allowed_tools_threaded, fork_skill_toolsets_readonly_agent_filters_mutating_tools, fork_skill_toolsets_owned_until_team_shutdown}` | ported (qw-b1, 2026-12-27 — assert through the ported `SkillsToolSet`; Go's `require.Same` → `Arc::ptr_eq`, `t.Setenv` openai key not needed (lazy resolution), `t.Cleanup(tm.StopToolSets)` → inline stop; deviations listed in `load_skills_tests.rs`' header) |
| `stream_idle_timeout_test.go` TestStreamIdleTimeoutImportedAgentAndWorkspace | `load::load_external_tests::imported_agent_keeps_its_own_stream_idle_timeout` | ported (full 2026-12-27, qw-a1 workspace slice: agent-level parent 9s / imported 22s via `agent.stream_idle_timeout()` — the import keeps its own `runtime` section — plus both `ForWorkingDir` halves: each agent rebinds into its own temp dir and the workspace copy keeps its own timeout). Adapted: Go's `withTestProviderRegistry(WithSourceResolver(...))` seam → `LoadOptions::with_source_resolver` |
| `workspace_disposal_test.go`: TestWorkspaceDisposesNeverStartedFilesystemAndFork, TestWorkspaceConstructionRollback; `workspace_graph_test.go`: TestWorkspaceLoaderRebindsEveryAgent; `workspace_test.go`: TestWorkspaceIsolatesShellFilesystemAndReusesModels, TestWorkspaceRejectsToolCreationWarnings, TestWorkspaceConcurrentFactories (6 ported, partial) | `load::tests::{workspace_disposes_never_started_tools, workspace_construction_rollback, workspace_loader_rebinds_every_agent, workspace_isolates_shell_filesystem_and_reuses_models, workspace_rejects_tool_creation_warnings, workspace_concurrent_factories}` | ported 2026-12-27 (qw-a1 workspace slice), partial where noted: RebindsEveryAgent 1:1 (Go's `modelBuilds == 1` factory counter → `Arc::ptr_eq` on the shared model handles — stronger, counter-free; the cyclic worker↔target graph is built with `relink_workspace_graph`, the Rust counterpart of Go's post-build opts). Isolates 1:1 (same `modelBuilds` swap; `runConfig.WorkingDir` unchanged pinned; `ToolSets()` NotSame → `disposable_tool_sets()` index-wise, duplicate owners make the list twice as long but index-aligned; stops moved to test end as Go's LIFO cleanup). RejectsToolCreationWarnings 1:1 (ErrorContains → chain walk). ConcurrentFactories 1:1 (WaitGroup → `JoinSet`, 8 tasks × own tempdir). DisposesNeverStarted: filesystem half 1:1 (Go's `filesystem.New(dir, WithAllowList)` → `FilesystemToolSet::new_from_config` with `allow_list`; double `Dispose` idempotence pinned; `ts.(*StartableToolSet).IsStarted()` → `try_is_started`); **fork half pending** (was deferred on `skillstool.ToolSet` — since landed, `builtin::skills::SkillsToolSet`, qw-b1 — and the skills half now rides the working-dir factory through `agent_tool_options`, so the port is unblocked). ConstructionRollback: "ordinary warning" + "wrapping error" subtests 1:1 (Go's `o.toon = nil` is Rust's `LoadOptions::new()` default); **"fork warning" subtest pending** (same unblock) |
| `workspace_disposal_test.go`: TestWorkspaceRejectsPostLoadToolChanges; `workspace_failure_test.go`: TestWorkspaceRejectsForkToolCreationWarnings; `workspace_graph_test.go`: TestWorkspaceInitialSkillsDefaultToProcessDirectory; `workspace_test.go`: TestWorkspacePreservesToolAndSkillFilters (4) | — | pending / one unrepresentable (re-audited 2026-12-27: the three skills tests were deferred on `skillstool.ToolSet` — since landed (`builtin::skills::SkillsToolSet`, qw-b1) and the skills half now rides `agent_tool_options`, so both the load path and the working-dir factory build skills; port pending. RejectsPostLoadToolChanges is unrepresentable in Rust: `Agent` is immutable, so no post-load option mutation can invalidate the installed working-dir factory — Go's `change(a)` + "no working directory factory" error has no Rust counterpart (the factory self-installs through the per-agent `OnceLock` holder at load; see the Load-pipeline row) |
| `workspace_recovery_test.go`: TestWorkspaceNestedOwnersRecoverUnhealthyTools (2 subtests: plain, code mode) | `load::tests::workspace_nested_owners_recover_unhealthy_tools` | ported 2026-12-27 (qw-a1 workspace slice), "plain" subtest 1:1: agent-level `for_working_dir` rebuild, `IsStarted`→`try_is_healthy`, starts/restarts 1/1, raw fixture counted across load+rebind (2). Go reads `a.ToolSets()` (ordinary, outermost-asserted `*StartableToolSet`); Rust takes the first entry of `disposable_tool_sets()` and reaches the owner through the readonly/tools filter wrappers with `tools::graph::as_` (Rust wraps at toolset creation, Go at agent construction). **"code mode" subtest deferred** — needs `codemode.Wrap` (`pkg/tools/codemode`, unported) |
| `pkg/creator/agent_test.go`: TestBuildCreatorConfigYAML, TestBuildInstructions, TestBuildInstructions_CustomProviders (2 subtests), TestLoad, TestBuildCreatorConfigYAML_MultilineStrings (5) | `creator::tests::{test_build_creator_config_yaml, test_build_instructions, test_build_instructions_custom_providers_without_model_override, test_build_instructions_custom_providers_with_model_override, test_load, test_build_creator_config_yaml_multiline_strings}` | ported 5/5 + Rust-only `test_build_creator_config_yaml_roundtrips_trailing_newline` (serde_yaml tab/trailing-newline round trip). Deviations: Go's `testutil.RunWithTempHome` → per-test `env_provider_for_tests` injection (no home touched); Go's nil-map providers iteration → `Option<BTreeMap>` `None` guard; custom-provider guidance asserts `ruagent models --provider` (binary renamed); Go's `t.Logf` YAML dump → `eprintln!` (diagnostics only) |

## Validation

- `cargo test --offline -p ruagent-runtime -p ruagent-teamloader`
- `cargo clippy --offline --all-targets -p ruagent-runtime -p ruagent-teamloader -- -D warnings`

(Shared `target/`; no private `CARGO_TARGET_DIR` — disk-space directive from
the coordinator/manager, Dec 2026.)

## Test count

Unit tests: see `cargo test -p ruagent-teamloader` (271 pass after the qw-a1 workspace slice — 7 ported `workspace_*` tests on top of the Load-wiring/external/harness/cache slices), 0 failed,
1 ignored doctest. Clippy clean for this crate (`--no-deps -- -D warnings`),
re-verified 2026-12-26 after the model-factory-cluster slice
(`agentModelFactory` / `getModelsForAgent` / `getFallbackModelsForAgent` /
`getTitleModelForAgent` / `getCompactionModelForAgent`;
`get_models_for_agent` carries a documented `clippy::too_many_arguments`
allow because its 8 parameters mirror Go's signature exactly) plus
`TestIsThinkingBudgetDisabled` (9 config-crate cases), the full
remaining-inventory ledger expansion, the `checkResolvedModels`
(strict.go:17) slice — 2 adapted strict tests + 3 edge tests — the
disposal slice (`disposalRegistry`/`disposeCreatedTools`) — 4 extra edge
tests — and the external-depth context slice (`TestExternalDepthContext`,
first 1:1 port of this phase — the old D row's "no Context equivalent"
reason was wrong, ledger corrected) — then the `strict_test.go` audit
slice (4 adapted tests: 3 `prepare_config` strict-audit + 1
`get_tools_for_agent` unknown-toolset warning; only
`TestLoadExternalAgent_InheritsLoaderOptions` stays deferred, on the
`Load` external-agent flow), plus the ledger de-stale after configload
landed 100% (every function the old gaps bullet listed is exported —
re-verified by grep 2026-12-26) — then the model-resolution-stage slice
(`resolve_models` ← teamloader.go:381-421: 6 tests driving the staged fn
directly, one per leg plus the :410→:419 ordering pin; the stage's `Load`
call site still pending), re-verified 2026-12-26 — then the Load-wiring test
slice (the coordinator landed `load.rs`/`load_with_config` + 6 load tests;
this slice ports TestLoadDefaultAgent, TestOverrideModel (3 subs) and
TestSessionCompactionKnob (3 subs) as `load::tests::*` driving the staged
`Load`, and writes TestLoadHarnessAgentWithoutModel `#[ignore]`d until
harness lands), re-verified 2026-12-27 — then the harness slice (d39f64b:
TestLoadHarnessAgentWithoutModel lands un-ignored + 3 extras) — then the
cache-wiring slice (`build_agent_cache` wired into `load_with_config` per
teamloader.go:495-501; TestLoadWithConfig_CachePathTraversal ported 1:1 +
1 extra wiring test; the stale `with_cache` runtime-gap entry corrected —
`with_cache` landed at runtime/src/agent.rs:623), clippy re-verified
2026-12-27 with `--all-targets -- -D warnings`.
(Per-module `--list` counts, 2026-12-27: cache 14, diff 9, expander 2,
filter 16, instructions 3, load 19 — 15 `load::tests` + 4
`load::harness_tests`, loader 113, model_override 5, readonly 4, registry 8,
servesafety 3, toolsets::catalog 3 = 199.)
`get_tools_for_agent` unknown-toolset warning), plus the ledger de-stale
after configload landed 100% (every function the old gaps bullet listed is
exported — re-verified by grep 2026-12-26) — then the model-resolution-stage
slice (`resolve_models` ← teamloader.go:381-421: 6 tests driving the staged
fn directly, one per leg plus the :410→:419 ordering pin; the stage's `Load`
call site still pending) — then the external-agent slice (`external.rs` +
`load.rs` wiring + `load_external_tests.rs`: 12 tests — 2 subtests of
`TestLoadExternalAgent_InheritsLoaderOptions`, `TestConfigVersionsAndExternalInheritance`
1:1, 2 adapted routing tests, 1 adapted stream-idle test, 5 edge cases, plus
the resolver-missing guard test; `TestLoadExternalAgent_InheritsLoaderOptions`
no longer deferred), re-verified 2026-12-27 — then the workspace slice
(qw-a1: runtime landed `Team::for_working_dir`/`Team::stop_tool_sets`/
`Agent::stop_tool_sets`/`Agent::relink_workspace_graph` + 4 team tests;
`load.rs` landed `agent_tool_options` + the working-dir-factory install
(Go :574-591); `load::tests` ports 7 workspace tests — rebinds-every-agent,
isolates-shell/filesystem, rejects-tool-creation-warnings,
concurrent-factories, disposes-never-started (filesystem half),
construction-rollback (2 subtests), nested-owners-recover (plain subtest);
475 runtime + 271 teamloader pass, clippy `--all-targets -D warnings` clean
for both crates, 2026-12-27).
(Per-module `--list` counts, corrected 2026-12-27: cache 14, diff 9,
expander 2, filter 16, instructions 3, loader 113, load 31 — 15
`load::tests` + 4 `load::harness_tests` + 12 `load::load_external_tests`
(the earlier "load 18" note predated the external-suffix counts and omitted
servesafety), model_override 5, readonly 4, registry 8, servesafety 3,
toolsets::catalog 3 = 211.)
Re-audit 2026-12-27 (qw-e3 slice 2): re-checked `deferred_integration_test.go`,
`workspace_{,disposal,failure,graph,recovery}_test.go` and `main_test.go`
against this ledger — no test in them is portable yet; no code or tests
changed this slice, only the ledger de-staled:
- `deferred_integration_test.go` (2): still blocked on the deferred `ToolSet`
  impl (name-constants only); `toon.wrap` and the agent/tools side have since
  landed, and Go's `agent.Tools` start-skip (`ensureToolSetsAreStarted`/
  `collectTools`) is a newly identified runtime gap — row updated.
- workspace rows (11): the hub blocker is `Team::for_working_dir` (runtime,
  immutable-agent graph rebind, "not on mgr-a's consumer list"); the
  shell/filesystem creators and `Agent::for_working_dir`/`dispose` have since
  landed and no longer count as blockers; `load_with_config` does not install
  Go's working-dir factory (:583-591) yet — recorded on the Load-pipeline row
  and the recovery-test row — rows split/updated. (Superseded same day by the
  qw-a1 workspace slice: runtime landed the team-level rebind
  (`relink_workspace_graph`), `load_with_config` installs the factory, and 7
  of the 11 tests are ported — see the workspace rows above.)
- `main_test.go`: still n/a (harness-only: temp home + fake MCP catalog).
211 tests pass, clippy clean (re-run this slice).
Re-audit 2026-12-27 (qw-a1 toolset-creator slice): the seven
`TestCreateMCPTool_*` rows close against the real `ruagent-mcp` creator
(`registry::tests::create_mcp_tool_*` × 7 via `testutil::mcp_creator`; the
test-local `TestCatalog` fixture replaces Go's `catalogContext`/`testCatalog`
seam — no subprocess spawns, no network). `TestCreateBackgroundJobsTool` and
the three `lsp` rows stay blocked: `ruagent-tools`' backgroundjobs/lsp
modules are name-constants only and their creators are tools-crate slices
(blockers ledgered per row); deviation 3 updated accordingly. `ruagent-mcp`
joins teamloader as a dev-dependency (cargo refreshed `Cargo.lock` — one new
edge, no manual lock edits). 264 tests pass (+7), clippy clean
`--all-targets -- -D warnings`. (Per-module counts: registry 8 → 15.)
Re-audit 2026-12-27 (qw-g4 backgroundjobs slice): `TestCreateBackgroundJobsTool`
closes against the real creator
(`registry::tests::create_tool_background_jobs_real_creator` via
`testutil::background_jobs_creator`, wrapping `BackgroundJobsToolSet::create`
from the `ruagent-tools` backgroundjobs port — Go `backgroundjobs.go`,
`context.go`, `backgroundjobs_test.go` 27/27 + 1 edge case; deviations ledgered
in `docs/port/tools.md` #10). The loader's readonly integration tests now
create the real `background_jobs` toolset instead of the test-local fake
(deviation 3 and the `testToolsetRegistry` / readonly rows updated; this
supersedes the qw-a1 note above, which still lists this row as blocked). The
`lsp` rows stay blocked (name-constants only). 265 tests pass (+1), clippy
clean `--all-targets -- -D warnings`. (Per-module counts: registry 15 → 16.)

Re-audit 2026-12-27 (qw-f3 builtin-toolset-registry slice 1):
`src/toolsets/creators.rs` ports Go `pkg/teamloader/toolsets/toolsets.go`
`DefaultToolsetCreators` + `NewDefaultToolsetRegistry` (staged subset):
`filesystem`/`shell` via the production `ShellToolSet`/`FilesystemToolSet`
adapters, `think`/`todo` via the new `builtin::think::ThinkToolSet` and
`builtin::todo::TodoToolSet` ports (Go `pkg/tools/builtin/{think,todo}`,
including the `todo_test.go` storage-path tests 1:1 — conversation-lists and
scratchpad tests stay in Go, see the module docs). `creator.rs` now consumes
`toolsets::new_default_toolset_registry()` (its private duplicate adapters
removed); `run_exec.rs` installs the registry into `LoadOptions`, so both
`ruagent run` and `ruagent run --exec` resolve builtin toolsets. `mcp` stays
out of the production registry (dev-dependency only — coordinator call).
`build_invariant_system_messages` (runtime `session/mod.rs`) gained Go's
per-toolset `GetInstructions` system-message loop (session.go:2486), without
which loaded toolsets contributed no prompts; the OpenAI/Anthropic wire
shapes were made cassette-faithful (`read_file` `line`/`limit`
`["null","integer"]`, `excludePatterns` `["null","array"]`,
`additionalProperties:false` on parameter objects — Go `MustSchemaFor`
emits them — and the Anthropic `convert_parameters_to_schema` carries
ExtraFields-style top-level keys like the Go SDK does). The five ignored
tool-call e2e tests un-ignored (docs/port/e2e.md). teamloader 291 tests,
tools 818, runtime 541, model 472, cli 421+50 e2e all pass; clippy clean
`--all-targets -- -D warnings`.
 Re-audit 2026-12-28 (qw-f3 builtin-toolset-registry slice 2): the registry
 grows from four to nine types — `environment`, `random`, `plan`,
 `user_prompt` and `memory` join `shell`/`filesystem`/`think`/`todo`. New
 `ruagent-tools` ports (Go `pkg/tools/builtin/<name>` 1:1, tests included):
 `environment` (env-var read/list/set/unset + `environment_tests.rs` × 4),
 `random` (choice/integer/string/uuid + `random_tests.rs` × 4),
 `userprompt` (elicitation tool; the handler is injected by the UI layer —
 Go: the TUI, unported — so an unwired set answers the availability error;
 `user_prompt_tests.rs` × 7), and `memory` (`memory.go` + `create.go`: five
 tools over `ruagent_memory`'s SQLite `MemoryDatabase`, owned-database
 closer attached via `StartableToolSet`, `memory_test.go` × 12 +
 `create_test.go` × 2). `plan` registers through the existing plan module's
 `workspace_tool_set` (Go `plan.Creator`, builtin/plan/creator.go:17 —
 workspace-scoped paths over the shared singleton; creator tests × 2).
 Memory fidelity notes: `get_memories` keeps Go's nil `Parameters` as
 `Value::Null` (wire-time `schema_to_map` normalizes to `type: "object"`,
 matching `SchemaToMap`); IDs are `SystemTime` Unix-nanos strings and
 `created_at` is `chrono::Local` RFC 3339 with local offset (Go
 `time.RFC3339`); the default database path sanitizes Windows-reserved
 characters (`sanitize_path_segment`) and explicit paths resolve through
 `toolsetpath::resolve` against the parent dir; the two create tests
 serialize the process-wide `paths::set_data_dir` override with a lock
 (Go relies on sequential tests + `t.Cleanup`). Still blocked inside the
 slice-2 catalog: `datetime` (chrono-tz not in `Cargo.lock` + Go
 reference-layout formatter), `session_context` (Go runtime owns the
 handlers, `pkg/runtime/sessioncontext_handlers.go`; no Rust dispatch yet),
 `open_url` (needs unported `pkg/browser` + JS expander), `git` (no git2 in
 the lock), `background_jobs` (needs the runtime background-jobs manager).
 `mcp` stays out of the production registry (coordinator call). tools 572
 tests (+31), teamloader 293, clippy clean `--all-targets -- -D warnings`.
  Re-audit 2026-12-28 (qw-f3 builtin-toolset-registry slice 3, calculator):
  the registry grows from nine to ten types — `calculator` joins the set.
  New `ruagent-tools` port of Go `pkg/tools/builtin/calculator` 1:1:
  `evaluate.rs` ports `evaluate.go` (recursive-descent parser over
  `+ - * / % ^` + parens + scientific notation; exact rational arithmetic
  on `num-bigint` — a local `Rat` mirroring `math/big.Rat`'s normalization
  invariant, including `FloatPrec`/`FloatString`/`RatString`/`Cmp` and
  `SetString` semantics for the parser-producible decimal tokens; Go size
  limits 8192 bytes / depth 64 / 4096 bits / exponent ±1024; cancellation
  via `Context::is_cancelled` at evaluate entry + unary, mirroring Go
  `ctx.Err()`; `%` is truncated integer-remainder like `big.Int.Rem`),
  `mod.rs` ports `calculator.go` (tool + `Args`/`Result` schemas matching
  the Go ground-truth dump key-for-key, `Instructions` verbatim, handler
  errors as `ToolCallResult::error` like Go `ResultError`),
  `calculator_tests.rs` ports `calculator_test.go` (`TestCalculate` 36
  rows, `TestCalculateErrors` 37 rows, `TestCalculateCanceled`,
  `TestCalculatorTool` shape + 3 handler invocations,
  `TestExactResultsCanBeReused`; `FuzzEvaluate` runs its 7-seed corpus as
  a plain test with the same invariant — the fuzz harness itself needs
  cargo-fuzz, not carried). New dependency: `num-bigint` 0.4.8, already in
  `Cargo.lock` (offline-safe; cargo added the `ruagent-tools` dependency
  edge to the lock automatically, no manual lock edits). tools 578
  tests (+6), teamloader 293, clippy clean `--all-targets -- -D warnings`.
  Re-audit 2026-12-28 (qw-f3 builtin-toolset-registry slice 4, scheduler +
  webhook): the registry grows from ten to twelve types — `scheduler` and
  `webhook` join the set. New `ruagent-tools` ports (Go
  `pkg/tools/builtin/<name>` 1:1, tests included): `scheduler`
  (`scheduler.go`/`schedule.go`/`store.go`/`loop.go`: create/list/cancel
  schedule tools over an in-memory store, the firing loop with recall
  retry; Go duration parse/format → `ruagent_config::GoDuration`,
  `testing/synctest` → `#[tokio::test(start_paused = true)]` with ms
  margins; schedule_test.go 1/1, store_test.go 10/10, scheduler_test.go
  12/12, loop_test.go 5/5 → 32 Rust tests incl. 4 port-side edge cases),
  and `webhook` (`webhook.go`: fire-and-forget notifications with
  retry/backoff honouring Retry-After, dedupe + rate limiting, background
  delivery recalling only on ultimate failure; webhook_test.go 23/23 +
  expander_test.go 2/2 → 27 Rust tests — the nil-expander Go test splits
  into 3 because Rust asserts one panic per test; main_test.go is
  TestMain-only). Webhook deviations (module docs in
  `builtin/webhook/mod.rs`): the expander is injected by the caller (JS
  engine unported — `webhook_creator` adapts `EnvExpander` behind a
  `TemplateExpander` wrapper; `expand_map` loops `expand` per value since
  `Expander` has no map form); background recall goes through the
  owner-injected `set_runtime` handle (handlers only receive
  `&dyn ToolRuntime`, a borrow that cannot outlive the call); an
  `HttpRequest` stand-in replaces `*http.Request` (reqwest `Body` opaque,
  extensions private); Go's nil-vs-empty-map expander distinction
  collapses (an empty header map counts as nil); `wg.Go`/`WaitGroup` →
  `tokio::spawn` + stored `JoinHandle`s + per-delivery
  `CancellationToken` (`Stop` cancels then awaits, Go `wg.Wait`); the
  response snippet snaps to a char boundary at 200 (Go slices raw bytes);
  invalid header names/values are dropped (Go lets the transport reject).
  No new dependencies (chrono/sha2/hex/url/reqwest/tokio-util/wiremock
  already in `crates/tools/Cargo.toml`; Cargo.lock untouched). tools 637
  tests (+59 across the two slices), teamloader 295 (+1 webhook creator
  test), clippy clean `--all-targets -- -D warnings`.
- Re-audit 2026-12-28 (qw-f3 builtin-toolset-registry slice 5, fetch): the
  registry grows from twelve to thirteen types — `fetch` joins the set. New
  `ruagent-tools` port (Go `pkg/tools/builtin/fetch` 1:1, tests included):
  `fetch` (`fetch.go`: HTTP(S) fetch honouring robots.txt, domain
  allow/block lists, the SSRF dial policy, per-call header expansion and
  text/markdown/html response conversion; fetch_test.go 41/41 +
  expander_test.go 2/2 → 43 Rust tests, plus 24 port-internal unit tests:
  `robots.rs` ports temoto/robotstxt (14), `html2text.rs` ports
  k3a/html2text (7), `markdown/` ports the commonmark-based converter with
  a Go-oracle ground-truth suite (3, 146/146 oracle shapes),
  `entities.rs` carries the 2032-entry HTML entity table). Fetch
  deviations (module docs in `builtin/fetch/mod.rs`): the expander is
  injected by the caller (JS engine unported — `fetch_creator` adapts
  `EnvExpander` behind a `HeaderExpander` wrapper; `expand_map` loops
  `expand` per value since `Expander` has no map form); Go's
  `http.Client.Timeout` whole-chain budget bounds each hop with the
  remaining time (`redirect.rs` ports the `net/http` redirect loop with
  error strings pinned verbatim); Go's `net.Dialer.Control` SSRF check
  splits into `SsrfResolver` (hostname dials) + `guard_url` (IP literals,
  checked before every send incl. per-hop redirects); `url.Parse` opaque
  URLs and `URL.Host` case/port normalisation follow the Rust `url` crate;
  `resp.Status` reports the canonical reason phrase; invalid-UTF-8 bodies
  replace with U+FFFD; fetch's `CheckRedirect` strips every expanded
  caller header on any cross-host redirect (subsumes the stdlib
  sensitive-header strip); Go's nil/typed-nil expander collapses into
  `Option::None` (empty header map = Go's nil map: no expansion, no
  panic). New dependencies: `html5ever`/`markup5ever_rcdom` 0.39 (HTML
  parsing), `ipnet` 2.12 (CIDR matching); dev-deps `wiremock` 0.6.5 +
  `tempfile`/`pretty_assertions`/tokio `test-util` (Cargo.lock updated by
  cargo only). tools 732 tests (+95 vs the slice-4 ledger count; the fetch
  port itself adds 67), teamloader 304 (+1 fetch creator test), clippy
  clean `--all-targets -- -D warnings`.
- Re-audit 2026-12-28 (qw-f3 builtin-toolset-registry slice 6, tasks): the
  registry grows from thirteen to fourteen types — `tasks` joins the set.
  New `ruagent-tools` port (Go `pkg/tools/builtin/tasks` 1:1, tests
  included): `tasks` (`tasks.go` 711 LOC: persistent JSON task store with
  priorities/statuses/dependencies, cycle detection, blocked-last stable
  sort, `next_task`, file-guarded mutations via the shared advisory
  `FileLock`, rooted description-file reads; tasks_test.go 34/34 → 34 Rust
  tests + 2 port additions: the seven `MustSchemaFor` ground-truth byte
  comparison and Go's nil-slice `null` list output). Tasks deviations
  (module docs in `builtin/tasks/mod.rs`): Go's always-nil-error handler
  seam → `ToolCallResult`-returning public handlers; `sync.Mutex` →
  `tokio::sync::Mutex<()>`; `os.OpenRoot`+`ReadFile` in
  `resolveDescription` reuses the skills port's symlink-safe `rooted_read`
  (made `pub(crate)`) after the same `..`/absolute pre-validation Go's
  `os.Root` does implicitly; `filepath.Rel` ported component-wise;
  `time.Now().UTC().Format(time.RFC3339)` → chrono second-precision RFC3339;
  `uuid.NewV4` → `uuid::Uuid::new_v4`; Go's random-iteration map →
  `BTreeMap` (deterministic tie order where Go is arbitrary); Go's
  nil-vs-empty `dependencies` distinction collapses (`[]` vs `null` in the
  re-serialized store only); `next_task` keeps Go's schemaless raw-handler
  registration (`parameters: Value::Null`); store writes use
  `serde_json::to_string_pretty` (no HTML escaping — parses back
  identically). New dependency: `uuid` 1 (`v4` feature; already in
  Cargo.lock, offline-safe). tools 768 tests (+36), teamloader 316 (+1
  tasks creator test; the slice-5 ledger's 304 predated the rebase onto
  main), clippy clean `--all-targets -- -D warnings`.



## g-cli audit (file-by-file, code-first)

| Go file | Rust | State |
|---|---|---|
| `teamloader/{cache,diff,expander,filter,instructions,model_override,readonly,registry,skill_loading,skill_loading_small,strict}.go` | `src/{cache,diff,expander,filter,instructions,model_override,readonly,registry,skill_loading,loader}.rs` | ported |
| `teamloader/teamloader.go` | `src/{loader,load,external}.rs` | ported, including the MCP-skills half of `agentToolOptions` (now that `ruagent-mcp` implements `McpSkillProvider`); the `transfertask`/`handoff` appends (deviation 6) have landed in `get_tools_for_agent` |
| `teamloader/toolsets/catalog.go`, `toolsets.go` | `src/toolsets/{catalog,creators}.rs` | ported: all 30 Go types have creators. `default_toolset_creators` holds 29 (the registry test pins `mcp` as absent there); `mcp` (`mcp_creator`, `docker:` refs resolved through `ruagent_platform_ext::gateway`) joins in `defaults::default_toolset_registry`. Added this audit: `background_jobs`, `datetime`, `git`, `lsp`, `open_url` (env expander adapter), `rag` (`ruagent_rag::tools::creator` over `RuntimeConfig::from_configload`), `session_context`, `mcp` |
| `teamloader/defaults/defaults.go` | `src/defaults.rs` | ported: `opts()` (registers `jscommands` + `codingharness::factory`), `loader_opts()`, `apply_loader_opts()`; config versions, full toolset registry, provider registry, `sources::resolve` source resolver, JS expander (`ruagent_platform::js::Expander`), code mode, TOON (invalid pattern → warn + unwrapped, Go panics), deferred tools. Used by cli `run`/`debug`/serve backends and `creator::load` |
| `servesafety/safety.go` | `src/servesafety.rs` | ported |
| `bootstrap/bootstrap.go` | `src/bootstrap.rs` | ported: `runtime_opts` (run-wide + named budgets) used by cli `run`; `model_switcher_config`/`model_switcher` for callers that own a `ModelSwitcher` (the runtime builder has no `WithModelSwitcherConfig`/`WithModelsDevFallback` option — deviation) |
| `creator/agent.go` | `src/creator.rs` | ported (now on `defaults::opts()`) |
| `embeddedchat/*`, `internal/serveteam/load.go` | `ruagent-serve` (`embeddedchat`, `mcp::serveteam`) | ported there |
| `codingharness/provider.go`, `register.go` | `src/codingharness/mod.rs` | ported: `new_provider`, `factory`, adapter with effort discovery |
| `codingharness/claudecli.go` | `src/codingharness/mod.rs` (`claude_complete`, `claude_final_result`, `claude_complete_args`) + `ruagent-cli` doctor/setup (probe, `RunClaudeLogin`) | ported |
| `codingharness/claudepermissions.go` | `src/codingharness/claudepermissions.rs` | ported: loopback MCP server (axum, bearer token in a 0600 config in a 0700 dir), `--mcp-config`/`--permission-prompt-tool` flags after the binary. Deviation: hand-rolled JSON-RPC handler (`initialize`, `ping`, `tools/list`, `tools/call`, notifications → 202) instead of the MCP SDK's stateless streamable-HTTP handler |
| `codingharness/claudequestions.go` | `src/codingharness/claudequestions.rs` | ported |
| upstream `github.com/rumpl/harness` (dependency of codingharness) | `src/codingharness/{base,claudecode,codex,pi,commandcode,opencode,antigravity}.rs` | ported (argv runner with process-group kill, 16 MiB lines, 2 s drain budget; stream validators; opencode HTTP/SSE runner; antigravity `agy models` catalog cache with TTLs and non-blocking discovery). Deviations: only the shell-free argv path (`PrintArgs`/`ResumeArgs`), fresh parser per run, `NumTurns`/`DurationMS` dropped by the runtime's usage type, command-code args not HTML-escaped |
