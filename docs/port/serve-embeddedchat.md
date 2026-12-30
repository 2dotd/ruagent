LOGIC: 18/18 = 100% (pkg/embeddedchat)
# Port: `crates/serve/src/embeddedchat` — headless chat wrapper (owner: qw-f4)

Ports docker-agent `pkg/embeddedchat` (`embeddedchat.go` + its three test
files) into `crates/serve/src/embeddedchat/`. Sources (read-only):
`../docker-agent/pkg/embeddedchat/`. Companion ledgers: `docs/port/serve-mcp.md`
(bearer primitive switched to `ruagent_support::httpsec` there — embeddedchat
itself uses no httpsec), `docs/port/runtime.md` (the `Runtime`/`Event` surface
this wrapper drives).

## 1. Go structure → Rust modules

| Go | Rust | Status |
|---|---|---|
| `embeddedchat.go` (`Config`, `New`, sentinel errors, `Session`, `WelcomeMessage`, `Runtime`, `Conversation`, `Send`, `Confirm`, `RespondToElicitation`, `Restart`, `Close`, `start`, `forwardEvents`, `emit`, `TranslateRuntimeEvent`, `Event`, `ToolActivity`, `eventBufferSize`, `resetConversationLocked`, `cancelActiveLocked`) | `embeddedchat::embeddedchat` | ported |
| `embeddedchat.go` `runtimeRunner` (the runtime subset the wrapper needs) | `embeddedchat::RuntimeRunner` seam trait (4 methods: `run_stream`/`resume`/`resume_elicitation`/`close`); `impl RuntimeRunner for LocalRuntime` by delegation to the `Runtime` trait (the delegation maps `ruagent_core::Error` → `anyhow::Error` at the boundary — the seam speaks one error channel) | ported (seam) |
| `embeddedchat.go` MCPApps methods (`ReadMCPApp`, `CallMCPAppTool`) + `Config.MCPApps` → `dagentruntime.WithMCPApps()` + `Restart`'s `ForgetMCPApps` assertion | — | ⏳ seam: the Rust runtime has no MCPApps surface (no `ReadMCPApp`/`CallMCPAppTool`/`ForgetMCPApps`, no MCPApp events from a real run). `Config::mcp_apps` returns an explicit pending error instead of silently ignoring (§4 E5) |
| `embeddedchat/defaults` (`Opts()` — full toolset + provider registries) | — | ⏳ blocked on the teamloader wave (sqlite-backed toolsets) |
| teamloader `LoadWithConfig` path (`AgentSource` + `LoadOpts` + `ToolsetRegistry` + model-switcher wiring) | `embeddedchat::AgentSource`/`LoadOpt`/`ToolsetRegistry` marker shapes + pending "teamloader LoadWithConfig is not ported yet" error after the `RegistriesRequired` guard | seam (guards ported 1:1; the load itself is the ru-teamloader wave) |
| `embeddedchat_test.go` (25 funcs) | `embeddedchat::embeddedchat_tests` | ported 25/25 (see §6) |
| `embeddedchat_defaults_test.go` (`TestNewLoadsAgentAndWelcomeMessage`) | `new_loads_agent_and_welcome_message` | ⏳ `#[ignore]` stub (defaults.Opts() blocked) |
| `mcp_apps_test.go` (`TestMCPApps`) | `mcp_apps` | ⏳ `#[ignore]` stub (runtime MCPApps surface missing) |
| `main_test.go` | — | TestMain only; nothing to port |

## 2. Event shape

- Go `Event{Text, Tool, Err, Done, Elicitation, App, AppResult, RuntimeEvent}` →
  Rust `Event{text, tool, err: Option<anyhow::Error>, done, elicitation, app,
  app_result, runtime_event}` with `#[derive(Default)]` — faithful to Go's
  zero `Event{}` whose interface slots are nil (`Option` mirrors that; the
  helper `Event::from_runtime` fills only `runtime_event`).
- Go's typed slots (`*ElicitationRequestEvent`, `*MCPAppEvent`,
  `*MCPAppResultEvent`) hold `RuntimeEvent` in Rust: the runtime crate's
  events are enum variants, not per-event structs (§4 E1).
- `ToolActivity` fields map 1:1 (`call`, `def`, `output`, `finished`,
  `is_error`, `response`, `result`, `needs_confirmation`).
- `translate_runtime_event(event) -> (Event, bool)`: second element is Go's
  `ok` (false = nothing for UIs). Covers `McpApp`/`McpAppResult` →
  `app`/`app_result`, `AgentChoice` (empty content → not ok), `ToolCall`,
  `ToolCallOutput` (empty output → not ok), `ToolCallResponse` (finished +
  `is_error` from `result`); everything else → not ok.
- Sentinel errors: `Error` enum (thiserror, 5 variants) with **verbatim** Go
  messages; travels as `anyhow::Error`, tests downcast via
  `err.downcast_ref::<Error>()` (Go: `errors.Is`).
- `eventBufferSize`: 0 → `DEFAULT_EVENT_BUFFER` (32), else the configured
  capacity; the returned channel is bounded by it.
- `forward_events` semantics preserved exactly: error event suppresses later
  projected events (one err, then drain-until-stop, no Done); cancelled runs
  keep draining but deliver nothing; elicitation auto-decline when not
  forwarded (or after error/cancel); max-iterations → `reject("")`; clean
  stream → final `done` event; confirmation reject reason `"The run was
  aborted."` verbatim.

## 3. Patterns

| Go | Rust |
|---|---|
| `context.Context` / `context.WithCancel` per run | `Context::child()` (linked cancellation like `WithCancel`) + the public `cancel: CancellationToken` token |
| `<-chan Event` + `go s.forwardEvents(...)` | `tokio::sync::mpsc` channel + `tokio::spawn`ed forwarder task |
| `runtimeRunner` interface (tests fake it) | `RuntimeRunner` trait; `FakeRuntime` in tests records run ctxs/resumes/elicitations/close exactly like Go's `fakeRuntime` |
| `session.Opt` (`func(*Session)`) | `SessionOpt = Arc<dyn Fn(&mut RuntimeSession) + Send + Sync>`; helpers `with_working_dir`, `with_safety_policy` (the latter syncs `tools_approved = policy == Autonomous`, mirroring `session.go:1793`) |
| `dagentruntime.Opt` | `RuntimeOpt = Arc<dyn Fn(&mut LocalRuntimeBuilder) + Send + Sync>`; embedder opts applied last (Go appends `cfg.RuntimeOptions` after the standard ones) |
| `synctest.Test` (fake clock, deterministic) | `#[tokio::test(start_paused = true)]` (13 of 25 Go tests use synctest) |
| `require.Same` (pointers) | `Arc::ptr_eq` for sessions; discriminant+payload match for events (Rust clones values) |
| `t.TempDir()` | `tempfile::tempdir()` (`paths::clean` is lexical — no `/var`→`/private/var` surprise on macOS) |
| `session.CaptureLocalWorkingDir` | reuses `crate::mcp::server::capture_local_working_dir` (made `pub(crate)`) |
| workspace root captured once at `New` | `Session::working_dir` set in `new`; `reset_conversation_inner` applies it first so embedder `with_working_dir` still wins (Go's ordering comment preserved) |
| welcome read off the team | read via `team.default_agent()` **before** `LocalRuntime::builder(team)` consumes the team (`Team: Clone`) |
| `&Session{...}` literals in same-package tests | `#[cfg(test)]` constructors `for_test(rt)` / `empty_for_test()` (Go `newTestSession` / zero `Session{}`) |
| `mu sync.Mutex` held across the run launch | `start()` holds `inner` across `run` but passes `(run_ctx, rt, sess)` snapshots into the closure — avoids re-locking the non-reentrant `std::sync::Mutex` from the launched path; `inner: Arc<Mutex<Inner>>` is shared with the forwarder task |
| `activeCancel` kept set after cancel until the forwarder's cleanup | `Inner.active_cancel: Option<Context>`; `restart`/`close` cancel but never nil it; forwarder cleanup nils it only `if active_run == run_id` (a newer run that took over is not clobbered) |

## 4. Deviations

- **E1 — typed event slots**: Go's `Event.Elicitation/App/AppResult` are
  concrete `*runtime.ElicitationRequestEvent`/`*MCPAppEvent`/
  `*MCPAppResultEvent`; the Rust runtime is a single `Event` enum, so the
  slots hold `RuntimeEvent`. Tests assert discriminant+payload instead of
  pointer identity (`require.Same`).
- **E2 — `Runtime()` type assertion**: Go type-asserts `s.rt` to the full
  `runtime.Runtime` (Go's fake fails the assertion → nil). Rust mirrors with
  `Inner.rt_full: Option<Arc<dyn Runtime>>`, populated only by `new`;
  `for_test` leaves it `None` like the Go fake.
- **E3 — elicitation event fields**: Go's `ElicitationRequestEvent` carries
  `SessionID` + `Meta`; the Rust runtime variant has neither (agent name lives
  in the flattened `AgentContext`). The wrapper only reads `elicitation_id`,
  so behaviour is unchanged.
- **E4 — `synctest.Wait()`**: no Rust counterpart. Every Go assertion behind a
  `Wait()` is on state set synchronously by `Close`/`Restart` (the cancel
  fires before those calls return), so the Rust tests assert directly; the
  forwarder task is blocked on the channel in both worlds.
- **E5 — `Config.MCPApps`**: Go appends `dagentruntime.WithMCPApps()`; the
  Rust runtime has no MCPApps surface, so `new` returns an explicit pending
  error (`"embeddedchat: MCP Apps are not available yet (runtime MCPApps
  surface pending)"`) rather than silently ignoring the request. Ordering
  note: Go surfaces load errors (e.g. `ErrRegistriesRequired`) before runtime
  construction; the Rust pending error is checked before the `AgentSource`
  load path, so `AgentSource + empty LoadOpts + MCPApps` reports the MCPApps
  error in Rust vs `RegistriesRequired` in Go. Unobservable until the seam
  lands; recorded for the eventual merge.
- **E6 — `AgentSource` path**: guards ported 1:1 (`AgentSourceRequired`,
  `RegistriesRequired` incl. the ToolsetRegistry-append step); the actual
  `teamloader.LoadWithConfig` + model-switcher wiring (`WithModelSwitcherConfig`,
  warmed `ModelsDevStore`) is a pending error wrapped like Go's
  `"embeddedchat: load agent: %w"` shape.
- **E7 — option marker types**: `LoadOpt` / `ToolsetRegistry` are unit
  placeholders keeping `Config`'s shape until the teamloader option surface
  lands.
- **E8 — safety policy normalization**: Go's `WithSafetyPolicy` early-returns
  on `policy == ""` (normalize); Rust `SafetyPolicy` is a closed enum
  (Legacy/Strict/Balanced/Restricted/Autonomous) with no empty string, so
  `with_safety_policy` always sets + syncs.
- **E9 — `Tool` equality**: Rust `Tool` has no `PartialEq` (owns
  `Arc<dyn ToolHandler>`); `translate_runtime_event` tests compare
  identifying fields (`def.name`, `call.id`) where Go compares reflectively.
  `ToolCall` does derive `PartialEq` → direct `assert_eq!`.
- **E10 — runtime builder gaps**: Go's `New` always appends
  `WithWorkingDir(runConfig.WorkingDir)` + `WithSessionStore(...)` +
  `WithModelsDevFallback(...)`. Rust: session store via
  `LocalRuntimeBuilder::with_session_store`; **no** builder counterparts yet
  for working-dir/models-dev-fallback (seam rows §5). The runtime's working
  dir is not currently consulted by `LocalRuntime` for session provenance —
  the captured root lives on each conversation session (`working_dir`), which
  is what the Go tests assert.
- **E11 — `ForgetMCPApps`**: Go `Restart` type-asserts
  `*dagentruntime.LocalRuntime` and forgets MCP apps; skipped with the MCPApps
  seam (code comment at the call site).
- **E12 — fake channel semantics**: Go's `fakeRuntime` reuses one buffered
  channel and closes it in place (a later `RunStream` returns the closed
  channel). Rust `FakeRuntime` creates a fresh unbounded channel per run and
  tracks closed-ness with `tx: None` — a run started after `close_events`
  gets a pre-closed receiver. Wrapper-observable behaviour is identical
  (stream end → done/suppression rules); only the fake's internals differ.

## 5. Seams / pending

| Seam | Pending on | Notes |
|---|---|---|
| `teamloader.LoadWithConfig` (AgentSource path) | ru-teamloader wave | `RegistriesRequired` guard + ToolsetRegistry-append ported; load returns the pending error |
| `embeddedchat/defaults` registries (`Opts()`) | same wave | sqlite-backed toolsets; blocks `TestNewLoadsAgentAndWelcomeMessage` |
| Runtime MCPApps surface (`WithMCPApps`, `ReadMCPApp`, `CallMCPAppTool`, `ForgetMCPApps`, real `McpApp`/`McpAppResult` emission) | runtime MCPApps wave | `Config::mcp_apps` → pending error; `Event::app`/`app_result` slots project the variants but a real run never emits them yet; blocks `TestMCPApps` |
| `LocalRuntimeBuilder::with_working_dir` / models-dev fallback / model-switcher | runtime builder wave | Go `New` appends all three; only the session store has a builder method today |
| `LoadOpt` / `ToolsetRegistry` markers | teamloader wave | shape-preserving unit placeholders |

## 6. Test ledger (gate rule: every Go `func Test` + table subcase listed 1:1)

Go inventory: `embeddedchat_test.go` 25 funcs, `embeddedchat_defaults_test.go`
1, `mcp_apps_test.go` 1, `main_test.go` TestMain only → **27 funcs / 27 leaf
cases** (no `t.Run` table subcases — verified; the only grep hits are
`event.RuntimeEvent` false positives). **25 funcs / 25 leaf cases ported**,
2 funcs ⏳ blocked.

13 of the 25 use Go `synctest.Test` → `#[tokio::test(start_paused = true)]`
(marked *(pt)* below).

### `embeddedchat_test.go` → `embeddedchat::embeddedchat_tests`

| Go test | Rust test | Status |
|---|---|---|
| TestNewRequiresAgentSource | `new_requires_agent_source` | ✅ |
| TestNewRequiresRegistriesForAgentSource | `new_requires_registries_for_agent_source` | ✅ |
| TestNewFromCodeBuiltTeam | `new_from_code_built_team` (code-built team + `FakeProvider::failing("test/stub-model", "stub provider cannot complete")` = Go `stubProvider`) | ✅ |
| TestConversationsCarryWorkspaceProvenance | `conversations_carry_workspace_provenance` | ✅ |
| TestSessionOptionsOverrideCapturedWorkingDir | `session_options_override_captured_working_dir` | ✅ |
| TestNonLocalSkipsWorkspaceCapture | `non_local_skips_workspace_capture` | ✅ |
| TestNonLocalKeepsSessionOptionsWorkingDir | `non_local_keeps_session_options_working_dir` | ✅ |
| TestInitialSessionResumesConversation | `initial_session_resumes_conversation` (`Arc::ptr_eq` for Go `require.Same`/`NotSame`) | ✅ |
| TestTranslateRuntimeEvent | `translate_runtime_event` (4 cases: AgentChoice, ToolCall, ToolCallResponse, empty AgentChoice → not ok; E9 field-compare note) | ✅ |
| TestSessionSendStreamsEventsAndDone | `session_send_streams_events_and_done` *(pt)* | ✅ |
| TestSessionSendSurfacesConfirmationAndConfirmResumesRuntime | `session_send_surfaces_confirmation_and_confirm_resumes_runtime` *(pt)* (`ResumeType::ApproveTool` + `tool_name`) | ✅ |
| TestSessionSendHandlesRuntimeErrorWithoutDone | `session_send_handles_runtime_error_without_done` *(pt)* | ✅ |
| TestSessionSendDeclinesElicitationAndRejectsMaxIterations | `session_send_declines_elicitation_and_rejects_max_iterations` *(pt)* (auto-decline records `content: None` = Go nil) | ✅ |
| TestSessionForwardsElicitationAndRespondResumesRuntime | `session_forwards_elicitation_and_respond_resumes_runtime` *(pt)* (E1 payload match for `require.Same`) | ✅ |
| TestRespondToElicitationSurfacesRuntimeError | `respond_to_elicitation_surfaces_runtime_error` | ✅ |
| TestRespondToElicitationRequiresRuntime | `respond_to_elicitation_requires_runtime` (`empty_for_test` = Go `&Session{}`) | ✅ |
| TestSessionDeclinesForwardedElicitationAfterError | `session_declines_forwarded_elicitation_after_error` *(pt)* | ✅ |
| TestSessionDoesNotForwardElicitationAfterCancel | `session_does_not_forward_elicitation_after_cancel` *(pt)* (parent cancel cascades via `child_token`) | ✅ |
| TestSessionForwardAllEventsDeliversUnprojectedEvents | `session_forward_all_events_delivers_unprojected_events` *(pt)* (raw-event slot assertions per E1) | ✅ |
| TestSessionDropsUnprojectedEventsByDefault | `session_drops_unprojected_events_by_default` *(pt)* | ✅ |
| TestSessionSendRejectsConcurrentRun | `session_send_rejects_concurrent_run` *(pt)* | ✅ |
| TestSessionRejectsOperationsAfterClose | `session_rejects_operations_after_close` (send/restart/confirm/respond all `Error::Closed`) | ✅ |
| TestSessionCloseCancelsActiveRunAndClosesRuntime | `session_close_cancels_active_run_and_closes_runtime` *(pt)* (E4: synchronous cancel asserted directly) | ✅ |
| TestSessionRestartKeepsRunActiveUntilRuntimeStops | `session_restart_keeps_run_active_until_runtime_stops` *(pt)* (RunActive until the forwarder cleanup nils `active_cancel`; post-close run gets a pre-closed stream → immediate Done, E12) | ✅ |
| TestSessionRestartCancelsRunAndReplacesConversation | `session_restart_cancels_run_and_replaces_conversation` *(pt)* (`Arc::ptr_eq` replacement + fresh messages + cancelled run ctx) | ✅ |

### Blocked (⏳ seams above)

| Go test | Rust test | Status |
|---|---|---|
| TestNewLoadsAgentAndWelcomeMessage (`embeddedchat_defaults_test.go`) | `new_loads_agent_and_welcome_message` | ⏳ `#[ignore = "teamloader LoadWithConfig + defaults.Opts() registries not ported"]` — Go loads an agent YAML bytes source and asserts the welcome message + non-nil runtime/conversation |
| TestMCPApps (`mcp_apps_test.go`) | `mcp_apps` | ⏳ `#[ignore = "runtime MCPApps surface not ported"]` — Go drives a streamable-HTTP MCP board server through app events, confirmations and `CallMCPAppTool` |

### Other

| Go | Rust | Status |
|---|---|---|
| `main_test.go` TestMain | — | setup only |

## 7. Testdata

None — the Go tests build everything in code (`newCodeBuiltTeam`, bytes
sources, fakes); no `testdata/` files are referenced.
