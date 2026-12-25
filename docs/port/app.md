# Port ledger: `pkg/app` → `crates/app`

Owner agent: `qw-a2`. Source of truth: `../docker-agent/pkg/app/**` (read-only).
Validation gate: `cargo test -p ruagent-app` + `cargo clippy -p ruagent-app --all-targets` (never `--workspace`).

## Module map

| Go source | Rust module | Status |
|---|---|---|
| `app.go` (App, New, opts, Start, send/subscribe/fanout/throttle, Run/Retry/RunWithMessage, forwardRunStreamEvents, NewSession/ReplaceSession, reEmitStartupInfo/pumpToEvents, RunBangCommand, Steer/FollowUp queueing, TogglePause, ResumeElicitation, permissions, attached files, compact, title flow, transcript/export hooks) | `src/app.rs` | **not yet written** — next task |
| `app.go` (`WithStreamGuard` opt, `acquireStreamGuard`) | `src/stream_guard.rs` | ported (lock/unlock redesign — see DEVIATIONS) |
| `event_generation.go` (RetireEvents, IsEventGeneration, eventContext, ensureEventContext, stampEvent, generationOf, cancelRetiredElicitation) | `src/app.rs` + `src/bus.rs` | bus half ported; App half pending `app.rs` (capability gaps below) |
| `operation.go` (BeginOperation, operationContext, IsCurrentOperation, operationEvent) | `src/app.rs` + `src/bus.rs` | bus half ported (envelope design — see DEVIATIONS); App half pending `app.rs` |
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
   `OnElicitationRequest(+WithContext)`, `CancelElicitations`, `RetireBackgroundEvents`,
   `OnBackgroundEventWithContext`, `MirrorsElicitationOnRunStream`, `PendingMessageCanceler`
   (CancelPendingMessage), `PrepareSideQuery`, `CurrentAgentToolsetStatuses`,
   `CurrentAgentSkillsToolset`/`RunSkillFork`, `CurrentMCPPrompts`/`ExecuteMCPPrompt`,
   `CycleAgentThinkingLevel`/`SetAgentThinkingLevel`, `AvailableModels`/`RefreshModelsCatalog`,
   `ResolveGeneratedFile` (artifacts), context breakdown, `LiveSessions`/`CompactLiveSession`,
   remote-runtime marker (`IsRemoteRuntime`).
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
   `bus.rs`; `QueuedMessage.recall` exists in the runtime crate).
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

## Test map (Go `_test.go` → Rust)

Status reflects the tree as of 2026-12-25: module-internal unit tests exist inline
(`#[cfg(test)] mod tests`); the `src/tests/*` ports land with/after `app.rs`.

| Go test file | Rust location | Status |
|---|---|---|
| `subscriber_test.go` | inline in `src/subscriber.rs` | ported inline — `TestEventQueueWakeupAndDrain` → `queue_wakeup_and_drain` (1/1); EventQueue/BestEffortBuffer unit cases also inline |
| `operation_test.go` | `src/tests/operation.rs` | NOT YET WRITTEN (bus envelope unit cases exist inline in `bus.rs`) |
| `merge_events_test.go` | inline in `src/eventmerge.rs` | ported inline (4 tests) |
| `fanout_test.go` | `src/tests/fanout.rs` | NOT YET WRITTEN (needs `app.rs`) |
| `event_generation_test.go` | `src/tests/event_generation.rs` | NOT YET WRITTEN; 3 cases will need trait methods (PENDING #2) |
| `reliable_subscriber_test.go` | `src/tests/reliable_subscriber.rs` | NOT YET WRITTEN — all 4 tests are App integration tests (`New`/`Start`/`SubscribeReliable`/`sendEvent` + mockRuntime); blocked on `app.rs`, reported to `mgr-a` |
| `event_lifecycle_test.go` | `src/tests/event_lifecycle.rs` | NOT YET WRITTEN (needs `app.rs`) |
| `app_test.go` | `src/tests/app.rs` | NOT YET WRITTEN (needs `app.rs` + mock runtime); stream-guard/release-handle cases exist inline in `stream_guard.rs` |
| `session_lifecycle_test.go` | `src/tests/session_lifecycle.rs` | NOT YET WRITTEN; title cases now unblocked (ledger PENDING #3) |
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

Gate green 2026-12-25 (`cargo test --offline -p ruagent-app` + `cargo clippy --offline
-p ruagent-app --all-targets`, zero warnings):

| Module | Tests |
|---|---|
| `bus.rs` | 4 |
| `eventmerge.rs` | 4 |
| `subscriber.rs` | 4 (3 unit + `queue_wakeup_and_drain` = Go `TestEventQueueWakeupAndDrain`) |
| `stream_guard.rs` | 3 |
| `undo.rs` | 3 |
| `side_query.rs` | 1 |
| `transcript.rs` | 8 (all of `transcript_test.go`, golden-file asserted) |
| **total** | **27 passed, 0 failed** |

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