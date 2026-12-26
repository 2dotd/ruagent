# Git protocol for team managers (mgr-a … mgr-g)

Managers commit and push their own team's finished modules. ~30 agents share one repo, so these rules are strict. Members never run git.

Repo root: `/Users/votiendat/WorkSpace/research_agent/ruagent` (shared tree, branch `main`). Worktree members: `.wt/<agent>` on branch `wt/<agent>`.

## 0. Gate first (always)

Push nothing until all of these pass for the crate (inside the member's worktree if it has one). For a worktree, run cargo from inside it (`cd .wt/<agent> && cargo ...`); with `--manifest-path` from the repo root, Cargo ignores the worktree's `.cargo/config.toml` and builds a duplicate `target/` there:

- `cargo test -p <crate>`: all green, doctests included
- `cargo clippy -p <crate> --all-targets --no-deps -- -D warnings`: passes for the whole crate (`--no-deps` so another team's warnings in a dependency don't block you), not just the files you touched (fix old warnings in the crate in a separate `fix(<crate>): clippy` commit first)
- diff read; every Go `_test.go` case ported 1:1, plus edge cases
- test count check: for each ported Go file, count `func Test` (and table subcases) in its `_test.go` and list the matching Rust tests in the READY and in `docs/port/<crate>.md`; a module with fewer tests than Go is not done
- no secrets; never stage `opencode.json`, `.env`, `.mcp.json`, `target*/`, `.wt/`
- the commit must build on its own: if your code calls something new in another crate (e.g. a `core` method), that change must already be on `main`. The shared tree has other teams' uncommitted edits, so a green gate there can hide a missing dependency (tui called an uncommitted `Tool::display_name` and was broken on `main` for hours). When unsure, list every changed file outside your crate with `git status -s` and get it committed first
- never commit `Cargo.lock`: the shared tree's copy contains other teams' unfinished deps. After a push that adds or changes dependencies, tell the coordinator; it regenerates `Cargo.lock` from clean `main`

## 1. Commit only exact paths

Never use `git add -A`, `git add .`, `git commit -a`. Only your team's files.

Shared-tree member:

```sh
cd <repo root>
git add -- <path1> <path2> ...
git diff --cached --name-only          # must list exactly your paths; if not: git restore --staged -- <foreign path>
git commit -m "<type>(<crate>): <summary>" -- <path1> <path2> ...
```

Worktree member (`.wt/<agent>`):

```sh
git -C .wt/<agent> add -- <paths>
git -C .wt/<agent> commit -m "<type>(<crate>): <summary>" -- <paths>
SHA=$(git -C .wt/<agent> rev-parse HEAD)
cd <repo root> && git cherry-pick $SHA     # conflict: git cherry-pick --abort, then report to coordinator
```

Conventional Commits; the body says what was ported (Go source path) and the test count.

## 2. Push

```sh
git push origin main
```

If rejected, **stop and report to the coordinator**. In the shared tree never run `pull`, `rebase`, `reset`, `stash`, `checkout`, `restore` (except `--staged`), `clean`, or `push --force`. They touch other agents' unfinished files.

`.git/index.lock` exists: wait 5 s and retry (another manager is committing). Delete it only if older than 2 minutes and no git process is running.

## 3. After a worktree merge

Ask the member to pause edits, then `git -C .wt/<agent> rebase --autostash main`, then let it resume.

## 3b. Status reports: verify on disk

Don't relay a member's claim ("porting X", "drafting Y") without checking. Each status round, for every member:

```sh
git -C <member tree> status -s --untracked-files=all -- <its paths>
find <its paths> -mmin -30 -type f | head    # any file touched in the last 30 min? (-mmin works with both BSD find and bfs; -newermt does not)
```

No file touched in 30 min, or nothing written since the task started: the member is **stalled**. Look at its pane and restart it on the smallest slice (one leaf file + its Go tests → READY → push). If its session is broken, tell the coordinator.

## 3c. Clean build/test output after every push (disk)

Right after each push (and at every status round), delete stale build output and test junk. This keeps third-party deps and anything built in the last hour, so running builds aren't disturbed:

```sh
cd <repo root>
for d in target/debug target-wt/debug; do
  find $d/deps -maxdepth 1 -name '*ruagent_*' -mmin +60 -exec rm -rf {} +
  find $d/.fingerprint -maxdepth 1 -name 'ruagent-*' -mmin +60 -exec rm -rf {} +
done
rm -rf target/<agent> target-wt/<agent>            # any private target dir of your members
# temp dirs your members' tests or checks created (e.g. /tmp/agui-check, /tmp/<crate>-*), if older than 60 min
df -h . | tail -1; du -sh target target-wt
```

Never delete `target/debug` or `target-wt` themselves, `.wt/*` of active members, tracked files, or anything outside the repo and your own temp dirs. If free disk is below 40 GB or `target/debug` is above 25 GB after cleaning, tell the coordinator.

## 4. Task fully done → clean up

When a member's whole task is merged and pushed:

- worktree: `git worktree remove .wt/<agent>` and `git branch -D wt/<agent>`
- delete any private `target/<agent>` dir
- report the final commit SHAs to the coordinator
