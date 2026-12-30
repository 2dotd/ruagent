LOGIC: 168/168 Go funcs (pkg/app/**, pkg/replay; non-test) = 100%. CurrentModelConfigs migrated: `Runtime::current_agent_handle` (Go's `CurrentAgent()` probe; LocalRuntime only) + the additive core `Provider::base_config_any` (Go `BaseConfig()`, type-erased; model providers return their `contracts::Config`, read back by `contracts::base_config_of`). PrepareSideQuery migrated (runtime `side_query` port; the deviations are that option overrides and `/btw` usage accounting are not applied; App maps unsupported to Go's "not available" error; `side_query_runner` bridges to the TUI dialog). ContextBreakdown migrated (runtime `context_breakdown` port, with catalogue-only context limits). RunSkillFork migrated (runtime `run_skill_fork_for_session` + App drain/synthesize-stop/error reporting; tests port `TestApp_SlashSkill_ForkContext_DispatchesToRunSkillFork` and `TestApp_RunSkillFork_SynthesizesStreamStoppedWhenMissing`).

# Port ledger: `pkg/app` → `crates/app`

Owner agent: `qw-a2`. Source of truth: `../docker-agent/pkg/app/**` (read-only).
Validation gate: `cargo test -p ruagent-app` + `cargo clippy -p ruagent-app --all-targets` (never `--workspace`).

## Module map

| Go source | Rust module | Status |
|---|---|---|
| `app.go` (App, New, opts, Start, send/subscribe/fanout/throttle, Run/Retry/RunWithMessage, forwardRunStreamEvents, NewSession/ReplaceSession, reEmitStartupInfo/pumpToEvents, RunBangCommand, Steer/FollowUp queueing, TogglePause, ResumeElicitation, permissions, attached files, compact, title flow, transcript/export hooks) | `src/app.rs` | **run core landed** (2026-12-26): `App` struct, `new`/`start`/`send_event`/`subscribe_with`/`subscribe_reliable`, `Channel` bus (cap 128), throttle (50ms)+`merge_events`+fan-out threads, `retire_events`, `begin_operation`/`is_current_operation`, `startup_input`, `Opt` enum (FirstMessage/FirstMessageAttachment/ExitAfterFirstResponse/QueuedMessages/ReadOnly/**StreamGuard**). **`replace_session` landed** (retire + session swap via `RwLock` + first-message clear via `Mutex`). **`run`/`retry`/`run_with_message` + `forward_run_stream_events` + `synthesize_stream_stopped` + `acquire_stream_guard` landed** (#4136/#3584/#3590; **attachments + recall stamp landed 2026-12-26** — `run` takes `attachments: &[Attachment]` and stamps `msg.message.recall`, title-flow calls skipped — `titleGen` nil in Go too, mirrored-elicitation skip landed 2026-12-26). **Slice-3b landed (2026-12-26)**: `start` wires the `OnElicitationRequest` sink (Go's raw-ctx fallback — `OnElicitationRequestWithContext` still PENDING #2) + `resume_elicitation`. **NewSession/permissions/snapshots slice landed (2026-12-26)**: `new_session` (retire + cancel/consume `run_cancel` + preserve tools-approved/safety-policy/prior-policy/hide-tool-results/working-dir + first-message clear + `base_ctx` re-emit), `replace_session` completed (run-cancel + `apply_session_model_overrides` + `re_emit_startup_info`), `re_emit_startup_info`/`pump_to_events` (`Channel::try_send` non-blocking seam), snapshot surface (`Opt::SnapshotController`, `snapshots_enabled`/`undo_last_snapshot`/`list_snapshots`/`reset_snapshot`/`snapshot_cwd`), `permissions_info`/`has_permissions`. **Model-state slice landed (2026-12-26)**: `current_agent_model` field (`Mutex<String>`, Go `currentAgentModel`) + `current_agent_model`/`track_current_agent_model`/`set_current_agent_model`/`available_models`/`supports_model_switching` (PENDING #4 fully closed) + `current_mcp_prompts`/`execute_mcp_prompt` delegation (trait defaults landed). **Queue/toggle-pause/bang slice landed (2026-12-26)**: `steer`/`follow_up` (recall stamping), `steer_message`/`queue_steering_message(_for_session)` + follow-up mirrors + `prepare_queued_message` (attachments parameter landed 2026-12-26), `toggle_pause`, `run_bang_command` + `CommandOutputWriter` (Go `commandOutputWriter`; non-zero exits carry Go's `cmd.Run()` ExitError text `exit status N` — fidelity fix landed with the test(app) follow-up, 2026-12-26). **Agent-surfaces slice landed (2026-12-26)**: `switch_agent` (Go `SwitchAgent`, `base_ctx` as Go's `a.ctx()`), `current_agent_tools`/`current_agent_toolset_statuses`/`restart_toolset` (delegates; async ones bridged), `refresh_agent_info` (pump + `emit_agent_info`; Go callers thinking-levels blocked PENDING #2), `update_session_title` delegate (persist + versioned `Event::SessionTitle`), `plain_text_transcript` + `session_store` accessors. All surface-only except the title delegate (Go mocks are no-ops, no Go tests). **Title-job slice landed (2026-12-26)**: `ActiveTitleJob` (Go `activeTitleJob`, app.go:45) + `TitleGeneratingError` (Go `ErrTitleGenerating`, app.go:2079) + `title_gen: Option<Arc<dyn sessiontitle::Source>>` (Go `titleGen`; `Opt::with_title_generator`, typed-nil normalization gap — DEVIATIONS) + `title_jobs: Mutex<HashMap<String, Arc<ActiveTitleJob>>>` (Go `titleJobs`/`titleMu`; lock guards the map only, persist lock-free — DEVIATIONS) + `is_title_generating`/`has_active_spinner_title_job`/`start_title_job`/`finish_title_job`/`maybe_start_auto_title`/`maybe_refine_title`/`regenerate_session_title` (app.go:2108-2225) + `update_session_title` supersedes-and-cancels the in-flight job + `run`/`run_with_message` wire `maybe_start_auto_title` + `forward_run_stream_events` (receiver now `&Arc<Self>`) tracks `saw_root_start`/`is_root_start`, emits the root-start title-reset event and calls `maybe_refine_title` at the tail. **Residual title-flow test ports landed (2026-12-26)**: all 6 remaining Go title tests ported (`tests/title.rs`) — the ports exposed a deadlock (job thread held the session WRITE lock across provider IO; tests 3a/4/5 hung) and it was fixed with Go's three-phase orchestration (short-lock claim → lock-free IO → `finish_title_job`; see PENDING #3/DEVIATIONS). **Elicitation/retire/queue-cancel slice landed (2026-12-26)**: `forward_run_stream_events` skips RunStream elicitation copies when `mirrors_elicitation_on_run_stream()` (Go `mustSkipMirroredElicitation`, app.go:845-870, #3584); `retire_events` now runs Go's full sequence (event_generation.go:22: `cancel_elicitations` + queue retire + remote-runtime `retire_background_events` + background-handler re-registration; receivers `retire_events`/`replace_session`/`new_session` → `self: &Arc<Self>`, no external callers); `cancel_pending_message` (Go `CancelPendingMessage`, surface-only — no Go pkg/app test, TUI callers) + `cycle_agent_thinking_level`/`set_agent_thinking_level` delegates (surface-only, no Go pkg/app test). **`compact_session` landed** (Go `CompactSession`: Summarize bridge, drain-after-teardown, synthesized `skipped` completion, `defer cancel()`). Remaining: live-session compaction (PENDING #2)/`SendMsg` + `StartupPromptsMsg` + `inject_user_message` (PENDING #6, `glm-c1`)/command surfaces (PENDING #7) |
| `app_test.go` (`mockRuntime`) | `src/mock.rs` | ported (frozen-trait surface only; skills/MCP/thinking/model-catalog methods absent — PENDING #2). **RunStream behaviour configurable** (2026-12-26): `Closed` (Go `mockRuntime`) / `Scripted` (Go `scriptedStreamMockRuntime`, with `cancel_after_script`) / `Blocking` (Go `blockingRunStreamRuntime`) — Go's separate mock types collapse into one mock (DEVIATIONS); `retryMockRuntime`'s script is ordinary `Scripted` test data. **Slice-3b**: handler capture for `backgroundEventMockRuntime.handler` / `elicitationRequestMockRuntime.handler` (`background_handler`/`elicitation_handler` accessors, trait hooks overridden) + `Holding` RunStream behavior (Go `sessionCaptureRuntime`: captures the session, holds until release) via `MockRuntime::holding`. **NewSession slice**: `startup_emits` counter + `background_session_capture` (Go `backgroundSessionCaptureRuntime`: records the session handed to `EmitStartupInfo`, holds until release) + Go-mock `SetAgentModel`(nil)/`SupportsModelSwitching`(false) overrides. **Model-state slice**: Go `modelStateRuntime` + `mockRuntime{store: store}` collapse into `MockRuntime::model_state(Option<Error>)` / `::with_store(Arc<dyn Store>)` builders. **Queue/bang slice**: Go `queueSessionRuntime` → `MockRuntime::queue_capture()` builder (records Steer/FollowUp submissions) + Go-mock `TogglePause` (false, nil) override — the trait default errors, unlike Go. **test(app) follow-up**: `MockRuntime::pause_flipping()` / `::pause_unsupported()` builders for the toggle-pause edge cases (Go's mock has no pause state). **Agent-surfaces slice**: `update_session_title` now applies `sess.set_title(title)` like Go's mock (app_test.go:89-90) — previously inert. **Elicitation/retire slice (2026-12-26)**: `MockRuntime::composed_elicitation` builder (Go `composedElicitationMockRuntime`: scripted `ElicitationRequest` events are ALSO delivered to the sink handler App.Start registers before the RunStream mirror copy; `mirrors_elicitation_on_run_stream` reports true) + `cancel_elicitations` override counting via `cancel_elicit_count()` (Go `cancelingElicitationRuntime.cancelAll`) |
| `app.go` (`WithStreamGuard` opt, `acquireStreamGuard`) | `src/stream_guard.rs` + `src/app.rs` | ported (lock/unlock redesign — see DEVIATIONS); **App wiring landed** (2026-12-26): `Opt::stream_guard`, `stream_guard` field, `acquire_stream_guard` (RAII handle held for the whole RunStream call, #3590) |
| `event_generation.go` (RetireEvents, IsEventGeneration, eventContext, ensureEventContext, stampEvent, generationOf, cancelRetiredElicitation) | `src/app.rs` + `src/bus.rs` | ported (bus half in `bus.rs`; App half in `app.rs`: `retire_events`, `is_event_generation`, `event_context`/`generation_of`, `cancel_retired_elicitation`; CancelElicitations/RetireBackgroundEvents steps landed 2026-12-26 — trait defaults ≡ Go probe misses; `RetireBackgroundEvents` gated on `is_remote_runtime`, DEVIATIONS) |
| `operation.go` (BeginOperation, operationContext, IsCurrentOperation, operationEvent) | `src/app.rs` + `src/bus.rs` | ported (bus half in `bus.rs`; App half in `app.rs`: `begin_operation`, `is_current_operation`; `operation_context` consumed by `run`/`retry`/`run_with_message`) |
| `subscriber.go` (eventSubscriber, SubscribeOption family, queuedEvent, eventQueue) | `src/subscriber.rs` | ported |
| `side_query.go` (PrepareSideQuery) | `src/side_query.rs` | ported (self-contained): always returns the Go "not available" error (`Runtime` lacks `prepare_side_query`, PENDING #2); `impl App` surface lands with `app.rs` |
| `undo.go` (SnapshotsEnabled, UndoLastSnapshot, ListSnapshots, ResetSnapshot, snapshotCwd, snapshotResult) | `src/undo.rs` + `src/app.rs` | ported: result type + `snapshot_result` adapter in `undo.rs`; **App surface landed** (2026-12-26): `Opt::SnapshotController`/`snapshot_controller` field, `snapshots_enabled`/`undo_last_snapshot`/`list_snapshots`/`reset_snapshot`/`snapshot_cwd` in `app.rs` |
| `transcript/transcript.go` (PlainText + writers) | `src/transcript.rs` | ported |
| `export/html.go` (SessionToFile, Generate, renderMarkdown, sanitizeFilename) | — | PENDING: needs a Rust markdown renderer (Go uses goldmark; no workspace equivalent) + the embedded `export.html/js/css` assets |
| `pkg/runtime/eventmerge` (Mergeable/Merge — imported by app.go) | `src/eventmerge.rs` | **interim shim**, ported 1:1 from `pkg/runtime/eventmerge/eventmerge.go`; belongs in `crates/runtime` — coordinator pinged |

## PENDING — missing cross-crate pieces (cannot edit other crates)

Coordinated via herdr-link `mgr-a` (supersedes `hl-f5d0d5f9`). Each blocks the listed Go behaviour:

1. **`runtime::Event` has no `OperationID` field** (`pkg/runtime/event.go`). App tags the bus
   envelope instead (`bus::Stamped`); consumers outside the app cannot run Go's
   `IsCurrentOperation(msg)` on received events. Needs a runtime-crate decision.
2. **`Runtime` trait lacks** (frozen trait, `crates/runtime/src/runtime/mod.rs`; refreshed
   2026-12-26, elicitation/retire slice): `OnElicitationRequestWithContext`,
   `OnBackgroundEventWithContext` (Start must PREFER these over the ctx-less
   sinks when the runtime implements them — Go's type assertion; the trait
   defaults are no-ops, so App cannot distinguish "absent" from "present";
   blocks the two detached-callback event_generation tests),
   `PrepareSideQuery`, `CurrentAgentSkillsToolset`/`RunSkillFork`,
   `CurrentAgentThinkingLevels`/`ResolveCurrentAgentThinkingLevels` (the
   optional provider/resolver interfaces backing App
   `CurrentAgentThinkingLevels`/`ResolveCurrentAgentThinkingLevels` +
   `TestApp_CurrentAgentThinkingLevels_*` — app_test.go:931-965),
   `RefreshModelsCatalog`,
   `ResolveGeneratedFile` (artifacts), context breakdown, `LiveSessions`/
   `CompactLiveSession`, optional capability interfaces
   `agentConfigProvider.AgentConfigInfo` and
   `CurrentAgent() *agent.Agent` (blocks App `AgentConfigInfo`/
   `CurrentModelConfigs` — 2026-12-26).
   LANDED since last refresh (defaults or required): `OnElicitationRequest`,
   `AvailableModels`, `CurrentAgentToolsetStatuses`, `CurrentMCPPrompts`/`ExecuteMCPPrompt`,
   `CurrentAgentInfo`/`SetCurrentAgent`/`CurrentAgentName`, `SetAgentModel`/
   `SupportsModelSwitching`, `MirrorsElicitationOnRunStream` (forward-loop
   skip landed 2026-12-26), `CancelElicitations`/`RetireBackgroundEvents`
   (retire_events fidelity landed 2026-12-26), `PendingMessageCanceler`
   (`cancel_pending_message` surface landed 2026-12-26),
   `CycleAgentThinkingLevel`/`SetAgentThinkingLevel` (App delegates landed
   2026-12-26 — no Go pkg/app test), remote-runtime marker (`IsRemoteRuntime`,
   used as the `RetireBackgroundEvents` probe marker — DEVIATIONS).
   Blocked App methods: `run_skill_fork`,
   skills/artifacts/live-session surfaces, `inject_user_message` (also needs
   tui messages), thinking-level provider surfaces
   (`CurrentAgentThinkingLevels`/`ResolveCurrentAgentThinkingLevels`).
3. **App-level title job flow** — **LANDED 2026-12-26 (`qw-a2` title-job
   slice)**: `sessiontitle::prepare`/`Attempt`/`Source` existed after all
   (re-verified: `crates/runtime/src/sessiontitle/automatic.rs` — `Source`
   trait, `prepare`, `Attempt::generate`); the App side landed in
   `src/app.rs`: `ActiveTitleJob`, `TitleGeneratingError`, `title_gen`/
   `title_jobs` fields, `Opt::with_title_generator`,
   `is_title_generating`/`has_active_spinner_title_job`/`start_title_job`/
   `finish_title_job`/`maybe_start_auto_title`/`maybe_refine_title`/
   `regenerate_session_title`, the `update_session_title` supersedes branch,
   and the `run`/`run_with_message`/`forward_run_stream_events` wiring
   (root-start title-reset + tail refine). **Residual tests LANDED
   (2026-12-26)**: all six remaining Go title-flow tests ported to
   `src/tests/title.rs` (`TestApp_TitleRefinementAndManualSupersession`,
   `TestApp_RefinesWhenInitialTitleLandsAfterRefinementTurn`,
   `TestApp_FailedManualSavePreservesJobAndFailedPersistClearsSpinner`,
   `TestApp_RegenerateRespectsConcurrentManualEdit`,
   `TestRegenerateReplacesAutoJob`, `TestGenerateTitleKeepsOriginalSession`)
   — and the ports exposed a real deadlock: the job thread held the session
   WRITE lock across `Attempt::generate`, so manual edits / store reads
   blocked while the generator ran (tests 3a/4/5 hung against the shipped
   code). Fixed by orchestrating Go's three phases explicitly: short write
   lock (inner re-check + snapshot + claim) → provider I/O with NO lock →
   `finish_title_job` (brief lock for the save). Remote-runtime title
   handling (Go skips `titleGen` for remote runtimes — Rust `title_gen` is
   simply `None`, equivalent). DEVIATIONS: `prepare` runs twice (outer
   eligibility gate + inner re-check under the lock — the `Attempt` borrow
   cannot cross the thread boundary); the claim still awaits under the
   write lock (Go's `ClaimAutoTitle` holds the session lock across its
   store call too); Go's `titleMu`-around-persist is not replicated
   (check-and-remove under the jobs lock is atomic); the refine branch is
   re-derived from `start.source == TitleSource::Auto` (`Attempt`'s flag is
   private — same condition Go's `Prepare` uses).
4. ~~Session model overrides~~ — **FULLY LANDED** (`model_state_snapshot`,
   `agent_model_override`, `set_agent_model_override`, `custom_models_used`).
   `apply_session_model_overrides` landed with `ReplaceSession` (2026-12-26 — the
   trait's default `set_agent_model`/`supports_model_switching` methods suffice);
   `current_agent_model`/`track_current_agent_model`/`set_current_agent_model`/
   `available_models`/`supports_model_switching` landed with the model-state slice
   (2026-12-26). Remaining model surfaces (`SwitchAgent`, `AvailableModelConfigs`,
   MCP prompt surfaces) have no App consumer yet — not ported.
5. **`Session::remove_attached_file` / `AttachedFilesSnapshot`** — LANDED 2026-12-26
   (`qw-a2`, base `b5bae1d`): `remove_attached_file` (Go `session.go:1620-1631`),
   `attached_files_snapshot` (`1633-1639`, independent clone) and
   `with_attached_files` (Go `WithAttachedFiles` Opt, `2043-2051`) now live in
   `crates/runtime/src/session/mod.rs` next to `add_attached_file`, with 9 test
   ports 1:1 from `pkg/session/session_options_test.go` (`session/tests.rs`).
   `drop_attached_file` in-app still operates on the public `attached_files` field
   (same logic) — switch it to the session method with the app-side attachment
   wiring. `TestQueueMessageUsesSessionSnapshot` still waits on that wiring (the
   queue surface carries no attachments parameter).
6. **tui `messages` package** (`Attachment`, `SendMsg`, `StartupPromptsMsg`) absent →
   attachment-carrying signatures (`Run`, `SteerMessage`, `QueueSteerMessage*`,
   `QueueFollowUpMessage*`, `build_user_multi_content`, `process_file_attachment`,
   `process_inline_attachment`) and `inject_user_message` are pending; owned by agent
   `glm-c1` (tui). **Update 2026-12-26 (Step 2, `qw-a2`)**: `Attachment` landed as
   `tui::messages::Attachment` (`crates/tui/src/messages/{mod.rs,session.rs}`; Go
   `pkg/tui/messages/session.go:10-29`; plain derives — Go has no json tags). Go's
   `pkg/tui/messages` has no Attachment tests (grep-verified); 2 edge tests added
   (not Go ports). **Update 2026-12-26 (attachment slice, `qw-a2`)**: the
   queue-path consumer signatures landed — `steer_message`,
   `queue_steering_message(_for_session)`, `follow_up_message`,
   `queue_follow_up_message(_for_session)` and `prepare_queued_message` now
   take `attachments: &[Attachment]` after content, and
   `build_user_multi_content`/`process_file_attachment`/
   `process_inline_attachment` are 1:1 ports of Go `app.go:661-820` /
   `1017-1022`. `SendMsg`/`StartupPromptsMsg`/the rest of the package,
   `Run`'s signature landed (Run-stamp slice, 2026-12-26 — `run` takes
   `attachments: &[Attachment]` and stamps `msg.message.recall`);
   `SendMsg`/`StartupPromptsMsg`/the rest of the package and
   `inject_user_message` remain with `glm-c1`.
7. **`cli.PrepareSessionUserMessage` / `ResolveSessionCommand`** absent →
   `send_first_message`, `resolve_input*`, `resolve_command`, `lookup_command` pending;
   owned by the cli agent.
8. **`chat` inline-attachment helpers** — LANDED 2026-12-26: `ReadFileForInline`,
   `DetectMimeType`, `IsTextFile`, `MaxInlineFileSize`, `ProcessAttachment`
   (`process_attachment_with_metadata`), `FormatDimensionNote`,
   `IsImageMimeType` all live in `ruagent-core`'s `chat` module (submodules
   `mime.rs`/`attach.rs`/`image_metadata.rs`, re-exported at the `chat` root;
   `MAX_INLINE_FILE_SIZE` const in `chat.rs`). The app-side consumers landed
   the same day (`build_user_multi_content`/`process_file_attachment`/
   `process_inline_attachment` in `crates/app/src/app.rs`, see PENDING #6).
   `transcript.rs` still carries a local `is_image_mime_type` shim (Go
   `chat.IsImageMimeType`) — switch it to the core re-export when convenient.
9. **`chat.Message.Recall`** absent from `ruagent-core` → `Run`/`prepare_queued_message`
   cannot stamp recall on the session message (the ctx-level recall flag is ported in
   `bus.rs`; `QueuedMessage.recall` exists in the runtime crate). Update 2026-12-26:
   `qw-d1` landed `runtime::message_queue::{with_recall, is_recall}`, `RecallHandler`,
   `LocalRuntime::{set_recall_handler, recall}` and `active_root_streams` (`7321d3e`);
   the ctx-value recall plumbing now exists runtime-side, but the Message field is still
   missing, so Run's recall stamp stays blocked. Concretely blocks
   `TestApp_WithRecallFlagsUserMessages`'s `msgs[0].Message.Recall` assertion
   (ported 2026-12-26 without it — the queue-entry half of that test lands 1:1
   via `QueuedMessage.recall`). **Update 2026-12-26 (Step 1, `qw-a2` worktree)**:
   field landed — `chat::Message.recall` between `multi_content` and
   `reasoning_content` (mirrors Go field order; Go `pkg/chat/chat.go:63-65`
   `Recall bool json:"recall,omitempty"`) + test
   `message_recall_follows_go_omitempty`. Go's `pkg/chat/*_test.go` contain **no**
   recall cases to port (grep-verified). Cross-crate blocker cleared; what remained
   was app-side only: the Run stamp wiring (`app.go:655`
   `msg.Message.Recall = runtime.IsRecall(ctx)`) + `TestApp_WithRecallFlagsUserMessages`'s
   Run-half assertion. **Update 2026-12-26 (Run-stamp slice, `qw-a2`)**: both landed
   — `App::run` stamps `msg.message.recall = is_recall(&ctx)` (Go app.go:655, 1:1)
   and `TestApp_WithRecallFlagsUserMessages` is now fully ported 1:1 (the Run-half
   `msgs[0].message.recall` assertion lands). **PENDING #9 fully closed.**
10. **goldmark/markdown renderer + embedded export assets** → `export` module pending.
11. **`Session::allowed_directories`** — **LANDED 2026-12-26** (`qw-a2`
    elicitation/retire slice): `crates/runtime/src/session/mod.rs` gained
    `allowed_directories` (Go `session.go:1408` — `working_dir` if non-empty,
    empty vec otherwise); the `TestApp_NewSession_PreservesSessionOptions`
    assertion `s.AllowedDirectories() == []string{"/work"}` now lands in
    `new_session_preserves_session_options`.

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
- **Snapshot App surface bridges async→sync**: the hooks-crate
  `SnapshotController` trait is `async_trait` (Go's is sync), so
  `undo_last_snapshot`/`reset_snapshot` stay synchronous and drive the
  controller future on a dedicated current-thread runtime (`block_on_snapshot`).
  Calling them from inside an existing tokio runtime context would panic —
  same constraint as the run threads' embedded runtimes.
- **`emit_startup_info` takes `&EventSink`** (Go takes a raw channel; `EventSink` has no
  from-sender constructor in the runtime crate).
- **Unsupported detection**: Go `errors.Is(err, runtime.ErrUnsupported)`; the Rust trait's
  `unsupported()` is `Error::Other(anyhow!(ERR_UNSUPPORTED))` with no typed identity, so
  `app::is_unsupported(&err)` compares the rendered message to `ERR_UNSUPPORTED`.
- **Model-state slice (2026-12-26)**:
  - Go's `mockRuntime{store: store}` + `modelStateRuntime` collapse into
    `MockRuntime::with_store` / `::model_state(Option<Error>)` builders. `ruagent_core::
    Error` is not `Clone`, so the mock stores `Arc<Error>` and re-wraps the message on
    each `SetAgentModel` call (Display-identical; `is_unsupported` compares text anyway).
  - Go's `SetCurrentAgentModel` checks `store != nil` before persisting; the Rust
    `Runtime::session_store()` always returns a store, so the check is dropped.
  - `set_current_agent_model` persists via `Store::update_session` (async) on a
    dedicated current-thread runtime — same async→sync bridge as the snapshot
    surface; calling from inside a tokio runtime context would panic.
  - `TestAppModelStateConcurrentReaders`: Go's start channel + `WaitGroup` become a
    `Barrier`; the persistence reader holds the session read guard across
    `update_session` (the Rust store API takes `&Session`).
  - Test-side `block()` helper mirrors the App's `block_on` bridge for the async
    store assertions (`get_session`/`update_session`).
- **Queue/toggle-pause/bang slice (2026-12-26)**:
  - Go's `Queue*MessageForSession` return `(msg, err)` — the entry alongside
    the result; Rust `Result<QueuedMessage>` drops the msg on the error path
    (no Go consumer reads it; the submitted entry is cloned so the returned
    value equals the submitted one on success).
  - **Attachment wiring (2026-12-26, `qw-a2`)**: the queue surface now carries
    `attachments: &[Attachment]` after content; `prepare_queued_message`
    builds `msg.multi_content` via `build_user_multi_content` when the slice
    is non-empty. Go's slog lines in the attachment paths are dropped (no
    logger seam); warnings still go out as `Event::Warning` on the bus (one
    `warn_skipped_attachment` helper covers the eight sites). Go's
    `os.IsNotExist`/`os.IsPermission` classification maps to Rust
    `io::ErrorKind::{NotFound, PermissionDenied}`; Go's `%q` name quoting
    maps to Rust `{:?}` string debug format (identical for simple names).
    `prepareQueuedMessage`'s two `ctx.Err()` checks are kept (now genuinely
    separated by attachment resolution).
  - Go's four shell-event constructors (`ShellOutput`, `ShellCommandStarted`,
    `ShellCommandOutput`, `ShellCommandFinished`) collapse into the runtime
    crate's single `Event::ShellOutput` variant (`done` flag distinguishes
    them; spawn failure carries the error on the finished event, as Go's
    `cmd.Run()` failure does).
  - `RunBangCommand`'s goroutine becomes a std thread + dedicated
    current-thread runtime (same pattern as the run threads); stdout/stderr
    copy through `tokio::spawn` reader tasks (the tools-crate shell tool's
    boxed-pipe pattern), each chunk lossy-UTF-8-converted (Go carries raw
    bytes — the App event surface carries strings anyway). Ctx cancellation
    kills the process via `start_kill` + reap after the select (Go's
    `exec.CommandContext` semantics; the finished event carries "context
    canceled" as `cmd.Run()` would return `ctx.Err()`).
  - `CommandOutputWriter` takes `&str` (Go `Write(p []byte)` stores raw
    bytes); accumulation + per-chunk forwarding match Go's Write.
  - The mock's `toggle_pause` override returns `(false, Ok)` — Go's base
    `mockRuntime.TogglePause` is `(false, nil)` while the Rust trait default
    errors; the override keeps App behavior 1:1 with Go's mock.
- **test(app) follow-up slice (2026-12-26)**:
  - `run_bang_command` non-zero exits now carry Go's `cmd.Run()`
    `*exec.ExitError` text (`exit status N`) on the finished event — the
    edge-case test exposed the previous gap (all `Ok` statuses mapped to no
    error). DEVIATION: a signal-killed run reports the generic
    `"exit status: signal"` instead of Go's `signal: <name>` mapping.
  - The pause edge-case mocks (`pause_flipping`/`pause_unsupported`) have no
    Go counterpart — Go's `mockRuntime` carries no pause state; they exist
    to exercise App's collapse paths (`(paused, true)` round trips,
    `(false, false)` on ErrUnsupported).
- **Agent-surfaces slice (2026-12-26)**:
  - `switch_agent` passes the App's `base_ctx` — Go's `SwitchAgent` has no
    ctx parameter ("called from the Bubble Tea event loop, which has no
    context") and uses `a.ctx()`; `base_ctx` is the Rust counterpart.
  - The async trait delegates (`current_agent_tools`, `restart_toolset`,
    `update_session_title`) bridge through `App::block_on` (same constraint
    as the store assertions — panics inside a tokio runtime context).
  - `update_session_title` cancels the in-flight job right after a successful
    persist (title-job slice, 2026-12-26): Go holds `titleMu` around both the
    persist and the cancel; the Rust persist takes no lock (pre-existing
    pattern) and the cancel runs a beat later — a job started in that window
    would be cancelled one step late (DEVIATIONS above). Go's nil-session
    guard stays skipped (non-nullable field).
  - The versioned title event carries no agent context in Go — the Rust
    `Event::SessionTitle` requires one; root-scoped via `AgentContext::new("")`
    (same pattern as the bang events).
  - (Superseded: both are now ported.) `AgentConfigInfo` and `CurrentModelConfigs` were NOT ported: both read
    optional runtime capability interfaces (`agentConfigProvider`,
    `CurrentAgent() *agent.Agent`) the frozen trait lacks (PENDING #2).
- **Residual title-flow test ports (2026-12-26)**:
  - The auto-title job thread runs Go's three phases explicitly: (1) short
    write lock for the inner `prepare` re-check + `title_conversation_messages`
    snapshot + `claim_auto_title` (the claim awaits under the lock — Go's
    `ClaimAutoTitle` holds the session lock across its store call too); (2)
    provider I/O with NO session lock; (3) `finish_title_job` (brief lock for
    the save). The title-job slice had held the WRITE lock across
    `Attempt::generate`; the residual Go tests deadlocked against it (manual
    edits and store reads need the session lock while the generator blocks).
    Error semantics mirror `Attempt::generate` exactly: claim Err → tracing +
    empty state; lost claim / cancelled job ctx → empty (provider never
    called); refine Err → claim + empty; refine `!changed` → keep the stored
    title. The refine branch is re-derived from `start.source ==
    TitleSource::Auto` (`Attempt`'s flag is private; same condition Go's
    `Prepare` uses to pick the branch).
  - Test-local mocks mirror Go's: `ScriptedTitleGen` (Go `scriptedTitleGen`;
    the refine counter increments before calling, as in Go),
    `BlockingTitleGenerator` (Go `blockingTitleGenerator`; Go's `ctx.Done()`
    escape becomes an `unblock` token so a failed test cannot leak the job
    thread), `FailingTitleRuntime` (Go `failingTitleRuntime` — the frozen
    `Runtime` trait cannot be extended by embedding, so the wrapper forwards
    the 15 required methods to an inner `MockRuntime` and overrides
    `update_session_title`/`run_stream`; kept in `tests/title.rs`,
    `src/mock.rs` untouched) and `FailingAutoStore` (Go `failingAutoStore` —
    fails EVERY Store method instead of delegating to an embedded
    `InMemorySessionStore`; the test only ever reaches `update_title_state`,
    so the failure surfaces identically. Its `gate` seam delays the failing
    claim write so the StreamStarted forward lands first deterministically —
    Go's synctest gets that ordering by monopolizing the Run goroutine).
  - Go's `mockRuntime{}` carries a NIL store (memory-only persistence); the
    Rust runtime always exposes a store and `InMemorySessionStore` requires
    the session row, so these tests seed it via `store.add_session` (same
    deviation as `title_generator_contract`).
- **Title re-emit reads `session.title` field directly** (Go `TitleSnapshot()`; superseded
  by `session.title_snapshot()` now that Item 1 landed — use it in `app.rs`).
- **Minimal-slice bus (`app.rs`, 2026-12-26)**:
  - `New` derives the bus `stop_token` as `ctx.cancel.child_token()` (Go `eventsCtx, stopEvents :=
    context.WithCancel(ctx)` — a Go child IS cancelled by its parent; an earlier slice wrongly kept the
    token independent, fixed with the event_lifecycle port). `start`'s owner-watcher (Go
    `context.AfterFunc`) also cancels it; it is a `TICK`-polling std thread (no `AfterFunc` in std).
    Tests that mirror Go's raw `&App{}` literal (nil `eventsDone`) build the App on
    `Context::background()` so cancelling the run ctx leaves the bus running.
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
  re-emit steps landed with the NewSession slice (2026-12-26).
- **Run slice (2026-12-26)**:
  - Go's `Run(ctx, cancel, message, attachments)` folds `cancel` into `ctx.cancel`
    (the Rust Context bundles both). Attachments + recall stamp landed
    (2026-12-26, `qw-a2` Run-stamp slice): `run` takes `attachments: &[Attachment]`,
    builds `multi_content` via `build_user_multi_content` before adding the message
    (no session lock held across it — it locks the session to add attached files),
    and stamps `msg.message.recall = is_recall(&ctx)` (Go
    `msg.Message.Recall = runtime.IsRecall(ctx)`, app.go:655).
    Go's `maybeStartAutoTitle`/`maybeRefineTitle`/title-reset branch landed
    (title-job slice, 2026-12-26 — `run`/`run_with_message` call
    `maybe_start_auto_title` after `run_stream`; `forward_run_stream_events`
    is now `self: &Arc<Self>`, tracks the first root `StreamStarted`, emits
    the title-reset `Event::SessionTitle` and calls `maybe_refine_title` at
    the tail; all dead while `title_gen` is `None` — Go's `titleGen` nil for
    remote runtimes, mirrored).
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
    Run/Retry/RunWithMessage; consumed — take + cancel — by `new_session`/
    `replace_session` since the NewSession slice; Stop is the remaining consumer).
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
- **NewSession/permissions/snapshots slice (2026-12-26)**:
  - Go's `a.ctx` (New stores `WithoutCancel(ctx)`) becomes the `base_ctx` field
    (`ctx.without_cancel()` at construction; `without_cancel` is derived once per
    App, not per call — values kept, parent cancellation dropped, matching Go).
  - `TestApp_NewSession_WithNilSession` is NOT ported: the Rust session field is a
    non-nullable `RwLock<SharedSession>`, so Go's `session: nil` edge case does not
    exist (changing the field to `Option` would ripple through run/retry/
    replace_session — flagged to mgr-a, deliberately not done).
  - `pump_to_events`: Go's intermediate channel has capacity 10; the runtime
    crate's `EventSink::channel()` is unbounded, so the seam has no bound. Go's
    stamp is generation-only (no operation tag) — mirrored with `operation: 0`.
    Go's non-blocking `select … default` becomes `Channel::try_send` (drops when
    the bus is full or stopped, never blocks).
  - Go's `stubSnapshotController` carries an `err` field no test exercises
    (error wrapping is covered by `undo.rs`'s unit tests); the Rust stub keeps
    `files`/`ok` only. Go's `a.session == nil` guards in the undo surface have no
    Rust counterpart (non-nullable session).
  - Go's `signalingLocker` channels become a Mutex+Condvar flag set with
    2s-deadline waits (a broken handshake fails the test instead of hanging the
    suite; Go relies on synctest determinism).
  - `re_emit_startup_info` is `pub(crate)` and `acquire_stream_guard` stays
    `pub(crate)`: Go's in-package tests drive them directly.

- **Elicitation/retire/queue-cancel slice (2026-12-26)**:
  - Go's `composedElicitationMockRuntime` hardcodes one `ElicitationRequest`
    in its fixed RunStream sequence (`StreamStarted → ElicitationRequest →
    StreamStopped`); the port's `MockRuntime::composed_elicitation` delivers
    EVERY scripted elicitation event to the sink before its RunStream mirror
    copy (the ported test's script has the same wire sequence). Go builds
    `&App{}` directly; the ports use `App::new` + `bus_recv` (the same
    observation point).
  - `retire_events` calls `runtime.cancel_elicitations()` unconditionally:
    the trait default is a no-op, which is exactly Go's probe-miss outcome
    (`interface{ CancelElicitations() }` assertion). Go's counting mock is a
    separate type (`cancelingElicitationRuntime`); the Rust trait default
    makes the base `MockRuntime` count too (`cancel_elicit_count`).
  - Go probes `interface{ RetireBackgroundEvents() }` — only `remote.Runtime`
    implements it (`remote_runtime.go:1336`); the port gates the step on
    `is_remote_runtime()`, the trait marker for exactly that runtime set.
    DEVIATION: a future non-remote runtime implementing background retirement
    would need a dedicated probe instead.
  - `retire_events`/`replace_session`/`new_session` receivers became
    `self: &Arc<Self>` (the re-registered background handler needs a
    `Weak<App>`); cross-crate grep found no external callers.
  - `cancel_pending_message` takes no ctx (the trait's `cancel_steer`/
    `cancel_follow_up` don't); Go's `PendingMessageCanceler` probe-miss
    (false) ≡ the trait defaults. No Go pkg/app test — TUI callers only
    (`pkg/tui/page/chat`, `pkg/leantui`).
  - `cycle_agent_thinking_level`/`set_agent_thinking_level` App delegates are
    surface-only (Go mock overrides return `ErrUnsupported`, app_test.go:106/
    110 — the trait default reproduces it); no Go pkg/app test.

## Test map (Go `_test.go` → Rust)

Status reflects the tree as of 2026-12-25: module-internal unit tests exist inline
(`#[cfg(test)] mod tests`); the `src/tests/*` ports land with/after `app.rs`.

| Go test file | Rust location | Status |
|---|---|---|
| `subscriber_test.go` | inline in `src/subscriber.rs` | ported inline — `TestEventQueueWakeupAndDrain` → `queue_wakeup_and_drain` (1/1); EventQueue/BestEffortBuffer unit cases also inline |
| `operation_test.go` | `src/tests/operation.rs` | **ported (1 test)** — `TestOperationIdentity`; the `operationEvent` tag rides the `bus::Stamped` envelope (PENDING #1), bus unit cases inline in `bus.rs` |
| `merge_events_test.go` | inline in `src/eventmerge.rs` | ported inline (4 tests) |
| `fanout_test.go` | `src/tests/fanout.rs` | **ported (2 tests)** — turn-boundary evicts pending delta + droppable dropped on overflow; `BestEffortBuffer::snapshot` seam, `throttle_duration_ms` shortened through `Arc<App>` |
| `event_generation_test.go` | `src/tests/event_generation.rs` | **7/7 ported** — the 2 detached-callback cases (`TestDetachedCallbacksKeepOriginAcrossReplacement`, `TestCanceledDetachedAccountingStillDeliversWithOriginalGeneration`) landed once the trait grew `on_*_with_context`; Start registers plain then contextual sinks (a runtime implementing both keeps the contextual one, as Go LocalRuntime's setters clear each other) and `MockRuntime` captures the contextual handlers (Go `contextualEventsRuntime`). Background plain-sink ctx is `event_context(ctx)` for remote runtimes (Go RetireBackgroundEvents probe) |
| `reliable_subscriber_test.go` | `src/tests/reliable_subscriber.rs` | **ported (4 tests + cancel-owner subtests)** — `New`/`Start`/`SubscribeReliable`/`sendEvent` + `MockRuntime`; synctest replaced by `Gate`/`wait_until`/per-event witness sync (DEVIATIONS) |
| `event_lifecycle_test.go` | `src/tests/event_lifecycle.rs` | **5/5 ported** — `TestEventBusOwnerCancellation` (both subtests) → `event_bus_owner_cancellation`, `TestEventBusSurvivesSubscriberCancellation` → `event_bus_survives_subscriber_cancellation`, `TestEventBusCancellationUnblocksProducer` → `event_bus_cancellation_unblocks_producer`, `TestReplacementStartupDiscardsCanceledTail` → `replacement_startup_discards_canceled_tail`, `TestAppDrainsProducersAfterTeardown` (startup/replacement/compaction) → `app_drains_producers_after_teardown`; mock `MockRuntime::teardown_events` (Go `teardownEventsRuntime`); edge `compact_session_synthesizes_skipped_completion` added |
| `app_test.go` | `src/tests/run.rs` (run slice) + `src/tests/app.rs` (rest) | **run/forward slice ported (9 tests)** — `TestApp_Run_HoldsStreamGuardForStreamDuration`, `TestApp_AcquireStreamGuard_NoopWhenUnset`, `TestApp_Retry_SuppressesReEmittedUserMessage`, `TestForwardRunStreamEvents_SynthesizesRootStreamStopped` (5 subtests × 3 entry points), `TestElicitationDeliveryAcrossEntryPoints` mirrored + unmirrored cases (3 entry points each; mirrored case landed 2026-12-26). **Slice-3b (5 tests, `tests/app.rs`)**: `TestApp_Start_ForwardsBackgroundEvents`, `TestApp_Start_ForwardsElicitationRequests`, `TestApp_SendEvent_DeliversElicitationWithoutDedupe`, `TestApp_ResumeElicitation_ForwardsID`. **NewSession/snapshots slice (8 tests, `tests/app.rs`)**: `TestApp_NewSession_PreservesSafetyPolicy` (strict+balanced subtests), `TestApp_NewSession_PreservesPriorSafetyPolicy`, `TestApp_UndoLastSnapshot`, `TestApp_UndoLastSnapshot_NoSnapshot`, `TestApp_UndoLastSnapshot_NoController`, `TestApp_SnapshotsEnabled_DoesNotRequireSession` + edge case `new_session_reemits_startup_info` (mock counter; not a Go test). `TestApp_NewSession_WithNilSession` skipped (non-nullable session field, DEVIATIONS). **Model-state slice (2026-12-26)**: `app_working_dir_test.go`'s `TestApp_NewSession_PreservesSessionOptions` (AllowedDirectories assertion landed 2026-12-26 — PENDING #11 closed). **Agent-surfaces slice (2026-12-26)**: `TestApp_UpdateSessionTitle` (app_test.go:516) **1/3 subtests** — "updates title in session" ported with edge additions (event carries session ID + bumped version + manual source); "returns error when no session" skipped (non-nullable session field, DEVIATIONS); "supersedes in-flight auto title generation" **ported with the title-job slice (2026-12-26)** as `app_update_session_title_supersedes_in_flight_title_job` (edge addition: the superseded job's cancel fired). **Title-job slice (2026-12-26)**: `TestApp_RegenerateSessionTitle` (app_test.go:706) **2/3 subtests** — `app_regenerate_session_title` ports "no title generator" + "ErrTitleGenerating when already generating"; "no session" skipped (non-nullable field). **Residual ports landed (2026-12-26)**: those five tests live in Go's `title_generator_test.go`, not this file — see that row. **test(app) follow-up (2026-12-26)**: `TestApp_WithRecallFlagsUserMessages` (app_test.go:793) **ported 1:1** (Run-stamp slice, 2026-12-26) — the Run part's `msgs[0].Message.Recall` assertion lands (`App::run` stamps `msg.message.recall` from ctx, Go app.go:655) and the queue entries carry the recall flag end-to-end (steer `true` / follow-up `false` via `runtime::message_queue::with_recall`, unblocked by `7321d3e`). Remaining app_test.go cases (permissions-info command surface beyond `permissions_info`, `TestApp_CurrentAgentThinkingLevels_*` PENDING #2, compact PENDING #2, `SendMsg`/`inject_user_message` PENDING #6) land with their slices |
| `session_lifecycle_test.go` | `src/tests/app.rs` (scope + guard-drop cases) | **4/4 ported (2026-12-26)** — `TestAppRunKeepsWorkScopedToOriginalSession` (Run + RunWithMessage), `TestAppRunDropsCanceledWorkWaitingForStreamGuard` (Run + RunWithMessage; `signalingLocker` → condvar `SignalingGuard`), `TestAppBackgroundWorkSnapshotsSessionBeforeReplace` — **2/3 entries**: Start + `reEmitStartupInfo` (the `RunSkillFork` entry is blocked, PENDING #2). `TestGenerateTitleKeepsOriginalSession` **ported (2026-12-26, residual slice)** as `generate_title_keeps_original_session` in `src/tests/title.rs` (App::new + bus_recv observation instead of Go's raw `&App{}` events channel — DEVIATIONS) |
| `app_test.go` (attachments + fan-out) | `src/tests/attachments.rs` | **ported** — `TestApp_DropAttachedFile` 5/6 subtests (no-session skipped: non-nullable field), `TestResolveAttachedFile_RelativePath`, `TestApp_SubscribeWith_FanOutToMultipleSubscribers`; `App::drop_attached_file` + `resolve_attached_file` landed. Still blocked: `TestApp_ResolveSkillCommand_*` (no `CurrentAgentSkillsToolset` on the trait), `TestApp_InjectUserMessage` (bus carries runtime events only; `SendMsg` is a TUI message), (live-session + thinking-level cases now ported, see `capabilities.rs`) |
| `app_test.go` (review probes) | `src/tests/run.rs` | **ported** — `TestReview_RemoteRuntimeElicitationIsStillDelivered` → `review_remote_runtime_elicitation_is_still_delivered` (mock `.remote()` marker), `TestReview_ForegroundElicitationIsNotDeliveredTwice` → `review_foreground_elicitation_is_not_delivered_twice`, `TestApp_IsRemoteRuntime_ConcreteClassification` → `app_is_remote_runtime_classification` (adapted: marker mocks stand in for `LocalRuntime`/`remote.Runtime`; nil-App case has no Rust counterpart). `TestMustSkipMirroredElicitation_ConcreteRuntimeClassification` skipped: the concrete runtimes' markers are asserted in their own crates. `App::is_remote_runtime` landed |
| `app_working_dir_test.go` | `src/tests/app.rs` | **ported 1:1 (2026-12-26)** — `TestApp_NewSession_PreservesSessionOptions` (`AllowedDirectories` assertion landed with the elicitation/retire slice, PENDING #11 closed) |
| `queue_session_test.go` | `src/tests/queue_session.rs` | **2/2 ported (2026-12-26)** — `TestQueueMessageRejectsCancelledSubmission` (steer + follow-up subtests), `TestQueueMessageUsesSessionSnapshot` (steer + follow-up subtests; the attachment lands on the *original* session only after `ReplaceSession`, the runtime receives exactly the returned entry with non-empty ID + MultiContent) |
| `generated_file_test.go` + thinking-levels/live-session cases of `app_test.go` | `src/tests/capabilities.rs` | **ported (10)** — the runtime trait gained optional capability methods (commit `feat(runtime): … (for app)`: `current_agent_thinking_levels`/`resolve_current_agent_thinking_levels`, `live_sessions`/`compact_live_session`, `can_resolve_generated_files`/`resolve_generated_file`; `None`/`false` defaults = Go's type-assertion miss) + `runtime::LiveSession`. App methods of the same names landed. DEVIATIONS: unsupported errors are returned unwrapped (Go prefixes e.g. "targeted session compaction:") so `is_unsupported` matches; `CompactLiveSession`'s synchronous `EventSinkFunc` is a channel sink + forwarder thread; Go's `harness.ErrDiscoveryPending` sentinel is asserted by message |
| `model_state_test.go` | `src/tests/model_state.rs` | **ported (3/3, 2026-12-26)** — `TestAppModelStateSwitching`, `TestAppModelStateRejectedSwitch` (plain + `ErrUnsupported` errors), `TestAppModelStateConcurrentReaders` (persistence + model-picker readers) |
| `skills_fork_test.go` | — | **blocked**: trait lacks `CurrentAgentSkillsToolset`/`RunSkillFork` (PENDING #2) |
| `title_generator_test.go` | `src/tests/title.rs` | **ported (2026-12-26, title-job slice)** — `title_generator_contract` (all 3 subtests of `TestTitleGeneratorContract`: success/empty/failure; edge deviation: Go's nil-store mock becomes a seeded `InMemorySessionStore`) + `nil_title_generator` (`TestNilTitleGenerator`: app-level refusal + `Generator::new(vec![])` is None; Go's typed-nil subtest has no Rust equivalent — DEVIATIONS). **Residual slice landed (2026-12-26, 5 tests)** — `app_title_refinement_and_manual_supersession` (`TestApp_TitleRefinementAndManualSupersession`, :147), `app_refines_when_initial_title_lands_after_refinement_turn` (:188), `app_failed_manual_save_preserves_job_and_failed_persist_clears_spinner` (:210), `app_regenerate_respects_concurrent_manual_edit` (:272), `app_regenerate_replaces_auto_job` (:306); mocks `ScriptedTitleGen`/`BlockingTitleGenerator`/`FailingTitleRuntime`/`FailingAutoStore` — DEVIATIONS) |
| `transcript/transcript_test.go` | inline in `src/transcript.rs` | ported inline (8/8: simple, assistant_message, assistant_message_with_reasoning, tool_calls, user_message_{image,pdf,text}_document, format_bytes); goldens copied to `crates/app/testdata/transcript/` (7 files) |
| `export/html_test.go` | — | pending (PENDING #10) |

Go's `synctest` has no Rust equivalent; tests use real async with bounded waits
(`tokio::time::timeout`) and deterministic seams (pub(crate) fields, same-crate tests).

## Test counts

Gate green 2026-12-26 (`cargo test --offline -p ruagent-app` + `cargo clippy --offline
-p ruagent-app --all-targets --no-deps -- -D warnings`, zero warnings):

| Module | Tests |
|---|---|
| `app.rs` | 4 (attachment-helper edge tests — inline wrap formatting, missing-file reject + not-attached, unsupported-MIME recorded-not-inlined, data-branch Document part; not Go ports) |
| `bus.rs` | 4 |
| `eventmerge.rs` | 4 |
| `subscriber.rs` | 4 (3 unit + `queue_wakeup_and_drain` = Go `TestEventQueueWakeupAndDrain`) |
| `stream_guard.rs` | 3 |
| `undo.rs` | 3 |
| `side_query.rs` | 1 |
| `transcript.rs` | 8 (all of `transcript_test.go`, golden-file asserted) |
| `tests/reliable_subscriber.rs` | 5 (4 `reliable_subscriber_test.go` ports + cancel-owner subtest) |
| `tests/operation.rs` | 1 (`TestOperationIdentity`) |
| `tests/event_generation.rs` | 5 (of 7; 2 blocked on PENDING #2 — WithContext sink probes) |
| `tests/fanout.rs` | 2 (all of `fanout_test.go`) |
| `tests/run.rs` | 10 (run/forward slice of `app_test.go`; the 5 synth-stop tests + both elicitation-delivery tests loop 3 entry points internally) |
| `tests/app.rs` | 27 (slice-3b: 4 `app_test.go` Start-wiring ports + `TestAppRunKeepsWorkScopedToOriginalSession`; NewSession slice: 6 `app_test.go` ports + `new_session_reemits_startup_info` edge case + `TestAppRunDropsCanceledWorkWaitingForStreamGuard` + `TestAppBackgroundWorkSnapshotsSessionBeforeReplace` (2/3 entries); model-state slice: `new_session_preserves_session_options`; queue/bang slice: `run_bang_command_streams_output` smoke test — not a Go port; test(app) follow-up: `app_with_recall_flags_user_messages` (full Go port 1:1 since the Run-stamp slice) + 5 edge cases — `toggle_pause_round_trip`, `toggle_pause_while_idle`, `run_bang_command_reports_nonzero_exit`, `run_bang_command_empty_command`, `run_with_file_attachment_records_path_and_multicontent` — not Go ports; agent-surfaces slice: `app_update_session_title` (Go port 1/3 subtests) + `agent_tool_surfaces_delegate` + `plain_text_transcript_and_session_store` smoke tests — not Go ports; title-job slice: `app_update_session_title_supersedes_in_flight_title_job` (Go port, supersedes subtest) + `app_regenerate_session_title` (Go port 2/3 subtests)) |
| `tests/title.rs` | 8 (all of `title_generator_test.go` — contract 3 subtests + nil-generator + the 5 residual refinement-flow tests, 2026-12-26; typed-nil gap documented) + `generate_title_keeps_original_session` (`session_lifecycle_test.go`, residual slice) |
| `tests/queue_session.rs` | 2 (all of `queue_session_test.go`) |
| `tests/model_state.rs` | 3 (all of `model_state_test.go`) |
| **total** | **142 passed, 0 failed** (2026 refresh: + replay 20, event_lifecycle 6, event_generation +2, attachments 7, run +3; see per-file rows above for older modules) |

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
- 2026-12-26: NewSession/permissions/snapshots slice code-complete —
  `new_session` (flag preservation incl. prior-policy toggle memory, run-cancel
  consumption, `base_ctx` re-emit), `replace_session` completed (run-cancel +
  `apply_session_model_overrides` — trait defaults `set_agent_model`/
  `supports_model_switching` suffice, PENDING #4 half-closed — + re-emit),
  `re_emit_startup_info`/`pump_to_events` (+ `Channel::try_send`), snapshot
  surface (`Opt::SnapshotController` + 5 methods), `permissions_info`/
  `has_permissions`; mock gained `startup_emits` counter,
  `background_session_capture` and Go-mock model-switching overrides. 9 new
  tests (`tests/app.rs`: 62 total, 3× stable runs), clippy zero warnings.
  Skipped: `TestApp_NewSession_WithNilSession` (non-nullable session field —
  DEVIATIONS; not changing the field without mgr-a's call). READY sent to
  `mgr-a`.
- 2026-12-26: mgr-a committed `9d23368` (NewSession/permissions/snapshots slice,
  62 tests) and approved all 3 documented deviations.
- 2026-12-26: model-state slice code-complete — `current_agent_model`/
  `track_current_agent_model`/`set_current_agent_model`/`available_models`/
  `supports_model_switching` (PENDING #4 fully closed) + `current_mcp_prompts`/
  `execute_mcp_prompt` delegation (trait defaults landed) + mock `model_state`/
  `with_store` builders. Tests (+4 → 66 total, 3× stable): all 3
  `model_state_test.go` ports + `app_working_dir_test.go` port (AllowedDirectories
  assertion skipped, PENDING #11 new). Ledger refreshed: PENDING #2 trait-gap list
  (AvailableModels/toolset-statuses/MCP-prompt surfaces landed since last refresh;
  `SwitchAgent` now unblocked, no Go test, not ported), test map, counts 62→66.
  READY sent to `mgr-a`.
- 2026-12-26: mgr-a committed `1ead7b3` (model-state slice, 66 tests) and
  approved all 3 deviations.
- 2026-12-26: queue/toggle-pause/bang slice code-complete — `steer`/
  `follow_up` (recall stamping) + `*Message`/`Queue*Message(_ForSession)`/
  `prepare_queued_message` (attachments parameter deferred with PENDING #6),
  `toggle_pause`, `run_bang_command` + `CommandOutputWriter`; mock gained
  `queue_capture` + Go-mock `TogglePause` override. Tests (+2 → 68 total, 3×
  stable): `TestQueueMessageRejectsCancelledSubmission` + the
  `run_bang_command_streams_output` smoke test (not a Go port —
  `RunBangCommand` has no `pkg/app` test; exercises the spawned-process
  path end to end).
  `TestQueueMessageUsesSessionSnapshot` stays blocked (PENDING #6/#5).
  Notes: no App-level `ToggleYolo` exists in Go pkg/app (it is a TUI
  message/keybinding — nothing to port); compact stays blocked (trait lacks
  `live_sessions`/`compact_live_session`, PENDING #2). READY sent to
  `mgr-a`.
- 2026-12-26: mgr-a committed `a9f9868` (queue/toggle-pause/bang slice, 68
  tests) and approved all 3 deviations.
- 2026-12-26: test(app) follow-up slice — `TestApp_WithRecallFlagsUserMessages`
  (app_test.go:793) ported PARTIALLY: queue-entry recall assertions land 1:1
  (`with_recall` from `7321d3e`); the Run part's `msgs[0].Message.Recall`
  assertion stays blocked (PENDING #9 — `chat.Message` has no `recall`
  field). Edge cases (+4): `toggle_pause_round_trip` /
  `toggle_pause_while_idle` (new mock `pause_flipping`/`pause_unsupported`
  builders) and `run_bang_command_reports_nonzero_exit` /
  `run_bang_command_empty_command`. The non-zero-exit case exposed a
  fidelity gap — `run_bang_command` now carries Go's `cmd.Run()` ExitError
  text (`exit status N`) on the finished event (DEVIATIONS: signal-killed
  runs report a generic string). Tests (+5 → 73 total, 3× stable), clippy
  zero warnings. `TestQueueMessageUsesSessionSnapshot`'s blockers
  (`messages.Attachment` PENDING #6 + `Session::attached_files_snapshot`
  PENDING #5) confirmed named in the test map + PENDING list. READY sent to
  `mgr-a`.
- 2026-12-26: mgr-a committed `934adf4` (test(app) follow-up, 73 tests) and
  praised the `run_bang_command` exit-status catch.
- 2026-12-26: agent-surfaces slice — title flow re-verified BLOCKED
  (`sessiontitle.rs` still lacks `Prepare`/`Attempt`/`Source`, PENDING #3), so
  per mgr-a: `switch_agent` + remaining portable surfaces landed. With tests:
  `update_session_title` delegate (persist + versioned `Event::SessionTitle`;
  Go `TestApp_UpdateSessionTitle` 1/3 subtests ported — nil-session skipped,
  title-job subtest PENDING #3) + mock `update_session_title` now applies
  `set_title` like Go's mock. Surface-only (no Go tests, Go mocks are no-ops):
  `current_agent_tools`/`current_agent_toolset_statuses`/`restart_toolset`
  (async ones `block_on`-bridged), `refresh_agent_info`,
  `plain_text_transcript`, `session_store`. NOT ported: `AgentConfigInfo`/
  `CurrentModelConfigs` (optional capability interfaces absent from the frozen
  trait — added to PENDING #2). Tests (+3 → 76 total, 3× stable), clippy zero
  warnings. Transient red mid-slice: `ruagent-mcp` broke under another agent's
  in-flight edit (blocked the shared dep graph for ~2 min); its owner fixed it,
  gate re-run green — nothing touched on my side. READY sent to `mgr-a`.
- 2026-12-26: Step 1 (PENDING #9 field, `qw-a2` worktree) — `chat::Message.recall`
  landed in `crates/core/src/chat.rs` (between `multi_content` and
  `reasoning_content`, mirroring Go field order; Go `pkg/chat/chat.go:63-65`
  `Recall bool json:"recall,omitempty"`, `#[serde(default, skip_serializing_if =
  "is_false")]`) + test `message_recall_follows_go_omitempty` (default omits the
  key, `true` round-trips on the wire, missing key deserializes `false` for
  pre-recall sessions, explicit `false` is accepted and omitted again). Go's
  `pkg/chat/*_test.go` contain no recall cases to port (grep-verified). Workspace
  sweep confirmed no exhaustive `chat::Message` literals (all constructions use
  `..Default::default()`), so the additive field breaks no dependent crate.
  Gate: `cargo test --offline -p ruagent-core` 109 passed (+1), clippy zero
  warnings. Pre-existing workspace red observed, NOT from this slice and not
  touched: worktree-base `ruagent-tui` calls `tools::Tool::display_name` while
  the base `ruagent-core` lacks it — shared-tree `main` has both (the core
  method landed after the worktree base); flagged to `mgr-a`.
- 2026-12-26: Step 2 (PENDING #6 `Attachment`, `qw-a2` worktree) —
  `tui::messages::Attachment` landed (`crates/tui/src/messages/{mod.rs,session.rs}`
  + `pub mod messages;` in `crates/tui/src/lib.rs`), 1:1 with Go
  `pkg/tui/messages/session.go:10-29` (six fields; plain `Debug, Clone,
  PartialEq, Eq, Default` — Go carries no json tags). No Go Attachment tests
  exist in `pkg/tui/messages`; 2 edge tests added (shapes mirror
  `targeted_editor_routing_test.go:66-72`, marked not-Go-ports). Module
  standalone-verified (rustc test 2/2, clippy-driver zero warnings) — the
  crate gate is blocked by the PRE-EXISTING base red above (worktree tui
  calls `Tool::display_name`, base core lacks it; shared `main` has both).
  Base-refresh requested from `mgr-a`. Coordinated with `mgr-c`: scope split
  acknowledged (Attachment = qw-a2; rest of the messages package + consumer
  signatures = `glm-c1`). Ledgers: app.md PENDING #6/#-test-map updated,
  tui.md module map + test ledger + third-round note updated.
- 2026-12-26: PENDING #5 (`qw-a2` worktree, base `b5bae1d`) — session
  attached-file methods landed in `crates/runtime/src/session/mod.rs` next to
  `add_attached_file`: `remove_attached_file` (Go `session.go:1620-1631`,
  removes preserving order, reports presence; `false` for empty/absent incl.
  the `slices.Index < 0` case), `attached_files_snapshot` (`1633-1639`,
  independent clone) and `with_attached_files` (Go `WithAttachedFiles` Opt,
  `2043-2051`, delegates to `add_attached_file` so empty/relative/dupes drop
  and order preserves). Tests in `session/tests.rs`: 9 ports 1:1 from
  `pkg/session/session_options_test.go` — `TestAddAttachedFile` 4/4 subtests,
  `TestRemoveAttachedFile` 4/4 subtests, `TestWithAttachedFiles` →
  `with_attached_files_seeds_and_drops_invalid`; former
  `attached_files_absolute_and_deduped` folded into the 1:1 set (subsumed).
  Temp-dir absolute paths mirror Go `filepath.Join(t.TempDir(), …)` via a
  `temp_abs` helper (paths never touched on disk). `session/tests.rs` 43 → 51
  tests; suite 383 passed / 0 failed; clippy `-D warnings` clean. Docs:
  app.md PENDING #5 → LANDED + `TestQueueMessageUsesSessionSnapshot`
  test-map line (now blocked only on app-side attachment wiring — queue
  surface carries no attachments parameter), runtime.md Session test parity
  gains the `session_options_test.go` attached-file row (file's other funcs
  out of slice scope). READY sent to `mgr-a`.
- 2026-12-26: Attachment slice (`qw-a2` worktree, base `4844537`) — queue-path
  attachment wiring landed in `crates/app/src/app.rs`: `build_user_multi_content`
  (Go `app.go:661-715`), `process_file_attachment` (`725-820`),
  `process_inline_attachment` (`1017-1022`) + a `warn_skipped_attachment`
  helper for the eight `Skipped attachment %s: %s` Warning sites; the seven
  queue methods (`steer_message`, `queue_steering_message(_for_session)`,
  `follow_up_message`, `queue_follow_up_message(_for_session)`,
  `prepare_queued_message`) now take `attachments: &[Attachment]` after
  content, and `prepare_queued_message` builds `multi_content` via
  `build_user_multi_content` when non-empty (both `ctx.Err()` checks kept,
  now genuinely separated). Outdated PENDING #6 attachment DEVIATION comments
  removed (the error-path msg DEVIATION kept). `crates/app/Cargo.toml` gains
  `ruagent-tui = { path = "../tui" }` (same form as leantui; no cycle — tui
  does not depend on app). Tests: `TestQueueMessageUsesSessionSnapshot`
  ported 1:1 into `tests/queue_session.rs` (steer + follow-up; attachment
  lands on the original session only, runtime receives the returned entry
  with non-empty ID + MultiContent) — queue_session_test.go now 2/2; 4
  attachment-helper edge tests added in `app.rs` `attachment_tests` (not Go
  ports: inline wrap formatting, missing-file reject + not-attached,
  unsupported-MIME recorded-not-inlined, data-branch Document part);
  callers in `tests/app.rs` pass `&[]`. `TestQueueMessageUsesSessionSnapshot`
  unblocked end-to-end (PENDING #5 + #6 attachments + core helpers). Docs:
  PENDING #8 → LANDED (core chat helpers), PENDING #6 updated (queue-path
  signatures landed; Run/SendMsg/inject_user_message remain with `glm-c1`),
  DEVIATIONS queue entry updated, test map 2/2, test totals 76 → 81.
  Gate: `cargo test --offline -p ruagent-app` 81 passed / 0 failed; clippy
  `-D warnings` clean. READY sent to `mgr-a`.
- 2026-12-26: Run-stamp slice (`qw-a2` worktree) — `App::run` wired for
  attachments + recall (Go `app.go:635-661`): signature now
  `run(self: &Arc<Self>, ctx, message: &str, attachments: &[Attachment])`
  (cancel stays folded into ctx — DEVIATION kept; outdated PENDING #6/#9
  notes dropped from its doc comment). Inside the spawned thread, after the
  stream-guard/cancel check and before adding the message:
  `multi_content` built via `build_user_multi_content` when attachments are
  non-empty (no session lock held across it — it locks the session to add
  attached files), then `Message::user(message)` + `msg.message.multi_content`
  + `msg.message.recall = is_recall(&ctx)` (Go `session.UserMessage(message,
  multiContent...)` + `msg.Message.Recall = runtime.IsRecall(ctx)`).
  Callers updated to pass `&[]`: `tests/run.rs` (2 sites), `tests/app.rs`
  (3 sites); cross-crate grep found no other `App::run` call sites.
  `TestApp_WithRecallFlagsUserMessages` now fully ported 1:1 — the Run-half
  `msgs[0].message.recall` assertion lands (PENDING #9 closed); 1 edge test
  added (not a Go port): `run_with_file_attachment_records_path_and_multicontent`
  (Run with a file attachment → non-empty multi_content carrying message +
  inlined content, path recorded on the session). Docs: module-map run row +
  queue row + Remaining, DEVIATIONS Run-slice entry, PENDING #6/#9 updated,
  test map app_test.go row complete, test totals 81 → 82. Gate:
  `cargo test --offline -p ruagent-app` 82 passed / 0 failed; clippy
  `-D warnings` clean. Uncommitted per instruction; READY sent to `mgr-a`.
- 2026-12-26: title-job slice (`qw-a2` worktree, uncommitted) — App-level
  title flow landed in `src/app.rs`: `ActiveTitleJob` (Go `activeTitleJob`,
  app.go:45) + `TitleGeneratingError` (Go `ErrTitleGenerating`, app.go:2079)
  + `title_gen: Option<Arc<dyn sessiontitle::Source>>` / `title_jobs:
  Mutex<HashMap<..>>` fields + `Opt::with_title_generator` +
  `is_title_generating`/`has_active_spinner_title_job`/`start_title_job`
  (manual-over-auto supersedes + prev cancel; job ctx =
  `without_cancel` + fresh `CancellationToken`) + `finish_title_job`
  (ptr_eq ownership check + remove under the jobs lock; superseded → return
  without cancel; manual → `save_manual_title(version)`, auto →
  `save_auto_title(claim)`; persist errors → `tracing::error!`; applied +
  version bump → versioned `Event::SessionTitle` + `maybe_refine_title`;
  else spinner jobs with unchanged version → empty-title event;
  `job.cancel.cancel()` last) + `maybe_start_auto_title` (double-prepare:
  outer eligibility gate + inner re-check under the session write lock —
  `Attempt` borrow can't cross the thread boundary; DEVIATION: the job
  thread holds the write lock across `Attempt::generate`) +
  `maybe_refine_title` + `regenerate_session_title` (self: &Arc<Self>;
  no-gen → "title regeneration not available"; busy →
  `TitleGeneratingError`; thread runs `Source::generate` directly, failure →
  tracing + empty title) + `update_session_title` now cancels/removes the
  in-flight job after a successful persist (Go's `titleMu`-around-persist
  not replicated — DEVIATION) + wiring: `run`/`run_with_message` call
  `maybe_start_auto_title` after `run_stream`; `forward_run_stream_events`
  receiver `&self` → `&Arc<Self>` (3 call sites already hold
  `Arc<App>`), `saw_root_start`/`is_root_start` tracking + first-root-start
  title-reset `Event::SessionTitle` + tail `maybe_refine_title`. Tests
  (+4 → 86): `tests/title.rs` (new module) — `title_generator_contract`
  (`TestTitleGeneratorContract` all 3 subtests; seeded-store edge deviation
  vs Go's nil-store mock) + `nil_title_generator` (`TestNilTitleGenerator`;
  typed-nil subtest has no Rust equivalent — DEVIATION); `tests/app.rs` —
  `app_update_session_title_supersedes_in_flight_title_job` (supersedes
  subtest + edge: job cancelled) + `app_regenerate_session_title` (2/3
  subtests; no-session unreachable). NOT ported (residual, documented in
  PENDING #3): the 5 refinement-flow app_test.go cases +
  `TestGenerateTitleKeepsOriginalSession`. Docs: module-map app row,
  PENDING #3 → LANDED, DEVIATIONS update_session_title + run entries,
  test map app_test.go/title_generator_test.go rows, totals 82 → 86.
  Gate: `cargo test --offline -p ruagent-app` 86 passed / 0 failed; clippy
  `-D warnings` clean (2× `#[allow(clippy::await_holding_lock)]` on the
  persist/generate paths, codebase pattern). Uncommitted per instruction;
  READY sent to `mgr-a`.

- 2026-12-26: residual title-flow test slice (`qw-a2` worktree, uncommitted) —
  all 6 remaining Go title tests ported to `tests/title.rs`:
  `app_title_refinement_and_manual_supersession` (title_generator_test.go:147),
  `app_refines_when_initial_title_lands_after_refinement_turn` (:188),
  `app_failed_manual_save_preserves_job_and_failed_persist_clears_spinner`
  (:210), `app_regenerate_respects_concurrent_manual_edit` (:272),
  `app_regenerate_replaces_auto_job` (:306),
  `generate_title_keeps_original_session` (session_lifecycle_test.go:224).
  Production fix the ports mandated: the title-job thread held the session
  WRITE lock across `Attempt::generate` — tests 3a/4/5 deadlocked against the
  shipped code (IsTitleGenerating/UpdateSessionTitle/RegenerateSessionTitle
  need the session lock while the generator blocks). `maybe_start_auto_title`
  now orchestrates Go's three phases: short write lock (inner `prepare`
  re-check + `title_conversation_messages` snapshot + `claim_auto_title`,
  which still awaits under the lock — Go's `ClaimAutoTitle` locks per-op the
  same way) → provider IO with NO lock → `finish_title_job`; error semantics
  mirror `Attempt::generate` (automatic.go) exactly, the refine branch is
  re-derived from `start.source == TitleSource::Auto` (Attempt's flag is
  private). Test-local mocks: `ScriptedTitleGen`/`BlockingTitleGenerator`/
  `FailingTitleRuntime` (15-method forward + 2 overrides; `src/mock.rs`
  untouched per instruction)/`FailingAutoStore` (all-methods Err + gate seam
  for the StreamStarted-before-claim-failure ordering Go's synctest
  guarantees). Go nil-store mocks → seeded `InMemorySessionStore` (same
  deviation as the contract test). Docs: module-map app row, PENDING #3
  residual list closed, DEVIATIONS new residual-slice block, test map
  app_test.go/session_lifecycle_test.go/title_generator_test.go rows,
  totals 86 → 92. Gate: `cargo test --offline -p ruagent-app` 92 passed /
  0 failed (3 runs, no `reliable_subscriber` flake); clippy `-D warnings`
  clean. Uncommitted per instruction; READY sent to `mgr-a`.
- 2026-12-26: elicitation/retire/queue-cancel slice (`qw-a2` worktree,
  uncommitted) — the #3584 mirrored-delivery case landed end-to-end:
  `forward_run_stream_events` probes `mirrors_elicitation_on_run_stream()`
  once per stream and skips RunStream elicitation copies when true (Go
  `mustSkipMirroredElicitation`, app.go:845-870); mock gained
  `MockRuntime::composed_elicitation` (Go `composedElicitationMockRuntime`:
  sink delivery precedes the RunStream mirror copy) + test
  `mirrored_elicitation_is_delivered_once_across_entry_points` (3 entry
  points). `retire_events` now runs Go's full sequence
  (event_generation.go:22): unconditional `cancel_elicitations` (trait
  default ≡ probe miss), queue retire, and — gated on `is_remote_runtime`
  (Go's `RetireBackgroundEvents` probe; only remote.Runtime implements it,
  remote_runtime.go:1336) — `retire_background_events` + background-handler
  re-registration with the fresh generation; receivers
  `retire_events`/`replace_session`/`new_session` became
  `self: &Arc<Self>` (no external callers, grep-verified). Test
  `retire_events_cancels_pending_elicitations` ports
  `TestRetireEventsCancelsPendingElicitations` (mock `cancel_elicit_count`).
  Surface-only ports (no Go pkg/app tests): `cancel_pending_message` (Go
  `CancelPendingMessage`, TUI callers) + `cycle_agent_thinking_level`/
  `set_agent_thinking_level` (Go mock overrides return ErrUnsupported).
  `TestApp_NewSession_PreservesSessionOptions` now asserts
  `AllowedDirectories` (runtime `allowed_directories` landed — PENDING #11
  closed). event_generation 5/7 (remaining 2 need the WithContext sink
  probes, PENDING #2 refreshed). Tests (+2 → 94 total), clippy zero
  warnings. Docs: module-map rows, PENDING #2/#11, DEVIATIONS new slice
  block, test map, counts 92 → 94. Gate:
  `cargo test --offline -p ruagent-app` 94 passed / 0 failed; clippy
  `-D warnings` clean. Uncommitted per instruction; READY sent to `mgr-a`.

## `pkg/app/export` → `crates/app/src/export/`

`html.go` → `export/html.rs`; the embedded `export.css`/`export.html`/`export.js`
are vendored verbatim beside it (`include_str!`). Go tests 3/3 in `html.rs`
(`render_markdown_escapes_raw_html` (5 cases), `generate_escapes_assistant_html`,
`sanitize_filename_keeps_valid_utf8`), plus port additions for the hand-written
template, date formatting, `to_file`, and the Markdown renderer (`markdown.rs`, 4).

Deviations:
- **Markdown**: goldmark (+GFM, safe mode) has no workspace counterpart and no
  Markdown crate is a dependency, so `export/markdown.rs` renders the CommonMark/GFM
  subset assistant replies use, with goldmark's safe-mode behaviour (raw HTML →
  `<!-- raw HTML omitted -->`, dangerous link destinations emptied). Edge cases of
  CommonMark's delimiter and list rules are simplified.
- **Templates**: `html/template` is written out directly; substituted values get
  `html/template`'s text/RCDATA escaping (`& ' < > " +`, NUL).
- **Dates** are formatted in UTC (`SessionData::created_at` is a `SystemTime`): the
  crate has no chrono/time-zone dependency; Go formats in the time's own location.
- `App::export_html` (Go `app.go:2075`) is not wired: the App export method is part of
  the remaining session-lifecycle slice.

## `pkg/replay` → `crates/app/src/replay.rs`

`replay.go` ported 1:1 (TurnsOf, Compare, CompareSessions, PrintResult, sanitize/truncate, 32-level
sub-session bound, 120-rune / 10-call print caps). `programstatus`, `programresume` and
`runregistry` already live in `crates/support` (ledgers `docs/port/{programstatus,programresume,runregistry}.md`, done).

Deviations:
- Go `Result` → `CompareResult` (avoids shadowing `std::result::Result`); JSON tags identical.
- Go `*session.Session` nil → `Option<&Session>`; Go reads `MessagesSnapshot()` under the session lock, Rust
  borrows `&Session` (the borrow checker already excludes concurrent writes).
- Argument equality decodes JSON like Go (`any`, numbers as float64): a custom `json_equal` treats `1` and `1.0`
  as equal, which plain `serde_json::Value` equality would not.
- `PrintResult` takes `impl io::Write`; `format_result` returns the same text as a `String`.

| Go test (`replay_test.go`) | Rust test (`replay::tests`) | Status |
|---|---|---|
| TestCompare_IdenticalBehaviour | compare_identical_behaviour | ported |
| TestCompare_ProseIsNeverADivergence | compare_prose_is_never_a_divergence | ported |
| TestCompare_DifferentToolName | compare_different_tool_name | ported |
| TestCompare_SameToolDifferentArguments | compare_same_tool_different_arguments | ported |
| TestCompare_ToolCallOrderMatters | compare_tool_call_order_matters | ported |
| TestCompare_ReportsFirstDivergenceOnly | compare_reports_first_divergence_only | ported |
| TestCompare_LengthMismatchAfterMatchingPrefix (2 subtests) | compare_length_mismatch_after_matching_prefix | ported |
| TestCompare_EmptyRuns | compare_empty_runs | ported |
| TestTurnsOf | turns_of_extracts_assistant_turns | ported |
| TestTurnsOf_NilSession | turns_of_nil_session | ported |
| TestCompareSessions | compare_sessions_by_tool_name | ported |
| TestPrintResult/identical | print_result_identical | ported |
| TestPrintResult/divergence names both sides | print_result_divergence_names_both_sides | ported |
| TestPrintResult/a final answer is labelled | print_result_final_answer_is_labelled | ported |
| TestPrintResult/control characters are sanitized | print_result_control_characters_are_sanitized | adapted (`\xff` pre-decoded to U+FFFD: Rust strings are UTF-8) |
| TestPrintResult/huge arguments are truncated | print_result_huge_arguments_are_truncated | ported |
| TestResult_IsJSONSerializable | result_is_json_serializable | ported |
| — (edge) | arguments_compare_semantically, sub_sessions_are_walked_in_place, many_calls_are_capped | added |

## Logic migration status (logic-first pass)

Following the coordinator's logic-first direction, new work ports Go behaviour first and tests only important paths. Existing tests stay in place.

Migrated in this pass (Go `pkg/app/app.go` → `src/app.rs`):
- Command surfaces: `CurrentAgentCommands`, `LookupCommand`, `ResolveCommand`, `ResolveInput` (agent commands; the resolver itself, `runtime::commands::{lookup_command, resolve_command}`, was ported into `crates/runtime` from `pkg/runtime/commands.go`: JS-first evaluation order (injection guard), `!tool(k=v)` execution with a 30s timeout, `${args…}` placeholder detection, quoted tokenizing, Go `ParseBool`/int/float typing).
- `ExportHTML` (wired to `export::session_to_file` with the agent description), `AttachedFiles`, `EmitStartupInfo`.
- `CompactSession`, `DropAttachedFile`, `IsRemoteRuntime`, thinking levels, live sessions, generated-file resolution, and context-preserving sinks (see the test map above).
- Tests added in `tests/commands.rs`: command expansion (simple, extra-args, plain, unknown, agent-only forwarding) and the HTML export round trip.

Deliberately left out (no Rust counterpart yet, or owned elsewhere):
- Skills: `RunSkillFork` (+ `skills_fork_test.go`). The fork launch (child-session dispatch) belongs to the runtime lane. `CurrentAgentSkills`, `ResolveSkillCommand` (Go's exact `<skill name=…>` wrapping) and `SkillCommandFork` are now migrated on top of the new `Runtime::current_agent_skills_toolset` capability. `resolve_input` tries skills first, as Go does. Tested in `tests/commands.rs`, including the two `TestApp_ResolveSkillCommand_*` cases.
- `InjectUserMessage` migrated. The Rust bus carries only `runtime::Event`, so the TUI `SendMsg` goes through a sink the TUI adapter registers (`set_user_message_sink`) rather than the bus. It is therefore not ordered relative to bus events; Go's SSE consumers ignored it anyway. `SendFirstMessage` migrated: `PrepareSessionUserMessage` and its helpers moved from `crates/cli` to `ruagent_app::cli::prepare`, verbatim with unchanged behaviour, and `crates/cli` re-exports them. `SessionCommandLookup` is now a blanket alias over the new `Runtime::session_agent_commands`; `LocalRuntime` overrides it with its session-pinned agent, and the remote runtime keeps the current-agent default, which is the same as its old cli impl.
- `RefreshModelsCatalog` and `ResolveInputForSession` migrated. The TUI adapter's stubs (commands, skills, attached files, thinking levels, compaction, input resolution, skill-fork routing) are now wired to the real App methods. `App::block_on` hops to a scoped thread when called from inside a tokio runtime, because the TUI calls the sync surface from async code.
- `AgentConfigInfo` migrated (delegate over the new `Runtime::agent_config_info` capability; default view when absent). Still left out: `PrepareSideQuery`, `ContextBreakdown`, `RefreshModelsCatalog`, `CurrentModelConfigs`: these need runtime capabilities (side-query runner, context breakdown, model catalog refresh, agent config) that are not ported in `crates/runtime`.
- Session-scoped command resolution (`ResolveInputForSession`, Go `SessionAgentCommands`/`SessionAgentTools` with todo-list binding): commands always resolve against the current agent.
