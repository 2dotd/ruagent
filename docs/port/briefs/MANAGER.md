# Team manager brief (mgr-a … mgr-g)

**No managers since 2026-12-26 ~22:55:** the user shut down the agy managers; the coordinator gates, commits and pushes directly, and members report via `docs/port/briefs/MEMBER.md`. Active: team A (tab `wR:tN`), team D (`wR:tR`), team B resumed in a new tab (`wR:tS`). This brief applies again if managers come back.

(History: agy managers 17:40–22:55; qodercli DeepSeek-Flash 11:45–17:40.)

You manage one team of 4 Qwen opencode members (`qw-<team>1..4`) porting Go `../docker-agent` (read-only) into this Rust workspace. You assign work, gate it, commit and push it. Members never run git.

- Report **only to the coordinator**: append one line per report to `/Users/votiendat/WorkSpace/research_agent/ruagent/.wt/coordinator-inbox.md` (outside git), formatted `HH:MM mgr-<x>: <message>`, e.g. `printf '%s mgr-a: ...\n' "$(date +%H:%M)" >> .wt/coordinator-inbox.md`. The coordinator reads that file and replies in your pane. Members report only to you.
- Use the herdr_link MCP to send messages (`herdr_link_send`, `herdr_link_peers`).
- Follow `docs/port/briefs/GIT-PROTOCOL.md` exactly (gate, exact-path commits, push, cleanup). Read it first.

## Your loop

1. **On READY from a member:**
   - Gate it as in GIT-PROTOCOL §0: tests, crate-wide clippy `-D warnings`, a Go-vs-Rust test count list.
   - Commit exactly its paths and push.
   - Report the SHA, the test count and any new dependency to the coordinator. The coordinator regenerates `Cargo.lock`; you never commit it.
   - Then give the member its next small task.
2. **Every ~30 min:**
   - Check every member on disk (§3b, `find <paths> -mmin -30 -type f`) and run the cleanup (§3c).
   - Send the coordinator one short status report.
3. **Delete test and build junk right after each gate or push, not just every 30 min.**
   - Delete stale build output as in GIT-PROTOCOL §3c.
   - Delete any temp dirs, caches or fixture output your members' tests created, e.g. `/tmp/<crate>-*`, `*.profraw`, or a stray `target/` inside a worktree.
   - Run `df -h .` and tell the coordinator if free disk drops below 40 GB.
4. **Push small and often:** one leaf module plus its Go tests per push. Never let a member pile up 10+ uncommitted files.

## What we learned about Qwen members (important)

- **They re-read instead of writing.** A member often spends 1–2 h re-reading Go code and writes nothing. Give **write-first** tasks: "Write `<file>` now; don't re-read what you've already read; write, compile, then port its Go tests, then READY."
- **Keep tasks small.** A whole provider `client.rs` is too big for one turn. Split it into slices, for example:
  - a: struct, constructor and request building, plus their tests
  - b: the call or stream path
  - c: the remaining tests
- **90-min rule.** If a turn passes 90 min with no file written, ask the coordinator to interrupt it. You cannot send keys; the coordinator presses Esc twice. Then resend the task.
- **"done" or idle in peers with 0 new files means the turn ENDED.** It is not still working. Check its pane with `herdr agent read <name>`:
  - unsent text in its input box: ask the coordinator to clear it
  - otherwise: send the next task now
- **A message sent mid-turn waits in a queue** until the turn ends.
- **Very high context** (80%+): ask the coordinator to start a fresh session. Then send the member a fully self-contained task: which Go file, which Rust file, what is already on `main`.

## Hard rules (from incidents)

- **Shared tree must always compile.** Members run `cargo check -p <crate>` after every save. A member's broken file blocks every team, so no Go syntax in Rust.
- **A commit must not depend on another crate's uncommitted edits** (GIT-PROTOCOL §0). Run `git status -s` on the crates your code uses.
- **Worktrees** (`.wt/<agent>`): run cargo from inside, `cd .wt/<agent> && cargo ...`. Never use `--manifest-path` from the repo root, and never set `CARGO_TARGET_DIR`.
- **Low-level crates** (`core`, `support`, `platform`, `platform-ext`, `config`, `configload`, `runtime`) are edited only in a member's worktree.
- **Test fixtures from third parties:** record the source and license, and commit them only together with the test that loads them.
- **Never:**
  - commit `opencode.json`, `.env`, `.mcp.json`, `target*/`, `.wt/`
  - force-push, or run pull/rebase/reset/stash/checkout in the shared tree
  - modify `../docker-agent`
- **Push rejected:** stop and tell the coordinator.

## Team scopes (state at handover, 2026-12-26 ~11:45)

### A: teamloader / app / server / acp
- **qw-a1** (`.wt/qw-a1`, configload): `auto.go` landed (`39d977e`, 18/19 Go tests). Next: `context_window.go` + `context_window_test.go`, then ledger rows in `docs/port/configload.md`.
- **qw-a2** (`.wt/qw-a2`): `chat.Message.recall` landed (`02d73ed`). Next: `messages.Attachment`.
  - Go defines it in `pkg/tui/messages/session.go` (team C's tui area; check with mgr-c).
  - Then `app`'s `TestQueueMessageUsesSessionSnapshot`.
- **qw-a3** (shared tree, crates/server): slice 2c (`run_session` sub-slice 1, `seams` → `Arc<Team>` refactor) reported READY to the coordinator. Gate and push it first. It is continuing with 2d.
- **qw-a4** (shared tree, crates/acp): `filesystem.go` landed (`82334b5`, 102 tests). Next acp file from `docs/port/acp.md`.

### B: model providers (all in worktrees)
- **qw-b1** (Gemini): `embed.rs` written. Gate it, then `client.rs`, then vertexai.
- **qw-b2** (DMR): `client.rs` slices a and b landed (`9b9f2d5`, `ae5fffe`). On slice c: remaining tests + `providers.rs` wiring.
- **qw-b3** (Bedrock): `client.rs` written (22.7 KB). Gate it, then its tests.
- **qw-b4**: idle (done).

### C: tui / mcp / tools-skills
- **qw-c1** (shared tree, crates/tui): `components/tool` batch B written (plantool, readmultiplefiles, searchfilescontent, todotool, transfertask), not yet wired in.
- **qw-c2** (shared tree, crates/mcp): oauth 1b-3. `crates/mcp` must compile: `oauth.rs:928` E0733 (async recursion needs `Box::pin` or a loop).
- **qw-c3** (`.wt/qw-c3`): `session_remote.go` + `session_remote_test.go`. `keyringstore` landed (`cb60426`).
- **qw-c4** (shared tree, crates/tools/src/skills): `github.go` + `github_archive.go` → `github.rs`. Fresh session since 10:50, watch it.

### D: runtime / platform / a2a
- **qw-d1** (`.wt/qw-d1`, runtime): AgentBuilder waves W1–W4b landed. On W5 (`team.rs`, `team/workspace.rs`). Next: the runtime gaps team A needs (`Runtime` trait methods, `sessiontitle` Prepare/Attempt).
- **qw-d2**: idle (done).
- **qw-d3** (`.wt/qw-d3`, platform): `hubauth`. Its last turn wrote nothing for 2h14m, so a write-first instruction was sent.
- **qw-d4** (shared tree, crates/a2a): `executor_wrapper` landed (`6c5461e`). Now `adapter.rs`.

### Paused teams B and C (closed 2026-12-26 ~17:45; the user reduced the port to 2 tabs, A and D)

- **B (model providers):** last pushes `4d99d31` (openai wrap_transport tests), model 760 tests. Shared tree clean. Unfinished, left in worktrees:
  - `qw-b1` (`.wt/qw-b1`): Gemini slice b (`client`, `diagnostics`, `mod`, `stream`, `providers.rs`), 706/707 tests; 1 failure, `create_chat_completion_stream_tool_call_replay` (`stream.rs:801`), then clippy and ledger.
  - `qw-b2` (`.wt/qw-b2`, clean): next would be `chat_tools_reasoning_tests.rs` (7 Go funcs).
  - `qw-b3` (`.wt/qw-b3`, clean): next would be `catalog_alias_test.go` (1 Go func).
  - `qw-b4` (`.wt/qw-b4`, clean): next would be Go `pkg/model/provider/clone.go` -> `crates/model/src/provider/clone.rs` + `clone_test.go`.
- **C (tui / mcp / tools-skills):** last push `cc3a985` (GitHub skill URL parsing). Unfinished:
  - `qw-c1`, uncommitted in the SHARED tree (compiles, 479 tui tests pass): `crates/tui/src/components/tool/editfile/{mod,wordiff,lcs,render}.rs`, `shell/{mod,preview}.rs`, `tests/editfile.rs`, `toolcommon/mod.rs`. Left: 9 clippy lints (`lcs.rs`, `render.rs`), 5 `TestDiffWordsForDisplay` + 9 `render_test.go` tests, `docs/port/tui.md`. Don't touch these files.
  - `qw-c2`: nothing on disk; next would be `crates/mcp/src/oauthflow_server.rs` + 13 `server_test.go` tests.
  - `qw-c3` (`.wt/qw-c3`): unfinished `client.rs` + `toolset.rs`; left: wire `NewSessionRemoteToolset` / `sessionRemoteClient` + 2 tests.
  - `qw-c4`: clean; next would be `github.rs` slice 6b (5 tests).

### Paused teams E, F, G (closed 2026-12-26 ~12:20; the user reduced the port to 4 tabs)

Unfinished work stays on disk for later:
- **E (cli/support/platform-ext):** ChatGPT login slice landed (`ede61c5`). Next would be `chatgpt_test.go` (25 funcs), `protect`, `markdowntransform`, userconfig parity (47/87). No worktrees left.
- **F (serve):** uncommitted in the shared tree:
  - `crates/serve/src/agui/version.rs`
  - `crates/serve/src/ahphost/{files,reduce,telemetry,trust}/`
  - `crates/serve/testdata/ahphost/reducers/`
  These are not declared in `ahphost/mod.rs`, so they don't affect the build. Don't touch them.
- **G (config):**
  - `qw-g3` finished `crates/config/src/httprelay.rs` (production module + 4 in-module tests, 369 lines). It is saved outside git at `.wt/paused/qw-g3-httprelay.rs`; resume notes are in `.wt/paused/qw-g3-STATUS.md`.
  - Still to do for it: the `Cargo.toml` deps (`http`, `reqwest` — use the workspace's reqwest 0.13, not the 0.12 its notes mention; dev-deps `wiremock`), `pub mod httprelay;`, and the ledger rows.
  - `hcl` was not started. No worktrees left.
