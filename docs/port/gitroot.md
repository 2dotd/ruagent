# ruagent-support::gitroot port

Owner: `qw-g3`. Crate: `crates/support`.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/gitroot/gitroot.go` | `src/gitroot.rs` (`root`, `main_repo_root`, `parse_gitdir`, `read_pointer_file`) | done |
| `pkg/gitroot/gitroot_test.go` | `src/gitroot.rs` tests | done (all 13 Go test functions, 1:1) |

## Patterns

- `filepath.Clean` / `filepath.Join` → existing `crate::paths::clean` (already a Go-Clean port); `go_join` = `clean(Path::new(base).join(name))`.
- `filepath.Dir` / `filepath.Base` on already-cleaned paths → small helpers `go_dir` / `path_base` (rfind/rsplit on `/`); inputs are always `Clean`ed first, matching Go's post-Clean invariants.
- `io.ReadAll(io.LimitReader(f, max+1))` + length check → `File::take(max+1).read_to_end` + `len > MAX` check; missing/oversized/read-error files all yield `""`.
- `strings.CutPrefix("gitdir: ")` → `str::strip_prefix`.
- `os.Stat` (follows symlinks) → `fs::metadata` (same semantics).
- Walk-up loop, `.git`-dir vs `.git`-file branch, commondir resolution, bare-repo special case (`Base(common) == ".git"` → parent) ported statement-for-statement.

## Deviations

- API takes `&str` and returns `String` (Go's `string` in/out); no `PathBuf` in the public signature to keep the Go 1:1 contract.
- `is_abs` is `starts_with('/')` (Unix semantics). Go's `filepath.IsAbs` is platform-aware; ruagent targets Unix-like hosts where the two agree. Noted, not exercised on Windows.
- Test `TestRoot_UncleanInput`: Go's second case uses `filepath.Join(repo, "a", "..")` which Join pre-cleans; the Rust port passes the unclean `"{repo}/a/.."` so `root`'s own Clean step is what's exercised (stronger coverage of the same pinned behavior).
- Go's `t.Parallel()` → Rust tests run in parallel by default.

## Test coverage

All 13 Go test functions ported 1:1: MainRepository, Subdirectory, LinkedWorktree,
LinkedWorktreeSubdirectory, LinkedWorktreeAbsoluteCommondir, LinkedWorktreeOfBareRepository,
SubmoduleIsItsOwnRoot, DanglingGitdirPointer, OversizedGitFile, UncleanInput,
NotARepository, EmptyDir, UnreadableGitFile. Helpers `new_repo` / `new_worktree`
mirror Go's `newRepo` / `newWorktree` (fake on-disk layouts, no git binary).

## Validation

- `cargo test -p ruagent-support`: 293 passed, 0 failed (13 new).
- `cargo test -p ruagent-support --doc`: green.
- `cargo clippy -p ruagent-support --all-targets --no-deps -- -D warnings`: clean.