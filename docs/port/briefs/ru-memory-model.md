# ru-memory-model (round 2: model providers)

**Owns:** `crates/model/**`, `docs/port/model.md`. Small additive edits are allowed in `crates/platform/src/modelinfo` and `crates/platform/src/httpclient` when a provider needs them.

**Context:** you are a fresh session (round 3). Round 1 (memory, oaistream, OpenAI client, Responses, WebSocket, prompt cache, tool search) and `anthropic` (346 tests) are done and on disk. Read `docs/port/model.md` section 7 (hand-off notes) first.

**Do these first (approved by the coordinator; small targeted edits only: re-read the file, replace only what you need, never rewrite it):**
- (a) move the provider_state helpers (VisibleContentHash, AttachProviderState, ReplayableProviderState, ActiveToolLoopStart) from `model::provider::provider_state` to `ruagent_core::chat` and re-export them from the model path so code keeps compiling.
- (b) in `crates/core/src/chat.rs`: `MessageStreamResponse.start_usage` and `usage_attempts`, `MessageDelta.server_fallback`, `Message.turn_scoped`, with Go json tags and omitempty equivalents (serde default + skip_serializing_if), checked against Go `pkg/chat`.
- (c) the `ErrSchemaEnforcementFailed` sentinel in `crates/support/src/modelerrors.rs`.
- Then run `cargo test -p ruagent-core` and `cargo check -p ruagent-model -p ruagent-hooks -p ruagent-runtime` with `CARGO_BUILD_JOBS=2` and tell the coordinator what changed.

**Port (Go, `../docker-agent/pkg/model/provider/`) in this order. Report to the coordinator after each:**
1. ~~anthropic~~ done.
2. `rulebased`, plus the missing parts of `base` and `catalog`, so runtime and teamloader can pick a provider from config.
3. `gemini`
4. `vertexai`
5. `bedrock`
6. `dmr`

Deferred, do not start: models gateway, ChatGPT subscription auth, OpenCode session, Docker Desktop token, document attachments. They wait for platform-ext modules owned by other agents.

**Rules:** wire/JSON field names identical to Go; per-request behaviour in middleware, never in client construction; `wiremock` for HTTP, no network or keys in tests; port every relevant Go test; keep the ledger in `docs/port/model.md` honest (rows that do not exist are pending). No sub-agents, no extra panes. Do not run state-changing git commands. If your context runs low, stop at a module boundary, update section 7 of `docs/port/model.md`, and tell the coordinator.

See `docs/port/briefs/README.md` for the common rules.
