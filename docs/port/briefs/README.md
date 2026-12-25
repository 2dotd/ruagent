# Agent briefs: common rules

You are one of 8 agents porting docker-agent (Go) to ruagent (Rust) in parallel. Each agent owns a disjoint set of crate paths.

## Read first (in this order)

1. `AGENTS.md`, `PORTING.md` (crate layout, dependency order, mandatory patterns, testing rules, reporting format)
2. `docs/ARCHITECTURE.md`, `docs/port/INVENTORY.md`, `docs/port/WAVES.md` (the section for your scope), and `docs/port/<crate>.md` for every crate you touch
3. The Go source you port (`../docker-agent`, read-only) and its `*_test.go` files
4. docker-agent docs in `../docker-agent/docs/` when behaviour is unclear

If something is unclear, read these documents and the Go code before asking anyone.

## Hard rules

- **One agent per pane.** Do the work yourself in your own pane. Do not delegate to sub-agents, do not start other agents (no `herdr_link_start`, no sub-agent or orchestration tools, no extra `kiro-cli` sessions), and do not open or split panes or tabs. Ask the coordinator if you think you need help.

- Write only inside the paths listed in your brief and in `docs/port/<crate>.md`. Never edit `../docker-agent/`, other agents' paths, `crates/core`, or the root `Cargo.toml`.
- **Do not run git commands that change state** (`commit`, `add`, `checkout`, `stash`, `reset`, `clean`, `rebase`). All 8 agents share one working tree. The coordinator commits per crate.
- Build with the shared default target dir (never set `CARGO_TARGET_DIR`; each private target dir is a full multi-GB rebuild and fills the disk): `cargo test -p <crate>`. Agents in a `.wt/<agent>` worktree use the preconfigured shared `target-wt`. Use `-p`, never `--workspace`, so another agent's half-written crate cannot break your build.
- If a crate you depend on lacks something you need, do not copy its logic. Define the smallest trait you need in your own crate, or message the owner or coordinator (see below), and keep working on something else.
- Need a change in `crates/core` or the root `Cargo.toml`? Send the exact proposal to the coordinator.
- No secrets in code, tests or docs. No network or real API keys in tests.
- Before finishing: `cargo test -p <crate>`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` all clean, and the test ledger in `docs/port/<crate>.md` is current.

## Skip what already exists

Before porting a Go file, grep the Rust crates for it (`docs/port/<crate>.md` ledgers list what is ported). If a feature is already ported, do not redo it. Port only what is missing or marked TODO/deferred/pending.

## Agents (Herdr Link names)

| Name | Scope |
|---|---|
| `ru-configload` | `crates/configload` |
| `ru-hooks` | `crates/hooks` |
| `ru-memory-model` | `crates/memory`, gaps in `crates/model` |
| `ru-runtime-loop` | `crates/runtime` (loop, fallback, LocalRuntime, etc.) |
| `ru-rag` | `crates/rag` (new) |
| `ru-tui` | `crates/tui` (new, renderers only) |
| `ru-tools-mcp` | gaps in `crates/tools` and `crates/mcp` |
| `ru-eval` | `crates/eval`, `crates/sandbox` (new) |

Coordinator: `hl-ba2a26bb`. Use Herdr Link (`herdr_link_send`) for questions to the coordinator, owner-to-owner API requests, and status.

## Reporting

At each milestone and when blocked, send the coordinator one line:
`[<agent>] status=<done|blocked|progress> tests=<passed>/<total> notes=<one line>`
