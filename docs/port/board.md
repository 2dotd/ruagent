LOGIC: 16/16 = 100.0%

Counting rule (scope `pkg/board/**`, 16 non-test `.go` files): every file has a Rust counterpart (`lock_windows.go`/`tmux_windows.go` no-ops map to the `cfg(not(unix))` branches in `lock.rs`/`tmux.rs`). No N/A items.

# ruagent-board port (owner: qw-g2, Team G)

Ports `pkg/board` — the Kanban board engine that orchestrates coding agents —
into `crates/board` (crate `ruagent-board`): core engine (batch 1), the
session control-plane client + controller + app (batch 2), and the `tui/`
subpackage (batch 3).

Reference implementation (read-only): `../docker-agent/pkg/board/`.

## 0. Scope & status

| Batch | Go sources | Rust modules | Status |
|---|---|---|---|
| 1 | `model.go`, `paths.go`, `store.go`, `git.go`, `lock_unix.go`/`lock_windows.go`, `tmux.go` (+ platform files) | `model`, `paths`, `store`, `git`, `lock`, `tmux` | **done — 29 tests green, clippy `-D warnings` clean** |
| 2 | `client.go`, `controller.go`, `app.go` | `client`, `controller`, `app` (all written, wired into `lib.rs`; verification pass complete — crate 62/62 green ×5 runs, clippy `-D warnings` clean, doc green) | **done** |
| 3 | `tui/` (tui.go, view.go, dialogs.go, dirpicker.go + 6 test files) | `tui` (`mod`, `view`, `dialogs`, `dirpicker`, `viewport`, `terminal`) | **done — 47 tests green, clippy `-D warnings` clean** |

Dependencies added in `crates/board/Cargo.toml` (all regular deps):
`ruagent-core`, `ruagent-support`, `ruagent-platform`, `anyhow`, `thiserror`,
`async-trait`, `serde`, `serde_json`, `tokio`, `tokio-util`, `tracing`,
`libc 0.2`, `rand 0.8`, `tempfile`; dev-dep: `tokio` with `test-util`.

## 1. Go structure → Rust modules

| Go file(s) | Rust module | Status |
|---|---|---|
| `model.go` (Card, CardStatus, Column, DefaultColumns, id/path helpers) | `model` | **done** |
| `paths.go` (data/config/socket paths) | `paths` | **done** |
| `store.go` (cards.json persistence, CRUD) | `store` | **done** |
| `git.go` (worktree add/remove, index copy, diff, upstream base) | `git` | **done** |
| `lock_unix.go` / `lock_windows.go` (single-instance flock) | `lock` | **done** |
| `tmux.go` + `tmux_*.go` platform files (session launch, attach cmd) | `tmux` | **done** |
| `client.go` (snapshot/followup/SSE events over the session socket) | `client` | **done** |
| `controller.go` (per-card watcher loop, status machine, relaunch) | `controller` | **done** |
| `app.go` (board engine API: columns/projects/cards CRUD, attach) | `app` | **done** |
| `tui/` | `tui` (batch 3) | **done** |

Module tree lives in `src/lib.rs`; batch-2 modules (`client`, `controller`,
`app`) are wired in; batch 3 stays out until it compiles green, so the crate
builds after every save.

## 2. Patterns and their mapping

- **Go `errors.Is` sentinels → `BoardError` thiserror enum + `anyhow`.**
  Every entry point returns `anyhow::Result`; identity checks
  (`errors.Is(err, ErrCardNotFound)`) become
  `err.is::<BoardError>()` / `err.downcast_ref::<BoardError>()`. Variants:
  `CardNotFound(String)`, `CardBusy`, `StreamIdle`, `StreamClosed`,
  `AgentStarting`, `BoardAlreadyRunning`.
- **`context.Context` → `ruagent_core::Context`** (`cancel: CancellationToken`;
  `ctx.cancelled()` races I/O and long operations). Go's
  `context.WithTimeout` (10s snapshot/followup, 2s ready probe) →
  child context + `tokio::time::timeout`.
- **HTTP client (`client.go`) → hand-rolled minimal HTTP/1.1** over
  `tokio::net::UnixStream`. Go rides `net/http`; the Rust port implements
  only the three endpoints the board uses (GET `/api/sessions/<id>/snapshot`,
  POST `.../followup` with `Idempotency-Key` + `{"messages":[{"content":…}]}`
  expecting 202, GET `.../events?since=N` SSE) with content-length, chunked
  and read-until-close framings, a 4 MiB SSE line cap (Go scanner maximum),
  and percent-escaped path segments.
- **SSE idle watchdog.** Go arms a timer on the first `: ping` heartbeat and
  re-arms on any line; silence for 45s aborts the stream
  (`errStreamIdle`). Rust: a resettable `Option<Instant>` deadline inside the
  read loop (`select!` on read vs `sleep_until(deadline)`) — no spawned timer
  task, so it composes with tokio `test-util` fake time and keeps Go's
  "never armed without a first heartbeat" semantics (pre-heartbeat servers
  may stay idle forever).
- **`SessionClient` seam.** Go's unexported `client` interface used by the
  controller → `client::SessionClient` async trait (snapshot / followup /
  stream_events), so controller tests inject fakes without real sockets.
- **Store concurrency.** Go holds a `sync.Mutex` across load-modify-save;
  Rust holds a `tokio::sync::Mutex<Vec<Card>>` for the whole operation
  including the file save. `save()` is a free function over a slice.
- **tmux plumbing.** `tmux.rs` keeps Go's quoting (`sh_quote`), format
  escaping (`tmux_format_escape`), session header injection and the
  `SessionManager` trait (launch/kill/list) with a socket-dir indirection so
  tests can point at a fake tmux.
- **Config persistence (app.go, batch 2).** Board columns/projects round-trip
  through `ruagent_platform::userconfig` (`Board`/`BoardColumn`/`BoardProject`,
  `load`/`update`); `saveConfigLocked` clears `board.Columns` when they equal
  `DefaultColumns` (Go behaviour).

## 3. Behaviours kept from Go (batch 1)

- Column ids slug from display names (lowercase, separator runs collapsed to
  `-`, non-alphanumerics dropped); names that slug to nothing fall back to an
  FNV-1a hash id so cards stay attached across restarts.
- `DefaultColumns`: dev 🔨 / review 🔍 / push 🚀 / done ✅ with Go's exact
  prompts.
- Card status: `Busy` (turn running) and `StartingUp` flags with Go's
  `Status()` precedence; JSON round-trips with Go field names
  (`repoPath`, `agentSession`, …).
- `socket_path` lives in the per-user socket dir, **not** under the data dir
  (the data dir is bind-mounted into docker sandboxes, which cannot host unix
  sockets); kept short for the ~104-byte `sun_path` limit.
- Paths: `~` expansion, contract/expand round-trip, empty `HOME` handling —
  byte-identical cases to Go's table tests.
- Store: atomic write via `ruagent_support::atomicfile`, portable paths in
  cards.json, null cards skipped on load, updates return copies.
- Git: `upstream_base` falls back to HEAD (no commits) then the local default
  branch (no remotes); `upstream_remote` prefers `upstream`, then `origin`,
  exact-name match required; index copy preserves contents and is
  owner-only (0600); worktree diff reports untracked+modified, missing
  worktree → empty diff.
- Lock: exclusive non-blocking `flock`, held for the process lifetime,
  `BoardAlreadyRunning` on contention; no-op on Windows (board requires tmux).

## 4. Deviations

| Deviation | Reason |
|---|---|
| `BoardError` enum + `anyhow` instead of Go sentinel `error` values | Rust has no `errors.Is` over arbitrary errors; identity via `err.is::<T>()` |
| Hand-rolled HTTP/1.1 over `UnixStream` instead of a reqwest/hyper unix connector | only three fixed endpoints are needed; avoids pulling an HTTP stack into the crate; framing (content-length/chunked/close) implemented for the real Go server's SSE behaviour |
| Watchdog as an in-loop resettable deadline instead of a spawned timer task | keeps fake-time tests deterministic; identical observable semantics |
| Test servers are hand-written tokio `UnixListener` handlers (Go `httptest` has no unix-socket variant in use here) | short temp paths respect the 104-byte `sun_path` limit |
| `lock` test re-acquire after `release_lock()` retries up to 50×5ms | **macOS/fork-window flake, root-caused:** a forked child that has not `exec`'d yet holds a copy of every fd (CLOEXEC closes only at `execve`), keeping the flock's open file description — and the lock — alive after the parent closes it. Concurrent subprocess-spawning tests (git) made immediate re-acquire fail with a spurious `EWOULDBLOCK` (~40% of full-suite runs). Verified with standalone C probes; the retry tolerates the transient window (the lock is guaranteed to free once the child exec's). Go's serial test phase never hits this. |
| `model.rs` batch-2 helpers (`new_id`, `new_worktree_name`, `new_session_name`, `socket_path`, `worktree_dir`, `worktree_branch`, `placeholder_title`) carried `#[allow(dead_code)] // staged port` between batches | consumed by `controller`/`app`; the markers were removed when `app.rs` landed. `column_id`/`fallback_column_id` became `pub(crate)` for `app::unique_column_id`. |
| `git.rs` tests do **not** take the test-global mutex | they mutate no process-global state; serialising them re-introduced `clippy::await_holding_lock` (std guard across `.await`) — the lock-test retry above is the correct fix instead |
| Test-global lock was silently unheld by every sync caller (**fixed**) | `testutil::lock()` is a tokio mutex (async), but 15 callers were plain `#[test]` fns doing `let _g = lock();` — an un-polled future, so no lock was ever taken. Consequences observed: the tmux dir-override test blanked `set_config_dir` mid-app-test, and app tests then read **and persisted** fixtures into the real `~/.config/cagent/config.yaml` (board projects pointing at temp dirs; `update_project_follows_rename` failing with `project "one" already exists` on later runs); `expand_home_no_home` blanking `HOME` unlocked flaked `expand_home_cases` and `normalize_project_path_cases`. Fix: every `lock()` caller is now a `#[tokio::test]` awaiting `lock().await`, `ConfigDirGuard` uses the shared lock instead of a private one, and `agent_command_first_run` (observes the dir overrides) takes the lock too. The polluted real config was cleaned (pre-clean copy kept in the agent temp dir) |

## 5. Test ledger

Legend: ✅ ported · 🔁 adapted (timing/transport) · ⏳ pending (in progress) · ⏸ deferred.

Gate rule: every Go `*_test.go` case is ported 1:1 plus edge/error paths; a
module with fewer Rust tests than its Go file is not done.

### Batch 1 — 29 Rust tests, all passing (`cargo test -p ruagent-board`)

#### model_test.go (Go 7 → Rust 8)

| Go test | Rust test | Status |
|---|---|---|
| TestSocketPathOutsideDataDir | `model::tests::socket_path_outside_data_dir` | ✅ |
| TestPlaceholderTitle | `placeholder_title_cases` | ✅ |
| TestColumnsFromConfig | `columns_from_config_normalization` | ✅ |
| TestColumnID | `column_id_cases` | ✅ |
| TestCardStatusBusy | `card_status_busy_flags` | ✅ |
| TestCardStatusStartingUp | `card_status_starting_up_flags` | ✅ |
| TestNewWorktreeName | `new_worktree_name_unique` | ✅ |
| — | `card_json_round_trip` | ✅ new (serde field-name contract) |

#### paths_test.go (Go 4 → Rust 4)

| Go test | Rust test | Status |
|---|---|---|
| TestContractHome | `paths::tests::contract_home_cases` | ✅ |
| TestExpandHome | `expand_home_cases` | ✅ |
| TestExpandHomeNoHome | `expand_home_no_home` | ✅ |
| TestContractExpandRoundTrip | `contract_expand_round_trip` | ✅ |

#### store_test.go (Go 7 → Rust 7)

| Go test | Rust test | Status |
|---|---|---|
| TestStoreRoundTrip | `store::tests::store_round_trip` | ✅ |
| TestStoreReturnsCopies | `store_returns_copies` | ✅ |
| TestStoreUpdateFields | `store_update_fields` | ✅ |
| TestStoreMoveCard | `store_move_card` | ✅ |
| TestStoreDeleteCard | `store_delete_card` | ✅ |
| TestOpenStoreSkipsNullCards | `open_store_skips_null_cards` | ✅ |
| TestStorePortablePaths | `store_portable_paths` | ✅ |

#### git_test.go (Go 5 → Rust 5, all `#[tokio::test]`)

| Go test | Rust test | Status |
|---|---|---|
| TestUpstreamBaseFallsBackToLocalBranch | `git::tests::upstream_base_falls_back_to_local_branch` | ✅ |
| TestWorktreeDiffInLocalOnlyRepo | `worktree_diff_in_local_only_repo` | ✅ |
| TestCopyIndex | `copy_index_contents` | ✅ |
| TestCopyIndexMissingSource | `copy_index_missing_source` | ✅ |
| TestUpstreamRemote | `upstream_remote_cases` | ✅ |

#### lock_unix_test.go (Go 1 → Rust 1)

| Go test | Rust test | Status |
|---|---|---|
| TestAcquireLockIsExclusive | `lock::tests::acquire_lock_is_exclusive` | 🔁 bounded re-acquire retry (see Deviations) |

#### tmux_test.go (Go 4 → Rust 4)

| Go test | Rust test | Status |
|---|---|---|
| TestShQuote | `tmux::tests::sh_quote_cases` | ✅ |
| TestAgentCommand | `agent_command_first_run` | ✅ |
| TestAgentCommandForwardsDirOverrides | `agent_command_forwards_dir_overrides` | ✅ |
| TestTmuxFormatEscape | `tmux_format_escape_cases` | ✅ |

### Batch 2 — done (verification pass complete; test-infra lock fix documented in Deviations)

#### client_test.go (Go 4 → Rust 4)

| Go test | Rust test | Status |
|---|---|---|
| TestClientUnixSocket | `client::tests::client_unix_socket` | 🔁 hand-written unix test server asserts request path/`Accept` |
| TestStreamEventsIdleWatchdogAbortsSilentStream | `stream_events_idle_watchdog_aborts_silent_stream` | 🔁 tokio `start_paused` fake clock; test servers write a proper HTTP head before the SSE body, and the "not yet" assertion uses `try_recv` (a `timeout(..)` await would itself advance the fake clock past the watchdog deadline). The test server holds the connection by reading to EOF (Go: `<-r.Context().Done()`); a single read would instantly consume the buffered request head, drop the stream, and hand the client a clean EOF instead of the silence the watchdog must observe |
| TestStreamEventsHeartbeatLinesResetWatchdog | `stream_events_heartbeat_lines_reset_watchdog` | 🔁 fake clock, 6×15s heartbeats |
| TestStreamEventsNoHeartbeatNoWatchdog | `stream_events_no_heartbeat_no_watchdog` | 🔁 fake clock |

#### controller_test.go (Go 23 → Rust 23)

`synctest` cases → `#[tokio::test(start_paused = true)]`; non-synctest
relaunch/teardown cases → plain `#[tokio::test]`; `TestStartupPhase` →
`#[test]`. Fakes ported: `FakeSessions`, `FakeClient`, `RecordingSessions`,
`DownClient`, `CrashingSessions`, `FlakyClient`, `ArgSessions`; Go's
`waitForStatus` → `wait_for_status` (10ms poll, 10s fake deadline); Go's
`assert.Never` → `assert_status_never_changes` (300ms).

| Go test | Rust test | Status |
|---|---|---|
| TestControllerRunningThenWaiting | `controller_running_then_waiting` | ✅ |
| TestControllerExpectedTurnSkipsReadyFlash | `controller_expected_turn_skips_ready_flash` | ✅ |
| TestControllerExpectedTurnRunsThenWaits | `controller_expected_turn_runs_then_waits` | ✅ |
| TestControllerStaysRunningWithNestedStreams | `controller_stays_running_with_nested_streams` | ✅ |
| TestControllerErrorIsSticky | `controller_error_is_sticky` | ✅ |
| TestControllerNormalStopClearsSubAgentError | `controller_normal_stop_clears_sub_agent_error` | ✅ |
| TestControllerPause | `controller_pause` | ✅ |
| TestControllerReplayAppliesFinalStatusOnly | `controller_replay_applies_final_status_only` | ✅ |
| TestControllerTitleFromSnapshot | `controller_title_from_snapshot` | ✅ |
| TestRelaunchAbortsForDeletedCard | `relaunch_aborts_for_deleted_card` | ✅ |
| TestRelaunchSkipsResurrectedSession | `relaunch_skips_resurrected_session` | ✅ |
| TestControllerStopWaits | `controller_stop_waits` | ✅ |
| TestControllerStartupCrashLoopGoesRed | `controller_startup_crash_loop_goes_red` | ✅ |
| TestControllerFailedRelaunchGoesRed | `controller_failed_relaunch_goes_red` | ✅ |
| TestControllerCrashCapToleratesTransientFailures | `controller_crash_cap_tolerates_transient_failures` | ✅ |
| TestControllerExitedResumeFailureGoesRed | `controller_exited_resume_failure_goes_red` | ✅ |
| TestRelaunchWithPromptResetsCrashCap | `relaunch_with_prompt_resets_crash_cap` | ✅ |
| TestRelaunchRecreatesMissingWorktree | `relaunch_recreates_missing_worktree` | ✅ (real `git` on an empty temp dir → `"HEAD"`; no network) |
| TestRelaunchResumesFromExistingWorktree | `relaunch_resumes_from_existing_worktree` | ✅ |
| TestTeardownForgetsControllerState | `teardown_forgets_controller_state` | ✅ |
| TestStartupPhase | `startup_phase_milestones` | ✅ |
| TestControllerStartupPhaseProgression | `controller_startup_phase_progression` | ✅ |
| TestControllerNoDowngradeToStartupPhase | `controller_no_downgrade_to_startup_phase` | ✅ |

Porting notes (deviations):

- Go's watcher closures capture `&exited`; Rust `move` closures capture
  `bool` **by copy**, so the shared flag is an `Arc<AtomicBool>` — a plain
  captured `bool` would silently never reach the post-stream resume check.
- Client-factory seam: Go reassigns `c.clientFor` in tests; Rust swaps the
  `client_factory` via `Controller::set_client_factory`.
- `resume` is `pub(crate)` so `app`'s attach test can drive a failed
  relaunch (Go calls it from the same package).

#### app_test.go (Go 6 → Rust 6)

| Go test | Rust test | Status |
|---|---|---|
| TestNormalizeProjectPath | `app::tests::normalize_project_path_cases` | ✅ |
| TestUpdateProject | `update_project_follows_rename` | ✅ |
| TestMoveProject | `move_project_clamps_and_persists` | ✅ |
| TestColumnCRUD | `column_crud` (exact id order `["dev","review","qa-check","push","done","qa-check-2"]`) | ✅ |
| TestRemoveColumnKeepsAtLeastOne | `remove_column_keeps_at_least_one` | ✅ |
| TestAttachCommandExplainsFailedRelaunch | `attach_command_explains_failed_relaunch` (error contains "bad working directory") | ✅ |

Porting notes: Go's `paths.SetConfigDir(t.TempDir())` + cleanup → a
`ConfigDirGuard` (the shared `testutil` lock + temp dir + restore-on-drop)
because Rust runs tests in parallel; Go's `&App{…}` literals → `app_for_test` (tests are child
modules, so private fields are reachable); `exec.LookPath("tmux")` → a PATH
scan for an executable `tmux`; `exec.Command` (attach) →
`tokio::process::Command` returned to the caller; Go's `cmp.Or(Getenv…)`
treats empty as unset, so the editor fallback filters empty values.

### Batch 3 — done (47 Rust tests for Go's 46; crate total 109/109)

`ruagent-board` now depends on `ruagent-tui` (tea/lipgloss/styles/animation,
`core::input::{Text, Area}` for textinput/textarea, `dialog::base` chrome,
`components::{scrollbar, toolcommon}`) and `crossterm` (terminal driver).
No cross-crate edits were needed.

Porting notes (deviations):

- Go's model holds `*board.Card`; the Rust model owns card copies (tests
  mutate them through `cards.get_mut`). `app` is `Option<Arc<App>>` so tests
  build models without an engine, like Go's `&model{…}` literals; engine
  commands still return a non-none `Cmd` (they resolve to no message).
- Dialogs update in place (`Dialog::update(&mut self, &Msg) -> Cmd`); every
  Go dialog returns itself. `as_any_mut` replaces Go's `m.dialog.(*projectsDialog)`.
- `tea.ExecProcess` / `tea.Suspend` / `tea.SuspendMsg` / `tea.ResumeMsg` /
  `tea.WithFilter` are not in `ruagent_tui::tea`; the board defines
  `ExecProcessMsg`/`SuspendMsg`/`ResumeMsg` and its own crossterm driver
  (`tui::terminal`) that pauses its input thread while tmux/the shell owns
  the terminal (the shared `run_terminal` would keep stealing keystrokes),
  raises SIGTSTP for ctrl+z, and writes OSC 52 for `SetClipboard`.
- bubbles `viewport` → in-crate `viewport::Viewport` (non-wrapping subset:
  offset clamp, `ScrollPercent`, default key map, wheel delta 3).
- `lipgloss.Canvas` compositing → `place_overlay` built on
  `internal::ansiline::splice`, clipped to the canvas.
- `App::open_editor` is async in Rust, so the editor key runs as a command
  and flashes on completion (Go flashes inline).
- Key bindings: Go's `resolveKeys` mutates a package var at model
  construction; Rust builds `KEYS` once (`LazyLock`) with the user's global
  quit keys merged in.

#### tui_test.go (Go 26 → Rust 26)

| Go test | Rust test | Status |
|---|---|---|
| TestGroupCardsFallsBackToFirstColumn | `tui::tests::tui_test::group_cards_falls_back_to_first_column` | ✅ |
| TestColumnWindowFollowsSelection | `column_window_follows_selection` | ✅ |
| TestCardAtMirrorsLayout | `card_at_mirrors_layout` | ✅ |
| TestDragAndDropMovesCard | `drag_and_drop_moves_card` | ✅ |
| TestDraggedCardRendersFaded | `dragged_card_renders_faded` | ✅ |
| TestDropTargetPreviewsGhostCard | `drop_target_previews_ghost_card` | ✅ |
| TestDropTargetGhostSlidesToColumnTail | `drop_target_ghost_slides_to_column_tail` | ✅ |
| TestDropTargetGhostOnTinyTerminal | `drop_target_ghost_on_tiny_terminal` | ✅ |
| TestNoGhostWhenTargetAlreadyHoldsCard | `no_ghost_when_target_already_holds_card` | ✅ |
| TestDragBackToOriginIsANoop | `drag_back_to_origin_is_a_noop` | ✅ |
| TestDragJitterWithinCardStaysAClick | `drag_jitter_within_card_stays_a_click` | ✅ |
| TestNonLeftReleaseDoesNotDrop | `non_left_release_does_not_drop` | ✅ |
| TestDragCancelledByDialogAndKeys | `drag_cancelled_by_dialog_and_keys` | ✅ |
| TestStaleDragDoesNotLeakIntoNextGesture | `stale_drag_does_not_leak_into_next_gesture` | ✅ |
| TestWheelIgnoredWhileCardPressed | `wheel_ignored_while_card_pressed` | ✅ |
| TestMoveCardResolvesByID | `move_card_resolves_by_id` | ✅ |
| TestReleaseWithoutMotionIsAClick | `release_without_motion_is_a_click` | ✅ |
| TestDigitKeysMoveCardToColumn | `digit_keys_move_card_to_column` | ✅ |
| TestPlusButtonAt | `plus_button_at` | ✅ |
| TestDiffDialogClampsRestoredOffset | `diff_dialog_clamps_restored_offset` | ✅ |
| TestPlaceOverlayCompositesOverBase | `place_overlay_composites_over_base` | ✅ |
| TestSanitize | `sanitize_strips_controls` | ✅ |
| TestSplitTitle | `split_title_cases` | ✅ |
| TestColorizeDiffKeepsLineCount | `colorize_diff_keeps_line_count` | ✅ |
| TestDialogWidth | `dialog_width_cases` | ✅ |
| TestPlural | `plural_cases` | ✅ |

#### view_test.go / degenerate_size_test.go (Go 2 → Rust 2)

| Go test | Rust test | Status |
|---|---|---|
| TestStatusColor | `tui::tests::view_test::status_color_contract` | ✅ (theme mutation under `styles::test_lock`) |
| TestDegenerateSizesDoNotPanic | `degenerate_size_test::degenerate_sizes_do_not_panic` | ✅ (6 sizes × 8 dialogs in one loop) |

#### animation_test.go (Go 3 → Rust 4)

| Go test | Rust test | Status |
|---|---|---|
| TestBoardSpinnerSamplesOnlyWhileBusy | `animation_test::board_spinner_samples_only_while_busy` | 🔁 `BoardClock` scheduler stamps ticks at command-run time, like Go's closure |
| TestBoardSpinnerPausesForShell (success, error) | `board_spinner_pauses_for_shell_success`, `…_error` | ✅ subtests split |
| TestBoardSpinnerAcrossTerminalSuspend | `board_spinner_across_terminal_suspend` | ✅ |

#### dialogs_test.go (Go 10 → Rust 10)

| Go test | Rust test | Status |
|---|---|---|
| TestProjectsDialogDeleteAsksConfirmation | `dialogs_test::projects_dialog_delete_asks_confirmation` | ✅ |
| TestProjectsDialogEditPrefillsForm | `projects_dialog_edit_prefills_form` | ✅ |
| TestProjectsDialogMoveEmitsReorder | `projects_dialog_move_emits_reorder` | ✅ |
| TestProjectsDialogBrowseKeepsFormInProgress | `projects_dialog_browse_keeps_form_in_progress` | ✅ |
| TestColumnsDialogDeleteAsksConfirmation | `columns_dialog_delete_asks_confirmation` | ✅ |
| TestColumnsDialogEditKeepsIDAndPrompt | `columns_dialog_edit_keeps_id_and_prompt` | ✅ |
| TestColumnsDialogAddSubmitsNewColumn | `columns_dialog_add_submits_new_column` | ✅ |
| TestColumnsDialogMoveEmitsReorder | `columns_dialog_move_emits_reorder` | ✅ |
| TestColumnsDialogPromptOpensEditor | `columns_dialog_prompt_opens_editor` | ✅ |
| TestPromptDialogSanitizesColumnName | `prompt_dialog_sanitizes_column_name` | ✅ |

#### dirpicker_test.go (Go 4 → Rust 4)

| Go test | Rust test | Status |
|---|---|---|
| TestDirPickerListsDirectoriesOnly | `dirpicker_test::dir_picker_lists_directories_only` | ✅ |
| TestDirPickerNavigation | `dir_picker_navigation` | ✅ |
| TestDirPickerFilterAndCancel | `dir_picker_filter_and_cancel` | ✅ |
| TestPickerStartDir | `picker_start_dir_cases` | ✅ |

#### main_test.go

`TestMain` (temp HOME) has no case of its own; the Rust tests only read the
user config. Extra: `tui::terminal::tests::osc52_base64_matches_std_alphabet`.

## 6. CLI wiring (for qw-e4 / coordinator)

`crates/cli` is owned by qw-e4 (stub: `cmd/root/board.rs` →
`not_implemented("board")`). The CLI entry point is
`ruagent_board::tui::run(ctx).await` (Go `tui.Run`); `cmd/root/board.rs` can
call it instead of `not_implemented("board")`.