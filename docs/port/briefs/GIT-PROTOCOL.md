# Git protocol for team managers (mgr-a … mgr-g)

Managers commit and push their own team's finished modules. ~30 agents share one repo, so these rules are strict. Members never run git.

Repo root: `/Users/votiendat/WorkSpace/research_agent/ruagent` (shared tree, branch `main`). Worktree members: `.wt/<agent>` on branch `wt/<agent>`.

## 0. Gate first (always)

Push nothing until all of these pass for the crate (inside the member's worktree if it has one):

- `cargo test -p <crate>`: all green, doctests included
- `cargo clippy -p <crate> --all-targets --no-deps -- -D warnings`: passes for the whole crate (`--no-deps` so another team's warnings in a dependency don't block you), not just the files you touched (fix old warnings in the crate in a separate `fix(<crate>): clippy` commit first)
- diff read; every Go `_test.go` case ported 1:1, plus edge cases
- test count check: for each ported Go file, count `func Test` (and table subcases) in its `_test.go` and list the matching Rust tests in the READY and in `docs/port/<crate>.md`; a module with fewer tests than Go is not done
- no secrets; never stage `opencode.json`, `.env`, `.mcp.json`, `target*/`, `.wt/`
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

## 4. Task fully done → clean up

When a member's whole task is merged and pushed:

- worktree: `git worktree remove .wt/<agent>` and `git branch -D wt/<agent>`
- delete any private `target/<agent>` dir
- report the final commit SHAs to the coordinator
