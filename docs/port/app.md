# Port ledger: `pkg/app` → `crates/app`

Owner agent: `qw-a2`. Source of truth: `../docker-agent/pkg/app/**` (read-only).
Validation gate: `cargo test -p ruagent-app` + `cargo clippy -p ruagent-app --all-targets` (never `--workspace`).

## Module map

| Go source | Rust module | Status |
|---|---|---|
| `app.go` (App, New, opts, Start, send/subscribe/fanout/throttle, Run/Retry/RunWithMessage, forwardRunStreamEvents, NewSession/ReplaceSession, reEmitStartupInfo/pumpToEvents, RunBangCommand, Steer/FollowUp queueing, TogglePause, ResumeElicitation, permissions, attached files, compact, title flow, transcript/export hooks) | `src/app.rs` | **run core landed** (2026-12-26): `App` struct, `new`/`start`/`send_event`/`subscribe_with`/`subscribe_reliable`, `Channel` bus (cap 128), throttle (50ms)+`merge_events`+fan-out threads, `retire_events`, `begin_operation`/`is_current_operation`, `startup_input`, `Opt` enum (FirstMessage/FirstMessageAttachment/ExitAfterFirstResponse/QueuedMessages/ReadOnly/**StreamGuard**). **`replace_session` landed** (retire + session swap via `RwLock` + first-message clear via `Mutex`; `apply_session_model_overrides`/`re_emit_startup_info` PENDING). **`run`/`retry`/`run_with_message` + `forward_run_stream_events` + `synthesize_stream_stopped` + `acquire_stream_guard` landed** (#4136/#3584/#3590; attachments PENDING #6, recall PENDING #9, title-flow calls skipped — `titleGen` nil in Go too, mirrored-elicitation skip PENDING #2). **Slice-3b landed (2026-12-26)**: `start` now wires the `OnElicitationRequest` sink (Go's raw-ctx fallback path — `OnElicitationRequestWithContext` still PENDING #2; stale comment about the trait lacking the hook removed) + `resume_elicitation` (Go `ResumeElicitation`, variadic id → `Option<&str>`). Remaining: queues/title/bang/permissions/compact/NewSession slices |
| `app_test.go` (`mockRuntime`) | `src/mock.rs` | ported (frozen-trait surface only; skills/MCP/thinking/model-catalog methods absent — PENDING #2). **RunStream behaviour configurable** (2026-12-26): `Closed` (Go `mockRuntime`) / `Scripted` (Go `scriptedStreamMockRuntime`, with `cancel_after_script`) / `Blocking` (Go `blockingRunStreamRuntime`) — Go's separate mock types collapse into one mock (DEVIATIONS); `retryMockRuntime`'s script is ordinary `Scripted` test data. **Slice-3b**: handler capture for `backgroundEventMockRuntime.handler` / `elicitationRequestMockRuntime.handler` (`background_handler`/`elicitation_handler` accessors, trait hooks overridden) + `Holding` RunStream behavior (Go `sessionCaptureRuntime`: captures the session, holds until release) via `MockRuntime::holding` |
| `app.go` (`WithStreamGuard` opt, `acquireStreamGuard`) | `src/stream_guard.rs` + `src/app.rs` | ported (lock/unlock redesign — see DEVIATIONS); **App wiring landed** (2026-12-26): `Opt::stream_guard`, `stream_guard` field, `acquire_stream_guard` (RAII handle held for the whole RunStream call, #3590) |
| `event_generation.go` (RetireEvents, IsEventGeneration, eventContext, ensureEventContext, stampEvent, generationOf, cancelRetiredElicitation) | `src/app.rs` + `src/bus.rs` | ported (bus half in `bus.rs`; App half in `app.rs`: `retire_events`, `is_event_generation`, `event_context`/`generation_of`, `cancel_retired_elicitation`; CancelElicitations/RetireBackgroundEvents steps skipped — trait lacks them, PENDING #2) |
| `operation.go` (BeginOperation, operationContext, IsCurrentOperation, operationEvent) | `src/app.rs` + `src/bus.rs` | ported (bus half in `bus.rs`; App half in `app.rs`: `begin_operation`, `is_current_operation`; `operation_context` consumed by `run`/`retry`/`run_with_message`) |
| `subscriber.go` (eventSubscriber, SubscribeOption family, queuedEvent, eventQueue) | `src/subscriber.rs` | ported |
| `side_query.go` (PrepareSideQuery) | `src/side_query.rs` | ported (self-contained): always returns the Go "not available" error (`Runtime` lacks `prepare_side_query`, PENDING #2); `impl App` surface lands with `app.rs` |
| `undo.go` (SnapshotsEnabled, UndoLastSnapshot, ListSnapshots, ResetSnapshot, snapshotCwd, snapshotResult) | `src/undo.rs` | ported (self-contained): result type + `snapshot_result` adapter; `impl App` surface lands with `app.rs` |
| `transcript/transcript.go` (PlainText + writers) | `src/transcript.rs` | ported |
| `export/html.go` (SessionToFile, Generate, renderMarkdown, sanitizeFilename) | — | PENDING: needs a Rust markdown renderer (Go uses goldmark; no workspace equivalent) + the embedded `export.html/js/css` assets |
| `pkg/runtime/eventmerge` (Mergeable/Merge — imported by app.go) | `src/eventmerge.rs` | **interim shim**, ported 1:1 from `pkg/runtime/eventmerge/eventmerge.go`; belongs in `crates/runtime` — coordinator pinged |

## PENDING — missing cross-crate pieces (cannot edit other crates)

Coordinated via herdr-link `mgr-a` (supersedes `hl-f5d0d5f9`). Each blocks the listed Go behaviour:

1. **`runtime::Event` has no `OperationID` field** (`pkg/runtime/event.go`). App tags the bus
   envelope instead (`bus::Stamped`); consumers outside the app cannot run Go's
   `IsCurrentOperation(msg)` on received events. Needs a runtime-crate decision.
2. **`Runtime` trait lacks** (frozen trait, `crates/runtime/src/runtime/mod.rs`):
   `OnElicitationRequestWithContext`, `CancelElicitations`, `RetireBackgroundEvents`,
   `OnBackgroundEventWithContext`, `MirrorsElicitationOnRunStream`, `PendingMessageCanceler`
   (CancelPendingMessage), `PrepareSideQuery`, `CurrentAgentToolsetStatuses`,
   `CurrentAgentSkillsToolset`/`RunSkillFork`, `CurrentMCPPrompts`/`ExecuteMCPPrompt`,
   `CycleAgentThinkingLevel`/`SetAgentThinkingLevel`, `AvailableModels`/`RefreshModelsCatalog`,
   `ResolveGeneratedFile` (artifacts), context breakdown, `LiveSessions`/`CompactLiveSession`,
   remote-runtime marker (`IsRemoteRuntime`).
   (`OnElicitationRequest` itself LANDED as a default-no-op trait method — but
   Start's sink wiring + `MirrorsElicitationOnRunStream` still block the
   mirrored-elicitation delivery case.)
   Blocked App methods: `Start`'s elicitation sink wiring, `cancel_pending_message`,
   `run_skill_fork`, skills/model-catalog/inspection/artifacts/live-session surfaces,
   `inject_user_message` (also needs tui messages).
3. **App-level title job flow** — Session side LANDED in runtime (Item 1, `77fbf71`:
   `TitleState`/`TitleSource`/`TitleOrder`, `claim_auto_title`, `save_auto_title`,
   `save_manual_title`, `update_title`, `rename_title`, `title_conversation_messages`,
   `toggle_yolo` in `safety.rs`; `sessiontitle::Generator` + refine/truncate/sanitize
   helpers). Still absent: `sessiontitle.Prepare`/`Attempt`/`Source` orchestration
   (`pkg/sessiontitle/automatic.go`). Remaining app work (mine, unblocked):
   `maybe_start_auto_title`, `maybe_refine_title`, `finish_title_job`,
   `start_title_job`, `regenerate_session_title`, title-side of `send_first_message`.
4. ~~Session model overrides~~ — LANDED (`model_state_snapshot`, `agent_model_override`,
   `set_agent_model_override`, `custom_models_used`). `apply_session_model_overrides` /
   `set_current_agent_model` unblocked, land with `app.rs`.
5. **`Session::remove_attached_file` / `AttachedFilesSnapshot`** still absent from
   `crates/runtime` (`add_attached_file` exists). `drop_attached_file` is implemented
   in-app against the public `attached_files` field (same logic as Go
   `Session.RemoveAttachedFile`); should move to the session crate when convenient.
6. **tui `messages` package** (`Attachment`, `SendMsg`, `StartupPromptsMsg`) absent →
   attachment-carrying signatures (`Run`, `SteerMessage`, `QueueSteerMessage*`,
   `QueueFollowUpMessage*`, `build_user_multi_content`, `process_file_attachment`,
   `process_inline_attachment`) and `inject_user_message` are pending; owned by agent
   `glm-c1` (tui).
7. **`cli.PrepareSessionUserMessage` / `ResolveSessionCommand`** absent →
   `send_first_message`, `resolve_input*`, `resolve_command`, `lookup_command` pending;
   owned by the cli agent.
8. **`chat` inline-attachment helpers** (`ReadFileForInline`, `DetectMimeType`,
   `IsTextFile`, `MaxInlineFileSize`, `ProcessAttachment`, `FormatDimensionNote`,
   `IsImageMimeType`) absent from `ruagent-core` → attachment processing pending.
   `transcript.rs` carries a local `is_image_mime_type` shim (Go `chat.IsImageMimeType`).
9. **`chat.Message.Recall`** absent from `ruagent-core` → `Run`/`prepare_queued_message`
   cannot stamp recall on the session message (the ctx-level recall flag is ported in
   `bus.rs`; `QueuedMessage.recall` exists in the runtime crate). Update 2026-12-26:
   `qw-d1` landed `runtime::message_queue::{with_recall, is_recall}`, `RecallHandler`,
   `LocalRuntime::{set_recall_handler, recall}` and `active_root_streams` (`7321d3e`);
   the ctx-value recall plumbing now exists runtime-side, but the Message field is still
   missing, so Run's recall stamp stays blocked.
10. **goldmark/markdown renderer + embedded export assets** → `export` module pending.

Also landed (unblocks future work): `Store::get_session_by_origin` (default-error trait
method + impls), `fork_session`/`branch_session` + `generate_fork_title`/
`generate_branch_title` (`session/branch.rs`).

## DEVIATIONS (documented, deliberate)

- **Bus envelope**: Go carries `tea.Msg` = runtime events + `generationEvent` wrapper +
  per-event `OperationID`. Rust carries `bus::Stamped { generation, operation, event }`
  because `ruagent_runtime::Event` has no operation field (PENDING #1). Subscribers receive
  the inner `Event` (as Go fans out the unwrapped `stamped.inner`).
- **Stream guard**: Go passes a `sync.Locker` (bare `sync.Mutex`) and holds the guard for
  the whole RunStream goroutine. `std::sync::MutexGuard` is `!Send` and std mutexes only
  unlock via guard drop, so a guard-based release handle cannot cross `.await` points in
  a spawned (Send) task. `stream_guard.rs` therefore defines a bare `lock`/`unlock` pair
  (`StreamGuard`) + RAII `StreamGuardHandle` (Drop unlocks; `noop()` for the nil-guard
  case, 1:1 with Go's no-op release). Embedders must pass a guard-compatible or
  ownerless lock; no blanket impl over `std::sync::Mutex`.
- **`merge_events`** groups by consecutive-equal `Stamped.generation` (Go distinguishes
  wrapped/unwrapped `tea.Msg`; generation 0 collapses both cases identically — verified
  against `merge_events_test.go` expectations).
- **Fan-out best-effort path delivers the original event**, mappers only affect the
  reliable queue — mirrors Go exactly (Go computes `delivery` but sends `msg` on the
  best-effort channel; kept 1:1, looks intentional for SSE routing mappers).
- **Blocking vs polling**: Go `select`s on channels; Rust std-channel/condvar primitives
  cannot `select`, so the bus uses short poll ticks (`TICK`/backoff sleeps) around
  `try_send`/`recv_timeout`/condvar waits. Cancellation semantics preserved
  (blocked producer unblocks on bus stop or ctx cancel), at ≤ tick latency.
- **`New` returns `Arc<App>`** (Go `*App`): runtime handler closures registered by `Start`
  need a shared App handle; they hold `Weak<App>` to avoid a reference cycle.
- **`Opt` is an enum**, not `func(*App)` closures (type-safe equivalent of the option set).
- **`undo_last_snapshot`/`reset_snapshot` are async** because the hooks-crate
  `SnapshotController` trait is `async_trait` (Go's is sync).
- **`emit_startup_info` takes `&EventSink`** (Go takes a raw channel; `EventSink` has no
  from-sender constructor in the runtime crate).
- **Unsupported detection**: Go `errors.Is(err, runtime.ErrUnsupported)`; the Rust trait's
  `unsupported()` is `Error::Other(anyhow!(ERR_UNSUPPORTED))` with no typed identity, so
  `app::is_unsupported(&err)` compares the rendered message to `ERR_UNSUPPORTED`.
- **Title re-emit reads `session.title` field directly** (Go `TitleSnapshot()`; superseded
  by `session.title_snapshot()` now that Item 1 landed — use it in `app.rs`).
- **Minimal-slice bus (`app.rs`, 2026-12-26)**:
  - `New`'s `_ctx` is accepted but unused: Go derives `eventsCtx` via `context.WithCancel(ctx)`,
    whose child is NOT cancelled by its parent — so the Rust `stop_token` is an independent
    `CancellationToken`, cancelled only by `start`'s owner-watcher (Go `context.AfterFunc`) or
    a future `Close`. The owner watcher is a `TICK`-polling std thread (no `AfterFunc` in std).
  - The startup-info pump runs in a std thread that builds a current-thread tokio runtime, so
    `Start` stays synchronous like Go (Go: two goroutines; Rust: spawn + `block_on`).
  - Best-effort delivery drains buffered items before honouring a stop (Go `range`-over-closed-
    channel semantics); `select`-racing variants in Go may drop them instead — same end state
    after quiescence.
  - **Tests**: Go's `resume`/`release` channels become a `Gate` (Mutex+Condvar flag) because
    `std::sync::mpsc::Receiver` is `!Sync` and cannot enter the handler closure; `synctest.Wait()`
    becomes `wait_until` polling / per-event witness `recv_timeout` (real time, 30s bounds).
    `TestReliableSubscriberMapsBeforeBuffering` records the real producer generation (0) instead
    of Go's test-local `generation` counter variable; the mapped value is a rewritten
    `SessionTitle` (`mapped:<title>`) since Rust mappers must return `Option<Event>`.
    `runtime.SessionTitle(...)` has no constructor in the runtime crate yet — tests build the
    variant directly.
- **Slice test seams (2026-12-26)**: `throttle_duration` became `throttle_duration_ms`
  (`AtomicU64`) so `fanout_test.go`'s port can shorten it through the shared `Arc<App>`;
  `event_context`/`start_fanout` are `pub(crate)`; `Channel::len` + `App::bus_pending`
  (`#[cfg(test)]`) and `BestEffortBuffer::snapshot` mirror Go's direct inspection of
  `a.events` / subscriber channels. Shared helpers (`Gate`/`wait_until`/`new_app`/
  `test_session`/`WAIT`) live in `src/tests/support.rs`. `ReplaceSession` swaps the
  session behind an `RwLock` and clears `first_message` behind a `Mutex` (the App is
  shared through `Arc`); the Go `a.cancel` run-cancel, model-override and startup
  re-emit steps are skipped (PENDING).
- **Run slice (2026-12-26)**:
  - Go's `Run(ctx, cancel, message, attachments)` folds `cancel` into `ctx.cancel`
    (the Rust Context bundles both) and drops the attachments parameter (PENDING #6);
    `msg.Message.Recall = runtime.IsRecall(ctx)` has no target field yet (PENDING #9).
    Go's `maybeStartAutoTitle`/`maybeRefineTitle`/title-reset branch are no-ops while
    `titleGen` is unset (title flow, PENDING #3) — the calls are skipped, documented
    in `forward_run_stream_events`.
  - Go's separate mock types (`retryMockRuntime`, `scriptedStreamMockRuntime`,
    `blockingRunStreamRuntime`) collapse into one configurable `MockRuntime`
    (`Closed`/`Scripted`/`Blocking`); the retry script is ordinary `Scripted` test
    data. Go's `collectUntilQuiet` (500ms quiet window) reads the raw `a.events`
    channel directly — the port adds an `#[cfg(test)]` `App::bus_recv` seam for the
    same observation point.
  - Go's `sync.Mutex` + `TryLock` probe in `TestApp_Run_HoldsStreamGuard…` becomes a
    counting `StreamGuard` (the trait has no try-lock — see the stream-guard
    deviation above).
  - The retry filter is an `Arc<dyn Fn(&Event) -> bool + Send + Sync>` (`EventFilter`
    alias) shared with the spawned run task; Go's captured `streamStarted` bool
    becomes an `Arc<AtomicBool>`.
  - `run_cancel: Mutex<Option<CancellationToken>>` mirrors Go's `a.cancel` (stored by
    Run/Retry/RunWithMessage; consumed by the Stop/ReplaceSession slices — currently
    write-only, `#[allow(dead_code)]`).
- **Start-wiring slice (2026-12-26)**:
  - Go's variadic `ResumeElicitation(ctx, action, content, elicitationID ...string)`
    becomes `Option<&str>`; the mock's `firstOrEmpty` collapsing to "" happens
    mock-side (as in Go's tests).
  - Go's `sessionCaptureRuntime` blocks on `release` alone; the port's `Holding`
    behavior also escapes on run-ctx cancellation so a failed test cannot leak the
    mock thread.
  - `TestAppRunKeepsWorkScopedToOriginalSession` lives in `tests/app.rs` (not a
    `session_lifecycle.rs` module) because it only needs the landed run core; the
    stop it asserts is the #4136 synthesis — `send_event` stamps generations but
    drops nothing, so it reaches the raw bus even after `ReplaceSession` retired
    the run's generation (Go reads `a.events` the same way).

## Test map (Go `_test.go` → Rust)

Status reflects the tree as of 2026-12-25: module-internal unit tests exist inline
(`#[cfg(test)] mod tests`); the `src/tests/*` ports land with/after `app.rs`.

| Go test file | Rust location | Status |
|---|---|---|
| `subscriber_test.go` | inline in `src/subscriber.rs` | ported inline — `TestEventQueueWakeupAndDrain` → `queue_wakeup_and_drain` (1/1); EventQueue/BestEffortBuffer unit cases also inline |
| `operation_test.go` | `src/tests/operation.rs` | **ported (1 test)** — `TestOperationIdentity`; the `operationEvent` tag rides the `bus::Stamped` envelope (PENDING #1), bus unit cases inline in `bus.rs` |
| `merge_events_test.go` | inline in `src/eventmerge.rs` | ported inline (4 tests) |
| `fanout_test.go` | `src/tests/fanout.rs` | **ported (2 tests)** — turn-boundary evicts pending delta + droppable dropped on overflow; `BestEffortBuffer::snapshot` seam, `throttle_duration_ms` shortened through `Arc<App>` |
| `event_generation_test.go` | `src/tests/event_generation.rs` | **4/7 ported** — replacement discards old throttled content + late stop; retire discards raw + throttled; routing retains origin across a retirement race; retired elicitation cancelled not delivered. 3 cases (detached callbacks keep origin, canceled detached accounting, retire cancels elicitations) need trait hooks (PENDING #2) |
| `reliable_subscriber_test.go` | `src/tests/reliable_subscriber.rs` | **ported (4 tests + cancel-owner subtests)** — `New`/`Start`/`SubscribeReliable`/`sendEvent` + `MockRuntime`; synctest replaced by `Gate`/`wait_until`/per-event witness sync (DEVIATIONS) |
| `event_lifecycle_test.go` | `src/tests/event_lifecycle.rs` | NOT YET WRITTEN (needs `app.rs`) |
| `app_test.go` | `src/tests/run.rs` (run slice) + `src/tests/app.rs` (rest) | **run/forward slice ported (9 tests)** — `TestApp_Run_HoldsStreamGuardForStreamDuration`, `TestApp_AcquireStreamGuard_NoopWhenUnset`, `TestApp_Retry_SuppressesReEmittedUserMessage`, `TestForwardRunStreamEvents_SynthesizesRootStreamStopped` (5 subtests × 3 entry points), `TestElicitationDeliveryAcrossEntryPoints` unmirrored case (3 entry points; mirrored case PENDING #2). **Slice-3b (5 tests, `tests/app.rs`)**: `TestApp_Start_ForwardsBackgroundEvents`, `TestApp_Start_ForwardsElicitationRequests`, `TestApp_SendEvent_DeliversElicitationWithoutDedupe`, `TestApp_ResumeElicitation_ForwardsID`. Remaining app_test.go cases (NewSession, permissions, snapshots, title, elicitation mocks beyond the Start sink) land with their slices |
| `session_lifecycle_test.go` | `src/tests/app.rs` (scope case) | **1/4 ported** — `TestAppRunKeepsWorkScopedToOriginalSession` (Run + RunWithMessage entry points) in `tests/app.rs`. Blocked: `TestAppBackgroundWorkSnapshotsSessionBeforeReplace` (Start entry could run but `reEmitStartupInfo`/`RunSkillFork` entries need unported surfaces — trait lacks `RunSkillFork`, ReplaceSession's re-emit is PENDING), `TestAppRunDropsCanceledWorkWaitingForStreamGuard` (needs `NewSession`), `TestGenerateTitleKeepsOriginalSession` (title flow, PENDING #3) |
| `queue_session_test.go` | `src/tests/queue_session.rs` | NOT YET WRITTEN; attachment cases blocked (PENDING #6/#8) |
| `app_working_dir_test.go` | `src/tests/app_working_dir.rs` | NOT YET WRITTEN |
| `generated_file_test.go` | — | pending (artifacts, PENDING #2) |
| `model_state_test.go` | — | unblocked (PENDING #4 resolved), lands with `app.rs` |
| `skills_fork_test.go` | — | pending (PENDING #2/#6) |
| `title_generator_test.go` | — | lands with `app.rs` title flow (PENDING #3) |
| `transcript/transcript_test.go` | inline in `src/transcript.rs` | ported inline (8/8: simple, assistant_message, assistant_message_with_reasoning, tool_calls, user_message_{image,pdf,text}_document, format_bytes); goldens copied to `crates/app/testdata/transcript/` (7 files) |
| `export/html_test.go` | — | pending (PENDING #10) |

Go's `synctest` has no Rust equivalent; tests use real async with bounded waits
(`tokio::time::timeout`) and deterministic seams (pub(crate) fields, same-crate tests).

## Test counts

Gate green 2026-12-26 (`cargo test --offline -p ruagent-app` + `cargo clippy --offline
-p ruagent-app --all-targets --no-deps -- -D warnings`, zero warnings):

| Module | Tests |
|---|---|
| `bus.rs` | 4 |
| `eventmerge.rs` | 4 |
| `subscriber.rs` | 4 (3 unit + `queue_wakeup_and_drain` = Go `TestEventQueueWakeupAndDrain`) |
| `stream_guard.rs` | 3 |
| `undo.rs` | 3 |
| `side_query.rs` | 1 |
| `transcript.rs` | 8 (all of `transcript_test.go`, golden-file asserted) |
| `tests/reliable_subscriber.rs` | 5 (4 `reliable_subscriber_test.go` ports + cancel-owner subtest) |
| `tests/operation.rs` | 1 (`TestOperationIdentity`) |
| `tests/event_generation.rs` | 4 (of 7; 3 blocked on PENDING #2) |
| `tests/fanout.rs` | 2 (all of `fanout_test.go`) |
| `tests/run.rs` | 9 (run/forward slice of `app_test.go`; the 5 synth-stop tests loop 3 entry points internally) |
| `tests/app.rs` | 5 (slice-3b: 4 `app_test.go` Start-wiring ports + `TestAppRunKeepsWorkScopedToOriginalSession`) |
| **total** | **53 passed, 0 failed** |

## Coordinator messages

- 2026-12-25: status (~40%) sent to `mgr-a`; gaps reported (PENDING #1–#10).
- 2026-12-25: per-module READY sent to `mgr-a` (bus, eventmerge, subscriber,
  stream_guard, undo, side_query, transcript) with 18-test green gate.
- 2026-12-25: READY sent for transcript (8/8 golden ports) + subscriber
  (`TestEventQueueWakeupAndDrain`) gates, 27-test green; flagged that the 4
  `reliable_subscriber_test.go` cases are App integration tests blocked on
  `app.rs` (will land in `src/tests/reliable_subscriber.rs`).
- `cargo fetch` run once (network): `crates/mcp` added `reqwest` `cookies` feature
  (`cookie` crate) without an offline cache entry; lockfile updated. Not a git op.
- 2026-12-26: second `cargo fetch` (network) — `crates/a2a` added `reqwest`
  `system-proxy`, pulling `hyper-util 0.1.22` → `system-configuration ^0.8`; the local
  sparse-index cache was stale (max 0.7.0), so resolution failed workspace-wide. Purged
  the stale index cache entry for `system-configuration`, re-fetched: lockfile now adds
  `system-configuration 0.8.0`, `system-configuration-sys 0.6.0`, `windows-registry`.
  Not a git op; `Cargo.lock` change is for mgr-a to commit. Also observed transient reds
  from other agents' in-flight edits (`crates/model` base64, `crates/tools` E0716,
  `crates/support` libc) — all cleared within minutes on retry.
- 2026-12-26: READY sent for the `operation`/`fanout`/`event_generation` slice +
  `ReplaceSession` — 39-test green gate, clippy clean; mgr-a committed `c29ecf4`.
  Ledger counts/rows updated here (mgr-a noted the ledger had no diff at her commit
  time — this edit lands the 27→39 counts + the three test-map rows + the new
  DEVIATIONS bullet). event_generation tests 4/5/6 stay PENDING #2 (frozen Runtime
  trait hooks: `OnBackgroundEventWithContext`/`OnElicitationRequestWithContext`/
  `CancelElicitations`).
- 2026-12-26: READY sent for the run/session-lifecycle core slice — `run`/
  `retry`/`run_with_message` + `forward_run_stream_events` + `synthesize_stream_stopped`
  + `Opt::StreamGuard`/`acquire_stream_guard`, 9 new tests (`tests/run.rs`),
  48-test green gate, clippy clean. Mirror-capability gap for the elicitation
  delivery case added to PENDING #2 (`MirrorsElicitationOnRunStream`).
- 2026-12-26: slice-3b (Start elicitation wiring + `resume_elicitation` + 4
  `app_test.go` Start-wiring tests + `TestAppRunKeepsWorkScopedToOriginalSession`)
  code-complete on disk; gate blocked by a transient red in shared `crates/mcp`
  (untracked `oauth.rs:463`, E0004 non-exhaustive `match parsed.host()` — another
  agent's in-flight edit). Blocker routed to `mgr-a`; background retry running.
  Counts/rows above marked pending re-verify until the gate passes.
  UPDATE: `mgr-c` fixed `crates/mcp` (E0004); gate re-run green — **53 passed, 0
  failed**, clippy `--all-targets --no-deps -- -D warnings` zero warnings. READY
  sent to `mgr-a`.
