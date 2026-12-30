LOGIC: 134/134 Go source files = 100% (scope `pkg/tools` minus `mcp/*`, `builtin/rag`, `builtin/mcpcatalog`, which live in ruagent-mcp/ruagent-rag; the js/wasm files `datetime/local_js.go`, `filesystem/{postedit,rmdir}_js.go`, `internal/processgroup/group_js.go`, `todo/conversation_lists_small.go` are ported as `cfg(target_family = "wasm")` branches (+ `wasm_small` feature), compile-checked in isolation for wasm32 because the crate's deps do not build there yet; `internal/processgroup/group_windows.go` job objects ported on `windows-sys`, cross-checked for x86_64-pc-windows-gnu in isolation, no Windows runner for its 2 tests)

# crates/tools — port plan & ledger

Owner: `ru-tools`. Ports docker-agent `pkg/tools` (non-MCP), `pkg/tools/builtin/**`
and `pkg/permissions`. Also owned by ru-tools: `crates/core/src/schema.rs`,
`crates/core/src/elicitation.rs` (moved down to break cycles) and `crates/memory`.

Out of scope (layout v2): `pkg/tools/lifecycle` → `crates/tools/src/lifecycle/`
(ru-mcp), `pkg/toolapproval`, `builtin/modelpicker` →
`crates/runtime`, `builtin/mcpcatalog` → `crates/mcp`, `builtin/rag` → rag crate.
`builtin/agent` was re-scoped in the qw-a1 slice: the toolset package itself
(definitions, handler, task registry) lives here in `builtin::agent`; only the
runtime-side `Runner` impl (Go `LocalRuntime.RunAgent` + `RegisterHandlers`)
remains in `crates/runtime` as a follow-up slice.
Leaf utils (`safety`, `fsx`, `path`, `shellpath`, `modelerrors`, `backoff`) come
from `crates/support` (ru-support); telemetry/genai, js, skills, toolinstall,
upstream, useragent, attachment come from ru-platform-b. Both stay stubbed behind
traits until they publish.

Scale: ~63k Go LOC, ~1237 top-level `Test*` funcs (≈1000 in scope after layout v2).
Ported in waves; each wave goes green (test + clippy + fmt) before the next.

## Public API (frozen)

Consumers (ACP in wave 4, runtime, teamloader, mcp) may rely on the items below.
Changes need a coordinator heads-up. Items marked *(W2)*/*(W4)* are frozen
signatures that land in that wave.

### Toolset contract and capability discovery

- `ruagent_core::tools::ToolSet` (`tools`, `provide`, `unwrap_toolset`, `children`) — core.
- Capability traits in `ruagent_tools::capabilities`: `Startable`, `Runnable`,
  `StartReporter`, `Restartable`, `Instructable`, `Named`, `Describer`, `Kinder`,
  `Elicitable`, `OAuthCapable`, `Catalog`, `ChangeSubscriber`, `Mergeable`
  (+ `MergeSibling`), `Subscribers<T>`, `ChangeSubscribers`, `get_instructions`,
  `configure_handlers`.
- `provide_caps!(self, cap, dyn CapA, dyn CapB, Self)`: body of `ToolSet::provide`.
- `ruagent_tools::graph::{as_, walk, find, find_all}` — Go `As`, `Walk`, `Find`, `FindAll`.
  `as_::<dyn Cap>` / `as_::<ConcreteType>` walk the `unwrap_toolset` chain.

### Wrapping and interception

Every decorator holds `Arc<dyn ToolSet>`, implements `ToolSet`, returns the inner
toolset from `unwrap_toolset()`, and provides only its own capabilities plus `Self`.
Inner capabilities stay reachable through `graph::as_`.

| Decorator | Constructor | Go |
|---|---|---|
| `wrap::MapToolsToolSet` | `wrap::map_tools(inner, \|ctx, tool\| -> Option<Tool>)` | the embed-and-override pattern (`acp.FilesystemToolset`) |
| `named::NamedToolSet` | `named::with_name(inner, name)` | `tools.WithName` |
| `startable::StartableToolSet` *(W2)* | `StartableToolSet::new(inner, StartableOpts)` | `tools.NewStartable` |
| `toon::ToonToolSet` *(W2)* | `toon::wrap(inner, spec)` | `toon.Wrap` |

**How to intercept fs/shell tools (ACP):** build the stock toolset and wrap it:

```rust
let fs = Arc::new(builtin::filesystem::ToolSet::new(working_dir, builtin::filesystem::Opts::default()));
let acp_fs = ruagent_tools::wrap::map_tools(fs.clone(), move |ctx, mut tool| {
    match tool.name.as_str() {
        builtin::filesystem::TOOL_NAME_READ_FILE if !can_read => None,      // hide
        builtin::filesystem::TOOL_NAME_READ_FILE => {                        // reroute
            tool.handler = Some(acp_read_handler.clone());
            tool.description = "Read a text file through the ACP client…".into();
            Some(tool)
        }
        _ => Some(tool),
    }
});
```

Path validation stays with the stock toolset:
`builtin::filesystem::ToolSet::resolve_and_check_path(&self, &str) -> Result<PathBuf>` *(W4)*.

### Tool-name constants (landed)

`ruagent_tools::builtin::<pkg>::TOOL_NAME_*`, a 1:1 port of the Go `ToolName*`
consts (`ToolNameReadFile` → `TOOL_NAME_READ_FILE`, `ToolNameLSPHover` →
`TOOL_NAME_LSP_HOVER`). Packages: agent, backgroundjobs, calculator, datetime, deferred,
environment, fetch, filesystem, git, handoff, lsp, memory, openurl, plan, random,
scheduler, sessioncontext, shell, skills, tasks, think, todo, transfertask,
userprompt, webhook.

Filesystem: `TOOL_NAME_READ_FILE` `read_file`, `TOOL_NAME_READ_MULTIPLE_FILES`
`read_multiple_files`, `TOOL_NAME_WRITE_FILE` `write_file`, `TOOL_NAME_EDIT_FILE`
`edit_file`, `TOOL_NAME_LIST_DIRECTORY` `list_directory`, `TOOL_NAME_DIRECTORY_TREE`
`directory_tree`, `TOOL_NAME_SEARCH_FILES_CONTENT` `search_files_content`,
`TOOL_NAME_MKDIR` `create_directory`, `TOOL_NAME_RMDIR` `remove_directory`.
Shell: `TOOL_NAME_SHELL` `shell`; background jobs: `TOOL_NAME_RUN_BACKGROUND_JOB`
`run_background_job`.

### Wire types *(W4; JSON names = Go tags)*

- `builtin::filesystem::types`: `ReadFileArgs{path, line?: i64, limit?: i64}`,
  `ReadFileMeta{path, lineCount, error?}`, `ReadMultipleFilesArgs{paths, json?}`,
  `ReadMultipleFilesMeta{files}`, `WriteFileArgs{path, content}`,
  `Edit{oldText, newText}`, `EditFileArgs{path, edits}`,
  `parse_edit_file_args(&[u8])`, `validate_read_file_range(line, limit)`,
  `Commands`/`Command`, `count_matches_up_to`.
- `builtin::filesystem::{ToolSet, Opts}` with `with_post_edit_commands`,
  `with_ignore_vcs`, `with_agents_ignore`, `with_allow_list`, `with_deny_list`;
  `ToolSet::new_from_config(&latest::Toolset, &RuntimeConfig)`.
- `builtin::shell::types::RunShellArgs{cmd, cwd?, timeout?}` (accepts the
  `command` alias); `builtin::shell::{ToolSet, DEFAULT_TIMEOUT}` (10 min).
- `builtin::backgroundjobs::{ToolSet, NoBackgroundJobs, without_background_jobs,
  TOOL_NAME_*}` (Go `New` → `ToolSet::new(env, working_dir)`); args
  `RunBackgroundJobArgs{cmd, cwd?}` (accepts the `command` alias through
  `safety::command_arg`), `RunBackgroundJobRecallArgs{cmd, cwd?, recall?}`,
  `ViewBackgroundJobArgs{jobId}`, `StopBackgroundJobArgs{jobId}`,
  `WaitBackgroundJobArgs{jobId, timeout?}`; `ToolSet::create(&ctx, &latest::Toolset,
  working_dir, &dyn Provider)` (host env + expanded toolset env, `toolset.recall`).

### Other landed helpers

`handler::{new_handler, new_runtime_handler, unmarshal_tool_arguments, result_json,
result_json_with_options}`, `aijson::unmarshal`, `description::{add_description_parameter,
filter_read_only, extract_description}`, `deferrals::DeferralTracker`,
`catalog::without_search_only`, `result_meta::decode_result_meta`,
`interactive::{without_interactive_prompts, interactive_prompts_allowed,
AuthorizationRequiredError, OAuthDeclinedError, is_authorization_required,
is_oauth_declined}`, `start_errors::{PartialStartError, TotalStartError,
is_partial_start}`, `elicitation::{HandlerScope, with_handler_scope,
without_handler_scope, scoped_elicitation_handler, …}`, `errors::{find, join, Joined}`,
`permissions::{Checker, Decision, merge, from_agents_ignore, build_permission_pattern,
scoped_permission_pattern, always_allow_label, shadowed_ask_patterns}`.

## Module map (Go → Rust)

| Go | Rust | Status |
|---|---|---|
| `github.com/docker/aijson` | `tools::aijson` | ✅ |
| `tools/tools.go` (NewHandler, UnmarshalToolArguments, ResultJSON) | `tools::handler` | ✅ |
| `tools/schema.go`, `schema_order.go`, `tool_json.go` | `core::schema` (re-exported as `tools::schema`) | ✅ |
| `tools/elicitation.go` | `core::elicitation` | ✅ |
| `tools/handler_scope.go` | `tools::elicitation` | ✅ |
| `tools/description.go` | `tools::description` | ✅ |
| `tools/deferrals.go` | `tools::deferrals` | ✅ |
| `tools/catalog.go` | `core::schema::without_search_only` + `capabilities::Catalog` | ✅ |
| `tools/result_meta.go` | `tools::result_meta` | ✅ |
| `tools/interactive.go` | `tools::interactive` | ✅ |
| `tools/startable.go` start errors | `tools::start_errors` | ✅ |
| `tools/capabilities.go`, `named.go`, `merge.go`, `status.go` traits | `tools::capabilities`, `tools::named` | ✅ (Statable waits for lifecycle StateInfo) |
| `tools/graph.go` + `As` | `tools::graph` | ✅ |
| `pkg/permissions` | `tools::permissions` | ✅ |
| embed-and-override pattern | `tools::wrap` | ✅ |
| builtin tool-name consts | `tools::builtin::<pkg>` | ✅ |
| `tools/startable.go`, `startable_backoff.go`, `runnable.go`, `start_coordinator.go`, `disposal.go` | `tools::startable`, `tools::start_coordinator`, `tools::disposal` | W2 |
| `tools/toon` (+ gotoon encoder) | `tools::toon` | W2 |
| `tools/workingdir`, `tools/toolsetpath` | `tools::workingdir`, `tools::toolsetpath` | W2 |
| `tools/codemode` (goja JS) | `tools::codemode` | ✅ ported on boa_engine (s-1, 2026-12-29) |
| builtin think, todo, memory, userprompt, transfertask, handoff, calculator, datetime, random, environment, file, structuredoutput, sessioncontext | `tools::builtin::<pkg>` | W3 |
| builtin filesystem, shell (+script_shell, askpass, processgroup), fetch, git, backgroundjobs, tasks, scheduler, webhook, openurl, openapi, api, agent | `tools::builtin::<pkg>` | W4 |
| builtin lsp (done), skills, plan, deferred | `tools::builtin::<pkg>` | W5 |
| `path`/`shellpath`/`fsx` + `AgentsIgnoreMatcher` re-exports; local `safety`/`ignore` subsets | `tools::support` | ✅ re-exported from `ruagent_support` (DEDUPE); `safety` + local `VcsMatcher`/`TreeNode`/`directory_tree` provisional (see Deviations 9) |

## Patterns and their Rust mapping

| Go pattern | Rust mapping |
|---|---|
| `ToolSet` plus optional interfaces found by type assertion | Small capability traits; discovery through `ToolSet::provide(self: Arc<Self>, TypeId)` returning `Box<Arc<dyn Cap>>` (safe, object-safe, works across crates). |
| `Unwrapper` + `As[T]` | `unwrap_toolset()` + `graph::as_` (provide, then unwrap, in a loop). |
| `Composite` + `Walk`/`Find`/`FindAll` | `children()`; shared nodes deduped by `Arc` allocation address (Go dedupes comparable pointers). |
| Decorators embedding `tools.ToolSet` | Wrapper structs holding `Arc<dyn ToolSet>` (see Public API). |
| Functional options | `Opts` structs with `with_*` builders, same names/defaults. |
| `context.Context` values + cancel | `core::Context` (CancellationToken + typed values): handler scope, `WithoutInteractivePrompts`. |
| `lifecycleMutex` (`LockContext`, `TryLock`) | `tokio::sync::Mutex` (`lock`, `try_lock`, `select!` on cancel) — W2. |
| `NewHandler[T]` + aijson | `handler::new_handler::<T>(schema, f)`; repairs driven by the tool schema. |
| `jsonschema.For[T]` reflection | Hand-written `json!` schemas matching jsonschema-go output. |
| Sentinel / typed errors, `errors.As`, `errors.Join` | thiserror types with Go `Display` text, carried in `core::Error::Other(anyhow)`; `errors::find` walks anyhow chains, `source()` and `Joined` trees. |
| `slog` | `tracing` with the same event names (`tool_input_repaired`). |

## Deviations

1. **Schema property order**: Go keeps declaration order under
   `x-docker-agent-property-order`; Rust uses serde_json `preserve_order`
   (enabled workspace-wide). The side key is still honoured on input and stripped
   on output.
2. **aijson without reflection**: repairs are driven by the destination JSON
   schema. Same four repairs, same order, and the original error is returned on
   failure. Go's case-insensitive field matching is not reproduced.
3. **`describe_toolset` fallback**: Go prints `%T`; `dyn ToolSet` has no type
   name, so the fallback is the toolset `Name`, then `"toolset"`.
4. **`Decision(99).String() == "unknown"`** is not representable: the Rust enum is closed.
5. **`arg_to_string`** formats `serde_json::Value` (Go: `any`). NaN/Inf can't
   appear in JSON values, so they are tested on the float formatter directly.
6. **Glob regex**: Go RE2 is replaced by the `regex` crate (same syntax for the
   emitted constructs). `&`/`~` are also escaped inside classes because the `regex`
   crate reserves them.
7. **`decode_result_meta`** takes `Option<&Value>`; Go's in-process typed values
   are covered by integral-float normalisation (Go marshals `float64(3)` as `3`).
8. **`expand_env` shell special vars**: the canonical `ruagent_support::path::
   expand_env` leaves `$*`, `$#`, `$@`, `$!`, `$?`, `$-` literal, while Go
   `os.Expand` maps them through the environment (normally `""`; verified
   against Go 1.26 `isShellSpecialVar` = `*#$@!?-0-9`). `pkg/path` tests never
   exercise special vars and the canonical behaviour is pinned by
   `support::path::tests`, so `tools::support::path` adopts the canonical
   re-export instead of keeping the local Go-faithful copy (DEDUPE 2026-12-26).
9. **`tools::support::ignore` keeps a local subset**: `VcsMatcher`
   (`&Path` API vs support's `&str`), `TreeNode` (serde derives) and
   `directory_tree` (`Context`-driven vs support's `CancellationToken`) differ
   in API from the canonical `ruagent_support::fsx` copies, so they stay local
   until consumers migrate (DEDUPE 2026-12-26). `.agentsignore` handling
   (`AgentsIgnoreMatcher`, `find_agents_ignore`, `read_agents_ignore_globs`) is
   re-exported; the canonical `read_agents_ignore_globs` is *more* Go-faithful
   (bytes + lossy trim, like Go `bufio.Reader.ReadString`) than the removed
   `read_to_string` copy, so the re-export is a behaviour improvement.
10. **backgroundjobs** (Go `pkg/tools/builtin/backgroundjobs`): (a) a job keeps
    a shared runtime handle for the recall sent after `run_background_job`
    returned — new default method `core::tools::ToolRuntime::shared() ->
    Option<Arc<dyn ToolRuntime>>` (`None` by default) — because the handler's
    `&dyn ToolRuntime` cannot outlive the call the way Go's `tools.Runtime`
    interface value does; recall is rejected with Go's "host does not support
    recall" text when the runtime returns `None`; (b) process-group
    termination shells out to `kill -TERM/-KILL -<pgid>` (`taskkill /T /F` on
    Windows) like the shell port; the Windows job object of
    `internal/processgroup` is attached at spawn and closed before
    termination and on stop of a finished job (`Group.Close()`), as in Go; (c) job output is rendered lossily (invalid UTF-8 → U+FFFD);
    (d) an empty `env` inherits the host environment (Go: only a nil slice
    inherits, an empty one gives the child no environment); (e) a cancelled
    wait always reports `context canceled` (`core::Context` carries no deadline
    error to tell apart from cancellation). `ruagent-hooks` joins
    `ruagent-tools` as a dependency (`builtins::bound_tool_result` bounds the
    recall text; no cycle — `ruagent-hooks` does not depend on
    `ruagent-tools`).

## Test ledger

Status: ✅ ported · 🟡 adapted · ⏭ skipped (reason) · ⏳ pending wave.

| Go test file | Rust tests | Status |
|---|---|---|
| aijson `aijson_test.go` (15) | `aijson::tests::*` (15 + 5 edge cases) | ✅ (strictInt → serde `i64`; embedded → `#[serde(flatten)]`; nil-destination n/a) |
| `schema_test.go` (12) | `core::schema::tests::*` | ✅ + composition, null required, non-object edge cases |
| `schema_order_test.go` (2) | `core::schema::tests::{ordered_schema_properties_applies_side_key, declaration_order_survives_tool_round_trip}` | 🟡 order is native |
| `description_test.go` (4) | `description::tests::*` | ✅ + null params, read-only filter |
| `deferrals_test.go` (6) | `deferrals::tests::*` | ✅ + concurrency |
| `catalog_test.go` (1) | `catalog::tests::without_search_only_cases` | ✅ |
| `result_meta_test.go` (1) | `result_meta::tests::decode_result_meta_cases` | 🟡 (`chan`/typed-pointer inputs n/a) |
| `interactive_test.go` (1) | `interactive::tests::is_authorization_required_probe_order` | 🟡 outcome per row (Go also counts `As` probes; Rust walks the chain once) |
| `capabilities_test.go` (5) | `capabilities::tests::*` | ✅ |
| `graph_test.go` (7) | `graph::tests::*` | ✅ (typed-nil and non-comparable rows n/a: `Arc` is never null and always has an address) |
| `named_test.go` (4) | `named::tests::*` | 🟡 `UnwrapReachesInnerCapabilities` uses a plain wrapper until StartableToolSet lands (W2) |
| `handler_scope_test.go` (2) | `elicitation::tests::*` | ✅ + oauth notify |
| `tools_test.go` handler cases | `handler::tests::*` | partial; rest ⏳ W2 |
| `permissions_test.go` (13) | `permissions::tests::*` | ✅ + glob edge cases |
| `command_test.go` (5) | `permissions::tests::command_*` | ✅ |
| `grant_test.go` (3) | `permissions::tests::{build_permission_pattern_rows, always_allow_label_rows, scoped_permission_pattern_rows}` | ✅ |
| `ask_shadow_test.go` (3) | `permissions::tests::shadowed_ask_*` | ✅ |
| `pkg/fsx/agentsignore_test.go` (11 funcs, 0 subcases) | canonical `support::fsx::tests` 1:1 (`agents_ignore_*` ×10 incl. extra `agents_ignore_matcher_root`, `read_agents_ignore_globs_*` ×2) | ✅ (DEDUPE: `AgentsIgnoreMatcher`/`find_agents_ignore`/`read_agents_ignore_globs`/`AGENTS_IGNORE_FILE` re-exported from `ruagent_support::fsx`) |
| agentsignore consumers | `permissions::tests::from_agents_ignore_*`, `permission_globs_for_rows`, tools-side smokes `support::fsx::tests` (3) + `support::ignore::tests::agents_ignore_matches_patterns_and_itself` | ✅ |
| `pkg/path/expand_test.go` (4: `TestExpandPath` 14 rows, `TestExpandEnvRefs` 7, `TestExpandEnvRefsLogsUnset`, `TestExpandWorkingDir`) | `support::path::tests::{expand_path_cases, expand_env_refs_cases, expand_working_dir_cases}` (+ extra `expand_env_handles_unicode_and_lone_dollar`) | 🟡 `TestExpandEnvRefsLogsUnset` ⏭ (asserts slog output; no tracing subscriber in tests) |
| `pkg/path/home_test.go` (1: `TestExpandHomeDir`, 11 rows) | `support::path::tests::expand_home_dir_cases` (11 rows) | ✅ |
| `pkg/path/path_test.go` (2: `TestValidatePathInDirectory` 9 rows, `TestValidatePathInDirectoryWithoutAllowedDir` 8) | `support::path::tests::{validate_path_in_directory_cases, validate_path_in_directory_without_allowed_dir}` + tools-side `support::path::tests::validate_rows` | ✅ |
| `pkg/path/display_test.go` (4: `TestRelativeTo`, `TestShortenHomeUsesPlatformNativeHome`, `TestShortenHomeDir`, `TestIsWithin`) | `support::path::tests::{relative_to_cases, shorten_home_uses_platform_native_home, shorten_home_dir_cases, is_within_cases}` | ✅ |
| tools-side `support::path` re-export smoke | `tools::support::path::tests::{validate_rows, expand_env_rows, expand_path_home}` (3; `clean_cases` dropped with the local `/`-only `clean`) | ✅ |
| `startable*_test.go`, `runnable*_test.go`, `start_coordinator_test.go`, `disposal*_test.go`, `stop_result_test.go` | — | ⏳ W2 |
| `toon_test.go`, `workingdir_test.go` | — | ⏳ W2 |
| `builtin/skills`: `skills_test.go` (43), `build_user_message_test.go` (4), `guard_test.go` (3), `read_file_test.go` (4) | `builtin::skills::tests::*` (54; qw-b1, 2026-12-27) | ✅ `mcp_skills_test.go` ⏭ BLOCKED (`ruagent-mcp` has no skill-provider API — see `docs/port/skills.md`). Deviations: nil-runtime variants pass `&NoopRuntime` (Rust handlers always get `&dyn ToolRuntime`); `errors.Is(err, os.ErrNotExist)` → "No such file or directory" message check (io errors are formatted into messages, not chained); `assert.Same` → value checks; Go windows skips → early returns, symlink/mode tests `#[cfg(unix)]` |
| builtin `backgroundjobs_test.go` (27) | `builtin::backgroundjobs::tests::*` (27 + 1 edge case: empty `cmd`, missing `cwd` fails the spawn, `cwd` honoured, 10 MiB cap + truncation notice, `null`/non-object args) | ✅ (`shutdown_windows_test.go` (2) skipped — Windows-only, no Windows runner) |
| `builtin/calculator/calculator_test.go` (5) | `builtin::calculator::tests::*` (5; qw-f3, 2026-12-28) | ✅ |
| `builtin/scheduler` `schedule_test.go` (1), `store_test.go` (10), `scheduler_test.go` (12), `loop_test.go` (5) | `builtin::scheduler::{schedule_tests,store_tests,scheduler_tests,loop_tests}::*` (32; qw-f3, 2026-12-28) | ✅ + 4 port-side edge cases (`parse_when_prefix_is_case_insensitive_and_offsets_are_honoured`, `parse_when_error_text_matches_go`, `store_ids_keep_increasing_after_cancel`, `tool_definitions_match_go`). Deviations: `testing/synctest` → `#[tokio::test(start_paused = true)]` + `tokio::time::sleep` with ms margins (tokio auto-advance races exact-deadline steps); Go duration parse/format → `ruagent_config::GoDuration` |
| `builtin/webhook/webhook_test.go` (23), `expander_test.go` (2); `main_test.go` TestMain-only | `builtin::webhook::{webhook_tests,expander_tests}::*` (27; qw-f3, 2026-12-28) | ✅ nil-expander test splits into 3 (one panic per Rust test; Go nil/typed-nil collapse into `None`). Deviations: expander injected by the caller (JS engine unported; teamloader adapts `EnvExpander`); background recall goes through the owner-injected `set_runtime` handle (handlers only receive `&dyn ToolRuntime`, a borrow); `HttpRequest` stand-in replaces `*http.Request` (reqwest `Body` opaque, extensions private); Go nil-vs-empty map distinction collapses (empty header map counts as nil); `wg.Go`/`WaitGroup` → `tokio::spawn` + `JoinHandle`s + per-delivery `CancellationToken` |
| `builtin/fetch/fetch_test.go` (41), `expander_test.go` (2); `main_test.go` TestMain-only | `builtin::fetch::{fetch_tests,expander_tests}::*` (43; qw-f3, 2026-12-28) + port-internal 24 (`robots` 14, `html2text` 7, markdown ground-truth 3 — third-party-library ports: temoto/robotstxt, k3a/html2text, commonmark-based converter) | ✅ Deviations: `httptest` servers → `wiremock` static mocks (in-handler assertions become `received_requests` checks; unmatched requests answer 404 like Go's `http.NotFound`); Go's unexported `handler.CallTool` seam → internal `FetchState::call_tool` (child test module); `TestFetch_EscapeHTMLConfig` builds the `Toolset` value directly (tools crate has no configload dep); expander injected by the caller (JS engine unported — teamloader `fetch_creator` adapts `EnvExpander`); Go nil/typed-nil expander collapses into `Option::None` and Go's nil map ≙ the port's empty map (empty header map: no expansion, no panic; non-empty + `None` panics) |
| `builtin/tasks/tasks_test.go` (34) | `builtin::tasks::tasks_tests::*` (34; qw-f3, 2026-12-28) + port-side 2 (`schemas_match_go_ground_truth` byte-compares the seven `MustSchemaFor` dumps against a Go-generated ground truth; `list_tasks_empty_store_returns_null` pins Go's nil-slice `null` list output). Deviations: Go's unexported `(result, nil)` handler seam → public `ToolCallResult` handlers (`require.NoError(err)` rows drop); `wg.Go`/`WaitGroup` → `tokio::spawn` + `JoinHandle`s + per-task `Context::background()`; rooted description reads reuse the skills port's `rooted_read` (symlink with an absolute target is an escape — Go's `FromFile` test uses a relative target, ported as such); store map → `BTreeMap` (Go iteration is random; tie order deterministic here); nil-vs-empty `dependencies` collapses to `[]`; `next_task` keeps Go's nil-`Parameters` raw-handler registration |
| `builtin/lsp` `lsp_test.go` (48), `lsp_capabilities_test.go` (7), `lsp_lifecycle_test.go` (3), `lsp_multiplexer_test.go` (8), `lsp_crashloop_test.go` (2 + TestMain) | `builtin::lsp::{tests,capabilities_tests,lifecycle_tests,multiplexer_tests,crashloop_tests}::*` (68 Go-mapped, table rows as loops; s-1, 2026-12-29) + port-side 9 (duplex protocol round trip skipping interleaved notifications, null results, rename applying a workspace edit to disk, argument validation before any request, UTF-8-safe text edits, bad percent escapes, command basename/kind, capability-filtered `tools()`, `Merge` into a multiplexer) | ✅ Deviations: Go `h.mu` across blocking pipe I/O → tokio mutex over `Conn`; capabilities/server info in a separate std mutex so `tools()` never waits on a request; boxed pipes so tests drive the handler over `tokio::io::duplex`; Go's `cmd = exec.Command("true")` fake-live trick → `Conn::active`; `exec.CommandContext` kill → reaper task + kill token; stderr logged per line (Go drains a buffer every 100ms); best-effort `shutdown` on close bounded to 5s; text edits byte-indexed like Go but clamped to UTF-8 boundaries; OTel span attributes and trace-context env injection not ported; crash-loop fake server is the `lsp_fake_server` example (Go re-execs the test binary; libtest owns stdout) and those 2 tests are `cfg(unix)`; unexported `NotifyFileChange` (no Go caller) dropped |
| `builtin/datetime/datetime_test.go` (4), `local_native_test.go` (1); `local_js_test.go` (2, `//go:build js`) | `builtin::datetime::tests::*` (5 Go-mapped, subcase tables as loops; s-1, 2026-12-29) + port-side 3 (`layout::tests`: Go reference-layout tokens, fractional-second trim, numeric offsets) | ✅ Deviations: Go `time.Format` ported as `datetime::layout` over `jiff::ZonedDateTime`; `time.LoadLocation` + embedded `time/tzdata` → `jiff` (features `std,tz-fat,tzdb-zoneinfo`, no bundled tzdb, so Windows hosts without zoneinfo only know `UTC`/`Local`), with Go's `..`/absolute/NUL name guard kept; `time.Local` → `iana-time-zone` name, falling back to chrono's fixed local offset; `local_js.go` ported as the `cfg(target_family = "wasm")` `local_time`/`browser_location` (js-sys through `Reflect`, so a missing or throwing `Intl` yields the `Date` offset); its 2 tests skipped (no wasm test runner). Both deps were already in Cargo.lock (lockfile gains only the two edges) |
| `builtin/openurl/openurl_test.go` (9), `expander_test.go` (2); `main_test.go` TestMain-only | `builtin::openurl::tests::*` (11 Go-mapped; s-1, 2026-12-29) + port-side 1 (`handler_ignores_arguments`) | ✅ Deviations: JS expander injected by the caller (`UrlExpander`, async) as in the fetch/webhook ports; tests stand in a `${env.NAME}` map expander for `js.NewJsExpander(MapEnvProvider)`; nil and typed-nil expander collapse into `None` (one test); default opener is `ruagent_platform::chatgpt::open_browser` (the `pkg/browser.Open` port, same flag/scheme guard); `RunWithTempHome` not needed |
| `builtin/git/git_test.go` (19) | `builtin::git::tests::*` (19 Go-mapped, subcase tables as loops; s-1, 2026-12-29) + port-side 2 (`option_like_inputs_are_literal`: `--output=…` revisions and `:(glob)` pathspecs stay literal; `clean_path_matches_go`) | ✅ Deviations: go-git (no git library in the workspace) → read-only `git` plumbing commands, the board/worktree convention; every call runs with `--no-pager --literal-pathspecs`, `core.fsmonitor=false`, no external diff/textconv, `GIT_OPTIONAL_LOCKS=0`, and the `GIT_DIR`-style redirect variables removed; revisions go through `rev-parse --verify --end-of-options <rev>^{commit}`; Go's path-filter rule (changed vs every parent; root when present) = `--full-history` plus dropping merges TREESAME to any parent; `show` stats vs the first parent (go-git `Commit.Stats`); blame shows the author email (go-git `Line.Author`); fixtures built with the `git` CLI at fixed dates; tests skip without `git` (Go's linked-worktree test already did); git's own error text follows `Error: ` except not-a-repository / unknown revision, which keep Go's wording |
| `builtin/think/think_test.go` (7) | `builtin::think::tests::*` (7 Go-mapped; s-1, 2026-12-29) | ✅ Deviations: `tools.ScratchpadAppender` → core `ScratchpadAppender` reached via `ToolRuntime::scratchpad()` (additive, default `None`); Go's "every runtime but NopRuntime is scoped" → `ToolRuntime::scratchpad_scoped()` defaulting to `false`, so the dispatcher `CallRuntime` (scratchpad not yet wired to `session::think_scratchpad`) keeps ephemeral thoughts instead of failing; owner identity = per-toolset `Arc<ScratchpadOwner>` (Go's nonzero-size `ToolSet` pointer); cancellation error text reads "cancelled" |
| `builtin/todo/todo_test.go` (20), `compatibility_test.go` (1) | `builtin::todo::tests::*` (20 Go-mapped; s-1, 2026-12-29) | ✅ Deviations: `todo/types` moved to core `ruagent_core::tools::todo` (re-exported from `builtin::todo`, so `TestTodoAlias` is a type-identity check); runtime reached via `ToolRuntime::todo_lists()` after `supports(Capability::TodoLists)` (additive; the runtime dispatcher offers the conversation's lists since 2026-12-30, matching each call's owner token through `TodoToolSet::list_owner` — `ThinkToolSet::scratchpad_owner` likewise — both added for the runtime); list owner = per-toolset `Arc<ListOwner>`; `ConversationListsEnabled` → `CONVERSATION_LISTS_ENABLED` (false only on wasm with the `wasm_small` feature, Go tag `docker_agent_wasm_small`); `TestTodoTool_WithStorage_NilPanics` moot (an `Arc` cannot be null) |
| `builtin/transfertask/transfertask_test.go` (5) | `builtin::transfertask::tests::*` (5; s-1, 2026-12-29) | ✅ `TestNewTaskTool` folded into the others (constructor is infallible); Instructions/StartStop asserted via `graph::as_` returning `None` |
| `builtin/shell/script_shell_test.go` (19) | `builtin::shell::script_shell::tests::*` (19 Go-mapped; s-1, 2026-12-29) + port-side 1 (`go_value_formats_like_percent_v`) | ✅ New port (`ScriptToolSet`, registered as `script` in teamloader). Deviations: `required` is a `Vec`, so Go nil-vs-empty collapses (empty omits `required`; Go's nil→all-required default only fed validation, where it cannot fail); `%v` arg formatting via `go_value`; OTel span attributes not ported; spawning tests `cfg(unix)` with the `helpers_other_test.go` commands inlined; process-env tests use `RUAGENT_`-prefixed names instead of `t.Setenv` |
| `builtin/shell/askpass_test.go` (11) | `builtin::shell::askpass::tests::*` (11 Go-mapped; s-1, 2026-12-29) + port-side 1 (`run_shell_wires_bridge_only_for_sudo`: bridge env + wrapper only for sudo commands, removed on Stop) | ✅ New port (sudo askpass bridge, wired into `run_shell`, `Stop`, and the CLI `__askpass` helper). Deviations: the helper client is synchronous std (sudo blocks on a short-lived process); tests pass socket/token to `run_askpass_client_with` instead of `t.Setenv`; with an empty toolset env (Rust "inherit host env") the bridge vars are added on top of the host env; env names keep Go's `CAGENT_ASKPASS_*` |
| `builtin/filesystem/postedit_test.go` (4) | `builtin::filesystem::postedit::tests::*` (4 Go-mapped; s-1, 2026-12-29) + port-side 1 | ✅ Fix: `run` now refuses to start once ctx is cancelled (Go `exec.CommandContext`); before, the cancel/spawn `select!` could still run the command. Deviation: `TestPostEditCommandsWithRelativeWorkingDirectory` reaches its temp dir through a cwd-relative path instead of `t.Chdir` (chdir is process-wide) |
| `builtin/filesystem/agentsignore_test.go` (10) | `builtin::filesystem::agentsignore_tests::*` (10 Go-mapped; s-1, 2026-12-29) | ✅ `shouldIgnorePath` → `should_ignore`; `makeUnreadable` root skip detected by a successful read |
| `builtin/filesystem/filesystem_paths_test.go` (25) | `builtin::filesystem::paths_tests::*` (25 Go-mapped; s-1, 2026-12-29) | ✅ Deviations: `resetHomeDir` ($HOME is process-wide under the parallel runner) → tilde cases resolve against the real home read-only; `TestDenyList_NonExistentPath` denies a missing dir via a test-unique env var instead of `~/.ssh`; env cases use `RUAGENT_FSP_*` names; `*os.Root` handle assertions reduce to entry/containment checks (no `os.Root` in std, see module docs) |
| `builtin/filesystem/filesystem_test.go` (57) | `builtin::filesystem::tests::*` (merged rows) + `builtin::filesystem::filesystem_go_tests::*` (31 more Go-mapped; s-1, 2026-12-29) | ✅ 56/57; `TestFilesystemTool_ReadFile_TildePath` not ported (would write into the real home; $HOME is process-wide). Fixes: `read_file` images now go through `chat::resize_image` with Go's fallback rules (dimension policy is final, other failures send the original when it fits), testable via `read_image_with`; `isBinaryContent` now uses `http.DetectContentType` (core `detect_content_type`, made `pub`) so PDFs etc. are skipped by search like Go. Deviations: tilde cases use the real home; `EmptyWorkingDir` resolves relative paths to absolute (lexical_abs); `Rooted*SymlinkSwap` exercise the pre-I/O re-check that replaces `*os.Root`, the list-dir variant via the handler |
| `builtin/plan/memory_test.go` (11) | `builtin::plan::tests` storage rows + 5 new (`memory_storage_describe`, `_zero_value_usable`, `_accepts_what_filesystem_accepts`, `_no_aliasing`, `_concurrent_reads_and_writes`; s-1, 2026-12-29) | ✅ 11/11. `NoAliasing` holds by construction (owned values); kept as a regression check. Encoded-size parity uses serde pretty JSON, which does not HTML-escape `<>&` as Go does (not exercised by the Go test) |
| `builtin/plan/plan_change_test.go` (11) | `builtin::plan::plan_change_tests::*` (11 Go-mapped; s-1, 2026-12-29) | ✅ 1:1 through the tool handlers; `DiscoverableThroughWrapper` uses `with_name` (Go `NewStartable`) |
| `builtin/plan/plan_unix_test.go` (6) | `builtin::plan::plan_unix_tests::*` (2 important-path tests; s-1, 2026-12-29) | ✅ Logic migrated: Go `OpenContentFile` (`O_NONBLOCK` on Unix) as `plan::open_content_file`; storage reads and `read_plan_file` now validate the opened descriptor, so a planted FIFO/device no longer hangs `get`/`list`/`upsert`/`update_plan_from_file` (before, storage used a blocking `File::open` and `read_plan_file` a stat-then-open). Left out: the device and non-blocking-regular-file rows (same code path) |
| `codemode/*_test.go` (52) | `codemode::tests::*` (10 important-path tests, ~25%; s-1, 2026-12-29) | ✅ Logic migrated: `Wrap` composite (Start/Stop/IsStarted with Partial/Total start errors, children, `code_mode` name), `run_tools_with_javascript` descriptor with TypeScript declarations (`functions.go` 1:1, `$ref`/combinators/recursive refs), direct exclusions (runtime-handled, todo, repeatable), script execution (async tools, top-level await, parallel calls, rejections, unhandled-rejection and unsettleable-promise errors, tool-call history on failure, null-argument filtering, `console.*` streams), nested runs via `ToolRuntime::run_tool` when `supports_tool_runner()` (new additive core method; dispatcher returns true). Deviations: boa on a dedicated 32 MiB-stack thread with the handler future running tool calls; cancellation stops waiting for tools but cannot interrupt a synchronous JS loop (no boa `Interrupt`); unhandled rejections tracked for tool-call promises via a `Promise` subclass (boa 0.20 never marks awaited promises handled), not for promises the script derives itself; `%v` export via `go_value`. Left out: OTel script hash/length/count attributes; wiring into the default loader (Go `teamloader/defaults` → `WithCodeMode`) is unported upstream of tools, so `LoadOptions::with_code_mode` must be given `codemode::wrap` by the host |
| `skills/mcp.go` + `builtin/skills` MCP half | `skills::mcp`, `builtin::skills` (`set_mcp_providers`, discovery, `mcp:` refs; 2 key-path tests; s-1, 2026-12-29) | ✅ Logic migrated: `McpSkillProvider`/`McpSkillSummary`, `FormatMCPSkillRef`/`ParseMCPSkillRef`, origin sanitize + dedupe, discovery with ambiguous-name fallback to the ref, `mcp:` read paths for `read_skill`/`read_skill_file` gated through `check_skill_content` with source `mcp:<origin>`, MCP branches of `tools()`/`Instructions`/`Skills`. Deviation: `instructions()` and `skills()` are sync, so they use the discovery cached by the last `tools()`/`skills_with_mcp()` call (Go discovers live with a 5 s timeout). Follow-up outside tools: `crates/mcp` must implement `McpSkillProvider` and teamloader must call `set_mcp_providers` (Go `teamloader.go:942-951`) |
| `builtin/structuredoutput/structuredoutput_test.go` (7) | `builtin::structuredoutput::structuredoutput_tests::*` (7; qw-f3, 2026-12-28). No Go `creator.go` — the runtime (agent opts/evaluation) wires the tool, not the teamloader registry, so there is no creator to register. Deviations: Go's marshal→decode→typed-unmarshal→`Resolve` compile pipeline collapses into one `jsonschema::options().build` (draft autodetected from `$schema`; `Draft::default()` = 2020-12 = Go's empty-means-2020-12); `json.Compact` textual → parse + re-serialise (key order kept via preserve_order; number literals normalise — integers byte-identical); validator error gains an `instance_path` prefix so it names the failing field like Go's; `New(nil)` → `new(None)` |
| `builtin/modelpicker/model_picker_test.go` (11) | `builtin::modelpicker::modelpicker_tests::*` (11; qw-f3, 2026-12-28) + port-side 1 (`create_tool_set_requires_models`). Registered as `model_picker` in teamloader `toolsets/creators.rs` (Go `CreatorFromToolset(modelpicker.CreateToolSet)`, toolsets.go:63). Deviations: Go `New`/`CreateToolSet` return `*ToolSet` → port returns `Arc<Self>` so the runtime can find the concrete type (Go `tools.Find[*modelpicker.ToolSet]`); `AllowedModels` → `&[String]`; `revert_model` nil Parameters → `Value::Null`; both tools are runtime-handler-only (no `handler`, `runtime_handler` set — Go `runtime/model_picker.go` dispatches); fuzzy model search already ported separately at `ruagent-runtime`'s `modelpicker.rs` (fzf `FuzzyMatchV1`) |
| `builtin/api/client/client_test.go` (11), `creator_test.go` (2), `api/api_test.go` (2) | `builtin::api::api_tests::*` (14; qw-f3, 2026-12-28; `legacy_upstream_headers` s-3, 2026-12-29) + teamloader `toolsets::creators::tests::api_creator_resolves_env_at_request_time` (1). Registered as `api` in teamloader `toolsets/creators.rs` (Go toolsets.go:49, `api.Creator`). `TestLegacyUpstreamHeaders` → `legacy_upstream_headers` (both subcases: `New` with `ApiOptions::header_resolver = upstream_header_resolver()`, Go `api.New`; `Creator` via `create_tool_set`, which — like Go `api.CreateToolSet` — always installs `ruagent_platform::upstream::resolve_headers`, the engine-less `${headers.X}` variant). Go `WithHeaderResolver` → `ApiOptions::header_resolver`. Deviations: Go's sync `Expander` → async `ApiExpander` (async env lookups); `httptest` → `wiremock`; Go's unexported `callTool` seam → public `Tool.Handler` path; Go's `Creator` factory-ordering assertion unobservable (ready expander injected, declaration validated first anyway); SSRF: IP-literal guard before send + `SsrfResolver` for hostnames (an IP-literal *redirect target* is the one path Go's dial control catches and reqwest would not); `limitOutput` byte-slice → lossy (no split rune); empty `output_schema` map → default string schema (Go nil-vs-empty distinction collapses); `url` crate stricter than Go's `url.Parse` |
| `builtin/internal/processgroup/group_test.go` (2), `group_windows_test.go` (2) | `builtin::internal::processgroup::group_test::{test_reap_spawned_child, test_reap_spawned_child_handles_already_exited}` (2, `cfg(unix)` like Go's `runtime.GOOS` skip). `TestReleaseKeepsWindowsJobMemberAlive` / `TestRepeatedCleanupPreservesRecycledWindowsHandle` **skipped**: Windows-only, no Windows runner (job objects ported on target-only `windows-sys` 0.59 in i-tools, superseding the 2026-12-29 stub decision; termination closes the job, then `taskkill /T /F` instead of Go `proc.Kill`) |
| `builtin/file/file_test.go` (1) | `builtin::file::file_tests::toolset_tools` (1; qw-f3, 2026-12-28). Registered as `file` in teamloader `toolsets/creators.rs` (Go toolsets.go, `file.Creator`). Deviations: Go's `tools.As[*filesystem.ToolSet]` re-assertion unobservable (port holds the concrete `Arc<FilesystemToolSet>`; the "unexpected type" row cannot occur); `assert.Same` → `Arc::ptr_eq` on the boxed trait objects; `t.TempDir()` → `tempfile` |
| `builtin/openapi/openapi_test.go` (34), `limit_test.go` (4), `expander_test.go` (2); `main_test.go` TestMain-only | `builtin::openapi::openapi_tests::*` (44; qw-f3, 2026-12-28) + teamloader `toolsets::creators::tests::openapi_creator_yields_tools_and_resolves_env_at_request_time` (1). Registered as `openapi` in teamloader `toolsets/creators.rs` (Go toolsets.go:65, `openapi.Creator`). Go's two subtest-heavy tests split into five functions (`RefSiblingVersionAndObjectRules` → 3, `LongRefChainMemoryAndBudget` → 2) + port-side 1 (`parse_openapi_spec_rejects_swagger2_via_toolset`). Deviations (full list in `mod.rs` module docs): `httptest` → `wiremock`; `t.TempDir()` → `tempfile`; Go nil params → `HashMap::new`; Go's `yaml.MapSlice` slice-header sharing makes the `mergedPairs` cache a DAG (29-level pure-ref diamond = O(levels)), owned `serde_yaml::Value` materializes a tree (2^28 nodes), so each merge result is capped at `MERGE_MATERIALIZE_BUDGET` (16,384) nodes; `big.Rat` enum-intersection keys → shortest round-trip decimal (`-0.0` → `"0"`, NaN/Inf → Null); duplicate YAML keys collapse at first position (serde_yaml) vs Go keeping both (untested); `url.URL.Host` keeps an explicit port in the no-`servers` base-URL fallback; Go sync `headerExpander` → async `HeaderExpander` (both `expand`/`expand_map`; Go declares only `ExpandMap`); nil-expander/nil-headers panic semantics via `Option`+`BTreeMap`; `upstream.ResolveHeaders` legacy `${headers.X}` skipped (same as api slice); SSRF IP-literal guard + `SsrfResolver` (IP-literal redirect target is the one gap vs Go's dial control); Go `json.Marshal` body-key sort → `preserve_order` insertion order; Go `%v` float rendering (`1e+21`) → Rust shortest form (`1e21`), `null` → `<nil>`; timeout test uses a bare `TcpListener` (wiremock cannot hang) |
| `builtin/sessioncontext/sessioncontext_test.go` (10) | `builtin::sessioncontext::tests::*` (10; s-2, 2026-12-29) + port-side 1 (`test_render_transcript_tool_result_and_unnamed_call`: tool-result heading, unnamed/argument-less call, empty transcript). Metadata stub: both tools carry `runtime_handler` and no `handler` (Go `pkg/runtime/sessioncontext_handlers.go`). Deviations: Go's zero `time.Time` header → `Option<DateTime<FixedOffset>>` (`None` omits `Created:`); `RenderTranscript(maxChars <= 0)` → `usize` with `0` selecting `DEFAULT_MAX_CHARS`; budgets count bytes like Go's `len` |
| `builtin/deferred/deferred_test.go` (8) | `builtin::deferred::tests::*` (8; s-2, 2026-12-29) + port-side 1 (`test_deferred_toolset_handlers_and_capabilities`: registered handlers reach the shared state; `Named`/`Instructable`/`Catalog` provided). teamloader's `DeferredToolSet` trait (`add_source`/`has_sources`) maps 1:1 onto the inherent methods; the registry wiring stays teamloader's. Deviations: Go's random map iteration before the stable score sort → name order (equal scores deterministic); activated tools kept in activation order (Go map order); OTel span attributes → `tracing::debug!` with the same keys; `wg.Go` concurrency test → 16 `tokio::spawn`s on a 4-worker runtime; source snapshots addressed by index (sources are append-only) so no lock spans the `tools()` await |
| builtin/** | — | ⏳ W3–W5 |

## `pkg/tools/a2a` → `crates/tools/src/a2a/`

`a2a.go` → `toolset.rs`, `card.go` → `card.rs`, `carderror.go` → `carderror.rs`,
`creator.go` → `ruagent_teamloader::toolsets::creators::a2a_creator` (registered as `a2a`).
The a2a-go v2 client surface it drives (agent-card resolver, client factory transport
selection — newest protocol version first, card order on ties — and the JSON-RPC
`SendStreamingMessage` (1.0) / `message/stream` (0.3) SSE transports) → `client.rs`.
`ruagent-a2a` holds the full protocol types but depends on `ruagent-tools`, so they
cannot be reused here.

Tests (22 Go funcs → 25 Rust; subtests split where Go's run independent servers):
`a2a_tests.rs` (3), `backoff_tests.rs` (3), `carderror_tests.rs` (5 → 7: the three
`NoStatusNoStatusError` subtests are separate fns), `compat_tests.rs` (6),
`expander_tests.rs` (2 → 3: the nil-expander panic is its own `should_panic` fn; Go's
nil and typed-nil cases are one Rust default), `streaming_sender_tests.rs` (2),
`v1_server_tests.rs` (1). The a2a-go servers Go's tests run are wiremock fakes
(`testserver.rs`) that answer only the right JSON-RPC method on the right path, so a
client on the wrong version or endpoint fails.

Deviations: the JavaScript header expander is injected (teamloader adapts `EnvExpander`,
as for openapi); `HeaderExpander::expand_map` takes `Option` so the nil expander can
tell Go's nil map from an empty one; headers go to the selected interface's requests
(Go scopes by origin; that is the only origin the transport posts to); Go's test
assertion that the handler passes its own `ctx` through has no identity check in Rust.
