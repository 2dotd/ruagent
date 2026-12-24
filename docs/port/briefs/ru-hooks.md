# ru-hooks

**Owns:** `crates/hooks/**`, `docs/port/hooks.md`.

**Port (Go, `../docker-agent/pkg/`):** `hooks` (44 files, about 211 KB) and `hooks/builtins`. Event types already live in `crates/config` (`pkg/hooks/events`); reuse them.

**Reuse, don't duplicate:** `crates/config` (hook events/config), `crates/platform-ext` (`skills`, `snapshot`, `promptfiles`), `crates/platform` (telemetry if present), `crates/support`.

**Consumers:** `ru-runtime-loop` (agent `crates/runtime`) calls your crate from the loop. Agree the public API with it early. Message `ru-runtime-loop` with your trait and executor signatures as soon as they compile, then keep them stable.

**Start with:** `crates/hooks/src/lib.rs` (empty stub), `pkg/hooks/*.go` and tests. Order: types and registry, executor (command hooks, timeouts, cancellation, JSON stdin/stdout contract), then `builtins`.

**Tests:** port every `*_test.go` in `pkg/hooks` and `pkg/hooks/builtins`. Use `#[tokio::test(start_paused = true)]` for synctest ports. Add cases for command timeouts, non-zero exit, malformed hook output and cancellation. No real network.

**Done when:** the API runtime needs (build hooks from config, run by event, aggregate results) is stable and tested; ledger complete; tests, clippy and fmt clean.
