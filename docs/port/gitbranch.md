# ruagent-support::gitbranch port

Owner: `qw-g3`. Crate: `crates/support`.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/gitbranch/gitbranch.go` | `src/gitbranch.rs` (`current`, `find_head`, `parse_gitdir`, `read_head`) | done |
| `pkg/gitbranch/watcher.go` | `src/gitbranch.rs` (`Watcher`, `watch`, `WatcherInner::refresh`, `run_loop`) | done |
| `pkg/gitbranch/gitbranch_test.go` | `src/gitbranch.rs` tests | done (7/7) |
| `pkg/gitbranch/watcher_test.go` | `src/gitbranch.rs` tests | done (4/4) |

## Dependencies added

- `notify = "8"` — Go `github.com/fsnotify/fsnotify`; workspace precedent: `crates/rag` (callback→channel bridge, same pattern).
- `crossbeam-channel = "0.5"` — Go channel semantics std cannot express (buffered(1), `try_send`, cloneable receivers). Already locked in the workspace tree (via tui's notify 6); adding it as a direct dep pulls **zero new packages**.

## Patterns

- `filepath.Join`/`Dir` → `go_join`/`go_dir` helpers reusing `crate::paths::clean` (same as gitroot; Go duplicates these per package, so this port does too).
- `findHead` does NOT clean its input (unlike gitroot's `Root`); `go_dir` cleans the stripped prefix, reproducing Go's `Dir` = split-then-Clean exactly.
- `parseGitdir` reads the whole file with no size bound (Go) — unlike gitroot's `readPointerFile`. Ported faithfully.
- `readHead`: `ref: ` prefix → strip `refs/heads/`; else byte-slice first 7 chars (detached short commit). Byte-slice kept (Go `line[:7]`), lossy for stray UTF-8.
- Watcher: Go's select loop over {ctx.Done, setDir, fs events, debounce timer, errors} → one background thread multiplexing a single `unbounded` channel (fs events + commands); the debounce timer becomes a deadline checked via `recv_timeout` (sliding 100ms window, Go `timer.Reset` semantics).
- Go `chan string` buffered(1) + drain-then-send (`refresh`) → `crossbeam_channel::bounded(1)` + `try_send`/`try_recv`/`send`, statement-for-statement.
- Go `context.Context` cancellation → `Drop for Watcher` sends `Shutdown` and joins the run thread.
- notify callback filters `basename == "HEAD"` (Go filters in the run loop — equivalent, keeps the channel quiet); errors/rescan ignored, matching Go's loop that only stops when the errors channel closes.
- `Changes()` returns a cloned receiver per call (crossbeam `Receiver: Clone`), like Go handing out the same channel.

## Deviations

- `testing/synctest` (virtual time) has no Rust equivalent: watcher tests run in real time. `TestWatcherReportsBranchChanges` keeps Go's 3s timeout cap; `TestWatcherRefreshConcurrentConsumer` runs the same 10k producer/consumer cycle without virtual time.
- Cancellation is `Drop`-based, not `context.Context`-based (no ctx parameter on `watch`).
- `SetDir`'s Go `select {reply, done}` collapses to `send` + `recv`: a stopped run loop drops the reply sender → `Disconnected` → `Current(dir)` fallback, same observable result.
- notify delivers events via callback instead of a channel; overflow/rescan is dropped silently (Go's fsnotify error values are also ignored; fsnotify overflow behavior differs subtly on macOS FSEvent).
- `Watcher::changes()` hands out cloned receivers; values are distributed between readers (same as Go's single channel with multiple readers). When the watcher is dropped, receivers see `Disconnected` instead of Go's closed-channel zero values.

## Test coverage — Go `func Test` count ↔ Rust tests (gate step)

`gitbranch_test.go`: **7** `func Test`, no table subcases → 7 Rust tests:

| Go | Rust |
|---|---|
| `TestReadHeadBranch` | `test_read_head_branch` |
| `TestReadHeadSlashedBranch` | `test_read_head_slashed_branch` |
| `TestReadHeadDetached` | `test_read_head_detached` |
| `TestCurrentWalksUp` | `test_current_walks_up` |
| `TestCurrentWorktreePointer` | `test_current_worktree_pointer` |
| `TestCurrentNoRepo` | `test_current_no_repo` |
| `TestCurrentEmptyDir` | `test_current_empty_dir` |

`watcher_test.go`: **4** `func Test`, no table subcases → 4 Rust tests:

| Go | Rust |
|---|---|
| `TestWatcherReportsBranchChanges` | `test_watcher_reports_branch_changes` |
| `TestWatcherSetDir` | `test_watcher_set_dir` |
| `TestWatcherRefreshReplacesPendingChange` | `test_watcher_refresh_replaces_pending_change` |
| `TestWatcherRefreshConcurrentConsumer` | `test_watcher_refresh_concurrent_consumer` |

Total: 11 Go → 11 Rust (1:1).

## Validation

- `cargo test -p ruagent-support`: 304 passed, 0 failed (11 new).
- `cargo test -p ruagent-support --doc`: green.
- `cargo clippy -p ruagent-support --all-targets --no-deps -- -D warnings`: clean (0 warnings).