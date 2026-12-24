# crates/tools — port plan & ledger

Owner: `ru-tools`. Ports docker-agent `pkg/tools` (except `mcp/`, `a2a/`, and
`lifecycle/` which ru-mcp writes into `crates/tools/src/lifecycle/`),
`pkg/tools/builtin/**`, `pkg/permissions`, `pkg/toolapproval`.

Scale: ~63k Go LOC, ~1237 top-level `Test*` funcs in scope (≈1160 excluding
lifecycle). Ported in waves; each wave must be green (test + clippy + fmt)
before the next.

## Module map (Go → Rust)

| Go | Rust module | Wave |
|---|---|---|
| `tools/tools.go` (NewHandler, UnmarshalToolArguments, ResultJSON) | `tools::handler` | 1 |
| `github.com/docker/aijson` (vendored dep) | `tools::aijson` | 1 |
| `tools/schema.go`, `schema_order.go`, `tool_json.go` | `tools::schema` | 1 |
| `tools/description.go` | `tools::description` | 1 |
| `tools/deferrals.go` | `tools::deferrals` | 1 |
| `tools/catalog.go` | `tools::catalog` | 1 (fn) / 2 (trait) |
| `tools/result_meta.go` | `tools::result_meta` | 1 |
| `tools/interactive.go`, `elicitation.go` | `tools::interactive`, `tools::elicitation` | 1 |
| `tools/startable_backoff.go` | `tools::startable::backoff` | 1 |
| `tools/capabilities.go` (Subscribers, ChangeSubscribers) | `tools::capabilities` | 1 (registry) / 2 (traits) |
| `tools/workingdir`, `tools/toolsetpath` | `tools::workingdir`, `tools::toolsetpath` | 1 |
| `pkg/toolapproval` | `tools::toolapproval` | 1 |
| `pkg/permissions` | `tools::permissions` | 1 |
| `pkg/safety` (subset: IsCommandTool, CommandArg, ContainsShellMetacharacter) | `tools::support::safety` | 1 |
| `pkg/fsx` agentsignore (subset) | `tools::support::fsx` | 1 |
| `pkg/path` (ExpandPath, ValidatePathInDirectory) | `tools::support::path` | 1 |
| `tools/graph.go`, `named.go`, `merge.go`, `status.go`, `displaynames.go` | `tools::graph`, `tools::named`, … | 2 |
| `tools/startable.go`, `runnable.go`, `start_coordinator.go`, `disposal.go` | `tools::startable`, `tools::start_coordinator`, `tools::disposal` | 2 |
| `tools/handler_scope.go` | `tools::handler_scope` | 2 |
| `tools/toon` (+ `github.com/alpkeskin/gotoon` encoder) | `tools::toon` | 2 |
| `tools/codemode` (goja JS) | `tools::codemode` | 5 (needs JS engine decision) |
| builtin think, todo, memory, userprompt, transfertask, handoff, calculator, datetime, random, environment, file, structuredoutput, modelpicker, sessioncontext | `tools::builtin::<name>` | 3 |
| builtin filesystem, shell (+script_shell, askpass, processgroup), fetch, git, backgroundjobs, tasks, scheduler, webhook, openurl, openapi, api | `tools::builtin::<name>` | 4 |
| builtin lsp, mcpcatalog, rag, skills, plan, agent, deferred | `tools::builtin::<name>` | 5 (cross-crate deps) |

`pkg/safety`, `pkg/fsx`, `pkg/path` have no owner yet; only the subsets
permissions/filesystem need are ported under `tools::support` and should move
to their owning crate once one exists.

## Patterns and their Rust mapping

| Go pattern | Rust mapping |
|---|---|
| `ToolSet` interface + optional interfaces checked with type assertion (`Startable`, `Runnable`, `Restartable`, `StartReporter`, `Statable`, `Named`, `Instructable`, `Describer`, `Kinder`, `Catalog`, `ChangeSubscriber`, `Elicitable`, `OAuthCapable`, `Mergeable`) | Separate small traits in `tools::capabilities`; discovery via the proposed core hook `ToolSet::provide(self: Arc<Self>, TypeId) -> Option<Box<dyn Any>>` returning `Arc<dyn Cap>` (safe, object-safe, works across crates). |
| `Unwrapper` + `As[T]` walking decorator chains | `ToolSet::unwrap_toolset() -> Option<Arc<dyn ToolSet>>`; `tools::graph::as_cap::<dyn Cap>(&ts)` loops provide → unwrap. |
| `Composite` + `Walk`/`Find`/`FindAll` | `ToolSet::children()`; dedupe by `Arc::as_ptr` address (Go dedupes comparable pointers). |
| Decorators embedding `tools.ToolSet` (namedToolSet, toonTools, StartableToolSet, filters) | Wrapper structs holding `Arc<dyn ToolSet>` and implementing `ToolSet` + `unwrap_toolset`. |
| Functional options (`StartableOption`, `WithStartRetryJitter`, `WithStartRetryClock`) | `StartableOpts` builder with `with_start_retry_jitter`, `with_start_retry_clock`. |
| `context.Context` cancellation + values (handler scope, `WithoutInteractivePrompts`) | Proposed `core::Context` (CancellationToken + typed values). |
| `lifecycleMutex` (chan-based, `LockContext`, `TryLock`) | `tokio::sync::Mutex` (`lock`, `try_lock`, `select!` on cancel for LockContext). |
| `NewHandler[T]` generic handler + aijson repair | `handler::new_handler::<T, F>(schema, f)`: aijson repair driven by the tool's JSON schema instead of reflection. |
| `jsonschema.For[T]` reflection | Hand-written `serde_json::json!` schemas matching jsonschema-go output (golden-checked against Go dumps where possible). |
| Sentinel errors (`ErrRecallNotSupported`, …), typed errors (`PartialStartError`, `AuthorizationRequiredError`) | `thiserror` enums/structs with identical `Display` text; `is_*` helpers walk `std::error::Error::source`. |
| `slog` structured logging | `tracing` events with same names (`tool_input_repaired`). |

## Deviations

1. **Schema property order**: Go stores declaration order under
   `x-docker-agent-property-order` and re-emits it on marshal. Rust keeps a
   Map that preserves insertion order (`serde_json` `preserve_order`), so the order
   key is never produced. `schema_property_names` still honours the key when it
   arrives from a Go peer. Cross-crate effect: enabling `preserve_order` turns
   every `serde_json::Map` in the workspace into an insertion-ordered map (the
   coordinator has been told).
2. **aijson without reflection**: repairs are driven by the destination's JSON
   schema (`type: array` + scalar `items`, primitive `type`) rather than by Go
   reflection. Same four repairs, same order, same "return the original error"
   rule.
3. **toolapproval::resume_request** returns a local `ResumeDecision` enum:
   `crates/runtime` depends on tools, so tools can't name `runtime::ResumeRequest`.
   The runtime maps it 1:1.
4. **Permissions glob regex**: the Go `regexp` (RE2) is replaced by the `regex`
   crate, which has the same syntax for the constructs emitted.

## Blocking core proposal (sent to coordinator)

`ToolSet::provide/unwrap_toolset/children`, removal of default start/stop
(Startable becomes a capability), `core::Context`, ctx-taking `ToolHandler`,
`ToolRuntime` additions (check_skill_content, confirm_and_run, supports), and
the `-` (skipped) Tool fields (`delegation`, `allow_repeated_calls`, `deferred`,
`in_catalog`, `search_only`, `add_description_parameter`, …). Waves 2+ wait on it.

## Test ledger

Status: ✅ ported · 🟡 adapted · ⏭ skipped (reason) · ⏳ pending wave.

### Wave 1

| Go test | Rust test | Status |
|---|---|---|
| aijson `*_test.go` (all) | `aijson::tests::*` | see module |
| `schema_test.go` (12) | `schema::tests::*` | see module |
| `schema_order_test.go` (2) | `schema::tests::ordered_*` | 🟡 order via preserve_order |
| `description_test.go` (4) | `description::tests::*` | see module |
| `deferrals_test.go` (6) | `deferrals::tests::*` | see module |
| `catalog_test.go` (1) | `catalog::tests::*` | see module |
| `result_meta_test.go` (1) | `result_meta::tests::*` | see module |
| `startable_backoff_test.go` compute/retryable cases | `startable::backoff::tests::*` | see module (gate cases ⏳ W2) |
| `interactive_test.go` (1) | `interactive::tests::*` | see module |
| `capabilities_test.go` Subscribers cases | `capabilities::tests::*` | see module |
| `workingdir_test.go` (2) | `workingdir::tests::*` | see module |
| `toolapproval_test.go` (3) | `toolapproval::tests::*` | see module |
| `permissions/*_test.go` (31) | `permissions::tests::*` | see module |

The per-module status is filled in as each module lands (exact names in the
"Rust test" column of the module's section below).
