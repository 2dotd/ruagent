# ru-memory-model (round 2: model providers)

**Owns:** `crates/model/**`, `docs/port/model.md`. Small additive edits are allowed in `crates/platform/src/modelinfo` and `crates/platform/src/httpclient` when a provider needs them.

**Context:** you are a fresh session. Round 1 (memory crate, oaistream, the full OpenAI client, Responses API, WebSocket, prompt cache, tool search) is done and committed on disk. Read `docs/port/model.md` section 7 (hand-off notes: reusable pieces, test helpers, suggested file order) first.

**Port (Go, `../docker-agent/pkg/model/provider/`) in this order. Report to the coordinator after each:**
1. `anthropic` (231 KB source, large test suite). Register it in `providers::new_default_registry`.
2. `rulebased`, plus the missing parts of `base` and `catalog`, so runtime and teamloader can pick a provider from config.
3. `gemini`
4. `vertexai`
5. `bedrock`
6. `dmr`

Deferred, do not start: models gateway, ChatGPT subscription auth, OpenCode session, Docker Desktop token, document attachments. They wait for platform-ext modules owned by other agents.

**Rules:** wire/JSON field names identical to Go; per-request behaviour in middleware, never in client construction; `wiremock` for HTTP, no network or keys in tests; port every relevant Go test; keep the ledger in `docs/port/model.md` honest (rows that do not exist are pending). No sub-agents, no extra panes. Do not run state-changing git commands. If your context runs low, stop at a module boundary, update section 7 of `docs/port/model.md`, and tell the coordinator.

See `docs/port/briefs/README.md` for the common rules.
