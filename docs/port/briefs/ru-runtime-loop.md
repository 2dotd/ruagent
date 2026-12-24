# ru-runtime-loop

**Owns:** `crates/runtime/**`, `docs/port/runtime.md`.

**Port (Go, `../docker-agent/pkg/`), the rows marked TODO in `docs/port/runtime.md`:**
- `runtime`: `loop.go`, `loop_steps.go`, `fallback.go`, `LocalRuntime` and the rest of the runtime package (tests: `runtime_test.go`, `fallback_test.go`, loop tests)
- `toolapproval`, `tools/builtin/agent` (sub-agent / transfer tools that need runtime), `sessiontitle`, `plans`, `modelpicker`
- The deferred items in the runtime doc (toolset statuses, PermissionsInfo, skills, MCP prompts in events) once their dependencies exist

Already ported (do not redo): events, streaming, compaction, session store, agent, team basics. Check `docs/port/runtime.md` ledger.

**Freeze points other agents wait for:** `runtime::Event` enum with serde tags (mirror `runtime/event_registry.go`) and the `runtime::Runtime` trait. Stabilise these first and tell the coordinator when they are frozen. Later crates (server, ACP, TUI) depend on them.

**Dependencies in flight:** `crates/hooks` is being written by `ru-hooks` in parallel. Until it compiles, define the minimal hook-runner trait you need inside `crates/runtime` and wire to the real crate when `ru-hooks` publishes its API. Same for `crates/memory` (`ru-memory-model`) and `crates/configload` (`ru-configload`).

**Tests:** port runtime, fallback, loop, toolapproval, sessiontitle, plans tests. Use `#[tokio::test(start_paused = true)]` for synctest cases. Fake providers and toolsets only, no network.

**Done when:** a conversation loop runs end to end against a fake provider with tools, fallback, compaction and approvals; Event/Runtime APIs frozen and reported; ledger current; tests, clippy and fmt clean.
