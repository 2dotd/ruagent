# ru-memory-model

**Owns:** `crates/memory/**`, `crates/model/**`, `docs/port/memory.md`, `docs/port/model.md`.

**Part 1: `crates/memory`** (empty stub). Port `../docker-agent/pkg/memory/**` (sqlite store and interfaces) with all its tests. Use `rusqlite` (bundled) and `crates/support::sqliteutil`. Keep the SQL schema identical to Go so existing databases open.

**Part 2: model gaps** listed under "Deferred" in `docs/port/model.md` section 5. Do them in this order:
1. OpenAI Responses API (`provider/openai` `response_stream.go`, `response_state.go`), currently returns a typed "not ported" error.
2. Prompt-cache breakpoints, tool search, hosted tools.
3. OpenAI WebSocket transport and pool.
4. Models gateway (`provider/base/gateway.go`, `pkg/modelsgateway` in `crates/platform-ext`) and ChatGPT subscription auth (`pkg/chatgpt` in `crates/platform`).
5. OpenCode session and Docker Desktop token only if time remains.

**Rules:** keep wire/JSON names identical to Go. Per-request behaviour goes in middleware, never in client construction. Mock providers with `wiremock`; port the Go httptest cases as the reference for request/response shapes.

**Tests:** port the matching `*_test.go` for each item before moving to the next. Update the ledger in `docs/port/model.md` (deferred rows become ported/adapted).

**Done when:** memory crate complete; as many model items as the above order reaches are ported, with remaining ones listed as deferred and the reason; tests, clippy and fmt clean for both crates.
