# Publish ledger (ru-git)

Crates are pushed to `origin/main` in dependency order once they pass the gate:
`cargo test`, `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` all pass,
every dependency is already pushed, and the crate has real code with tests.

**Status: active** (RESUME from `hl-34f89615`; the user confirmed the public repo).
Before each push, the commit is checked in a clean `git clone` of the local repo: the crate and `cargo metadata` must work there.

Order: support → core → config → platform → fake → model → platform-ext → configload/hooks/memory → tools → mcp → runtime → teamloader → app → cli.

## Re-gate log

- config: test/clippy/fmt green, but it depends on support. A clean-clone build failed, so the local commit was undone before any push.
- core updates (approved by coordinator): 53 tests, clippy clean, fmt diff at `src/lib.rs:5`, so blocked.
- support: 77 tests, clippy clean, fmt diff, so blocked. This is the critical path.
- tools: 220 tests, fmt diff + 1 clippy error. mcp (11 tests) waits on tools.

## Pushed

| Crate | Commit | Tests |
|---|---|---|
| core (+ workspace, docs) | `da2ba70` | 28 |
| core contracts update | `ffaa0ca` | 54 |
| support | `2a73b4c` | 102 |
| chore(workspace): serde_json preserve_order, PORTING | `5274345` | — |
| config | `29cc56d` | 17 (workspace clean-clone: 173) |

Commits `d4c51c3`..`1ae52fe` were pushed outside ru-git. They contain `crates/runtime/target/**` (568 MB), and that cleanup belongs to `hl-34f89615`.
**Status: HOLD** (2026-12-25) until RESUME. New rule: reject any staged `target/` path and check the staged size before committing.

## Dry-run gate (2026-12-24)

| Crate | Test | Clippy | Fmt | Deps pushed | Verdict |
|---|---|---|---|---|---|
| support | 0 run | ok | ok | core | blocked: `lib.rs` declares no modules (`backoff`, `effort`, `paths` are not compiled, so their 24 tests never run) |
| config | 17 pass | 18 errors (15 tabs in doc comments, 2 collapsible `if let`, 1 `result_large_err` at `latest/evaluators.rs:68`) | ok | core | blocked: clippy |
| platform | 37 pass | fails (config errors) | diff | config, support not pushed | blocked: fmt, plus deps not pushed |
| model | 0 run | fails (config errors) | ok | platform not pushed | blocked: no tests run, deps not pushed |
| configload / hooks / memory / mcp | 0 | n/a | ok | — | blocked: placeholder `lib.rs` |
| tools | 172 pass | ok | diff (`src/aijson.rs`, others) | core | blocked: fmt only |
| runtime | 78 pass | 7 errors (`session/store.rs:115`, manual `div_ceil` in `session/mod.rs:874`, …) | diff | core | blocked: clippy, fmt |
| teamloader | compile error | — | diff | core | blocked: unescaped `"` in a string literal at `src/toolsets/catalog.rs:33` |
| cli | compile error (teamloader) | — | diff | teamloader not pushed | blocked |

Crate code changes while owners work, so each crate's gate is re-run before it is committed.
