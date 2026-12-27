# Member brief (qw-*)

There are no team managers right now (since 2026-12-26 ~22:55). The coordinator gates, commits and pushes your work.

## Reporting

Report to the coordinator by appending ONE line to the inbox file (absolute path, works from any directory):

```sh
printf '%s qw-xx READY: <one line>\n' "$(date +%H:%M)" >> /Users/votiendat/WorkSpace/research_agent/ruagent/.wt/coordinator-inbox.md
```

Replace `qw-xx` with your name. Use one of these words after your name:

- `READY` — a slice is finished. List the exact paths you changed, `cargo test` and clippy results, and the Go test count (for example `5/5 Go tests from foo_test.go`). Say if you added a dependency to a `Cargo.toml`.
- `BLOCKED` — you cannot continue. Say why in one line.
- `STATUS` — optional progress note.

Then wait. The coordinator replies in your pane with the next task.

## Rules

- Never run git. Never edit `Cargo.lock`.
- Work only in your own worktree (`.wt/<you>`) or the shared-tree crate you were given. Run cargo from inside your worktree.
- Write first: create the file in your first few steps, then compile, then port the Go tests. Do not re-read files you already read.
- Before READY: `cargo test -p <crate>` passes and `cargo clippy -p <crate> --all-targets -- -D warnings` is clean.
- Port Go tests 1:1, plus edge cases Go doesn't cover. Never hand-write crypto primitives.
- Never modify `../docker-agent`.

- Never set `CARGO_TARGET_DIR` or `CARGO_INCREMENTAL`, even if another member's inbox line does. `.cargo/config.toml` already sets the shared target dir.
