LOGIC: 795/795 Go funcs = 100% (kr-5 audit: every non-test func in `pkg/model/provider/**`, `pkg/modelsgateway`, `pkg/rag/{prompts,types}`, `pkg/evaluator/provider` checked against `crates/model` + `crates/platform`; Anthropic `thinkingTransformations` migrated in the i-plat pass; N/A by design: Anthropic `contentModeOptions`, which only sets the Go SDK's own OTel content mode and the Rust client has no SDK spans; `provider::instrument` spans already honour content capture off)

# Port: `crates/model` (owner: ru-model; wave-3 gaps: ru-memory-model)

Sources (docker-agent, read-only): `pkg/model/provider/**`, `pkg/rag/{types,prompts}` → `crates/model`; `pkg/httpclient`, `pkg/modelinfo`, `pkg/modelsdev`, `pkg/chatgpt`, `pkg/model/provider/catalog` → `crates/platform` (layout v2; ru-model owns those dirs plus platform's lib.rs/Cargo.toml).
Size: ~27k Go source lines, ~50k Go test lines (211 test files). Porting happens in waves, in priority order.

## 1. Go structure → Rust modules

| Go package / file | Rust module | Wave | Status |
|---|---|---|---|
| `provider/contracts` (`Config`, `Provider`, `ServingStream`, embedding/rerank ifaces) | `provider::contracts` | 1 | ported (embedding/rerank traits declared; dmr implements all three, openai implements the two embedding traits and `RerankingProvider`; qw-b3 round 5: `Config` gained thin `tool_call_support`/`image_output_enabled` delegating to `modelinfo`, + `contracts::tests` (6) porting base_test.go/track_usage_test.go — see `### base Config methods`) |
| `provider/options` (`ModelOptions`, `Opt`, `With*`, `Apply`, `FromModelOptions`, `Clone`) | `provider::options` | 1 | ported |
| `provider/base` (`Config` alias, desktop-token message, `opencode.go`) | `provider` (`NO_DESKTOP_TOKEN_ERROR_MESSAGE`); `Config` lives in `provider::contracts`; `provider::base` = OpenCode session header (qw-b2: `is_opencode_provider`, UUIDv5 derivation via `uuid::Uuid::new_v5` — `v5` feature added to the existing uuid dep, `wrap_opencode_session` middleware; wired into `openai::Client::new` after `wrap_transport` — Go client.go:159 — and `web_socket_enabled` — client.go:969 — and into `anthropic::Client::new` — Go anthropic client.go:95-99, direct path only; see `### opencode session header`) | 1 | partial: opencode ported; gateway client pending; gemini wiring deferred to its slice |
| `provider/catalog` + `providers.json` | `ruagent_platform::catalog` (re-exported as `provider::catalog`) | 1 | ported |
| `provider/providerutil` (`GetProviderOpt*`, sampling keys, `MergeExtraBody`) | `provider::providerutil` | 1 | ported |
| `provider/factory.go`, `defaults.go`, `provider.go` (`Registry`, `Factory`, `applyProviderDefaults`, `resolveProviderType`) | `provider::factory`, `provider::defaults`, `provider` | 1 | ported (router branch wired in qw-b3: `copyRoutedModels`, `resolveRoutedModel`, bypass propagation, rebuilder snapshot — see "router factory wiring" below; instrument wrapper still pending) |
| `provider/context_window.go` (`ValidateContextWindow`, `ValidateContextWindowCap`) | `provider::context_window` | 1 | ported (qw-a1): validation only, no mutation. Cap (:45-77) uses `modelsdev::Store` + `modelinfo::vertex_models_dev_provider` (ported to `ruagent_platform::modelinfo::vertex` from `pkg/modelinfo/vertex.go`) + `environment::{expand, refs}`. `provider/context_window_test.go` (5 tests) is factory-construction integration — D until the `Registry::New` pipeline lands (cap validation itself is ported) |
| `provider/oaistream` (stream adapter, message conversion, merge, error-body middleware, error wrap, reasoning replay) | `provider::oaistream::{types,adapter,messages,middleware,wrap,reasoning_replay,attachments}` | 2 | ported (wave 3, ru-memory-model); M1 wires document attachments through `ruagent_platform::attachment::{decide,txt_envelope}` into Chat Completions image/file/audio/text parts, replacing the default `DropDocuments` path |
| `provider/openai` Chat Completions path (`client.go`, `headers.go`, `auth.go`, `sampling_opts.go`, `service_tier.go`, `claude_structured_output.go`, `schema.go`) | `provider::openai::{client,headers,schema}` | 2 | ported (wave 3). Gemini-via-OpenAI `reasoning_effort` pending (needs `modelinfo` thinking levels) |
| `provider/openai` embeddings (`client.go` `CreateEmbedding`/`CreateBatchEmbedding`, client.go:1161-1260) | `provider::openai::embed` | 2 | ported (qw-b2): batch/single-text embedding fns + `EmbeddingProvider`/`BatchEmbeddingProvider` trait impls + `as_embedding`/`as_batch_embedding` dispatch + `Client::build_json_post` (`Accept: application/json`). Rerank (client.go:1262+) ported in `provider::openai::rerank` (kr-5), see `### openai rerank` |
| `provider/openai` Responses API (`response_stream.go`, `response_state.go`) | `provider::openai::{responses,state}` | 2b | ported (wave 3): SSE `CreateResponseStream` + `ResponseStreamAdapter`, `convertMessagesToResponseInput`, `convertToolResultOutput` (`responses`) and response-state replay (`state`) — 47 tests (`responses::tests` 28 + `state::tests` 19). WebSocket transport lives in `provider::openai::ws` |
| `provider/openai` prompt cache (`prompt_cache.go`), tool search / deferred tools (`tool_search.go`, `injectDeferredToolLoads`, `filterToolSearchHistory`) | `provider::openai::{prompt_cache,tool_search,state}` | 2c | ported (wave 3); M1 completed the 27/27 Go-test port, production attachment-boundary wiring, and real deferred-tool wire test |
| `provider/openai` WebSocket transport and pool (`ws_pool.go`, `ws_stream.go`, `buildWSHeaderFn`, `webSocketEnabled`) | `provider::openai::ws` (tokio-tungstenite) | 2c | ported (wave 3); dial failures fall back to SSE as in Go |
| `provider/openai` ChatGPT auth (`chatgpt.go`, `applyChatGPTResponsesPolicy`) | `provider::openai::chatgpt` + `Client` wiring | 2c | complete (M1): `Client::new` computes trusted stored-login policy, probes credentials unless deferred, installs per-request HTTP auth and ChatGPT WebSocket headers, and applies the Codex Responses policy; all 12 `chatgpt_test.go` funcs (including 3 image-capability subcases), overload test, and keyless WebSocket-header test are accounted below |
| `provider/anthropic` (`client.go`, `beta_client.go`, `adapter.go`, `beta_adapter.go`, `beta_converter.go`, `thinking.go`, `thinking_binding.go`, `capabilities.go`, `cache_control.go`, `cache_diagnostics.go`, `response_content.go`, `fallbacks.go` request side, `speed.go`, `retry.go`, `wrap.go`, `vertex/vertex.go`) | `provider::anthropic::{client,adapter,convert,thinking,fallbacks,replay,wrap,vertex}` | 3 | ported (round 2; `vertex/` in round 5; kr-5: attachments, fallback attribution, conversation updates, native compaction, rerank, request debug log, workload identity federation exchange). See `### anthropic logic status (kr-5)` |
| `provider/gemini` | `provider::gemini` | 4–5 | leaf modules + request + stream + embed ported (qw-b1): service_tier, classify, schema, thinking, wrap, diagnostics, image_output_guard, image_output_instruction, input, attachments, request (build_chat_request/new_interaction/generation_config + 15 parity tests), stream (StreamAdapter/Turn/usage tracker, 15 parity tests), embed (config validation + genai v1.81.0 endpoint routing: batchEmbedContents/embedContent/predict, 17 parity + 1 extra tests), client slice a (Client struct + NewClient: surface detection, direct/vertex credentials, bearer middleware, build_request, 4 parity tests). Slice b LANDED (qw-b1): `create_chat_completion_stream` (eager POST `{base}/{api_version}/interactions`, SSE dispatch, content-type guard, non-2xx → `Error::Status` via `api_error`), Provider/ModelProvider/EmbeddingProvider/BatchEmbeddingProvider/RerankingProvider impls, `new_client` factory for `provider::adapt`, `providers.rs` `"google"` row + registry tests, client-coupled wire tests (streaming/wrap_transport/url_context/audio/service_tier, 12 fns). `#![allow(dead_code)]` removed; write-only fields dropped; scoped allows with why-comments on the gateway/e2e seams. |
| `provider/vertexai` (`modelgarden.go`) | `provider::vertexai::modelgarden` | 4–5 | modelgarden ported (qw-b4, round 6): Model Garden client selection for non-Gemini models — `publisher: anthropic` routes to `anthropic::vertex`, other publishers to an OpenAI-compatible client on Vertex's `/chat/completions` endpoint; 10 tests. Pending: google factory publisher routing (`google_factory_test.go`, 6 funcs) — deferred to a follow-up wiring slice once `factory.rs` is free. The Gemini path lives in `provider::gemini` |
| `provider/dmr` (`dmrmodels`, `schema.go`, `available.go`, `unload.go`, `list.go`, `configure.go`, `context.go`, `embed.go`, `pull.go`, `client.go`) | `provider::dmr::{dmrmodels,schema,available,unload,list,configure,context,embed,pull,client}` | 5 | in progress (qw-b2): `dmrmodels` + `schema` + `available` + `unload` + `list` + `configure` + `context` + `embed` + `pull` + `client` (construction, request shaping, streaming, provider/embedding traits) ported; remaining client-level tests pending, see the dmr section in the test ledger |
| `provider/bedrock` (`types.go`, `convert.go`, `native_blocks.go`, `eventstream.go`, `attachments.go`) | `provider::bedrock::{types,convert,native_blocks,eventstream,attachments}` | 5 | increment 1 ported (qw-b3): foundation modules + Go test ports; bearer-token-only auth (AWS credential chain unavailable). Increment 2 (same worktree): `awsconfig.rs`, `wrap.rs`, `adapter.rs`, `client.rs` + tests, `providers.rs` factory wiring — see increment 2 ledger below |
| `provider/providers` (`NewDefaultRegistry`, `DefaultFactories`) | `provider::providers` | 3 | ported for openai/openai_chatcompletions/openai_responses/anthropic/dmr/amazon-bedrock; google added as its client lands |
| `pkg/chat/provider_message.go` (`VisibleContentHash`, `AttachProviderState`, `ReplayableProviderState`, `HasOwnRawContent`, `ActiveToolLoopStart`) | `provider::provider_state` | 3 | ported here (core is frozen for this agent); see Deviation 20 |
| `providerutil/prefill.go` (`FinalAssistantPrefill`) | `provider::providerutil::final_assistant_prefill` | 3 | ported |
| `provider/rulebased` (`matcher.go`, `client.go`) | `provider::rulebased::{matcher,client}` | 4 | ported (qw-b4): BM25 matcher + rule-based router client. Rust-only serving seam: `RoutedStream::serving_model` replaces the Go `contracts.ServingStream` type assertion (core has no stream metadata trait; runtime does not port serving attribution yet — see `runtime/fallback.rs`). Factory wiring landed in qw-b3 (see "router factory wiring" below; `rulebased::Client` gained the `set_provider_rebuilder` override Go gets from its embedded `base.Config`); `context_window.go` (router-level clamp test rows), `instrument.go` not started; `clone.go` ported in round 7 (see row below) |
| `provider/clone.go` | `provider::clone` | 4 | ported (qw-b4, round 7): `clone` / `clone_with_options` / `clone_provider` / `failed_clone_provider` / `merge_clone_options` + `CloneError`/`ErrNoRebuilder` sentinels. Rust-only deviations: infallible merge (deep `ModelConfig`/`ModelOptions` clone, so no `ErrUncopyableConfig`/`deepcopy` paths), no nil-provider/nil-rebuild guards (`Arc` is never null), `CloneError` boxes its inner error so a failed clone can hand it back repeatedly (see `### clone.go` below) |
| `pkg/modelsgateway` (`normalize.go`, `discovery.go`, `relay/relay.go`) + `provider/base/gateway.go` | `provider::modelsgateway::{normalize,gateway,discovery,relay}` | 4 | ported: normalize (IDs → provider/model refs, catalog filtering), gateway client wrapper (auth token/retry, request metadata, base-URL join), discovery (`/v1/models`), and the validated streaming relay. |
| `httpclient` (client builder, SSE filter, SSRF guard, desktop transport, egress, session ID) | `ruagent_platform::httpclient::{sse,session}` | 1 | SSE decoder + middleware chain (with `Context`) + SDK-equivalent retry ported; `ContextWithSessionID`/`SessionIDFromContext` added in wave 3; SSRF guard ported; Desktop-aware transport ported (M3, Desktop probe/proxy pending in `desktop::transport`); egress deferred |
| `modelinfo` (name predicates, attachment caps, support resolution) | `ruagent_platform::modelinfo` | 1 | predicates + `ModelCapabilities`/`resolve_caps`/support resolution ported; `is_claude` (nil-store name form) and `supports_deferred_tools` (OpenAI/ChatGPT branch) added in wave 3. Round 2: `claude.rs` adds `LookupClaude5`, `RejectsTokenThinking`, `RejectsSampling`, `SupportsAdaptiveThinking`, `SupportsFullThinkingDisplay`, the Anthropic branch of `SupportsDeferredTools`, `DefaultAnthropicContextLimit`. Round 3 (qw-d2): `thinking_levels.rs` ports `SupportedThinkingLevels`/`ThinkingLevelMap`/`ProviderFamily`/`AnthropicTopEfforts`/`OpenAITopEfforts`/`GeminiTopEfforts` (+ drops-minimal predicates); `mod.rs` adds `GeminiGeneration`, `UsesThinkingLevel`, `HasGoogleQualifier` and fixes `is_date_only` to Go `time.Parse(time.DateOnly)` fidelity (rejects `2026-02-30`, day 0, leap-aware month lengths) |
| `modelsdev` (`ID`, `CanonicalProviderID`, `Store`) | `ruagent_platform::modelsdev` | 1 (subset) | `ID`, canonical IDs, in-memory `Store` stub; qw-b3: `Store::get_model` gained Go's canonical-provider fallback (store.go:329-334: `fireworks`→`fireworks-ai` etc. on exact-ID miss), needed by the openai catalog_alias_test rows |
| `pkg/effort`, `pkg/modelerrors` (owned by ru-support) | `effort`, `modelerrors` re-export `ruagent_support` | — | switched |
| `pkg/config/latest` model types (owned by ru-config) | `config` re-exports `ruagent_config::latest` + `ModelConfigExt` | — | switched |
| `pkg/environment` `Provider` (owned by ru-config) | `config::environment` (local mirror) | — | swap to `ruagent_platform::environment` when it exists |

## 2. Design patterns and how they map

| Go pattern | Where | Rust mapping |
|---|---|---|
| Small interface `Provider` (`ID`, `CreateChatCompletionStream`, `BaseConfig`) | contracts | `ruagent_core::provider::Provider` + extension trait `contracts::ModelProvider: Provider` adding `base_config()` and `as_any()` (core trait has no `BaseConfig`; see Deviations) |
| Optional interfaces via type assertion (`SetDispatchConfig`, `SetProviderRebuilder`, `ContextWindow`, `ServingStream`) | factory | Methods on `ModelProvider` with no-op defaults. Capability traits later as needed |
| Registry/factory `map[string]Factory`, `openai_*` fallback to `openai` | factory.go/defaults.go | `Registry { factories: HashMap<String, Factory> }`, `Factory = Arc<dyn Fn(cfg, env, opts) -> BoxFuture<Result<Arc<dyn ModelProvider>>>>`; same lookup fallback and error text |
| Functional options `Opt func(*ModelOptions)` | options | `Opt = Arc<dyn Fn(&mut ModelOptions) + Send + Sync>`, constructors `with_gateway()`, …, `apply(&[Opt])`, `from_model_options()`; fields private with getters, same names and defaults |
| SDK request middleware (`option.Middleware`: ErrorBodyMiddleware, tokenAuthMiddleware) | oaistream/openai | `httpclient::middleware::{Middleware, Next}` async chain over `reqwest::Request` → `reqwest::Response`. Per-request behaviour stays in middleware and never goes into client construction |
| `WithHTTPTransportWrapper(RoundTripper)` | options | `with_http_middleware(Arc<dyn Middleware>)`: reqwest has no RoundTripper, so the wrapper becomes an outermost middleware |
| `ssestream.Stream[T]` + `Recv()/Close()` adapters | oaistream/anthropic | `httpclient::sse::Decoder` (spec-compliant incremental parser over a byte stream). Adapters keep `recv() -> Option<Result<_>>` and are exposed as `MessageStream` via `futures::stream::unfold`. `io.EOF` → stream end (`None`) |
| SDK retry loop (openai-go/anthropic-sdk-go: 2 retries, 408/409/429/5xx, `x-should-retry`, `retry-after(-ms)`, exponential backoff 0.5s→8s with jitter) | SDKs | `httpclient::retry::send_with_retry`, same policy. `WithMaxRetries(0)` for title generation maps to `RetryPolicy::none()` |
| `context.Context` cancellation + values | everywhere | `ruagent_core::Context` is passed to `create_chat_completion_stream`, every middleware and `HttpClient::send`. `ctx.cancelled()` aborts in-flight requests and streams with `Error::Cancelled`. Per-request values (session id, …) ride on `ctx.value::<T>()`. Dropping the stream also aborts the body |
| `*modelerrors.StatusError` (status, Retry-After) | wrap.go | `ruagent_support::modelerrors::StatusError` → `ruagent_core::Error::Status { status, retry_after, message }` via core `From<StatusError>` |
| Embedded `providers.json` (`//go:embed`) | catalog | `include_str!` + `OnceLock` |
| `slog.Debug/Warn` | everywhere | `tracing::debug!/warn!` with the same message text |

## 3. Behaviours and edge cases preserved (wave 1–2)

- **Defaults pipeline** (`applyProviderDefaults`): custom provider beats catalog alias. Model fields win over provider fields. `api_type` defaults to `openai_responses` for Responses-only models on OpenAI-compatible custom providers. Catalog alias fills `base_url` (except native-SDK providers openai/anthropic/google) and `token_key` (except unauthenticated custom endpoints and google). `thinking_budget: 0/none` normalises to nil unless genuine OpenAI vendor + `none`-capable model. o-series gets `medium` by default. Claude sets `interleaved_thinking`.
- **Provider type** = `provider_opts.api_type` > catalog `api_type` > provider name. `openai_*` falls back to the `openai` factory.
- **Stream adapter**: only the first choice index is passed through. `content_filter` maps to refusal, and a refusal delta turns `stop` into `refusal`. With `track_usage`, stop/length/refusal are held until the usage chunk and flushed at EOF. A transport error never flushes a held reason. Usage-only chunk (no choices) synthesises a finish. A content chunk that carries usage is not terminal. Tool-call IDs are remembered by index across deltas. Reasoning is read from `reasoning_content` then `reasoning`, and non-string values are ignored. Cache buckets: `input = prompt - cached - cache_write`. Service tier is sticky until overwritten, and `null` keeps the previous tier.
- **SSE**: `data: [DONE]` ends the stream. A top-level `error` key in an event is an in-band error, mapped to an HTTP-equivalent `StatusError` by type/code. CRLF/CR/LF line endings, `:` comments, multi-line `data`, frames split across TCP chunks, and a trailing frame without a blank line are all handled.
- **Errors**: a non-2xx body without an `{"error":{…}}` object is wrapped as `{"error":<body>}` (or `{"error":{"message":…}}` for non-JSON). An empty body uses the status text. `X-Request-Id` is appended as `(Request-ID: …)`.
- **Chat request**: `stream_options.include_usage = track_usage`. `tool_choice: "auto"` is sent whenever tools are present. `max_completion_tokens` replaces `max_tokens` for Responses-API-family models. max_tokens is clamped to context window − 1024. The NoThinking floor is 256. Sampling `provider_opts` (`top_k`, `repetition_penalty`, `min_p`, `typical_p`) are forwarded as extra fields, `seed` natively. `extra_body` is merged last. Header names are canonicalised and CR/LF stripped, user headers win over catalog headers. `query_params` come from the catalog.
- **Auth precedence**: token source > `token_key` (with catalog alternatives) > custom provider without key (no auth) > keyless alias (no auth) > `OPENAI_API_KEY` from the env provider.

## 4. Deviations

1. **Core `Provider` lacks `BaseConfig()`.** Added `contracts::ModelProvider: Provider + Any` (`base_config`, `set_dispatch_config`, `set_provider_rebuilder`, `as_any`) in place of Go's optional-interface type assertions. Registry returns `Arc<dyn ModelProvider>`.
2. **`catalog` lives in `ruagent_platform`**, not `crates/model`: Go `modelinfo` imports `provider/catalog`, and modelinfo sits in platform, so leaving catalog in model would create a crate cycle. `model::provider::catalog` re-exports it.
3. **`From<StatusError> for core::Error` lives in core** (orphan rule forbids it in model/platform); core depends on support for it.
4. **`CapsWith` is variadic in Go** (`image, pdf, audio...`); Rust `caps_with(image, pdf, audio, video)` takes all four explicitly.
5. **Capability lookups have no 10s timeout**: the Rust `Store` is in-memory, so there is nothing to bound. This will be revisited when the HTTP-backed store is ported.
6. **RoundTripper wrapper** → outermost middleware (reqwest has no transport injection point).
7. **Numbers in `provider_opts`** are `serde_json::Value`. The original `Number` is forwarded unchanged so the wire bytes match Go (`40`, not `40.0`).
8. **`FnMiddleware` closures were dropped**: HRTB closure inference cannot tie `&Context` and `Next<'_>` lifetimes, so middlewares are small structs implementing `Middleware`.
9. **No nil `*Registry`**: Go's "provider registry is required" check has no Rust equivalent (an `Arc<Registry>` is never null), so that test is skipped.
10. Workspace `Cargo.lock` changes because this crate adds dependencies (reqwest, wiremock, …). That is unavoidable in a workspace.
11. **No openai-go SDK**: Chat Completions params are serde types (`oaistream::types`) and Responses params/events are `serde_json::Value` built and read by field name. JSON field names and omission rules match the SDK (`omitzero` fields left out, `description`/`strict` always sent). The SDK's `JSON.X.Valid()` maps to "present and not null".
12. **`oaistream` merge barrier covers part metadata only**: Go also treats message-level `name`/extra fields as a barrier; our params have neither. Content parts carry `prompt_cache_breakpoint`, and a marked part blocks the merge as in Go.
17. **Response-state output items are `serde_json::Value`** (Go `json.RawMessage`): an item stored in the session is replayed by value, so Go's "invalid raw JSON" row becomes "a non-item value" in the test.
19. **WebSocket pool locking**: Go holds the pool mutex across the dial; the Rust pool takes the idle connection under a std mutex and dials without it (no await while locked). Overlapping requests already dial separate connections in Go, so only the "one dial at a time" serialization differs. Leases return on drop instead of `Close`; `close()` bumps the auth generation so active leases are discarded.
18. **Gemini-via-OpenAI `reasoning_effort` is not sent**: `usesGemini` is always false until `modelinfo` thinking levels are ported.
13. **Document attachments** go through `oaistream::DocumentConverter` (Chat Completions) and are dropped with a warning on the Responses path. The default converter drops every document until `pkg/attachment` is ported to `ruagent_platform::attachment` (unowned; coordinator will assign). Image parts and image URLs are fully converted.
14. **`modelinfo::is_claude` uses names only**: the in-memory `modelsdev::Model` has no `family`, so the models.dev family lookup is skipped. This matches Go's call site in `withClaudeSchemaInstruction`, which passes a nil store.
15. **Orphaned function-call placeholders** follow input order. Go iterates a map, so its order is random.
16. **Construction errors for pending paths**: the `chatgpt` provider returns `provider: … is not supported yet` from `openai::Client::new` instead of building a half-working client. The models gateway is no longer a pending path for openai/anthropic — see `### models gateway wiring (qw-f3, R13)` below; gemini still rejects it.
20. **`pkg/chat` provider-state helpers live in `provider::provider_state`**: core has `ProviderState` but not `VisibleContentHash`/`AttachProviderState`/`ReplayableProviderState`/`HasOwnRawContent`/`ActiveToolLoopStart`. The runtime must seal assistant messages with `provider_state::attach_provider_state` (same hash) or Anthropic replay falls back to the flattened fields. Proposed to the coordinator: move them to `ruagent_core::chat`.
21. **One Anthropic converter and adapter for both APIs**: Go duplicates them because the SDK has separate standard/Beta types. The wire format is shared, so `convert_messages(…, beta)` and one `StreamAdapter` serve both; the only standard-vs-Beta differences kept are tool results without a preceding tool_use (dropped on standard), the legacy-file warning, and Beta-only replayable block types (`fallback`, `compaction`, `mcp_*`).
22. **Anthropic request params are `serde_json::Value`** (no anthropic-sdk-go). The SDK `ToolInputSchemaParam` keeps only `type`, `properties`, `required`, `$defs`/`definitions`, so other top-level schema keys are dropped as in Go. `ToParam` on replayed blocks = raw block minus null-valued fields. Beta requests go to `/v1/messages?beta=true` with a comma-joined `anthropic-beta` header, as the SDK sends them.
23. **Context-length retry happens at request time**: the SDK surfaces a 400 on the first `Recv`; ruagent (like the OpenAI port) returns HTTP errors from `create_chat_completion_stream`, so the single count-tokens + clamped retry runs there.
24. **Anthropic pending features fail loudly or warn**: Workload identity federation authenticates through `anthropic::workload_auth` (kr-5: the SDK token exchange is ported; config errors still surface first, as in Go client.go:222). The models gateway is wired (qw-f3, R13 — see `### models gateway wiring` below). `ErrSchemaEnforcementFailed` is an `Error::Other` with Go's text (no sentinel in `ruagent_support::modelerrors` yet). Server fallback attribution (kr-5): the Beta stream emits `ServerFallback` deltas and `UsageAttempts`; Go's `contracts.ServedStream` type assertion has no counterpart on the core `MessageStream`, so `ServedBy` is reached through `Client::create_served_stream` → `attribution::ServedStream::served_by` / `served_handle` (same pattern as the rule-based `RoutedStream`); the `Provider` impl boxes it and the runtime does not read the serving model yet. `contracts::ServingModel` moved from `rulebased` (re-exported there).

## 5. Deferred (tracked)

In the order of the ru-memory-model brief:
1. Responses API: **done** over SSE, including `response_state.go`.
2. Prompt-cache breakpoints, hosted tool search and deferred tools: **done**.
3. WebSocket transport and pool: **done** (`provider::openai::ws`).
4. Models gateway (`base/gateway.go`, `pkg/modelsgateway`): **ported** — `normalize`, gateway client wrapper, `discovery`, and `relay`. The relay uses a server-neutral `ResponseWriter` trait because the model crate does not own an HTTP framework; it preserves validation, header allowlists, no-redirect policy, one credential refresh, generic client-facing gateway errors, and incremental SSE forwarding.
5. OpenCode session and Docker Desktop token: **done** (verified qw-b3 round 4, nothing new to port) — `opencode.go` → `provider::base` (qw-b2; all 5 `opencode_test.go` test fns ported, see `### opencode session header`); desktop-token message (`base.NoDesktopTokenErrorMessage`) + `base/gateway.go` auth → `provider::modelsgateway::gateway` (qw-b4; all 8 `gateway_test.go` test fns ported, exact message strings asserted, see `### modelsgateway`). Deviation: `pkg/desktop` `InvalidateToken` not ported — the cached token is left to expire. The base-package remainder (`base_test.go` + `track_usage_test.go`) ported in qw-b3 round 5 — see `### base Config methods`.

Also pending: other providers (gemini, vertexai, dmr; bedrock fully ported in qw-b3), the Anthropic gaps listed in Deviation 24, instrumentation (OTel GenAI spans), SSRF/egress guards, full `modelsdev.Store` (HTTP fetch + cache), `clone.go` for the rule-based router, and instrument wrapper.

## 6. Test ledger

Status: ported = same scenario + expectations; adapted = same intent, Rust-specific harness; new = edge case Go lacks; skipped = reason given.
Counts (round 2): `cargo test -p ruagent-model` ? 346 passed (anthropic 101, provider_state 4, the rest from earlier waves); `cargo test -p ruagent-platform modelinfo` ? 22 passed. `cargo clippy`/`cargo fmt` are not installed on this machine's toolchain, so neither was run.

### oaistream/adapter_test.go ? `oaistream::adapter::tests`
| Go | Rust | Status |
|---|---|---|
| TestStreamAdapter_ReasoningContent | reasoning_content | ported |
| TestStreamAdapter_ReasoningField | reasoning_field | ported |
| TestStreamAdapter_ContentChunkWithUsageIsNotTerminal | content_chunk_with_usage_is_not_terminal | ported |
| TestStreamAdapter_UsagePromptCacheBuckets | usage_prompt_cache_buckets | ported |
| TestStreamAdapter_NoReasoningContent | no_reasoning_content | ported |
| TestStreamAdapter_ServiceTier (9 rows × track on/off) | service_tier | ported |
| TestStreamAdapter_HeldFinishReason (12 rows) | held_finish_reason | ported |
| TestStreamAdapter_HeldFinishReasonNotEmittedOnTransportError | held_finish_reason_not_emitted_on_transport_error | adapted (byte stream ends with a transport error instead of a short Content-Length) |
| TestStreamAdapter_Refusal | refusal | ported |
| TestStreamAdapter_RefusalPerChoice (4 rows × 2) | refusal_per_choice | ported |
| — | tool_call_ids_remembered_across_deltas, malformed_json_chunk_errors, non_string_reasoning_ignored, in_band_error_event, function_call_delta_converted, into_stream_yields_all_chunks | new |

### httpclient (SSE decoder: new; Go relies on SDK ssestream)
| Go | Rust | Status |
|---|---|---|
| sse_filter_test.go (SSE comment filter for gzip/proxy) | httpclient::sse::tests::* | adapted: comments ignored by decoder |
| — | partial_frames_across_chunks, crlf_and_cr_line_endings, multiline_data_joined_with_newline, trailing_frame_without_blank_line, utf8_split_across_chunks, comments_and_unknown_fields_ignored, event_type_and_id | new |
| — | httpclient::tests::{retries_429_then_succeeds, retries_5xx_exhausted_returns_last_response, non_retryable_and_x_should_retry, no_retry_policy_sends_once, cancelled_context_aborts_send, middleware_order_and_ctx_values} | new (SDK behaviour) |

### httpclient desktop transport (M3)

`desktop_transport.go` → `httpclient::desktop_transport` (`DesktopAwareTransport`, `ReqwestTransport` direct transports, kill switch, Docker-host allowlist, loopback check, `ProxyConfig`/`proxy_func` NO_PROXY selection). Detection seam `desktop_running` / `set_desktop_running_for_test` and `new_desktop_transport` → `desktop::transport` (Go `pkg/desktop/transport`, mirrored layout). Go's `http.RoundTripper` becomes the `RoundTripper` trait with an explicit `Context`; `disable_compression` returns whether the transport honoured it.

desktop_transport_test.go (19 test fns) → `httpclient::desktop_transport::tests` — **ported 1:1 (19/19)**:

| Go | Rust | Status |
|---|---|---|
| TestDesktopAwareTransportProxySafe (9 rows) | desktop_aware_transport_proxy_safe | ported; Go `synctest` → real 20 ms lookup budget; DNS error kinds (temporary/NXDOMAIN/other) are resolver `Err` strings, all fail closed |
| TestDesktopAwareTransportProxySafeParentCancellationStaysClosed | desktop_aware_transport_proxy_safe_parent_cancellation_stays_closed | ported |
| TestDesktopAwareTransportLoopbackIsNeverProxied | desktop_aware_transport_loopback_is_never_proxied | ported |
| TestDesktopAwareTransportProxyFunc (3 rows) | desktop_aware_transport_proxy_func | ported against the `httpproxy` NO_PROXY subset (domain, leading-dot, `*.`, IP, CIDR, port, `*`) |
| TestDesktopAwareTransportDesktopWinsOverNoProxyUntilKillSwitch | desktop_aware_transport_desktop_wins_over_no_proxy_until_kill_switch | adapted: Go hooks `http.Transport.Proxy`/`DialContext`; the Rust direct fake applies the same `proxy_func` selection and counts dials, asserting the same 0/0 then 1/1 counts and `direct dial` error |
| TestDesktopAwareTransportCachesDesktopTransport | desktop_aware_transport_caches_desktop_transport | ported |
| TestDesktopAwareTransportDisabledOrGuardedUsesDirect (5 rows) | desktop_aware_transport_disabled_or_guarded_uses_direct | ported; the Desktop factory panics if used |
| TestDesktopAwareTransportConsultsDesktopDetectionPerRequest | desktop_aware_transport_consults_desktop_detection_per_request | ported |
| TestDesktopAwareTransportDisableCompressionBeforeDesktopTransport | desktop_aware_transport_disable_compression_before_desktop_transport | ported |
| TestDesktopAwareTransportDisableCompressionConcurrentDesktopCreation | desktop_aware_transport_disable_compression_concurrent_desktop_creation | ported (OS thread disables while a multi-thread runtime round-trips) |
| TestDesktopAwareTransportDisableCompressionAcrossDirectAndDesktopFlaps | desktop_aware_transport_disable_compression_across_direct_and_desktop_flaps | ported |
| TestDesktopAwareTransportRetainsDesktopBranchCooldown | desktop_aware_transport_retains_desktop_branch_cooldown | ported |
| TestIsDockerHost (22 rows) | is_docker_host_rows | ported |
| TestDesktopAwareTransportUnguardedUsesDesktopForNonDockerHost | desktop_aware_transport_unguarded_uses_desktop_for_non_docker_host | ported |
| TestDesktopAwareTransportGuardedDockerHostUsesDesktop | desktop_aware_transport_guarded_docker_host_uses_desktop | ported |
| TestDesktopAwareTransportGuardedDockerHostNXDOMAINStaysDirect | desktop_aware_transport_guarded_docker_host_nxdomain_stays_direct | ported |
| TestDesktopAwareTransportGuardedDockerHostPrivateIPStaysDirect | desktop_aware_transport_guarded_docker_host_private_ip_stays_direct | ported |
| TestDesktopProxyDisabled (9 rows + legacy name) | desktop_proxy_disabled_rows | ported |
| TestDesktopProxyDisabledWarnsOncePerInvalidValue | desktop_proxy_disabled_warns_once_per_invalid_value | ported; Go's slog buffer → a thread-local tracing subscriber counting the warning |

Deviations:
- `pkg/desktop/transport` is only a seam: detection defaults to "not running" (Go probes `desktop.IsDockerDesktopRunning` with a 1-minute cache) and `new_desktop_transport` returns the direct transport (Go builds a unix-socket PAC proxy with a 30 s fallback cooldown). Until those land, production requests take the direct path; the routing, allowlist, SSRF pre-check, kill switch and compression propagation are complete and tested through the seam.
- reqwest clients cannot change compression after construction, so `ReqwestTransport` holds a compressed and an uncompressed client and `disable_compression` switches between them.
- `proxy_func` returns `None` for an unparsable proxy setting; Go's `httpproxy` returns an error.
- Go `wrapBrowserEgress` (js/wasm only) has no Rust target.
- Tests touching the kill-switch env vars or the process-wide detector share one lock (Go runs them without `t.Parallel`); fakes answer from a local wiremock server because the platform crate has no `http` dependency to build responses in memory.

### oaistream other files
| Go | Rust | Status |
|---|---|---|
| middleware_test.go TestHasErrorObject / TestWrapErrorBody / TestErrorBodyMiddleware | oaistream::middleware::tests::{test_has_error_object, test_wrap_error_body, empty_body_status_text_is_not_json, test_error_body_middleware} | ported (middleware rows through a wiremock server) |
| wrap_test.go TestWrapOpenAIError | oaistream::wrap::tests::{request_id_kept_in_message, no_request_id_leaves_message_unchanged, status_rows_and_retry_after, wrap_http_error_carries_request_id_body_and_retry_after, wrap_http_error_without_body_keeps_status_text} | adapted: input is method/url/status/headers/body instead of `*openai.Error`; exact message rows ported. "non-openai error passes through" has no equivalent (only HTTP errors reach this function) |
| wrap_test.go TestWrapOpenAIErrorStreamError | oaistream::wrap::tests::{status_code_mapping, wrap_stream_error_rows} | ported |
| reasoning_replay_test.go | oaistream::reasoning_replay::tests::* (3) | ported |
| messages_test.go TestConvertMultiContent, TestConvertMessages, TestMergeConsecutiveMessages, TestMergeMixedContentPreservesOrder, _ExactContent, _KeepsAssistantAndToolTurns, _DoesNotHoistLateSystem, _PreservesMultimodalOrder, _Idempotent, _DoesNotMutateInput, TestConvertToolImagesAsAttachments, TestToolAttachmentsFollowCompleteResults, TestConvertMessages_ReasoningContentWireFormat, TestConvertMessages_AssistantAlwaysMarshalable | oaistream::messages::tests::* (same names, snake_case) | ported. Rows needing document conversion (image document, PDF, text document, audio) skipped until `pkg/attachment` lands |
| messages_test.go _PartMetadataIsABarrier | oaistream::messages::tests::test_merge_consecutive_messages_part_metadata_is_a_barrier | adapted (breakpoint as the part metadata) |
| messages_test.go _PreservesSingletonMetadata, _MetadataIsABarrier | — | skipped: message-level name/extra fields do not exist (Deviation 12) |
| messages_test.go TestJSONSchema_MarshalJSON | — | skipped: schemas are `serde_json::Value` already |
| — | system_multi_content_keeps_only_text, tool_multi_content_without_text_falls_back_to_content, document_converter_seam_is_used_for_user_and_tool_parts | new |
| attachments_test.go, generated_media_placeholder_test.go, repro_issue2741_test.go | — | logic ported: `oaistream::attachments::OpenAIDocuments` (Go `convertDocumentWithCaps`) is the default converter; the Go rows are not ported one by one (test-scope policy, see `### anthropic logic status (kr-5)`) |
### provider (root), options, catalog, providerutil
| Go | Rust | Status |
|---|---|---|
| options/options_test.go, options/apply_test.go | provider::options::tests::* | ported |
| catalog/catalog_test.go, catalog/providers_test.go, catalog_test.go, catalog_defaults_test.go, canonical_provider_test.go | provider::catalog::tests::* | ported |
| providerutil/*_test.go (provider_opts, extra_body, rerank) | provider::providerutil::tests::* | ported (prefill deferred); rerank_test.go `TestParseRerankScores` (6 subtests) → `parse_rerank_scores_cases` (kr-5) |
| provider_defaults_test.go, model_defaults_test.go, resolve_test.go, factory_test.go (non-router rows), factory_env_test.go, custom_provider_test.go | provider::defaults::tests::*, provider::factory::tests::* | ported subset; see file headers for row mapping |
| router_factory_test.go, router_context_window_test.go (wiring rows), factory_test.go routing rows | provider::factory::tests::* | ported in qw-b3 (see "router factory wiring" below); clone_* tests ported in round 7 (see `### clone.go` below), context_window wire-clamp rows adapted, instrument/gateway/message_merge_live pending |
| google_factory_test.go (5 funcs) + factory_compat_test.go `googleFactoryWith` | provider::providers::google_factory_tests::{google_factory_routes_gemini_by_default, _routes_gemini_when_publisher_is_google, _routes_vertex_for_model_garden, _propagates_gemini_error, _propagates_vertex_error} + 1 extra (default_registry_google_routes_model_garden_to_vertexai) | **ported 1:1 (5/5)**. Production: `providers::google()` (Go `providers.Google`) now wires the `google` type, dispatching non-google `publisher` configs to `vertexai::modelgarden::new_client`; `google_factory_with` is the injectable seam. Go `errors.Is(sentinel)` → exact error text |
| named_custom_openai_provider_test.go (6 funcs) | provider::named_custom_openai_provider_tests::{named_custom_openai_provider_chat_completions_no_thinking_sends_none_effort, _responses_no_thinking_sends_none_effort, _unrecognized_alias_keeps_low_fallback (xai, mistral), _spoofed_provider_opts_cannot_force_none (xai, mistral), _spoofed_provider_opts_cannot_suppress_none, _gpt6_none_effort (2 APIs × 2 models × explicit/no_thinking)} | **ported 1:1 (6/6)** through `new_default_registry()` (Go `fullTestRegistry`); Go's `httptest` server → wiremock with the same SSE replies, body read from received requests |

### provider root: custom OpenAI providers, aliases, catalog compat (kr-5)

`named_custom_openai_provider_test.go` is ported separately (6/6, row above).

Go `test_registry_test.go` `fullTestRegistry` plus the shared `writeSSEChunk`/`drainStream`/`captureNamedCustomProviderRequestBody` helpers → `provider::test_registry` (cfg(test); wiremock in place of `httptest`). Suites that set process env vars the clients read at construction (`OPENAI_API_KEY`, `OPENAI_BASE_URL`, `ANTHROPIC_BASE_URL`, alias keys, live opt-ins) are integration-test binaries (`crates/model/tests/`) so they run in their own process with a local env lock instead of racing unrelated lib tests.

| Go | Rust | Status |
|---|---|---|
| custom_provider_openai_test.go TestCustomProvider_WithProvidersOption | `provider::custom_provider_openai_tests::with_providers_option` | ported |
| TestCustomProvider_RequestReachesServer | `…::request_reaches_server` | ported |
| TestCustomProvider_ResponsesAPIType | `…::responses_api_type` | ported |
| TestCustomProvider_ChatCompletionsAPIType | `…::chat_completions_api_type` | ported |
| TestCustomProvider_MissingAPIKey | `…::missing_api_key` | ported (Go `NewNoEnvProvider` → empty `MapEnvProvider`; the model env mirror has no no-env type) |
| openai_alias_providers_test.go TestOpenAIAliasProvider_EndToEndRequest (31 alias rows + canonical-ID duplicates) | `tests/openai_alias_providers.rs::end_to_end_request` | ported (same rows and order, canonical models.dev IDs appended as in Go) |
| TestOpenAIAliasProvider_KeylessAliasDoesNotSendOpenAIKey | `…::keyless_alias_does_not_send_openai_key` | ported |
| TestOpenAIAliasProvider_KeylessAliasGatewayAuthorization (2 rows) | `…::keyless_alias_gateway_authorization` | ported |
| TestOpenAIAliasProvider_LiveAPIRequiresExplicitOptIn | `…::live_api_requires_explicit_opt_in` | ported against a local server: opt-ins "", "0", "true" skip with zero requests; "1" sends exactly one request to the local host |
| TestOpenAIAliasProvider_LiveAPI | — | not ported: it only ever performs paid requests against real alias APIs (no network in tests); its gate is covered by the opt-in test above |
| catalog_compat_test.go TestRegistryUnauthenticatedOpenAIEndpoint (2 rows × 2 rounds) | `tests/catalog_compat.rs::registry_unauthenticated_openai_endpoint` | ported (OS `OPENAI_API_KEY` cleared under the lock so the host cannot leak a key) |
| TestRegistryEndpointEnvironmentPrecedence (openai, anthropic × omitted/explicit × 2 rounds) | `…::registry_endpoint_environment_precedence` | ported; Go's per-request label channel → per-server request counts |
| TestRegistryExplicitCanonicalEndpointBypassesGateway | `…::registry_explicit_canonical_endpoint_bypasses_gateway` | ported |
| TestRegistryGoogleEndpointEnvironmentPrecedence (gemini, vertex) | `tests/catalog_compat.rs::registry_google_endpoint_environment_precedence` | ported (kr-5): the Gemini client honours `GOOGLE_GEMINI_BASE_URL`/`GOOGLE_VERTEX_BASE_URL` from the process environment when `base_url` is omitted (genai `getBaseURL`; the Vertex env URL also counts as a custom base). Go's `geminiintegration` gate is not needed (no genai SDK); the "explicit catalog endpoint" row is left out (same branch as "explicit") |

### openai (Chat Completions client) ? `openai::client::tests`, `openai::headers::tests`
| Go | Rust | Status |
|---|---|---|
| client_auth_test.go TestNewClient_RefreshesConfiguredTokenSource | new_client_refreshes_configured_token_source | ported |
| client_auth_test.go TestNewClient_NoTokenKeyUsesEnvProvider | new_client_no_token_key_uses_env_provider | ported |
| client_auth_test.go TestNewClient_NoTokenKeyFallsBackToOSEnv | — | skipped: needs process-env mutation (races with parallel tests); the fallback is one `std::env::var` call in `Client::new` |
| client_auth_test.go TestNewClient_GitHubCopilotFallsBackToGHToken | new_client_github_copilot_falls_back_to_gh_token | ported (also checks the catalog Copilot header) |
| keyless_alias_test.go `TestBuildWSHeaderFn_KeylessAliasOmitsOpenAIKey` | `client::tests::build_ws_header_fn_keyless_alias_omits_openai_key` | ported 1:1; directly invokes the production WebSocket header builder and verifies `OPENAI_API_KEY` is omitted for Ollama |
| api_type_test.go TestGetAPIType | test_get_api_type | ported |
| api_type_test.go routing rows | api_type_routes_to_endpoint | ported: Responses rows now hit `/v1/responses` |
| max_tokens_test.go (3 wire tests + TestClampMaxTokens 6 rows) | chat_completions_clamps_max_tokens_to_context_window, chat_completions_does_not_clamp_when_window_unknown, chat_completions_does_not_clamp_max_tokens_below_window, test_clamp_max_tokens, responses_family_uses_max_completion_tokens_on_chat | ported |
| tool_choice_test.go | tool_choice_auto_with_tools, no_tool_choice_without_tools | ported |
| sampling_opts_test.go, extra_body_test.go | sampling_provider_opts_forwarded, extra_body_merged_last, extra_body_must_be_object | ported (wire bodies via wiremock) |
| service_tier_test.go (chat rows) | service_tier_forwarded_and_non_string_ignored | ported |
| system_message_merge_test.go | merges_system_messages_for_self_hosted_endpoints, should_merge_rules | ported |
| reasoning_replay_test.go (client rows) | replay_reasoning_opt_out_clears_reasoning | ported |
| headers_test.go | openai::headers::tests::{test_canonical_header_key, test_sanitize_header_value, copilot_default_header_and_user_override, user_headers_on_other_providers}, client::tests::custom_headers_and_query_params_on_wire | ported |
| claude_structured_output_test.go | structured_output_response_format_and_claude_shim | ported subset (merge into leading system message, no shim for non-Claude) |
| reasoning_effort_none_test.go, thinking_budget_test.go, thinking_budget_ignored_test.go | reasoning_effort_rows, token_budget_on_openai_reasoning_model_errors | ported subset (o-series effort, NoThinking floor, ignored budget); Gemini rows pending |
| title_retry_test.go | title_generation_disables_retries | ported |
| — | streams_content_and_finish, token_source_error_fails_construction, missing_token_key_errors_with_alternatives, custom_provider_without_token_key_sends_no_auth, gateway_and_chatgpt_are_typed_errors, empty_messages_rejected, error_body_wrapped_with_request_id, cancelled_context_aborts_request, id_is_provider_and_model | new |
| context_window_test.go TestModelLevelContextWindowIsNotForwarded, TestProviderOptsContextSizeIsIgnoredOnOpenAI | client::tests::{model_level_context_window_is_not_forwarded, provider_opts_context_size_ignored_on_openai} | ported (raw-body assertions on the wiremock-captured request) |
| canonical_provider_test.go TestCanonicalProviderBehavior | client::tests::canonical_provider_behavior | ported (catalog absence check via `catalog::providers()` keys; canonical mapping via `modelsdev::canonical_provider_id`) |
| copilot_endpoint_test.go TestCopilotEndpointSelection (4 subcases), TestCopilotExplicitAPITypeWins, TestDirectClientPreservesErrorBody | client::tests::{copilot_endpoint_selection, copilot_explicit_api_type_wins, direct_client_preserves_error_body} | ported; adaptations: wire paths carry the `/v1` prefix the test helper appends to base_url (Go's server saw bare `/responses`), and Rust surfaces the HTTP error when the stream is created whereas Go surfaces it at the first `Recv` — the bare 400 body survives via `ErrorBodyMiddleware` in both |
| client_test.go TestConvertMessagesToResponseInput_{OrphanedFunctionCall, AssistantTextWithToolCalls, NoOrphans} | responses::tests::convert_messages_to_response_input_{orphaned_function_call, assistant_text_with_tool_calls, no_orphans} | ported (Go counts typed `ResponseInputItem` variants; Rust counts wire-JSON `type`/`call_id` fields — same wire the SDK serializes; orphan-output assertion is exact-order instead of Go's Contains, deterministic by construction) |
| sse_comment_test.go TestCustomProvider_SSECommentLines_ChatCompletions | sse_comment_tests::sse_comment_lines_chat_completions | ported (base_url is the bare mock URL as in Go, so the wire path is `/chat/completions`; SSE body prefixed with the two `: OPENROUTER PROCESSING` comment lines) |
| sse_comment_test.go TestCustomProvider_SSECommentLines_Responses | sse_comment_tests::sse_comment_lines_responses | ported (api_type `openai_responses`, wire path `/responses`; `response.output_text.delta` + `response.completed` events after the comment lines) |
| wrap_transport_test.go TestNewClient_TransportWrapperInvokedDirectPath | wrap_transport_tests::transport_wrapper_invoked_direct_path | ported (Go's counting RoundTripper becomes a counting `Middleware` via `options::with_http_transport_wrapper`; minimal chat SSE fixture; base_url is the bare mock URL so the wire path is `/chat/completions`) |
| wrap_transport_test.go TestNewClient_TransportWrapperInvokedGatewayPath | wrap_transport_tests::transport_wrapper_invoked_gateway_path | ported (qw-f3, R13): the gateway branch now builds a client (Go parity), so the test mounts a mock as the gateway, streams once, and asserts the counting wrapper saw the request — same assertion Go makes |
| wrap_transport_test.go TestNewClient_WebSocketFallsBackToSSEWhenTransportWrapperSet | wrap_transport_tests::websocket_falls_back_to_sse_when_transport_wrapper_set | ported (`transport: websocket` + registered wrapper → `client.ws_pool` is None; ws dials bypass the middleware chain) |
| catalog_alias_test.go TestChatCompletions_CatalogAliasesPreserveImages (9 provider rows × 6 modes) | catalog_alias_tests::chat_completions_catalog_aliases_preserve_images | ported with two harness deviations (qw-b3 + M1): (1) Go drives `embedded.Snapshot()`; Rust synthesises the same store entries via the in-memory `Store`, with limits chosen to exercise the output-limit→context-clamp path; (2) wiremock rebuilds origin-form URLs, so Go's full-URL assert is path + Host header. M1 removed the former attachment deviation: supported rows now assert the exact two image data URLs on the wire. |
| catalog_alias_test.go edge cases Go doesn't cover | catalog_alias_tests::{unknown_alias_provider_has_no_canonical_fallback, empty_model_name_has_no_capabilities} | new: non-legacy provider names get no canonical fallback (text-only); empty model name is an invalid ID → no capabilities |
| chat_tools_reasoning_test.go TestChatCompletions_DropsReasoningEffortWithTools | chat_tools_reasoning_tests::test_chat_completions_drops_reasoning_effort_with_tools | ported (docker/docker-agent#4162 regression: gpt-6-astra forced onto Chat Completions with tools + thinking_budget drops `reasoning_effort` and warns once; Go's global-logger swap becomes a thread-local tracing `LogCapture` subscriber scoped to `ruagent_model::provider::openai` at WARN+ severity — hyper's pool warns would otherwise pollute the buffer Go's `concurrent.Buffer` never sees) |
| chat_tools_reasoning_test.go TestChatCompletions_DropsReasoningEffortWithTools_GPT54Boundary | chat_tools_reasoning_tests::test_chat_completions_drops_reasoning_effort_with_tools_gpt54_boundary | ported (gpt-5.4 boundary: field dropped, `tools` still sent) |
| chat_tools_reasoning_test.go TestChatCompletions_KeepsReasoningEffortWithoutTools | chat_tools_reasoning_tests::test_chat_completions_keeps_reasoning_effort_without_tools | ported (control: no tools → `reasoning_effort: "high"` survives) |
| chat_tools_reasoning_test.go TestChatCompletions_KeepsReasoningEffortWithTools_BelowGPT54 | chat_tools_reasoning_tests::test_chat_completions_keeps_reasoning_effort_with_tools_below_gpt54 | ported (gpt-5 / gpt-5.2 / o3-mini subtests → loop with labeled asserts; field survives below the boundary) |
| chat_tools_reasoning_test.go TestChatCompletions_NoWarnWhenNothingWasGoingToBeSent | chat_tools_reasoning_tests::test_chat_completions_no_warn_when_nothing_was_going_to_be_sent | ported (no budget + no NoThinking → nothing about to be sent → captured log buffer empty) |
| chat_tools_reasoning_test.go TestChatCompletions_DropsReasoningEffortWithTools_OverridesNoThinking | chat_tools_reasoning_tests::test_chat_completions_drops_reasoning_effort_with_tools_overrides_no_thinking | ported (tools+reject gate wins over `options::with_no_thinking()`; drop still reported) |
| chat_tools_reasoning_test.go TestChatCompletions_ToolsWithNoneEffort | chat_tools_reasoning_tests::test_chat_completions_tools_with_none_effort | ported (10 provider×model rows × 6 settings = 60 subtests → nested loops with `{provider}/{model}/{effort}/no_thinking=` labels; "none" survives only on genuine-OpenAI gpt-6 sol/luna rows, everything else drops the field) |
| request_logging_test.go TestRequestDebugLogRedactsAttachments (2 APIs × binary/text-document sends) | `openai::request_logging_tests::request_debug_log_redacts_attachments` | ported (kr-5): production `response_logging::{log_chat_request,log_responses_request}` log the request at debug level through `ruagent_platform::attachment::redact_request` (Responses also through `redact_encrypted_content`, Go `response_logging.go`); Go's DEBUG JSON slog handler → a thread-local DEBUG `tracing` subscriber filtered to `ruagent_model::provider::openai` |
| request_logging_test.go TestRequestDebugLogRedactsSharedState (2 APIs) | `openai::request_logging_tests::request_debug_log_redacts_shared_state` | ported (kr-5): registered envelope body and tool-call arguments reach the model but never the log |
| — | `openai::response_logging::tests::{redact_encrypted_content_replaces_nested_values, redact_encrypted_content_passes_through_without_key_or_on_invalid_json}` | new: Go `response_logging.go` has no test file |
| audio_test.go, attachments_test.go, declaration_order_test.go | — | pending (audio_test.go blocked: core lacks Audio; attachments_test.go: embeddings landed in qw-b2, DocumentConverter seam pending; declaration_order_test.go needs crates/tools schema ordering; `opencode_test.go` → `### opencode session header (qw-b2)` below; remainder not yet reviewed row by row) |

### openai rerank (kr-5) — `openai::rerank::tests` (5) + `rag::prompts::tests` (2)

`Client.Rerank` (client.go:1262) → `provider::openai::rerank` (`RerankingProvider` for `Client`, `as_reranking` Some). `pkg/rag/prompts/rerank.go` → `crate::rag::prompts` (`build_rerank_documents_prompt`, `build_rerank_system_prompt`); `providerutil/rerank.go` → `providerutil::parse_rerank_scores`. Request: non-streaming `POST chat/completions` with system + user prompts, temperature defaulting to 0, top_p/frequency/presence penalties, `rerank_scores` JSON schema (`strict: false`), service tier and `apply_chat_provider_opts` (sampling opts + `extra_body`); no max tokens, as in Go.

Deviation: Go wraps HTTP failures as `openai rerank request failed: %w`; Rust returns the `Error::Status` from `send` unwrapped so retry/backoff gates keep the status (same as embeddings).

| Go | Rust | Status |
|---|---|---|
| service_tier_test.go TestServiceTier (rerank rows: 5 dropped + 8 forwarded tiers) | `rerank::tests::service_tier_rerank_rows` | ported (13 rows; Go's "empty options" row equals "unset" for a Rust map) |
| extra_body_test.go TestExtraBodyRequests (rerank × 5 extra bodies × 2 requests) | `rerank::tests::extra_body_rerank_rows` | ported |
| extra_body_test.go TestInvalidExtraBody (rerank half) | `rerank::tests::invalid_extra_body_rerank` | ported (message checked by `contains`: `Error::Provider` prefixes `provider: `) |
| — | `rerank::tests::{rerank_request_shape_and_dispatch, rerank_edge_cases}` | new: body shape, trait dispatch, empty documents send nothing, array/prose content, no choices, null content, wrong count, 429 keeps `Error::Status` |
| — | `rag::prompts::tests::{documents_prompt_numbers_documents_with_metadata, system_prompt_override_criteria_and_count}` | new (Go ships no prompt tests) |

### openai embeddings (qw-b2) ? `openai::embed::tests` (9)
| Go | Rust | Status |
|---|---|---|
| embed_test.go TestCreateBatchEmbedding_429SurfacesAsStatusError | create_batch_embedding_429_surfaces_as_status_error | ported: 429 → `Error::Status` (Go `*modelerrors.StatusError`) so the StartableToolSet backoff gate can arm; Go's `ErrorAs(*openaisdk.Error)` reachability cross-check → message-content assertion (no SDK in Rust) |
| embed_test.go TestCreateBatchEmbedding_5xxSurfacesAsStatusError | create_batch_embedding_5xx_surfaces_as_status_error | ported: 503 → `Error::Status` 503, chain intact |
| — | create_batch_embedding_wire_shape_order_and_usage | new: POST `{base}/v1/embeddings` with `{"model","input"}`, `Accept: application/json` (not SSE), input order preserved, usage → tokens, cost 0 (strategy-level) |
| — | create_batch_embedding_empty_input_skips_request | new: empty batch → empty result, no request |
| — | create_batch_embedding_rejects_oversized_batch | new: 2049 texts → `batch size 2049 exceeds OpenAI limit of 2048` (`Error::Other`, Go untyped `fmt.Errorf`), no request |
| — | create_batch_embedding_cardinality_mismatch_is_an_error | new: `expected 2 embeddings, got 1` |
| — | create_batch_embedding_null_and_absent_embeddings_are_empty_vecs | new: null/absent `embedding` → empty vec (Go nil slice), order preserved |
| — | create_embedding_delegates_to_batch_and_returns_first_vector | new: single-text delegation shape + first vector/tokens/cost. The `no embedding returned from OpenAI` branch is defensive-only (the cardinality check makes it unreachable) — same in Go |
| — | embedding_trait_dispatch_exposes_embedding_providers | new: `as_embedding`/`as_batch_embedding`/`as_reranking` are Some and dispatch through the trait objects works |

Deviation: Go prefixes every SDK-call error with `failed to create batch embeddings: `; RU drops the prefix on status errors (`Client::send` wraps directly via `oaistream::wrap_http_error`) and keeps the httpclient text on transport failures; response-decode failures keep the prefixed text via `Error::Other`.

### opencode session header (qw-b2) — `base::tests` (5) + `openai::opencode_tests::tests` (8) + `anthropic::opencode_tests::tests` (2)

Go `base/opencode.go` (5 test funcs) + `openai/opencode_test.go` (8 funcs) + `anthropic/opencode_test.go` (2 funcs) → Rust 15 parity fns (1:1).

`base::tests`:
| Go | Rust | Status |
|---|---|---|
| opencode_test.go TestIsOpenCodeProvider (15 rows) | is_opencode_provider_table (12 rows) | ported: rows collapse by base URL (provider name never decides); nil-config row has no Rust counterpart (`&ModelConfig`, not `*ModelConfig`); keeps subdomain, case/port-insensitivity, lookalike-host, path-only and invalid-URL rows |
| opencode_test.go TestOpenCodeSessionIDIsStableAndOpaque | opencode_session_id_is_stable_and_opaque | ported: pinned UUIDv5 vectors (`58407f8e-…` / `f47f3c5f-…`, cross-checked against Python `uuid.uuid5`), stability, opacity (raw ID must not leak), version 5 |
| opencode_test.go TestWrapOpenCodeSessionOnlyWrapsOpenCodeClients | wrap_opencode_session_only_wraps_opencode_clients | adapted: RU's `HttpClient` does not expose its middleware chain, so Go's transport-identity assertions become behavioral — non-OpenCode cfg → no header on the wire, OpenCode cfg → derived header. Go's nil-client panic guard has no counterpart (value type) |
| opencode_test.go TestOpenCodeSessionTransportSetsHeaderPerSession | opencode_session_transport_sets_header_per_session | ported: per-conversation stability across requests, distinct conversations differ, no-session fallback present + stable for the client's lifetime + v4. Caller-request immutability is structural in RU (middleware mutates only its own clone; `HttpClient::send` clones per attempt) |
| opencode_test.go TestOpenCodeSessionTransportKeepsPinnedHeader | opencode_session_transport_keeps_pinned_header | ported: user-pinned header survives (case-insensitive contains-key check, Go `Header.Get`) |

`openai::opencode_tests::tests` (harness: `RedirectWrapper` middleware = Go's `redirectTransport` — records the header the wrapper saw, rewrites the request origin to the local mock so tests configure `https://opencode.ai/...` without touching the real network; chain order mirrors Go — opencode middleware outermost, user wrapper inside it):
| Go | Rust | Status |
|---|---|---|
| opencode_test.go TestOpenCodeSessionHeaderDerivedFromContext | opencode_session_header_derived_from_context | ported: UUID header, raw session ID never leaks, stable per conversation, distinct across conversations on a shared client; additionally asserts the wire value equals `base::opencode_session_id` |
| opencode_test.go TestOpenCodeSessionHeaderOnCustomProvider | opencode_session_header_on_custom_provider | ported: provider `openai` on opencode.ai base URL still gets the header; the registered transport wrapper's seen-list equals the server's on every request |
| opencode_test.go TestOpenCodeSessionHeaderFallsBackWithoutSession | opencode_session_header_falls_back_without_session | ported: no session on context → per-client random UUIDv4, stable for the client's lifetime |
| opencode_test.go TestOpenCodeSessionHeaderUserOverrideWins | opencode_session_header_user_override_wins | ported: `provider_opts.http_headers` `X-OpenCode-Session` wins over derivation |
| opencode_test.go TestOpenCodeSessionHeaderNotSentToOtherProviders | opencode_session_header_not_sent_to_other_providers | ported: session IDs never leak to unrelated providers (local base URL → middleware not installed) |
| opencode_test.go TestOpenCodeSessionHeaderNotSentThroughGateway | opencode_session_header_not_sent_through_gateway | ported (qw-f3, R13): the gateway branch now builds a client, so the test matches Go — a gateway-backed client streams once and the mock asserts the session header never rides the gateway request |
| opencode_test.go TestOpenCodeSessionHeaderNotSentToAliasWithOtherBaseURL | opencode_session_header_not_sent_to_alias_with_other_base_url | ported: alias pointed at another host gets no header |
| opencode_test.go TestOpenCodeWebSocketFallsBackToSSE | opencode_websocket_falls_back_to_sse | ported: `transport: websocket` on an OpenCode host is ignored — `ws_pool` stays `None` (the WS dial bypasses the HTTP middleware chain, so the header would be lost) |

`anthropic::opencode_tests::tests` (wiring: Go anthropic/client.go:95-99 — `base.WrapOpenCodeSession` after the transport wrapper, direct path only; harness = same `RedirectWrapper` as above; minimal SSE = a single `message_stop` event, which the stream adapter treats as first-class):

| opencode_test.go TestOpenCodeSessionHeaderOnCustomProvider | opencode_session_header_on_custom_provider | ported: provider `anthropic` on opencode.ai base URL still gets the header (UUIDv5, stable per conversation, distinct across conversations, raw ID never leaks); the registered transport wrapper's seen-list equals the server's on every request |
| opencode_test.go TestOpenCodeSessionHeaderNotSentToAnthropic | opencode_session_header_not_sent_to_anthropic | ported: non-OpenCode base URL → 1 request, no header (Go asserts the recorded value is empty; RU records absence — same guarantee) |

Deviations: (1) UUIDv5 uses `uuid::Uuid::new_v5` — Go `googleuuid.NewSHA1(namespace, id)` is exactly RFC 4122 UUIDv5. This required adding the `v5` feature to the existing workspace `uuid` dependency (`crates/model/Cargo.toml`: `features = ["v4", "v5"]`); Cargo regenerates the shared Cargo.lock for uuid's sha1 dependency. (2) The gateway test was adapted to RU's typed construction-time rejection when the gateway was pending; qw-f3 (R13) wired the gateway branch, so it now matches Go (see `### models gateway wiring`). (3) anthropic wiring landed too (qw-b2 follow-up: `base::wrap_opencode_session` after `wrap_transport` in `anthropic::Client::new`, direct path only — mirroring Go's `gateway == ""` guard); gemini wiring (`WrapOpenCodeSession` in its client) remains deferred to its slice. openai's `web_socket_enabled` uses `!base::is_opencode_provider(cfg)` (client.go:969). (4) Go's `redirectTransport` clones the request and rewrites scheme/host; RU's middleware mutates its own request clone in place via `url_mut()` — the caller's request is never structurally modified.

### openai schema ? `openai::schema::tests` (31)
| Go | Rust | Status |
|---|---|---|
| schema_test.go (all 30 tests, incl. TestIsStrictCompatible 27 rows, _Invariant, _NullableContainers 8 rows, _EnumConstNullability 12 rows, _MCPEventsSubscribeArguments) | same names, snake_case | ported; the two payload-validation tests use a small test-only JSON Schema validator instead of google/jsonschema-go (adapted) |
| schema_anyof_test.go | convert_parameters_to_schema_any_of_property_keeps_no_sibling_type | ported |
| schema_order_test.go | — | skipped: needs the filesystem toolset's `WriteFileArgs` (crates/tools) |

### openai Responses API ? `openai::responses::tests` (30)
| Go | Rust | Status |
|---|---|---|
| response_stream_test.go TestResponseStream_FunctionCallName (rows) | response_stream_function_call_name | ported (escaped-name row is covered by JSON decoding) |
| …_ArgumentsOnlyInDoneEvent, _LateDeltaAfterArgumentsDoneIgnored, _ArgumentsOnlyInOutputItemDoneSnapshot, _StreamedDeltasNotDuplicatedByDoneEvents, _LateDeltaAfterStreamedDeltasAndDoneIgnored, _InterleavedCallsMixedArgumentDelivery, _FinalArgumentsBufferedBeforeOutputItemAdded (3 rows) | same names, snake_case (the two streamed-deltas tests share one test with a `late` row) | ported |
| …_CopilotUnstableItemIDsOutputTextNotDuplicated, _Refusal, _SnapshotParts | same names | adapted: scenario fixtures condensed to the event sequences each Go case asserts |
| …Adapter_ArgumentsNotLogged, _RawDumpsRedactArguments | response_stream_adapter_arguments_not_logged, response_stream_adapter_raw_dumps_redact_arguments | ported (kr-5): the adapter logs Go's `Emitting arguments delta` (length only), `Response incomplete` and `Unhandled stream event payload` lines, raw dumps through `response_logging::redact_response` (Go `redactResponse`) |
| response_stream_terminal_test.go (Incomplete×2, Failed×4, ServiceTier, TrackingDisabled) | response_stream_incomplete_*, response_stream_failed_*, response_stream_service_tier, response_stream_tracking_disabled | ported |
| tool_choice_responses_test.go | responses_api_tool_choice_auto_explicit_and_strict_flag, responses_api_no_tool_choice_without_tools | ported |
| — | reasoning_deltas_and_structural_events, in_band_top_level_error_event, responses_reasoning_and_max_output_tokens, responses_input_conversion, responses_tool_result_multimodal_output, image_detail_mapping | new |
| response_compatibility_test.go | — | pending (WebSocket continuation and logging rows) |
| chatgpt*_test.go | see `### openai ChatGPT auth` below | complete (M1) |

### openai ChatGPT auth — provider tests (14 Go funcs, 16 cases)
| Go | Rust | Status |
|---|---|---|
| chatgpt_test.go `TestChatGPTRequestShapeAndHeaders` | `chatgpt_request_shape_and_headers` | ported: production ChatGPT request builder/policy plus HTTP and WebSocket auth-header injection |
| `TestChatGPTIgnoresExplicitChatCompletionsAPIType` | `chatgpt_ignores_explicit_chatcompletions_api_type` | ported through the wired ChatGPT client; Responses dispatch wins over explicit Chat Completions |
| `TestChatGPTDefaultInstructionsWhenNoSystemMessage` | `chatgpt_default_instructions_when_no_system_message` | ported |
| `TestChatGPTKeepsToolCallItemsInInput` | `chatgpt_keeps_tool_call_items_in_input` | ported |
| `TestChatGPTNotSignedInFailsFastWithGuidance` | `chatgpt_not_signed_in_fails_fast_with_guidance` | ported through `Client::new` with an isolated missing credentials file |
| `TestDeferredChatGPTAuthSuggestsInteractiveLogin` | `deferred_chatgpt_auth_suggests_interactive_login` | ported: construction defers the probe, first request returns `/login` guidance |
| `TestChatGPTCustomEndpointRequiresExplicitCredentials` | `chatgpt_custom_endpoint_requires_explicit_credentials` | ported; local environment abstraction cannot carry Go's context marker, so disallowed stored login is skipped directly (documented in `chatgpt.rs`) |
| `TestChatGPTFallsBackToStoredLogin` | `chatgpt_falls_back_to_stored_login` | ported with an injected stored-token source; the platform credential file/refresh path is covered by the audited 25/25 `pkg/chatgpt` tests |
| `TestChatGPTImageInputFromOpenAICatalog` (3 subcases) | `chatgpt_image_input_from_openai_catalog` | ported 3/3: OpenAI catalog alias, explicit image true, explicit image false; image reaches user + tool output and PDF never leaks |
| `TestChatGPTReLoginTakesEffectOnNextRequest` | `chatgpt_relogin_takes_effect_on_next_request` | ported: fresh token/account resolution per request |
| `TestChatGPTReLoginTakesEffectOverWebSocket` | `chatgpt_relogin_takes_effect_over_websocket` | ported composition: ChatGPT WS headers refresh while preserving session id; pool auth-change reuse/redial is pinned by `ws_pool_reauth_invalidates_idle_connection_and_last_response_id` |
| `TestDeferredChatGPTAuthNeverUsesStoredLoginForExplicitKey` | `deferred_chatgpt_auth_never_uses_stored_login_for_explicit_key` | ported |
| chatgpt_overload_test.go `TestChatGPTOverloadedStreamErrorIsStructured503` | `chatgpt_overload_tests::chatgpt_overloaded_stream_error_is_structured_503` | ported end to end through a wired ChatGPT client: structured 503, 330s retry hint, retryable and not rate-limited |
| keyless_alias_test.go `TestBuildWSHeaderFn_KeylessAliasOmitsOpenAIKey` | `client::tests::build_ws_header_fn_keyless_alias_omits_openai_key` | ported 1:1 |
| pkg/chatgpt/chatgpt_test.go (25 funcs and all subcases) | `crates/platform/src/chatgpt::{claims,store,token,lock}` | audited complete 25/25; canonical per-subcase ledger is `docs/port/platform.md` § “Tests: chatgpt ledger” |
| — | `chatgpt_tests::{extract_system_instructions_edge_cases,policy_edge_cases,whitespace_env_token_falls_back_to_stored_login,empty_token_key_is_not_custom}` | 4 Rust additions |

### openai WebSocket ? `openai::ws::tests` (15, local tokio-tungstenite server)
| Go | Rust | Status |
|---|---|---|
| ws_stream_test.go TestHTTPToWSURL, TestGetTransport | test_http_to_ws_url, test_get_transport | ported |
| TestWSStream_TextDelta, TestWSStream_IgnoresEmptyFrames, TestWSStream_ErrorEvent | ws_stream_text_delta_and_create_envelope, ws_stream_ignores_empty_frames_and_reports_error_event | ported |
| TestWSStream_EndToEnd_WithClient | ws_stream_end_to_end_with_client | ported |
| TestWebSocketDisabledWithGateway, TestUnstoredMessageSkipsWebSocket | websocket_disabled_with_gateway_wrapper_or_title, ws_dial_failure_falls_back_to_sse_and_unstored_skips_websocket | ported (+ SSE fallback row) |
| TestWSStream_ContentPartAddedOutputTextIsStructural, _OutputItemDoneRecoversMissedOutputText, _BuffersArgumentsDeltaBeforeOutputItemAdded, _ToolCall | — | covered: the WS stream feeds the same `ResponseStreamAdapter` tested in `openai::responses::tests` |
| ws_pool_test.go TestWSPool_InjectsPreviousResponseID, _CallerPreviousResponseIDNotOverwritten, _ExplicitNullPreventsHistoryChaining, _LastResponseIDSurvivesReconnect, _ReauthInvalidatesIdleConnectionAndLastResponseID, _HeaderErrorClosesIdleConnection | ws_pool_injects_previous_response_id_and_reuses_connection, ws_pool_caller_previous_response_id_and_explicit_null_not_overwritten, ws_pool_reauth_invalidates_idle_connection_and_last_response_id, ws_pool_header_error_closes_idle_connection | ported |
| _CloseWhileResolvingHeaders, _DelayedOldHeadersCannotReplaceNewAuth | — | adapted away: headers resolve before the state lock; a close during resolution is detected by the close generation (code path, no dedicated test) |
| ws_pool_lease_test.go _ExclusiveStreamLease, _ConcurrentRequests, _CloseBeforeCompletionDiscardsLease | ws_pool_close_before_completion_discards_lease_and_concurrent_requests_dial | ported |
| _ClosePreventsCompletedLeaseReturn, _CloseClosesActiveLease | ws_pool_close_prevents_completed_lease_return | ported |
| _CancelledRequestDoesNotConsumeIdleConnection | ws_pool_cancelled_request_does_not_consume_idle_connection | ported |
| _RepeatedCloseDoesNotReturnActiveLease, _ConcurrentCloseAndRead, _CloseUnblocksReader, _ExpiredAndBrokenIdleConnections, _ErrorResponseDiscardsLease, ws_stream_close_test.go | — | adapted away: a lease is an owned value released once on drop, so double close and close-during-read cannot happen; expiry is the `WS_MAX_CONNECTION_AGE` check |
| ws_custom_provider_test.go (3) | build_ws_header_fn_auth_rows | ported (custom without key, custom token_key, token source); keyless alias has its dedicated 1:1 row above |

### openai response state, tool search, deferred tools
| Go | Rust | Status |
|---|---|---|
| response_state_test.go TestResponseStateReplay, _DoesNotBypassEdits (8 rows), _Stream (2 rows), TestCacheDiagnosticsScopedToHistory (8 rows), TestToolSearchReplayHonorsCurrentCatalog, _RejectsRedactedReasoning, _UsesResolvedModel, _PreservesMultipleAssistantPhases, _OrphanFunctionCall, _KeepsCompletedReasoningItem | response_state_replay, response_state_does_not_bypass_edits, response_state_stream, cache_diagnostics_scoped_to_history, tool_search_replay_honors_current_catalog, response_state_rejects_redacted_reasoning, response_state_uses_resolved_model, response_state_preserves_multiple_assistant_phases, response_state_orphan_function_call, response_state_keeps_completed_reasoning_item | ported ("invalid item" adapted, Deviation 17; "chatgpt" diagnostics row replaced by a vendor-switch row because the chatgpt provider cannot be built yet) |
| TestResponsesShortlistWire | responses_shortlist_wire | adapted: asserts the request body from `build_responses_request` on the first-party endpoint (a wiremock URL is never first-party) |
| TestResponseStateOpenAIBaseURLEnv | self_hosted_endpoint_disables_state_and_merges | adapted: custom base_url instead of mutating `OPENAI_BASE_URL` |
| TestCacheDiagnosticsLogging | cache_diagnostics_logging_ignores_missing_payload | adapted: smoke test (no log capture) |
| TestResponseStateChatGPTDefaultEndpoint | — | pending (chatgpt provider) |
| tool_deferrals_test.go (2) | `tool_deferrals_tests::{supports_deferred_tools_compatibility,responses_api_loads_deferred_tools_through_client_tool_search}` | M1 ported 2/2; the second drives two real mock-server requests and inspects the client `tool_search_call`/`tool_search_output` pair |
| tool_search_test.go (4) | `tool_search_tests::{hosted_tool_search_tools_declares_deferred_functions_and_server_search,hosted_tool_search_tools_drops_catalog_when_unsupported,hosted_tool_search_tools_no_catalog_is_pass_through,hosted_tool_search_tools_invalid_schema}` | M1 ported 4/4 (all five unsupported rows; Go's unserialisable `chan int` schema becomes a non-object `serde_json::Value`, the representable equivalent error boundary) |
| — | replayable_item_rules, inject_deferred_tool_loads_is_deterministic_and_noop_without_deferrals | new |

### openai prompt cache — `openai::prompt_cache::tests` (21 Go + 1 Rust)
| Go | Rust | Status |
|---|---|---|
| prompt_cache_test.go (21 functions) | snake-case names matching every Go function | M1 ported 21/21 1:1: Chat Completions and Responses gating/wire shapes, multipart and tool-result boundaries, empty messages, tool attachment origins, image batching/call origins, and cache-write usage buckets |
| — | mark_chat_cache_breakpoint_scans_backwards | new |

### provider::providers
| Go | Rust | Status |
|---|---|---|
| providers/*_test.go (claude5, fallback requests) | — | pending (need anthropic and the runtime fallback loop) |
| — | providers::tests::{registers_openai_types, builds_openai_client_through_registry} | new |
### modelinfo / effort / modelsdev
| Go | Rust | Status |
|---|---|---|
| effort/effort_test.go | effort::tests::* | ported |
| modelinfo predicate tests (SupportsResponsesAPI, UsesReasoningEffort, OpenAISupportsNoneEffort, IsOpenAIVendor, gptGeneration) | modelinfo::tests::* | ported subset |
| modelinfo IsClaude (nil-store rows) | modelinfo::tests::is_claude_name_patterns | ported subset |
| thinking_levels_test.go (all 10 tests, every row: TestSupportedThinkingLevels, TestOpenAITopEfforts, TestGPTFiveMinor, TestOpenAISupportsNoneEffort(+GPT6Variants), TestOpenAIDropsMinimalEffort, TestOpenAISupportsExplicitPromptCache, TestOpenAIRejectsToolsWithReasoningEffort, TestAnthropicTopEfforts, TestGeminiTopEfforts, TestGeminiDropsMinimalEffort) | modelinfo::thinking_levels::tests::* (same names) | ported 1:1 |
| modelinfo_test.go TestGeminiGeneration, TestUsesThinkingLevel, TestHasGoogleQualifier (every row) | modelinfo::tests::{test_gemini_generation, test_uses_thinking_level, test_has_google_qualifier} | ported 1:1 |
| modelsdev/id_test.go | modelsdev::tests::* | ported |

### anthropic (round 2) ? `provider::anthropic::*::tests` (101) + `modelinfo::claude::tests` (7) + `provider_state::tests` (4)
| Go | Rust | Status |
|---|---|---|
| modelinfo claude5_test.go TestLookupClaude5, TestClaude5Capabilities (effort rows pending with thinking levels); modelinfo_test.go TestRejectsTokenThinking, TestSupportsAdaptiveThinking(+SupersetOfRejects), TestSupportsFullThinkingDisplay, TestSupportsDeferredTools (anthropic rows) | `ruagent_platform::modelinfo::claude::tests::*` | ported |
| capabilities_test.go TestRejectsSampling, TestClaude5Predicates | modelinfo::claude::tests::test_rejects_sampling, thinking::tests::test_claude5_predicates | ported |
| thinking_test.go (all 9 tests, every row) | thinking::tests::* (same names) | ported; Go `assert.Same` pointer checks become value equality |
| thinking_binding_test.go TestThinkingBindingBehavior, TestApplyThinkingBinding | thinking::tests::thinking_binding_rows | ported subset; TestThinkingTransformations/TestBetaStream_WarnsOnDroppedThinking (log-only) and TestCoercedTokenBudget_WarnsCeilingIsLost skipped (log capture) |
| speed_test.go TestValidateSpeed, TestNewClient_RejectsInvalidSpeed, TestApplySpeed, TestServedTier, TestFastMode_Requests | thinking::tests::{validate_thinking_prefix_mismatch_and_speed, apply_speed_rows}, adapter::tests::test_served_tier, client::tests::{construction_validation_rows, explicit_interleaved_false_keeps_the_header_off} | ported; the compaction served-speed rows → `compaction::tests::test_fast_mode_requests_compaction_served_speed` (kr-5) |
| adapter_test.go (3) | adapter::tests::{test_usage_from_message_records_reasoning_tokens, test_finish_reason} | ported (standard/Beta pairs share one adapter) |
| stream_usage_test.go | adapter::tests::test_stream_usage_preserves_cumulative_counts | ported (all rows × tracked/raw-failure/disabled) |
| parallel_toolcall_test.go (2) | adapter::tests::test_parallel_tool_call_ids_are_not_cross_wired | ported |
| response_content_test.go (12) | adapter::tests::test_stream_adapter_*, replay::tests::test_replay_content_* | ported; "invalid json" row adapted away (state is a parsed `Value`) |
| recovered_content_test.go (2) | replay::tests::test_recovered_content_*, convert::tests::edited_turn_in_active_tool_loop_cannot_drop_thinking | ported (scripted-server rows assert on the converted request) |
| schema_enforcement_test.go TestSchemaEnforcementFailedIsAnError | adapter::tests::test_schema_enforcement_failed_is_an_error | ported; TestInterruptedStreamReportsStartUsage pending (no `StartUsage` in core) |
| wrap_test.go TestWrapAnthropicError (all rows) | wrap::tests::{test_wrap_anthropic_error, in_band_errors_map_to_http_equivalents, status_code_rows} | ported ("non-anthropic error passes through" has no equivalent) |
| retry_test.go | client::tests::context_length_error_* , wrap::tests::context_length_detection | adapted: retry runs at request time (Deviation 23); close/replace races cannot occur |
| client_test.go (converter, system-block, count-tokens, large-integer rows) | convert::tests::*, client::tests::{test_count_anthropic_tokens, test_create_chat_completion_stream_error_on_empty_messages} | ported; NewClientFromFactory rows pending (vertex/federation factories) |
| cache_control_test.go | convert::tests::test_cache_control_accessor_coverage | ported |
| cache_diagnostics_test.go (5) | client::tests::test_cache_diagnostics_first_turn_null_then_previous_message_id, adapter::tests::cache_diagnostics_are_recorded_on_the_state | ported |
| tool_deferrals_test.go (6) | convert::tests::test_supports_deferred_tools_compatibility, test_convert_tools_marks_only_deferred_tools, test_deferred_tools_*, test_request_stays_within_cache_breakpoint_limit | ported |
| task_budget_test.go (5) | client::tests::test_task_budget_routes_to_beta_api_with_beta_header | ported (NoBudget/Zero/Attaches rows folded in) |
| fallbacks_test.go (7) | fallbacks::tests::* | ported; env ANTHROPIC_BASE_URL row skipped (process-env mutation races parallel tests) |
| token_key_test.go, auth_test.go, title_retry_test.go | client::tests::{test_new_client_token_key, auth_config_rows, test_generating_title_disables_retries_and_fallbacks} | ported; WIF rows assert the typed "not supported yet" error |
| attachments_test.go (9) | `anthropic::attachments::tests::*` (same names) + `caps_override_disables_claude_fallback` (new) | ported (kr-5): production `attachments.rs` (Go `attachments.go` + `Client.convertDoc`), routed via `ruagent_platform::attachment::{decide, txt_envelope}`; typed SDK block assertions adapted to the JSON `type`. Go's unknown-strategy error has no Rust equivalent (exhaustive enum), so conversion is infallible |
| tool_result_attachments_test.go (5) | `anthropic::attachments::tests::*` (same names) | ported (kr-5); `convertBetaToolResultBlockWithDeferred` / `convertBetaUserMultiContent` are the `beta` flag of the shared converter (no `betaDocumentBlock` remap needed: same wire shape). The earlier image-only approximation stays as `convert::tests::parallel_tool_result_images_and_text_fallback` |
| generated_media_placeholder_test.go (6) | `anthropic::attachments::tests::test_convert_*_generated_media_placeholder_*` | ported (kr-5) |
| schema_order_test.go TestConvertTools_PreservesRootDefsNonStrict | convert::tests::test_convert_parameters_to_schema | ported; WriteFile rows skipped (filesystem toolset) |
| strict_tools_test.go (9 funcs) | `anthropic::strict_tools::tests::*` (same names) | ported (kr-5): production `strict_tools.rs` (Go `strict_tools.go`) runs on the converted JSON tools; Go's `restoreStrictToolSchemas` is a no-op here because the converter already keeps every root keyword; `apply`/`applyBeta` share one function (the Beta path passes the structured-output schema); `IgnoresNonCustomTools` uses a typed web-search tool value |
| features_integration_test.go TestStrictTools_WireFormat (standard, beta), TestStrictTools_NamedToolFailsRequest, TestStrictTools_OutputSchemaSharesOptionalBudget (2 subtests) | `anthropic::features_integration_tests::*` (same names) | ported (kr-5) over `anthropictest::Server` (Go `scriptedServer`) |
| server_fallback_test.go (6 funcs: Stream 6 rows + 2 subtests, Projection 3 rows + 2 subtests, StatePerStream, ServedByWhileStreaming 2 rows, Attempts 8 rows) | `anthropic::attribution::tests::{test_server_fallback_stream, test_server_fallback_stream_superseded_tool_call, test_server_fallback_stream_cut_after_marker, test_server_fallback_projection, test_server_fallback_state_per_stream, test_served_by_while_streaming, test_server_fallback_attempts}` | ported (kr-5): production `attribution.rs` (Go `beta_adapter.go` `ServedBy`/`serverFallbackAttempts`/`unbilledRefusalCategory`) over `anthropictest::Server`; StatePerStream uses wiremock body matchers (Go: a content-switching `httptest` handler); `ServedBy` via `ServedStream` (Deviation 24) |
| sticky_attribution_test.go (2 funcs, 13 rows) | `anthropic::attribution::tests::{test_sticky_serving_model, test_sticky_serving_model_stays_per_stream}` | ported (kr-5) |
| fallback_billing_test.go (3 funcs, 26 + 16 rows) | `anthropic::attribution::tests::{test_fallback_billing_evidence_and_hops, test_fallback_billing_categories, test_fallback_before_output_null_category}` | ported (kr-5); Go `respjson.Field` category presence → `Option<Value>` (`None` absent, `Some(Null)` explicit null) |
| conversation_updates_test.go (30 funcs incl. EffortChange 4 subtests, StaleRecordResets 3 rows, SupportsConversationUpdates 21 rows, ValidateCachePreservingUpdates 6 rows) | `anthropic::conversation_updates::tests::*` (same names; EffortChange subtests as blocks) | ported (kr-5): production `conversation_updates.rs` (Go `conversation_updates.go` + `system_context.go`) runs on the JSON request body instead of typed SDK params. Baseline tools are stored key-sorted like Go's `json.Marshal(map)` (serde_json `preserve_order` is on, so `canonical` sorts explicitly). Go's raw `not json` request context becomes a JSON string (a `Value` cannot hold invalid JSON); DoesNotMutateInputs is trivially true (the helper takes an owned body) |
| system_context_test.go (6 funcs) | `anthropic::system_context_tests::*` (same names) | ported (kr-5); HTTP rows over `anthropictest::Server` with `Client::scripted` (Go `newScriptedClient`) and `adapter::tests::assemble` (Go `drainStream`) |
| compaction_test.go (9 funcs: EmitsSignedBlock, UsageAccounting 2 subtests, Safeguards 8 rows + 4 subtests, NextRequestReplaysBlock, StandardPathWithoutBlock 2 rows, EditedSummaryIsNotReplayed, RejectsMalformedHistory 4 rows, OnlyBlockCanResume, NotReplayedWithoutNativeCompaction) | `anthropic::compaction::tests::*` (same names; Safeguards subtests split into `_http_error`, `_only_the_claude_api`, `_nothing_to_compact`, `_strict_named_tool`) | ported (kr-5): production `compaction.rs` (Go `compaction.go`): `Client::compact_conversation` (inherent; the runtime has no `ConversationCompactor` seam yet), signed-block replay in the Beta converter, `compact-2026-09-04` beta. `Message.ReplayableCompaction` is ported locally (`replayable_compaction`) since core has only `SUMMARY_MESSAGE_PREFIX`. Go's invalid raw block bytes become a non-object `Value` ("invalid block json" row). The replayed block carries no `cache_control` (Go `param.Override` has none) |
| request_logging_test.go (binary rows) | `anthropic::request_logging_tests::test_request_debug_log_redacts_attachments` | ported (kr-5): the standard-path `Request` debug log goes through `attachment::redact_request`; the test checks the log body (`client::request_log`) directly, since a thread-local tracing subscriber races with callsite interest caching; the text-envelope row is covered by `ruagent_platform::attachment` tests |
| beta_client_test.go Rerank rows, speed_test.go "rerank carries speed" | `anthropic::rerank::tests::{test_rerank_carries_speed_and_structured_output, test_rerank_edges}` | ported (kr-5): production `rerank.rs` (Go `Client.Rerank`, `accumulateBetaStreamResponse`, `extractAnthropicStructuredOutputJSON`); HTTP status errors stay unwrapped like the OpenAI port |
| features_integration_test.go, content_capture_test.go, beta_client_test.go, beta_converter_test.go, wrap_transport_test.go | — | pending (features listed in Deviation 24; `opencode_test.go` → `### opencode session header (qw-b2)` below) |
| — | client::tests::{streams_text_with_standard_headers, beta_path_headers_and_structured_output, sampling_and_top_k_follow_thinking, http_error_is_wrapped_with_request_id_and_retry_after, claude5_rejects_prefill, fallbacks_param_on_the_beta_path, registry_builds_the_anthropic_client}, adapter::tests::{in_band_error_event_maps_to_status, ping_is_skipped_and_unknown_delta_errors, fallback_marker_supersedes_tool_calls, cut_off_tool_input_is_recorded_as_empty_object}, providerutil::tests::test_final_assistant_prefill | new |

### rulebased (qw-b4, round 3)
| Go | Rust | Status |
|---|---|---|
| matcher_test.go TestTokenize (6 rows) | matcher::tests::{tokenize_lowercases, tokenize_splits_on_punctuation, tokenize_drops_stop_words, tokenize_keeps_numbers, tokenize_empty, tokenize_only_stop_words} | ported |
| matcher_test.go TestDedupe | matcher::tests::dedupe_sorts_and_uniques | ported |
| matcher_test.go TestMatcher_BestRoute / _Empty / _RareTermWins / _SkipsEmptyExamples / _AllEmptyExamples | matcher::tests::{matcher_best_route, matcher_empty, matcher_rare_term_wins, matcher_skips_empty_examples, matcher_all_empty_examples} | ported |
| client_test.go TestNewClient (4 rows) | client::tests::test_new_client | ported |
| client_test.go TestClient_SelectProvider (4 rows) | client::tests::test_client_select_provider | ported |
| client_test.go TestGetLastUserMessage (4 rows) | client::tests::test_get_last_user_message | ported |
| client_test.go TestMatcher | client::tests::test_matcher | ported |
| client_test.go TestClient_ID / _DefaultProvider / _CreateChatCompletionStream_NilProvider / _EnvStoredInBaseConfig | client::tests::{test_client_id, test_client_default_provider, test_client_create_chat_completion_stream_nil_provider, test_client_env_stored_in_base_config} | ported |
| serving_test.go TestServingModel: matched leaf / no match / no match preserves leaf overrides / error | client::tests::test_serving_model | adapted: Rust `Result<MessageStream>` cannot carry a stream alongside an error (error row drops the leaf stream); Close-propagation not asserted (Rust streams simply complete) |
| serving_test.go TestServingModel: inner serving stream / nil stream | — | skipped: the Rust core has no `ServingStream` seam for a leaf to override, and `MessageStream` cannot be nil |
| client_race_test.go TestServingModel_ConcurrentRoutes (100 concurrent tasks) | client::tests::test_serving_model_concurrent_routes | ported |
| — | client::tests::test_new_client_propagates_auxiliary_max_tokens | new (Go routeOpts filtering has no direct test) |

### router factory wiring (qw-b3)

`provider/factory.go` routing branch (`NewWithModels` :38-69, `copyRoutedModels` :74-93,
`createRuleBasedRouter` :95-97, `resolveRoutedModel` :99-115) → `provider::factory`.
Production: `Registry::new_with_models` routing branch validates declarations
(`validate_context_window` + `validate_context_window_cap` when a catalogue option is
present), snapshots referenced definitions (`copy_routed_models`), propagates
`bypass_models_gateway` to the subtree, builds the router via
`rulebased::client::new_client` with the `resolve_routed_model` factory, and attaches the
rebuilder with the snapshot (`attach_rebuilder` now takes
`Option<HashMap<String, ModelConfig>>`; direct providers keep `None`).
`rulebased::Client` gained a `set_provider_rebuilder` override — Go gets the setter from
its embedded `base.Config` (contracts.go:61), the Rust client had only the trait no-op.

| Go | Rust | Status |
|---|---|---|
| router_factory_test.go TestResolveRoutedModel_NamedReference | factory::tests::resolve_routed_model_named_reference | ported (leaf factory receives the named config's provider/model; Go asserts the captured `*ModelConfig`, Rust asserts the captured clone) |
| router_factory_test.go TestResolveRoutedModel_InlineSpec | factory::tests::resolve_routed_model_inline_spec | ported |
| router_factory_test.go TestResolveRoutedModel_InvalidInlineSpec | factory::tests::resolve_routed_model_invalid_inline_spec | ported (error text `invalid model spec "no-slash-here": expected 'provider/model' format or a model reference` matches Go `fmt.Errorf`) |
| router_factory_test.go TestResolveRoutedModel_RecursiveRoutingRejected | factory::tests::resolve_routed_model_recursive_routing_rejected | ported (`model "router-as-target" has routing rules and cannot be used as a routing target`) |
| router_factory_test.go TestResolveRoutedModel_FactoryErrorPropagated_NamedRef | factory::tests::resolve_routed_model_factory_error_propagated_named_ref | ported (Go `errors.Is` sentinel → Rust substring assert on the propagated `Error::Provider`) |
| router_factory_test.go TestResolveRoutedModel_FactoryErrorPropagated_Inline | factory::tests::resolve_routed_model_factory_error_propagated_inline | ported |
| router_factory_test.go TestResolveRoutedModel_OptionsForwarded | factory::tests::resolve_routed_model_options_forwarded | ported (captured `ModelOptions.max_tokens() == 2048`) |
| factory_test.go TestNewWithModels_BypassModelsGatewayRouting (2 subcases) | factory::tests::bypass_models_gateway_routing | ported (both rows in one loop; leaf factory called twice per row — fallback + routed target; gateway `""` when bypass, else the set gateway) |
| router_context_window_test.go TestRouterContextWindowClampsOnlyFallback (2 subcases: inline/named fallback) | factory::tests::router_context_window_clamps_only_fallback | **adapted, wiring-level**: Go drives the clamped `max_tokens` (window−1024) through a real OpenAI-compatible endpoint and re-runs the 3×3 matrix on `Clone(p)`. Rust asserts the declarations each child is constructed with (fallback 8192/32768, target 16384, same-endpoint None/32768) plus non-mutation of `cfg`/`models`. Skipped: wire-level clamp (openai client behavior, covered by `openai/client/tests.rs`) and the Clone loop's 3×3 clamp matrix (`clone.go` itself ported in round 7 — see `### clone.go` below; the matrix-on-a-Clone rerun stays wiring-level) |
| router_context_window_test.go TestRouterFallbackContextWindowDefaults (3 rows) | factory::tests::router_fallback_context_window_defaults | ported (no declaration → inline fallback + provider-def `context_size` 4096; DMR engine override → injected fallback keeps window 8192 + model `context_size` 8192; catalogue display identity → cap check passes against `dmr/catalogue-name` 8192 and the fallback keeps `display_model`). Go `modelsdev.NewDatabaseStore(Database{…})` → Rust in-memory `Store::new().with_model(…)` |
| — (extra wiring test, no Go counterpart) | factory::tests::router_rebuild_uses_models_snapshot | new: router rebuilds through the captured models snapshot; caller-state added after construction never leaks into the rebuilder |

Deviations (router factory wiring):

1. **Copy semantics**: Go's `copyModelConfig` round-trips the YAML map and can fail
   (`copying routed model %q: %w`); Rust `ModelConfig::clone` is already deep, so
   `copy_routed_models`/`resolve_routed_model` have no copy-error path.
2. **Environment traits**: Go passes one `environment.Provider` everywhere; the model
   crate keeps a local mirror trait until ru-config adopts `ruagent_platform::environment`
   (see `config.rs`). `PlatformEnv` adapts the mirror to the platform trait for the
   `validate_context_window_cap` call only.
3. **Error variants**: Go returns `ValidateContextWindow(Cap)` errors unwrapped; Rust maps
   them to `Error::Config` (message text unchanged). `resolveRoutedModel` errors are
   `Error::Provider`, then wrapped by `rulebased::new_client` exactly as Go wraps
   (`creating fallback provider …` / `creating provider for routing rule …`).
4. **Leaf-boundary validation**: Go's `createDirectProvider` re-validates context windows
   per leaf (factory.go:124-133); the Rust `create_direct_provider` does not yet (pre-existing
   gap, unchanged by this slice). Router-boundary validation matches Go.
5. **Rebuilder storage**: needed the `rulebased::Client::set_provider_rebuilder` override
   (one method, parity with Go's embedded `base.Config`); without it the trait no-op would
   silently drop the router's snapshot rebuilder.

### modelsgateway (qw-b4, round 3)

normalize_test.go (3 test fns) → `modelsgateway::normalize::tests`:

| Go | Rust | Status |
|---|---|---|
| TestNormalizeIDs | normalize::tests::test_normalize_ids | ported (prefixed/bare/slash-in-model/dup/embedding-by-ID/invalid rows) |
| TestNormalizeIDsProviderCaseInsensitive | normalize::tests::normalize_ids_provider_case_insensitive | ported |
| TestNormalizeIDsMetadataFilters | normalize::tests::normalize_ids_metadata_filters | ported (family embedding / image-only / text / no-modalities / not-in-catalog rows) |
| — | normalize::tests::ref_display | new (`Ref` Display = Go `Ref.String`) |

gateway_test.go (8 test fns, 16 `t.Run` subcases, 6 table rows) → `modelsgateway::gateway::tests`:

| Go | Rust | Status |
|---|---|---|
| TestVerifyDockerGatewayAuth (4 subcases) | gateway::tests::test_verify_docker_gateway_auth | ported (all 4 rows asserted in one test) |
| TestGatewayAuthToken (4 subcases) | gateway::tests::test_gateway_auth_token | ported (all 4 rows) |
| TestGatewayHTTPOptions (7 subcases) | gateway::tests::test_gateway_http_options | ported (all 7 blocks: identity headers, base_url override, title/compaction markers, nil opts, encrypted-config body option on trusted gateway, not forwarded to untrusted) |
| TestNewGatewayClientBaseURL (6 table rows) | gateway::tests::test_new_gateway_client_base_url | ported (same 6 join cases, incl. escaped paths/suffixes) |
| TestNewGatewayClientExtraOptions | gateway::tests::test_new_gateway_client_extra_options | ported; Go asserts transport non-nil + wrapper call count — Rust HttpClient is an owned value, wrapper counted instead |
| TestNewGatewayClientAuthRetry | gateway::tests::test_new_gateway_client_auth_retry | ported (401 → fresh token → replay once; header swap asserted on the wire) |
| TestNewGatewayClient_GeneratingTitleSkipsAuthRetry | gateway::tests::test_new_gateway_client_generating_title_skips_auth_retry | ported |
| TestNewGatewayClientRejectsRelativeURL | gateway::tests::test_new_gateway_client_rejects_relative_url | ported |
| — | gateway::tests::test_new_gateway_client_invalid_path_suffix, gateway::tests::test_path_unescape | new (PathUnescape validation edge; no `url`/`percent-encoding` dep, hand-rolled decoder) |

discovery_test.go (10 test fns, no subcases) → `modelsgateway::discovery::tests`:

| Go | Rust | Status |
|---|---|---|
| TestListModels | discovery::tests::test_list_models | ported (ids filtered of empty IDs, path `/v1/models`, `Bearer test-token` on loopback — loopback counts as trusted, so the token is attached) |
| TestListModels_GatewayPathAndQuery | discovery::tests::test_list_models_gateway_path_and_query | ported (`/gateway/` → `/gateway/v1/models`, raw query forwarded) |
| TestListModels_EmptyList | discovery::tests::test_list_models_empty_list | ported |
| TestListModels_Unsupported | discovery::tests::test_list_models_unsupported | ported (404 in the error) |
| TestListModels_InvalidJSON | discovery::tests::test_list_models_invalid_json | ported ("decoding gateway models response") |
| TestListModels_MissingDockerToken | discovery::tests::test_list_models_missing_docker_token | ported; Go's hostRewriteTransport → `HostRewrite` middleware (`set_scheme`/`set_host`/`set_port`); mock must receive zero requests |
| TestListModels_UnreachableGateway | discovery::tests::test_list_models_unreachable_gateway | ported |
| TestListModels_InvalidURL | discovery::tests::test_list_models_invalid_url | ported |
| TestListModels_GenericGatewayNeedsNoDockerToken | discovery::tests::test_list_models_generic_gateway_needs_no_docker_token | ported (https→http rewrite + no Authorization header) |
| TestListModels_CallerContextDeadlineWins | discovery::tests::test_list_models_caller_deadline_wins | ported (caller ctx cancelled at 50ms via `CancellationToken`; mock delays 2s) |

relay/relay_test.go (4 test fns) → `modelsgateway::relay::tests`:

| Go | Rust | Status |
|---|---|---|
| TestRelayForwardsValidatedRequest | relay::tests::relay_forwards_validated_request | ported 1:1: validates before token use, joins trusted target path/query, forwards only allowlisted request/response headers, overwrites attacker auth with the relay credential, and returns validator metadata |
| TestRelayRefreshesOnceAndHidesPersistentUnauthorized | relay::tests::relay_refreshes_once_and_hides_persistent_unauthorized | ported 1:1: drains the first 401, invalidates once, retries with one fresh token, rejects a repeated credential/second 401, and writes only generic 502 text to the client |
| TestRelayStreams | relay::tests::relay_streams | ported 1:1: forwards SSE line-by-line, flushes at blank event boundaries and EOF, and enforces the configured maximum line size |
| TestRelayRefusesRedirectsAndBadInput | relay::tests::relay_refuses_redirects_and_bad_input | ported 1:1: the supplied `HttpClient` is cloned with `no_redirect`, 3xx responses become generic 502s without `Location`, and GET/disallowed-query/invalid-JSON rows retain 405/400/400 |
| — | relay::tests::relay_rejects_unsafe_configuration | added: absolute path, positive limits, credential function, and sensitive-header allowlist validation |

Relay design note: Go accepts `http.Request`/`http.ResponseWriter`; Rust uses `http::Request<Vec<u8>>` plus a small `ResponseWriter` trait so the model crate remains independent of Axum/Hyper server types. Upstream bodies still flow incrementally from `reqwest::Response::bytes_stream`; non-streaming responses are not buffered either. Request bodies are already buffered at this seam, so `max_request_bytes` is a length check rather than Go's `MaxBytesReader` read-error distinction.

Deviations (discovery):
- Go `ListModels` takes a non-nil `environment.Provider`; Rust takes `Option<Arc<dyn Provider>>` (`None` = no env, same as the gateway wrapper).
- The internal 5s bound is `tokio::time::timeout` around `send`; caller-ctx cancellation surfaces as `Error::Cancelled` (Go wraps deadline errors as `querying gateway models: …`).
- Body read errors wrap as "decoding gateway models response" like Go's `json.Decode` on `resp.Body` (not as transport errors).
- `serde_json::from_str` rejects trailing data; Go's `json.Decoder.Decode` ignores it (untested edge).
- Default-port URLs drop the explicit port (url-crate normalization), inherited from the gateway wrapper.

Deviations (gateway wrapper):
- Go `desktop.InvalidateToken(rejected)` before re-auth is ported (kr-5, `ruagent_platform::desktop::invalidate_token`).
- Go panics on a nil env with a trusted gateway; Rust takes `Option<Arc<dyn Provider>>` and treats `None` as "no token" (safer, unreachable in practice).
- Go re-encodes merged query params sorted (`url.Values.Encode`); Rust appends in insertion order.
- Encrypted-config body injection works on buffered bodies only (reqwest exposes no bytes for streaming bodies; Go mutates `[]byte` always).
- `X-Cagent-Lang/OS/Arch/Runtime/Runtime-Version` (Go `WithProxiedBaseURL`) not ported — httpclient-layer concern, pending gap.
- Default-port URLs (`https://host:443`) drop the explicit port (url-crate normalization); identical on the wire.
- Path suffix is validated (PathUnescape) before joining; Go validates after. Same error text.

### models gateway wiring (qw-f3, R13)

The e2e suite (docs/port/e2e.md) routes **all** model traffic through
`models_gateway` (Go `startRecordingAIProxy` sets it in the run config), so the
provider clients must build a gateway client instead of returning the typed
"not supported yet" error. Each model-client edit kept for the e2e tests, with
its justification:

| Edit | Go source | Why e2e needs it |
|---|---|---|
| `openai::Client::new` gateway branch (replaces typed error): `modelsgateway::gateway::{verify_docker_gateway_auth,new_gateway_client}`, `ErrorBodyMiddleware`, WS pool from `conn.base_url`, `api_key` only when non-empty | `pkg/model/provider/openai/client.go:166-206` | every exec/runtime e2e test constructs the OpenAI client with the replay proxy as gateway |
| `openai::Client.gateway_base_url` field + `endpoint_url` target split: `Config.base_url` keeps the *resolved endpoint* (`DEFAULT_BASE_URL` in gateway mode, since Go's `resolvedBaseURL` stays the default when a gateway is set), requests target the gateway URL | `client.go:69-72` (`resolvedBaseURL`), `client.go:202` (`BaseURL: resolvedBaseURL`), `base/gateway.go` (`GatewayClient.BaseURL` → SDK BaseURL) | without the split, `should_merge_consecutive_messages` sees a non-default endpoint and merges consecutive system messages — collapsing the orchestrator prompt + agent instruction into one message; the cassettes (recorded from Go) carry two separate system messages. `runtime_multi_agent_session_reload` fails otherwise |
| `anthropic::Client::new` gateway branch + `GatewayBearer` middleware (Go `option.WithAuthToken`: bearer rides alongside `x-api-key`) | `pkg/model/provider/anthropic/client.go` gateway branch | `exec_anthropic`, `exec_anthropic_agents_md`, `runtime_*` tests construct the Anthropic client through the proxy |
| `anthropic` request body always inserts `"tools": []` (moved outside the non-empty guard) | anthropic-sdk-go marshals the empty `params.Tools` slice as `[]` | cassettes recorded from Go carry `"tools":[]` even on tool-less requests; the matcher compares bodies structurally |
| `modelsgateway::gateway::new_gateway_client` bare-host path fix: skip pushing the URL path when it is `"/"` | `base/gateway.go` + Go `url.Parse` semantics (empty `Path` for `http://host`) | the e2e replay gateway URL is a bare host (`http://127.0.0.1:PORT`); the Rust `url` crate normalizes the path to `/`, which would double-join into `host//v1/` and miss every cassette match. New table row `bare host` in `test_new_gateway_client_base_url` |
| `gemini` gateway branch **reverted** to the typed construction error | — | *not* e2e-required: both Gemini e2e tests are `#[ignore]`d because the cassettes target `streamGenerateContent` while the ported Rust client POSTs `{base}/v1beta/interactions` (genai SDK not ported). Keeping the wiring would be an unjustified model-client edit |

Unit-test updates that follow from the above: `openai::client::tests::gateway_builds_client_and_chatgpt_is_typed_error` now asserts the identity/routing split
(`cfg.base_url == "https://api.openai.com/v1"`, `gateway_base_url == "https://gw.example/v1/"`);
`wrap_transport_tests::transport_wrapper_invoked_gateway_path` and
`opencode_tests::opencode_session_header_not_sent_through_gateway` now match Go
(build a gateway client, assert on the wire) instead of asserting the typed
rejection; `anthropic::client::tests::streams_text_with_standard_headers` expects
`"tools": []` in the body.

### base Config methods (qw-b3, round 5) — `contracts::tests` (6)

Go `base/base_test.go` (5 test fns) + `base/track_usage_test.go` (1 fn) → `provider::contracts::tests` (6 fns, 1:1). Go hosts these on `base.Config` (alias of `contracts.Config`, base.go:8); method bodies live in `contracts/contracts.go:76-119`.

| Go | Rust | Status |
|---|---|---|
| track_usage_test.go TestTrackUsageEnabled (3 subcases) | contracts::tests::track_usage_enabled_table | ported (unset→on, explicit true, explicit false) |
| base_test.go TestConfigCapsOverride (4 subcases) | contracts::tests::config_caps_override | ported (nil / mirrors image+pdf / mirrors audio+video / omitted→false) |
| base_test.go TestConfigToolCallSupport | contracts::tests::config_tool_call_support | ported + 2 edges (catalogue hit w/o tool_call → Unsupported; store miss / no store → Unknown) |
| base_test.go TestConfigImageOutputEnabled (3 rows) | contracts::tests::config_image_output_enabled_table | ported + 2 edges (empty block defers to catalogue; unknown model w/o store disabled) |
| base_test.go TestConfigNativeToolSearchEnabled (10 rows) | contracts::tests::config_native_tool_search_enabled_table | ported (all 10 rows; Go's zero `Config.BaseURL` = RU's `""` resolved-endpoint arg) |
| base_test.go TestConfigNativeToolSearchEnabled_ResolvedBaseURL | contracts::tests::config_native_tool_search_enabled_resolved_base_url | ported (resolved endpoint counts like base_url) |

New thin methods on `contracts::Config` (coordinator-approved): `tool_call_support()` → `modelinfo::resolve_tool_call_support`, `image_output_enabled()` → `modelinfo::resolve_output_image` (Go contracts.go:91-101; Go threads a ctx for models.dev cancellation, RU's store lookup is synchronous — no ctx). Deviation: Go builds `modelsdev.NewDatabaseStore`; RU uses the in-memory `Store` with the same entries.

### anthropic/vertex (qw-b4, round 5) — `provider::anthropic::vertex::tests` (10)

Port of `pkg/model/provider/anthropic/vertex/vertex.go` (+ SDK `vertex/vertex.go` middleware semantics) and `vertex_test.go`.

| Go test | Rust test | Notes |
|---|---|---|
| TestNewClientWithTokenSource | vertex::tests::test_new_client_with_token_source | ported 1:1: construction probes the source once with session `""`; then two requests with session IDs `session-a`/`session-b` reach the source; wire assertions on host (`us-east5-aiplatform.googleapis.com`), rewritten path (`…/models/claude-sonnet-4-6:streamRawPredict`), `Authorization: Bearer token-{i+2}`, and absent `x-api-key` |
| TestNewClientWithTokenSource_RequestContext | vertex::tests::test_new_client_with_token_source_request_context | ported with a documented deviation (below): cancelled ctx fails the request pre-wire, zero wire requests |
| TestNewClientWithTokenSource_AppliesOptionsOnce | vertex::tests::test_new_client_with_token_source_applies_options_once | ported 1:1: counting Opt applied exactly once, `max_tokens` visible on the assembled client |
| TestNewClientWithTokenSource_FailsFast | vertex::tests::test_new_client_with_token_source_fails_fast | ported 1:1: nil source → "token source is required"; failing source → "resolving access token: no token" |
| TestNewClient_RejectsFullThinkingDisplayOnUnsupportedModel | vertex::tests::test_new_client_rejects_full_thinking_display_on_unsupported_model | ported 1:1 (validation runs before credential discovery, no credentials needed) |
| TestNewClient_RequiresProjectAndLocation | vertex::tests::test_new_client_requires_project_and_location | ported 1:1 (2 rows) |
| TestNewClient_RequiresConfigAndEnv | vertex::tests::test_new_client_requires_config_and_env | ported 1:1 (2 rows) |
| TestRejectClaudeAPIOnlyFeatures | vertex::tests::test_reject_claude_api_only_features | ported 1:1 (2 loop subcases: native_compaction, cache_diagnostics) |
| TestNewClient_RejectsFallbacks | vertex::tests::test_new_client_rejects_fallbacks | ported 1:1 (2 table rows: `"default"`, array) |
| TestVertexDoesNotReplayCompactionBlock | vertex::tests::test_vertex_does_not_replay_compaction_block | ported 1:1: no `compact-2026-09-04` beta header, body lacks `"type":"compaction"`, contains the summary text |

Counts: Go 10 funcs (12 counting the 2 named subtests in TestRejectClaudeAPIOnlyFeatures and the 2 table rows in TestNewClient_RejectsFallbacks) → Rust 10 funcs covering the same 12 cases. `cargo test -p ruagent-model` = 703 passed, clippy `--all-targets -D warnings` clean.

Deviations (vertex):
- **No Google ADC**: this build has no `google.FindDefaultCredentials` / `golang.org/x/oauth2` stack. `new_client` (Go's ADC path) validates first, then returns a typed error pointing at `new_client_with_token_source`; `new_client_with_token_source` takes the same `Option<TokenSource>` shape as the openai provider and probes the source once at construction. Error texts preserved: "model configuration is required", "environment provider is required", "token source is required", "resolving access token: {e}", "vertex AI requires a GCP project/location", "%s requires the Claude API and is not available on Vertex AI", "fallbacks requires the Claude API and is not available on Vertex AI", "vertex: Vertex AI does not serve the User Profiles API; manage user profiles with a first-party client".
- **Cancelled-ctx short-circuit**: Go's test additionally asserts the token source *saw* the cancelled context; Rust `HttpClient::send` short-circuits an already-cancelled ctx (biased select) before the middleware chain runs, so the per-request source call never happens. The Rust test asserts cancellation still fails the request pre-wire with zero wire requests; the per-request-context contract (session IDs reaching the source) is covered by test 1.
- **Transport-wrapper placement**: the caller's `with_http_transport_wrapper` runs innermost (closest to the wire) in `vertex_http`, so it observes the rewritten URL + bearer headers like Go's `client.Transport` wrapper. `ModelOptions::wrap_transport`'s generic placement (outermost) does not apply here — the wrapper is spliced into the vertex chain manually. Not a pattern to propagate to other providers.
- **Bearer header**: the Rust direct-API client never sets `x-api-key` on the vertex path in the first place, but the bearer middleware still removes any stray `x-api-key` header (equivalent of Go's `option.WithAPIKey("")`), and the test asserts its absence on the wire.
- `anthropic::Client` gained two `pub(crate)` seams for this port: `validate_for_factory` (Go `NewClientFromFactoryWithOptions` validation slice) and `from_factory` (assembly with a caller-built `HttpClient`/endpoint, empty api_key). `Client::new` is untouched.

### vertexai/modelgarden (qw-b4, round 6) — `provider::vertexai::modelgarden::tests` (10)

Port of `pkg/model/provider/vertexai/modelgarden.go` (289 lines) and `modelgarden_test.go` (575 lines).

| Go test | Rust test | Notes |
|---|---|---|
| TestOpenAIClientRefreshesToken | modelgarden::tests::test_openai_client_refreshes_token | ported: construction probe burns token-1; two requests carry `Bearer token-2`/`Bearer token-3`, asserted server-side on the mock (Go asserts in its httptest handler) |
| TestNewClientWithTokenSource | modelgarden::tests::test_new_client_with_token_source | ported 1:1 (2 subcases: meta → `…/endpoints/openapi/chat/completions`, anthropic → `…:streamRawPredict`); sessions `["", "session-1"]`, host, path, and `Bearer explicit-token` all asserted |
| TestOpenAIBaseURL | modelgarden::tests::test_openai_base_url | ported 1:1 (4 rows: us-central1, global, us, eu) |
| TestIsModelGardenConfig | modelgarden::tests::test_is_model_garden_config | ported 1:1 (6 rows incl. nil config) |
| TestWithModelsDevProvider | modelgarden::tests::test_with_models_dev_provider | ported 1:1 (7 rows incl. case-fold + whitespace-trim; original-cfg-unchanged assertions kept) |
| TestWithModelsDevProvider_CapabilityLookupIDs | modelgarden::tests::test_with_models_dev_provider_capability_lookup_ids | ported 1:1 (3 rows; issue #2740 regression guard) |
| TestPublisher | modelgarden::tests::test_publisher | ported 1:1 (4 rows incl. nil config + non-string value) |
| TestValidGCPIdentifier | modelgarden::tests::test_valid_gcp_identifier | ported 1:1 (4 valid + 7 invalid strings) |
| TestResolveProjectLocation | modelgarden::tests::test_resolve_project_location | ported 1:1 (11 rows incl. nil config, env fallback, `${VAR}` expansion, unset-var failure, URL-injection + uppercase rejection) |
| TestNewClientAppliesOptionsOnce | modelgarden::tests::test_new_client_applies_options_once | ported 1:1: counting opt that sets the token source runs exactly once; anthropic publisher routes to the vertex client |

Counts: Go 10 funcs / 40 leaf cases (7 funcs carry t.Run subtests or table rows: 2+4+6+7+3+4+11; 3 funcs are standalone) → Rust 10 funcs covering the same 40 cases with the loops inline. `cargo test -p ruagent-model` = 722 passed (712 + 10), clippy `--all-targets -D warnings` clean.

Deviations (modelgarden):
- **No Google ADC**: the OpenAI path without a token source (Go `google.DefaultTokenSource`) returns a typed error mirroring the `anthropic::vertex` no-ADC error: "failed to obtain GCP credentials for Vertex AI: … (run 'gcloud auth application-default login' or construct with a token source)". The anthropic path inherits `anthropic::vertex::new_client`'s typed no-ADC error.
- **`Client = contracts.Provider`** → a Rust enum `vertexai::Client { Anthropic, OpenAi }` implementing `Provider` + `ModelProvider` by delegation. `new_client` returns the concrete enum (not `Box<dyn ModelProvider>`) so a future `factory::adapt(vertexai::new_client)` boxes it once, like every other provider.
- **Go `deepcopy.Value` errors are N/A**: `ModelConfig: Clone` is a deep copy of owned values; `with_models_dev_provider` / the OpenAI cfg rewrite / `with_dispatch_config` have no error path.
- **`SetDispatchConfig` type assertion always succeeds**: both inner clients implement it in Rust, so `with_dispatch_config` delegates unconditionally (Go probes with an interface assertion).
- **Transport-wrapper observation split**: on the anthropic path the vertex client splices the caller's wrapper innermost (it observes the rewritten URL + bearer header); on the OpenAI path `openai::Client` applies it outermost via `ModelOptions::wrap_transport` (before `TokenAuthMiddleware` adds `Authorization`). The ported tests assert the same observable facts either way: host + path on the recorded request, `Authorization` server-side on the wiremock. See the round-5 vertex deviation for the underlying `wrap_transport` placement.
- **`url.PathEscape` → hand-rolled `path_escape`** (no url/regex dep allowed): unreserved chars pass through, everything else is percent-encoded with uppercase hex. The GCP identifier validator only admits `[a-z0-9-]` (all unreserved), so the escape is the identity for every reachable input — output matches Go's `url.PathEscape` exactly there.
- **`validGCPIdentifier` regex → plain byte checks** (`^[a-z][a-z0-9-]{1,29}$`: len 2–30, lowercase first char, then `[a-z0-9-]`); the crate has no regex dep.
- **Nil `*latest.ModelConfig` → `Option<&ModelConfig>`** on `is_model_garden_config` / `publisher` / `resolve_project_location` so the Go nil-config test rows port 1:1. The public constructors take an owned `ModelConfig` (factory shape), so nil never reaches them.
- **`resolveProjectLocation`'s ctx is unused** in Rust (`environment::expand` needs no ctx); the parameter is kept for Go signature symmetry.
- Error texts preserved verbatim: "model configuration is required", "token source is required", "expanding project/location: {e}", "vertex AI Model Garden requires a GCP project (set provider_opts.project or GOOGLE_CLOUD_PROJECT)", "… location …", "invalid GCP project ID: {q:?}", "invalid GCP location: {q:?}" (Go `%q` → Rust `{:?}`, identical quoting for the validator's charset).

### bedrock increment 1 (qw-b3) ? `provider::bedrock::{convert,native_blocks,eventstream,attachments}::tests` (34)

Foundation modules ported: `types`, `convert`, `native_blocks`, `eventstream`,
`attachments`. `awsconfig.go`, `wrap.go`, `adapter.go`, `client.go` and the
factory wiring land in increment 2 (same worktree, `wt/qw-b3`).

convert_test.go (1 fn) → `convert::tests` (2):

| Go | Rust | Status |
|---|---|---|
| TestToolSchemaPreservesDeclarationOrder | convert::tests::tool_schema_preserves_declaration_order | ported (Go reflection schemas `MustSchemaFor` → hand-written schemas in declaration order; anthropic/convert/tests.rs precedent) |
| — | convert::tests::tool_schema_applies_and_strips_order_side_key | new (side-key apply/strip has no Go test) |

native_blocks_test.go (8 fns, 11 subtests) → `native_blocks::tests` (15):

| Go | Rust | Status |
|---|---|---|
| TestConvertAssistantContent_ReplaysNativeBlocks | native_blocks::tests::convert_assistant_content_replays_native_blocks | ported |
| TestConvertAssistantContent_RedactedBytesSurvive | native_blocks::tests::convert_assistant_content_redacted_bytes_survive | ported |
| TestConvertAssistantContent_RecoversWhenTextEdited | native_blocks::tests::convert_assistant_content_recovers_when_text_edited | ported |
| TestConvertAssistantContent_SkipsUnsignedReasoning | native_blocks::tests::convert_assistant_content_skips_unsigned_reasoning | ported |
| TestBlockRecorder_AccumulatesDeltasWithoutPerDeltaCopies | native_blocks::tests::block_recorder_accumulates_deltas | adapted (Go's `testing.AllocsPerRun` budget dropped — no Rust allocation counter; behavioral accumulation ported 1:1) |
| TestUnreplayableNativeBlocks (4 subtests) | native_blocks::tests::unreplayable_native_blocks_{edited_turn_omits_thinking, edited_turn_in_loop_replays_when_thinking, earlier_edited_turn_is_not_refused, thinking_off_is_not_refused} | ported (1 subtest → 1 test) |
| TestIntactReasoningSurvivesRuntimeTransforms (2 map cases) | native_blocks::tests::intact_reasoning_survives_runtime_transforms | ported (both cases asserted in one test) |
| TestRecordedReasoningRecovery (5 subtests) | native_blocks::tests::recorded_reasoning_{split_signature_is_recovered, interleaved_keeps_its_order, redacted_only_is_refused_when_unrecoverable, cleared_signature_with_intact_reasoning_is_recovered, newer_state_version_is_refused_in_loop} | ported |

eventstream.rs — Go has no `eventstream_test.go` (Go decodes via the AWS
SDK); 7 **new** tests in `eventstream::tests`: crc32 known vectors,
encode/decode round trip, incomplete-frame wait, corrupt-checksum rejection,
multi-message ordering, error-header extraction, async streaming.

attachments_test.go (7 fns, incl. the 8-row sanitize table) →
`attachments::tests` (10):

| Go | Rust | Status |
|---|---|---|
| TestConvertDocumentBedrock_StrategyB64_Image | attachments::tests::convert_document_image_b64 | ported (Go fixtures photo.jpg + minJPEG) |
| TestConvertDocumentBedrock_StrategyB64_PDF | attachments::tests::convert_document_pdf_b64 | ported (spec.pdf + minPDF) |
| TestConvertDocumentBedrock_StrategyB64_ImageDropped | attachments::tests::convert_document_image_dropped_without_vision | ported |
| TestConvertDocumentBedrock_StrategyTXT | attachments::tests::convert_document_strategy_txt | ported (envelope via `ruagent_platform::attachment::txt_envelope`; asserts "notes-md", "text-markdown", "## Notes") |
| TestConvertDocumentBedrock_StrategyTXT_Envelope | attachments::tests::convert_document_strategy_txt_envelope | ported (asserts `<document` prefix) |
| TestConvertDocumentBedrock_Drop_NoContent | attachments::tests::convert_document_drop_no_content | ported |
| TestSanitizeDocumentName (8 rows) | attachments::tests::sanitize_document_name_table | ported |
| — | attachments::tests::sanitize_document_name_edge_cases | new (edge cases beyond the Go table, traced against Go `path.Ext` semantics) |
| — | attachments::tests::convert_document_defensive_binary_drop | new (defensive guard: B64 with a non-renderable MIME stays dropped) |
| — | attachments::tests::convert_user_content_routes_document_parts | new (document-part routing through `convert_messages`) |

The Go `pkg/attachment` tests (decide_test.go `TestDecide` 8-row table +
`TestDecideExplicitTextIgnoresBinaryMIMECapabilities`, envelope_test.go) are
owned by `ruagent_platform::attachment` (qw-d3) and ported there; bedrock
consumes that module directly and keeps no duplicate. `types.rs` has no
dedicated Go test file (pure type definitions) — no gap.

Deviations (bedrock):
- Auth is bearer-token-only: the AWS credential chain (profile, role_arn,
  STS assume-role) is unavailable in this build; a missing token errors with
  a fixed message naming `token_key`/`AWS_BEARER_TOKEN_BEDROCK`. Matches the
  JS-side bearer-only expectation (`awsconfig_js_test.go`); the SigV4
  signing tests are moot.
- `detectCachingSupport` is not reproducible: `modelsdev::Model` has no
  Cost field to inspect.
- Rust `Decoder::next` renamed `next_message` (clippy `Iterator::next` lint).

### dmr (qw-b2)

Test-count gate: per Go `_test.go` file, `func Test` + `t.Run` subcase counts vs the Rust tests covering them.

| Go | Rust | Status |
|---|---|---|
| `dmr/dmrmodels` (`docker.go`, `list.go`, `resolve.go`, `unload.go`) | `provider::dmr::dmrmodels::{docker,list,resolve,unload}` | ported. Go tests: `list_test.go` 4 funcs / 8 subs, `resolve_test.go` 6 funcs / 6 subs (10 funcs, 14 subs total). Rust: `list::tests` 11 fns + `resolve::tests` 11 fns = 22 green. Adaptations: Go `exec.Command` PATH shims → injectable `DockerCli` seam (`with_docker_cli`/`docker_cli(ctx)`); `IsNotInstalledError(nil)` → `is_not_installed_error(&str)`; desktop-engine dial func recorded, not wired (reqwest has no custom connector without a new dep) |
| `dmrmodels/list_test.go` (TestListModelsAt, TestListModels, TestListModelsWithMetadataAt, TestGetModel; 8 subs) | `list::tests::{test_list_models_at_parses_and_sorts_model_ids, test_list_models_at_empty_list_is_not_an_error, test_list_models_at_blank_ids_are_skipped_and_duplicates_compacted, test_list_models_at_non_200_status_is_an_error, test_list_models_at_malformed_body_is_an_error, test_list_models_at_unreachable_endpoint_is_an_error, test_list_models_resolves_via_model_runner_host, test_list_models_disconnected_model_runner_host_returns_an_error_not_a_panic, test_list_models_with_metadata_at, test_get_model}` + new `test_path_escape_segment_matches_go` | ported (11 Rust fns ≥ 4 Go funcs + 8 subs) |
| `dmrmodels/resolve_test.go` (TestResolveBaseURLCatalogDefault, TestGetDMRFallbackURLs, TestDMRConnectivity, TestResolvedDockerTransportRetainsConnection, TestSelectedDockerTransportErrorsNameEngine, TestResolveSelectedDockerDoesNotProbeFallbacks; 6 subs) | `resolve::tests::{test_resolve_base_url_catalog_default, test_dmr_connectivity_reachable_endpoint, test_resolved_docker_transport_retains_connection, test_resolve_selected_docker_does_not_probe_fallbacks, test_docker_model_endpoint_and_engine_parses_status, test_docker_model_endpoint_and_engine_cli_error_propagates, test_parse_host_port_mirrors_go}` + new `test_get_dmr_fallback_urls_inside_container`, `test_get_dmr_fallback_urls_on_host`, `test_dmr_connectivity_reachable_endpoint_with_error_response` | ported (11 Rust fns ≥ 6 Go funcs + 6 subs). `TestSelectedDockerTransportErrorsNameEngine` (6 subs) skipped: Go drives a failing `net.Conn` through `http.Transport`; RU has no custom-connector seam (reason documented at the skip site in `resolve.rs`). The ListModelsAt halves of TestResolvedDockerTransportRetainsConnection / TestResolveSelectedDockerDoesNotProbeFallbacks are likewise adapted to the selection contract only |
| `dmr/schema.go` + `schema_order_test.go` (1 func, 0 subs) | `schema::tests::write_file_wire_schema_path_first` | ported. Go derives the schema from `filesystem.WriteFileArgs` via reflection (declaration order recorded in the `x-docker-agent-property-order` side key); RU tools carry no reflection, so the test sets the side key explicitly and inserts properties in reverse order so the side key provably decides the wire order |
| `dmr/available.go` + `available_test.go` (3 funcs, 3 subs) | `available::tests::{err_indicates_not_installed, model_available_matching, check_model_available_via_api}` | ported (3 fns; `model_available_matching` asserts all 6 table rows + the nil-list case inline, `check_model_available_via_api` asserts the 3 Go subcases inline). Deviations: `IsNotInstalledError(nil)` → empty-string case; "endpoint unreachable" subcase — Go injects a sentinel dial error via custom RoundTripper + `errors.Is` → RU binds-then-drops a loopback port (instant connection-refused, no DNS) and asserts the wrapped message carries the cause text |
| `dmr/unload.go` + `unload_test.go` (1 func, 10 subs) | `unload::tests::unload_url_resolution` (all 10 table rows inline) + re-exports `unload_url`, `PROVIDER_TYPE` | ported (thin Go wrapper → Rust `pub use` of the dmrmodels algorithm; the wrapper adds nothing) |
| `dmr/list.go` (no Go test file) | re-export `list_models` | ported (thin wrapper; discovery is tested in the `dmrmodels` rows above) |
| `dmr/configure.go` + `configure_context_size_test.go` (2 funcs, 0 subs) | `configure::tests::{parse_context_size_from_yaml_integer, parse_int64_value_numeric_forms}` | ported (2 fns). Full port of `configureModel`/`buildConfigureURL`/`buildConfigureBackendConfig`/`buildConfigureRequest`/`parseDMRProviderOpts` + all validation helpers. Deviations: Go `%T` type names approximated by `go_type_name` ("&lt;nil&gt;"/"bool"/"int"/"float64"/"string"/"[]interface {}"/"map[string]interface {}"); `time.ParseDuration` → hand-rolled syntax-only scanner (magnitude range not re-checked); user-facing provider_opts errors keep exact Go text via `Error::Other`, HTTP plumbing errors are `Error::Provider` (Go debug-logs configure failures, only client-slice tests assert text). Module `#![allow(dead_code)]` removed when `client.rs` landed (slice a) |
| `dmr/extra_body_test.go` (2 funcs, 6+1 subs) | `client::tests::{extra_body_requests (6), invalid_extra_body}` | ported (c2). `extra_body_requests` asserts all 6 table rows inline (engines ""/llama.cpp/vllm × merge/override): extra_body keys merge into the chat request, the `extra_body` wrapper key is never sent, requests do not mutate the config (Go JSONEq before/after → `provider_opts` equality). `invalid_extra_body` asserts Go's exact text `provider_opts.extra_body must be an object` via `Error::Other`. Needs the pub(crate) `engine` seam (set post-construction like Go) |
| `dmr/context.go` + `context_test.go` (4 funcs; 16 `t.Run` subs in TestContextWindow, 3+3 inline table rows in the other two, 0 in the transport test) | `context::tests::{context_window_resolution, context_window_skips_unsafe_discovery, model_config_url_resolution, context_window_backend_scoped_url_uses_engine_config}` | ported (4 Rust fns; `context_window_resolution` asserts all 16 Go table rows inline, `context_window_skips_unsafe_discovery` all 3 cfg rows, `model_config_url_resolution` all 3 URL rows). Deviations: `TestContextWindowUsesResolvedTransport` (Go re-dials via custom `http.Transport`) adapted to a wiremock path-prefix base URL — no custom-connector seam in RU (same reason as the dmrmodels transport skip); `ConfigEntry` decoder is case-insensitive on `Backend`/`Mode`/`Config` keys to mirror encoding/json (serde renames are exact). Also fixed a fidelity gap in the pushed `dmrmodels/list.rs`: `Model.id` now `#[serde(default)]` (Go leaves a missing `id` as "", serde errored) |
| `dmr/embed.go` + `embed_test.go` (1 func, 0 subs) | `embed::tests::create_batch_embedding_429_surfaces_as_status_error` | ported (1 fn). `create_embedding`/`create_batch_embedding`/`rerank`/`rerank_base_url`/`sigmoid` + rerank wire types. Deviations: (1) Go's `failed to create embeddings: %w` prefix is dropped on HTTP-status errors — RU template (openai/anthropic `send`) returns `wrap_http_error` (→ `Error::Status` 429) directly; non-status failures keep exact Go text via `Error::Other`. (2) Go's `*openaisdk.Error` reachability cross-check becomes a message-content assertion (RU folds the SDK error into the Status message). (3) `rerank_base_url`'s Go `cmp.Or` defaults (scheme "http", host "127.0.0.1:12434") are unreachable under `reqwest::Url::parse` — scheme-less inputs that Go accepts surface as the Go "invalid base URL" error instead. (4) `rerank` failures are plain `Error::Other` (Go returns untyped `fmt.Errorf`, no status typing). (5) Module `#![allow(dead_code)]` removed when `client.rs` landed (slice b): `Client` implements `EmbeddingProvider`/`BatchEmbeddingProvider`/`RerankingProvider` by delegating to these functions |
| `dmr/pull.go` + `pull_test.go` (8 funcs, 13 `t.Run` subs) | `pull::tests::{corrupt_partial_detection, build_pull_error_message_corrupt_partial, humanize_bytes_formats, clean_pull_stderr_normalizes, pull_failed_error_renders_and_unwraps, pull_uses_selected_docker_connection, pull_selected_connection_does_not_recover_local_partial, automatic_pull_output_can_be_redirected}` | ported (8 Rust fns; 3+5+5 Go subcases inline per approved policy, 2-variant recovery loop inline). Full port: `pull`/`pull_to`/`pull_docker_model_if_needed`/`pull_with_recovery`/`run_model_pull`/`confirm_model_pull`/`model_exists`, `PullFailedError` (+`model_pull_error_summary`), `clean_pull_stderr`, `build_pull_error_message`, `corrupt_partial`, `model_store_dir`, `confirm_remove_corrupt_partial`, `humanize_bytes`, `WithPullOutput` → `with_pull_output` ctx value. Deviations: (1) Go shell-docker shims (PATH + `DMR_ARGS_FILE`) → `FakeCli` through the committed `DockerCli` seam; the seam captures streams instead of live teeing, so the failure path writes captured stderr to the caller's writer and CLI stdout is lost on failure. (2) `term.IsTerminal` + `input.ReadLine` → context-injectable `PullPrompt` seam (default `StdinPrompt`: real stdin, `spawn_blocking` raced against cancellation like Go's goroutine race). (3) The `ansiEscape` and `blobDigestRe` regexps are manual scanners (no regex crate in this crate's deps). (4) `errors.As`/`Unwrap` subcase → `Error::Other(anyhow)` round-trip downcast. (5) `humanize_bytes` degrades to `?` past EiB where Go would panic. (6) Module `#![allow(dead_code)]` removed when `client.rs` landed (slice a); `pull`/`pull_to` keep scoped allows until the RU setup flow (their only Go consumer) is ported; one `#[allow(clippy::await_holding_lock)]` on the env-locking async test (dmrmodels precedent) |
| `dmr/client.go` (construction + Chat Completions request shaping + streaming) | `provider::dmr::client` | ported (qw-b2, slices a+b): `Client` + `new()` (wrong-provider rejection, gateway rejection, docker discovery with `MODEL_RUNNER_HOST`/default-endpoint gates, auto-pull, availability-before-transport-wrapper, provider_opts parse + configure with debug-swallowed errors), `convert_messages` (caps override precedence, replay-reasoning gate, merge consecutive), `build_chat_request` (max_tokens as-is, tools description fallback, NoThinking floor + `chat_template_kwargs`, vLLM fields, extra_body merge, structured output), `build_post`/`send` (title-generation → `RetryPolicy::none()`; ≥400 → `wrap_http_error`), `create_chat_stream` (events_from_response + StreamAdapter), `context_window` wrapper. Trait impls: `Provider` (id + embedding probes + `create_chat_completion_stream`), `ModelProvider`, `EmbeddingProvider`/`BatchEmbeddingProvider`/`RerankingProvider` (delegating to `embed.rs`), matching Go's `p.(EmbeddingProvider)` assertions. Module allows removed from `configure`/`pull`/`available`/`context`/`embed` (`pull`/`pull_to` keep scoped allows until the RU setup flow) |
| `dmr/client_test.go` (slice-a subset: 5 funcs) | `client::tests::{new_client_with_wrong_type, new_client_uses_models_gateway_rejected, new_client_gateway_skips_local_discovery_rejected, new_client_with_explicit_base_url, no_thinking_sets_chat_template_kwargs_and_bumps_max_tokens}` | ported/adapted. Deviations: (1) `TestNewClientUsesModelsGateway` + `TestNewClientGatewaySkipsLocalDiscovery` → rejection assertions (RU rejects gateway mode like openai/anthropic; the Go X-Cagent-* forwarding contract lands with RU gateway work). (2) `TestNoThinking…` ported through the full streaming path (slice b): wiremock SSE chat/completions + 202 `_configure`, body captured from `received_requests` like Go's handler capture. (3) `TestNewClientWithExplicitBaseURL` keeps the fictitious `https://custom.example.com:8080/api/v1`; the configure call fails against it and is swallowed, exactly as in Go |
| `dmr/mod.go` factory + `provider/providers.go` registration (slice c1 wiring) | `dmr::new_client` + `providers::default_factories` (`m.insert("dmr", adapt(dmr::new_client))`) + `providers::tests::registers_dmr_type` | ported. `pull.rs` widened: the 7 `&mut dyn Write` params became `&mut (dyn Write + Send)` because `adapt()` demands Send futures and `confirm_model_pull` holds the writer across awaits (`PullOutput` was already `Arc<Mutex<dyn Write + Send + Sync>>`) |
| `dmr/client_test.go` (configure-domain subset: 20 funcs, 85 `t.Run`/inline subcases) | `configure::tests::{build_configure_url_variants (7), build_configure_request_cases (7), configure_model_via_api (3), parse_dmr_provider_opts_with_speculative_decoding, parse_dmr_provider_opts_without_speculative_decoding, parse_dmr_provider_opts_context_size_from_provider_opts, parse_dmr_provider_opts_context_size_neither_set, parse_dmr_provider_opts_thinking_budget (5), parse_vllm_config_cases (13), parse_dmr_provider_opts_vllm_engine (3), build_vllm_request_fields_cases (7), resolve_reasoning_budget_cases (12), configure_request_json_serialization (3), parse_keep_alive_cases (6), parse_mode_cases (5), parse_raw_runtime_flags_cases (4), parse_dmr_provider_opts_keep_alive_and_mode, parse_dmr_provider_opts_rejects_both_runtime_flag_variants, parse_dmr_provider_opts_propagates_validation_error (3), configure_request_top_level_fields_end_to_end}` | ported (20 Rust fns / 85 subcases, one fn per Go func per approved policy). Test fns are suffixed `_cases`/`_variants` where the Go name collides with the module fn under test. Adaptations: Go `nil` ProviderOpts ≡ empty `ProviderOpts`; `configure_model_via_api` reads method/path/content-type/body back from wiremock `received_requests` instead of asserting inside a handler. **Production fix caught by the port**: `ConfigureRequest.raw_runtime_flags` was missing `#[serde(rename = "raw-runtime-flags")]` (Go tag `raw-runtime-flags,omitempty`) — RU would have POSTed the wrong key and model-runner would silently ignore raw runtime flags |
| `dmr/client_test.go` (availability/discovery subset: 3 funcs, 4 subs) | `client::tests::{new_client_disable_auto_pull_uses_availability_api (2), new_client_availability_check_bypasses_transport_wrapper, new_client_disable_auto_pull_checks_model_runner_host_availability}` | ported (c2). Go shell-`docker` shims (PATH + `DMR_ARGS_FILE`) → `StatusCli` fake through the committed `DockerCli` seam: `model status --json` answers `{endpoint,running:true}`, other args succeed empty (the shim's fall-through `exit 0`). Windows skips dropped — the fake is portable. `MODEL_RUNNER_HOST` via `env_lock()`+`EnvGuard` (`#[allow(clippy::await_holding_lock)]`, dmrmodels precedent); Go's PATH-emptiness trick unnecessary in RU (discovery is env-gated before the CLI seam). Failing counting middleware asserts setup traffic (endpoint-discovery probe + availability check) bypasses the transport wrapper; `/models` call counts 2-vs-1 match Go's 2-vs-1 expectations. `ModelNotAvailableError` asserted via `Error::Other` downcast (Go `errors.As`) |
| `dmr/reasoning_replay_test.go` (1 func, 3 subs) | `client::tests::convert_messages_reasoning_replay` | ported (c2). Go asserts marshaled JSON; RU pattern-matches the typed `ChatMessage::Assistant` (`reasoning_content` present/absent, `tool_calls` len 1) — same wire contract. Go constructs `&Client{Config: …}` directly; RU builds `Client { cfg: Config::new(…), http, engine, attachment_caps }` (all pub(crate) fields). Default-on + `provider_opts.replay_reasoning` false/true rows inline |
| `dmr/attachments_test.go` (3 funcs; 1 ported, 2 skipped) | `client::tests::parse_dmr_provider_opts_attachment_caps` (5 subs) | ported (c2): `supports_images`/`supports_pdf` parse from bool + string forms, invalid values rejected — written here (not `configure::tests`) because the Go home is attachments_test.go. **Skipped (2 funcs)**: the document-conversion caps test and the end-to-end `image_url`-part test need the production `DocumentConverter` (`pkg/attachment` `Decide` routing); RU's `oaistream` ships only `DropDocuments` (every document dropped with a warning) until the attachment port lands, so no image/file part can reach the wire |
| `dmr/wrap_transport_test.go` (1 func) | `client::tests::new_client_applies_http_transport_wrapper_in_direct_mode` | ported (c2). Go `dmrRoundTripperFunc` → RU `Middleware` counting pass-through; direct-mode base URL + SSE chat mock + 202 `_configure` mock; asserts wrapper count ≥ 1 (RU's configure call also traverses the wrapper — not title generation) |
| `dmr/context_window_model_test.go` (2 funcs + `captureConfigureBody` helper) | `client::tests::{model_level_context_window_does_not_reconfigure_engine, provider_opts_context_size_still_configures_engine}` + `capture_configure_body` helper | ported (c2). The fake runner answers 200 for all paths; RU `configure_model` requires 202 so the configure call fails and is debug-swallowed (Go's `NewClient` tolerates it identically) — the captured `/engines/_configure` body is still the reconfiguration payload. Model-level `context_window` never reaches the engine config; `provider_opts.context_size` still does |
| `dmr/request_logging_test.go`, `dmr/mock_script_test.go`, `dmr/main_test.go` | — | skipped: `TestRequestDebugLogRedactsAttachments` needs the unported attachment `RedactRequest` and RU httpclient has no per-request debug logging; `TestMockCLI` + `TestMain`/`TestTempHomeIsolation` are Go shell-fixture/temp-HOME infrastructure with no RU equivalent |

### gemini (qw-b1) — leaf test parity
| Go `_test.go` (func count) | Rust tests | Status |
|---|---|---|
| schema_boolean_test.go (2) + schema_order_test.go (2) | schema::tests::{convert_parameters_to_schema_boolean_sub_schema, normalize_boolean_schemas_coerces_and_preserves_additional_properties, write_file_schema_property_ordering, nested_optional_arguments_keep_declaration_order} | **ported 1:1 (4/4)**. Deviation: Go builds the ordering inputs by reflection (`tools.MustSchemaFor[WriteFileArgs]` + `AddDescriptionParameter`); the model crate cannot reach crates/tools, so inputs are hand-built to the same shape (side-key order + strip). `json_eq` helper mirrors `assert.JSONEq` under `preserve_order`. |
| attachments_test.go (9) | attachments::tests::{convert_document_strategy_b64_image, convert_document_strategy_b64_image_dropped, convert_document_strategy_txt, convert_document_strategy_txt_envelope, convert_document_drop_no_content, convert_document_json_text, convert_document_audio, convert_document_media_content_by_mime_type, image_url_content_data_url} | **ported 1:1 (9/9)**. Routed via `ruagent_platform::attachment::{decide, txt_envelope}` (b448129); the private `AttachmentRouter`/`DropDocuments` seam is removed and `input.rs` no longer threads a router. Typed-part assertions (ImageContent/TextContent/AudioContent/Type) adapted to the JSON wire shape (`type`/`data`/`mime_type`/`text`). |
| wrap_test.go (13 funcs, 17 t.Run rows) | wrap::tests — 13 parity fns: wrap_gemini_error_value_type_api_error, wrap_gemini_error_non_bad_request_passes_through_raw_message, wrap_gemini_error_non_gemini_error_passes_through, api_rejection_error_redacts_secrets_and_never_leaks_details, wrap_gemini_error_format_error_is_actionable_and_safe, wrap_gemini_error_context_overflow_classification_survives_wrapping, wrap_gemini_error_transient_function_response_is_retryable, wrap_gemini_error_auth_message_stays_informative, sanitize_api_message_covers_safety_bounds (5 sub-cases), wrap_gemini_error_json_shaped_message_envelope_stays_inert_and_safe, classify_by_message_covers_keyword_rows (9 rows), wrap_gemini_error_interaction_errors (3 sub-cases), provider_failure_seam_messages — plus 6 extra redaction tests (crc32 vectors, GitHub PAT/Docker PAT idempotence, checksum guard, Google API key, boundary rules, UTF-8 truncation) | **ported 1:1 (13/13)**. Deviations: Go `assert.Same` pointer identity → downcast + message equality; `wrapGeminiError(nil)` → N/A (Rust has no nil error); genai `Details`/HTTP-response coupling collapsed into `GeminiApiError{status,message,retry_after}`. wrap_transport_test.go (5) client-coupled → rides with client.rs. |
| diagnostics_test.go (12 funcs) | diagnostics::tests (10 request-shape funcs) + diagnostics_tests::{create_chat_completion_stream_debug_log_never_leaks_tool_schemas, split_diff_view_never_referenced_in_tool_or_request_building_source} | **ported 1:1 (12/12)**. The 10 shape rows retain direct final-wire assertions; `Client::build_request` is the production caller. The end-to-end row installs a thread-local DEBUG tracing subscriber, sends a marker-bearing tool through `create_chat_completion_stream`, and proves the marker never appears in Gemini logs. The source-classification row recursively scans non-test Rust sources under gemini, tools, and runtime for the three forbidden spellings; Rust `*_test.rs`/`*_tests.rs` files correspond to Go's excluded `_test.go` files. |
| image_output_guard_test.go (7 funcs) | image_output_guard::tests (4 leaf funcs) + image_output_guard_tests::{check_image_output_request_compatibility_tool_call_support, create_chat_completion_stream_image_output_guard_rejects_before_dispatch, create_chat_completion_stream_image_output_guard_preserves_normal_behavior} | **ported 1:1 (7/7)**. The catalogue row resolves supported/unsupported/unknown tool-call state through the production `build_request` path. Integration rows assert tools and structured output reject with zero HTTP requests, while the 4-row normal-behavior matrix dispatches or rejects as Go does. Go gateway rows in that earlier slice use the direct Developer API because Gemini gateway support landed later; the guard is surface-independent and gateway dispatch is now covered by the transport/service-tier/url-context rows. |
| image_output_instruction_test.go (3 funcs) | image_output_instruction::tests::{empty_gets_instruction_only,preserves_existing} + image_output_instruction_tests::{create_chat_completion_stream_media_file_instruction_positive_routes, create_chat_completion_stream_media_file_instruction_absent_on_other_routes} | **ported 1:1 (3/3)**. The append function keeps exact concatenation parity (split into two Rust tests). Positive wire rows cover direct Gemini API + Vertex AI; the earlier slice used Vertex as the second surface before gateway support landed. The 4 absent-route rows retain the same false/missing/title/compaction matrix on the direct API. |
| service_tier_test.go (4 funcs) | request::tests::{new_interaction_service_tier (8 rows), build_chat_request_service_tier_on_title} + client::wire_tests::{create_chat_completion_stream_service_tier_on_wire (direct+gateway+vertex × 6 tiers), rerank_service_tier_on_wire (3 surfaces)} | **ported 1:1 (4/4)**. `Client` now implements `RerankingProvider` through structured Interactions JSON, with the Go rerank prompts, strict score cardinality, lowest-thinking configuration, and top-level service tier. Direct serde_json assertions replace Go's SDK `wireRequest` round-trip; malformed tiers still drop and service tier never nests under `generation_config`. |
| streaming_test.go (4 funcs) | client::wire_tests::{create_chat_completion_stream_keepalive, create_chat_completion_stream_tool_call_replay, create_chat_completion_stream_http_error_is_classified, create_chat_completion_stream_api_version_direct, create_chat_completion_stream_api_version_vertex} | **ported (4/4 funcs, 5 fns — APIVersion splits into direct+vertex fns)**. Deviations: (a) this file's streaming-specific `gateway=true` rows remain omitted; gateway request construction and SSE dispatch are exercised by the wrap-transport, service-tier, and URL-context rows below; (b) Go opens the request lazily on the first `Recv` (HTTPErrorIsClassified asserts `NoError` at call, fails on first Recv) — Rust dispatches eagerly, so the call itself returns `Err` (same Deviation 23 family as anthropic); (c) non-2xx → `Error::Status{status, retry_after, message}` built in `Client::api_error` (Go: `wrapGeminiError` + genai status coupling); (d) keepalive frames: Go's gateway filter drops them, the direct path ignores them as unknown events — both end at the same 3 responses; (e) ToolCallReplay replay-mock keyed on `body_string_contains("function_result")` (wiremock mount-order matching) instead of Go's request-count dispatch. The replay input asserts the 7-entry session shape (user_input, thought+signature, model_output, 2× function_call, 2× function_result in out-of-order tool-result order). |
| wrap_transport_test.go (5 funcs) | client::wire_tests::{new_client_transport_wrapper_invoked_direct_path, new_client_transport_wrapper_invoked_gateway_path, new_client_transport_wrapper_vertex_ai_falls_back_to_gemini_api, new_client_vertex_ai_explicit_token_source, new_client_vertex_ai_explicit_token_source_fails_fast} | **ported 1:1 (5/5)**. Gemini gateway mode rebuilds `modelsgateway::new_gateway_client` per request for short-lived credentials and applies the caller middleware on that transport. Counting transport → `CountingMiddleware`; explicit Vertex tokens are checked once at construction and resolved per request, and the project/location + wrapper row still falls back to Gemini API without a token source. |
| url_context_test.go (2 funcs) | classify::tests::url_context_rejection + client::wire_tests::url_context_tool_shapes_on_wire (direct+gateway+vertex × 6 rows) | **ported 1:1 (2/2)**. `url_context`/`google_search` ride the tools array as built-ins on every surface, custom tools appear only when supplied, malformed provider options are ignored, and built-in combinations never set `stream_function_call_arguments`. |
| audio_test.go (1 func) | client::wire_tests::audio_inline_data_wire (4 mime rows) | **ported 1:1 (1/1)**. Inline audio documents ride the input content as `{"type": "audio", "mime_type", "data"}` base64 parts; `pcm` rides the raw mime with the rate parameter (`audio/pcm; rate=24000`). |
| client_test.go (14 funcs; request-layer 13) | request::tests — 13 parity fns: convert_messages_tool_calls_replay_with_native_ids_in_call_order, convert_messages_thought_signature (5 rows), convert_messages_tool_result_matching, convert_messages_tool_error_and_unparsable_arguments, convert_messages_system_messages, apply_thinking_no_thinking (6 rows), apply_thinking_levels (16 rows), apply_thinking_model_default_level (2 rows + no-budget tail), apply_thinking_warns_once (2 rows, ADAPTED), generation_config (ADAPTED), build_chat_request, build_chat_request_stream_function_call_arguments (10 rows), built_in_tools (5 rows) | **ported 1:1 (13/13)** minus TestBuildRerankRequest (Rerank skipped; pending row). Deviations: warn-once log-count assertions (Go `captureWarnings` + `strings.Count`) → WarnFlags AtomicBool state (no tracing-subscriber harness in crate); Go `wireRequest`/`wireSteps` SDK round-trips → direct serde_json body + `input` read (preserve_order, order-insensitive `json_eq`); Go history-mutation assert → compiler-guaranteed (`&[Message]`); guard error → `Error::Other(anyhow)`. |
| stream_test.go (16 funcs) + testserver_test.go helpers | stream::tests — 15 parity fns: streams_function_call_arguments, unstreamed_arguments_sent_on_stop, arguments_of_unstopped_calls_sent_with_final, parallel_calls_keep_their_arguments, text_reasoning_and_signature, invalid_signature_is_dropped, generated_image, usage, partial_usage, continuation_hops, terminal_statuses, invalid_function_call, error_event, ignores_unknown_events_and_server_side_steps, server_side_steps_with_full_argument_function_call. testserver_test.go helpers ported as the in-module event builders (interaction_created/completed, step_start/delta/stop, text_response_events, function_call_start, arguments_delta_event, format_sse, events_stream, new_test_adapter). | **ported 1:1 (15/16)**. Not portable: TestStreamAdapter_CloseBeforeRecvNeverSends — Rust sends the POST eagerly on `create_chat_completion_stream` and wraps `oaistream::events_from_response` (same deviation as the anthropic port, Deviation 23); there is no pre-request window to close. Deviations: `MessageDelta.thinking_signature` stores the raw base64 wire value (Go decodes to `[]byte`; invalid base64 still dropped with a warn); Go's sorted `json.Marshal` argument-key order vs `preserve_order` declaration order — tests use order-insensitive `json_eq` (JSONEq emulation); Go `assert.JSONEq` on string side → `parse_json` before compare. Go's `calls`/`pending` pointer-sharing across `startHop`'s map clear → stable-slot mirrors (`calls_by_index` cleared per hop, `calls_all` + `pending` never cleared). Usage sums via core `Usage::add` (cache_write_tokens always 0 for gemini). |
| embed_test.go (17 funcs) | embed::tests — 17 parity fns: create_batch_embedding_wire_shape_and_order, create_batch_embedding_output_dimensionality, create_batch_embedding_invalid_output_dimensionality (4 rows), create_batch_embedding_usage_from_statistics, create_embedding_returns_first_vector, create_batch_embedding_empty_input_skips_request, create_batch_embedding_cardinality_mismatch, create_batch_embedding_empty_vector, create_batch_embedding_inconsistent_dimensions, create_batch_embedding_embedding2_developer_api, create_batch_embedding_vertex_gemini001_uses_batch_embed_contents, create_batch_embedding_vertex_embedding2_sequential_embed_content, create_batch_embedding_429_surfaces_as_status_error, create_batch_embedding_context_cancelled, vertex_embeds_one_content_per_request_table, embed_each_one_vector_per_response, embed_each_rejects_misaligned_responses — plus 1 extra (vertex_predict_route_for_non_gemini_models) | **ported 1:1 (17/17) + 1 extra**. Deviations: (a) Go TestCreateBatchEmbedding_VertexPredict expects `:predict` for vertex gemini-embedding-001, but the pinned genai v1.81.0 (`tIsVertexEmbedContentModel`: id after last "/" contains "gemini"/"maas") routes gemini multi-content to `:batchEmbedContents` — the Go test is stale against its own pin; Rust asserts the actual SDK behavior, and the extra test covers the `:predict` route (non-gemini/maas model). (b) WireShapeAndOrder `gateway=true` row is client-coupled → rides with client.rs. (c) Go `ErrorIs(context.Canceled)` → top-level `Error::Cancelled` (HttpClient::send maps HttpError::Cancelled). (d) Go float32 vectors → Rust f64 keeps full JSON-literal precision (exact equality in tests). (e) Go `failed to create embeddings: %w` → concrete `EmbedFailed` wrapper via `anyhow::Error::new`: bare `from_boxed`/`.context()` hide the pointee from the std `source()` chain (anyhow forwards Display/source but not Any), which would blind the runtime's `find_in_chain::<StatusError>` retry gate; the wrapper keeps every layer downcastable and reproduces the `%w` message. embedEach misalignment / cardinality / dimension errors stay UNPREFIXED (Go parity). (f) Vertex batch bodies carry no per-entry `model` (SDK ToVertex sets none) and use `embedContentConfig`; mldev batch uses bare `outputDimensionality` + per-entry `models/{m}`. (g) maas multi-content pre-request error ("the embedContent API for this model only supports one content at a time") mirrors the SDK check; no Go test covers it. |
| token_key_test.go (3 funcs) + adc_js_test.go (1 func, 2 rows) | client::tests::{direct_api_key_catalog_alternatives, new_client_token_key (13 rows, success rows streamed), new_client_vertex_ai_flag (4 rows), new_client_vertex_ai_without_token_source_fails_closed (2 rows)} | **ported 1:1 (4/4 funcs)**. Every successful token-key row now posts to a mock Interactions endpoint and asserts its exact `x-goog-api-key`; error rows assert no dispatch. Go's `GOOGLE_APPLICATION_CREDENTIALS` process variable has no effect on the injected `MapEnvProvider`, and Rust intentionally uses the Go/js fail-closed behavior on every platform because it has no ADC seam. `ModelConfig` is passed by value, so Go's unrelated nil-config guard has no Rust counterpart. |
| classify / thinking / input | classify::tests, thinking (leaf), input::tests | **no dedicated Go `_test.go`**; coverage lives in client_test.go (14 funcs) → 13 ported to request::tests (row above) + input.rs keeps its 4 generated-media placeholder tests; TestBuildRerankRequest deferred with Rerank. Post-push leaf additions: classify url_context rejection (1), image_output_guard TestWantsImageOutput (5 rows), input generated-media (4) — ride with this commit. |

### bedrock increment 2 (qw-b3) — client + wiring — `provider::bedrock::client::tests` (64 fns, 37 loop subcases) + `provider::providers::tests` (+1)

Modules landed: `awsconfig.rs`, `wrap.rs`, `adapter.rs`, `client.rs`
(full port of `client.go`, 599 lines), `mod.rs` `new_client` seam, and
`providers.rs` wiring (`"amazon-bedrock" ? adapt(bedrock::new_client)`,
mirrors Go `providers.go` `DefaultFactories`). Wire: POST
`{endpoint}/model/{modelId}/converse-stream`, headers `Authorization:
Bearer {token}`, `Content-Type: application/json`, `Accept:
application/vnd.amazon.eventstream`. Retry: `RetryPolicy::none()` for
generating titles, default (2 retries) otherwise — same as Go's
`WithRetryPolicy`.

Test harness (differs from anthropic's wiremock pattern by design): a
capturing `Middleware` (`Capture`) mirrors Go's `roundTripperFunc`
`http.RoundTripper` fake — records host/path/authorization/x-amz-date/body
and returns a canned status + body; requests are asserted from the captured
`Captured`, and request-building tests call the build methods directly
(exactly like Go, which calls unexported methods on the struct).

Client-layer Go → Rust map (client_test.go 76 fns + title_retry_test.go
1 fn = 77 Go; 64 Rust fns; 13 N/A/merged listed after the tables):

| Go | Rust | Status |
|---|---|---|
| TestConvertMessages_UserText / _SystemExtraction / _AssistantWithToolCalls / _ToolResult / _EmptyContent / _MultiContent / _ConsecutiveToolResults | client::tests::convert_messages_{user_text, system_extraction, assistant_with_tool_calls, tool_result, empty_content, multi_content, consecutive_tool_results} | ported (convert layer exercised through the client, like Go) |
| TestConvertToolConfig / _Empty / _WithCaching / _WithoutCaching | client::tests::convert_tool_config_{spec, empty, with_caching, without_caching} | ported |
| TestConvertImageURL_NonDataURL / _InvalidDataURLFormat / _InvalidBase64 / _AllFormats / _ValidImage | client::tests::convert_image_url_{non_data_url, invalid_data_url_format, invalid_base64, all_formats, valid_image} | ported (_AllFormats keeps its 5 format rows as a loop) |
| TestGetProviderOpt / _TypeMismatch | client::tests::get_provider_opt / get_provider_opt_type_mismatch | adapted (Go reads unexported opts via reflection-free getters; Rust uses `opt_string` + `providerutil::get_provider_opt_int64`; _TypeMismatch keeps 3 wrong-type rows) |
| TestNewClient_WrongProvider / _BearerTokenRequest / _EndpointResolution / _WithBearerToken / _WithBearerTokenFromEnv / _RefusesMythos5 / _RejectsFallbacks / _ThinkingPrefixMismatchValidation | client::tests::new_client_{wrong_provider, bearer_token_request, endpoint_resolution, with_bearer_token, with_bearer_token_from_env, refuses_mythos5, rejects_fallbacks, thinking_prefix_mismatch_validation} | ported (exact error strings kept, incl. "docker-agent" in the Mantle message; _BearerTokenRequest additionally asserts the wire path + no x-amz-date) |
| TestBuildAdditionalModelRequestFields_Enabled / _Nil / _BelowMinimum / _ExceedsMaxTokens / _NoMaxTokensSet / _Adaptive / _EffortMapsToTokens / _DisabledOnAdaptiveOnlyModel / _AdaptiveWithInterleavedThinking / _TopKOnlyWithThinkingOff / _WithInterleavedThinking / _WithoutInterleavedThinking | client::tests::build_additional_model_request_fields_{enabled, nil, below_minimum, exceeds_max_tokens, no_max_tokens_set, adaptive, effort_maps_to_tokens, disabled_on_adaptive_only_model, adaptive_with_interleaved_thinking, top_k_only_with_thinking_off, with_interleaved_thinking, without_interleaved_thinking} | ported (_Adaptive keeps 6 table rows, _TopKOnly 2 rows) |
| TestBuildInferenceConfig_DisablesTempTopPWhenThinkingEnabled / _SetsTempTopPWhenThinkingNotConfigured / _SetsTempTopPWhenThinkingBudgetInvalid | client::tests::build_inference_config_{disables_temp_top_p_when_thinking_enabled, sets_temp_top_p_when_thinking_not_configured, sets_temp_top_p_when_thinking_budget_invalid} | ported |
| TestInterleavedThinkingEnabled_True / _False / _NotSet | client::tests::interleaved_thinking_enabled_{true, false, not_set} | ported (_NotSet also covers Go's _NilProviderOpts — a Rust `Option<BTreeMap>` is never nil; 2 rows) |
| TestConvertAssistantContent_WithThinkingBlocks / _WithoutThinkingBlocks / _MissingSignature / _SignedEmptyIsNotRedacted | client::tests::convert_assistant_content_{with_thinking_blocks, without_thinking_blocks, missing_signature, signed_empty_is_not_redacted} | ported |
| TestPromptCachingEnabled_SupportedModel / _UnsupportedModel / _Disabled / _CachingNotSupported / _TypeMismatch | client::tests::prompt_caching_enabled_{supported_model, unsupported_model, disabled, caching_not_supported, type_mismatch} | ported |
| TestConvertMessages_WithCaching / _WithoutCaching / _EmptyWithCaching / _SingleMessageWithCaching / _MultiContentWithCaching / _ToolResultWithCaching | client::tests::convert_messages_{with_caching, without_caching, empty_with_caching, single_message_with_caching, multi_content_with_caching, tool_result_with_caching} | ported |
| TestBuildRequest_Claude5 | client::tests::build_request_claude5 | ported (keeps its 6 subcases as a loop; Claude-5 request shaping incl. system + inferenceConfig) |
| TestCreateChatCompletionStream_Claude5RejectsFinalAssistantPrefill | client::tests::converse_stream_claude5_rejects_final_assistant_prefill | ported (error text "%s does not accept a final assistant message (prefill)" kept) |
| TestBuildAdditionalModelRequestFields_Claude5NoThinkingOption | client::tests::build_additional_model_request_fields_claude5_no_thinking_option | ported (via WithNoThinking opt) |
| TestConverseStream_ThinkingBinding | client::tests::converse_stream_thinking_binding | ported (10 wire subcases: thinking block, output_config, anthropic_beta header, budget tokens per effort) |
| title_retry_test.go TestCreateChatCompletionStream_GeneratingTitleDisablesSDKRetries | client::tests::converse_stream_generating_title_disables_retries | ported (Capture attempts counter == 1 proves no SDK-level retry) |
| — | providers::tests::builds_bedrock_client_through_registry | new (Go `providers.go` has no DefaultFactories test; registry downcast + id check follows the existing openai registry test) |

N/A / merged (13 Go fns, no Rust counterpart — documented, not gaps):

| Go | Why |
|---|---|
| TestNewClient_NilConfig | `ModelConfig` is non-nullable in Rust; nil-config panic is unrepresentable |
| TestCreateChatCompletionStream_ContentCaptureOffLogsTheErrorTypeAlone | no genai content capture in this build |
| TestDetectCachingSupport_SupportedModel / _UnknownModel / _UnsupportedModel | `modelsdev::Model` has no Cost field (increment 1 deviation) |
| TestBuildAWSConfig_DefaultRegion / _ProviderOptsOverridesEnv / _RegionFromEnv / _RegionFromProviderOpts | covered by increment 1 `awsconfig::tests::test_resolve_region_chain` (+ `_rejects_credential_chain_options` for the bearer-only lock) |
| TestDerefInt32 / TestDerefString | deref helpers covered by increment 1 `adapter::tests::test_deref_helpers` |
| TestInterleavedThinkingEnabled_NilProviderOpts | merged into `interleaved_thinking_enabled_not_set` (Option<BTreeMap> never nil) |
| TestBuildAdditionalModelRequestFields_CoercedTokenBudgetWarnsCeilingIsLost | log-capture assertion; the repo has no tracing-subscriber test helper (deviation below) |

Deviations (increment 2):
- Adapter: Rust ends the stream after the first in-band error event; Go
  re-emits the error forever. Malformed event JSON becomes a stream error in
  Rust (Go ignores). Both preserve ordering of prior events.
- Error wrapping parity: transport failure → `wrap_bedrock_error(0, None, ..)`;
  HTTP ≥400 → reads body + `retry-after`, logs "Bedrock ConverseStream
  failed", then wraps into `Error::Status { status, retry_after, message }`
  with `message = "HTTP {status}: {body}"`. Go's exact `EqualError` strings
  are asserted on the `Error::Provider(msg)` variant directly (Display adds
  a "provider: " prefix in Rust).
- Log-assertion tests (content-capture-off, coerced-budget warning) are N/A:
  no log-capture helper exists in the model crate.
- `Client::bare` is `#[cfg(test)] pub(crate)` (test-only, mirrors Go tests
  constructing the struct literal directly inside the package).

### clone.go (qw-b4, round 7) — `provider::clone::tests` (9)

`pkg/model/provider/clone.go` (155 lines) → `crates/model/src/provider/clone.rs`;
`provider/mod.rs` gained `pub mod clone;` plus re-exports
`clone`/`clone_with_options`/`CloneError`/`ErrNoRebuilder`. Go `fullTestRegistry()` →
`providers::new_default_registry()`; Go `newCloneTestEnv` → `MapEnvProvider`; the
`httptest` SSE mock → wiremock (`Mock::given(method("POST"))` + the openai client
tests' `CHAT_SSE` template); `captureNamedCustomProviderRequestBody`/`drainStream`
(factory_js_openai_vendor_test.go) → local `mock_server`/`last_body`/`drain` helpers.

| Go | Rust | Status |
|---|---|---|
| clone_test.go TestCloneWithOptions_RouterWithModelReferences | clone::tests::clone_with_options_router_with_model_references | ported (router built via `new_with_models` with the models map; clone keeps `max_tokens=4096`; "analyze this" routes to the named `capable` target through wiremock, proving the captured model map survived) |
| clone_test.go TestCloneWithOptions_DirectProvider | clone::tests::clone_with_options_direct_provider | ported |
| clone_test.go TestCloneWithOptions_PreservesMaxTokens | clone::tests::clone_with_options_preserves_max_tokens | ported (unrelated `WithGeneratingTitle` clone keeps the configured 8192 cap) |
| clone_test.go TestCloneWithOptions_PreservesOutputCapabilities | clone::tests::clone_with_options_preserves_output_capabilities | ported (direct `merge_clone_options` call; Go's zero-value `base.Config` → `Config::new` over `ModelConfig::default()` + `OutputCapabilitiesConfig { image: Some(true) }`) |
| clone_test.go TestCloneWithOptions_OverridesMaxTokens | clone::tests::clone_with_options_overrides_max_tokens | ported |
| clone_test.go TestCloneWithOptions_PreservesOpenAIVendorBit_NamedCustomProvider | clone::tests::clone_with_options_preserves_openai_vendor_bit_named_custom_provider | ported (named custom `my_openai` provider, gpt-5.6: base + clone keep the vendor bit; wire `reasoning_effort: "none"` asserted on the clone's request) |
| clone_test.go TestCloneWithOptions_KeepsOpenAIVendorFalse_UnrelatedAlias | clone::tests::clone_with_options_keeps_openai_vendor_false_unrelated_alias | ported (xai alias, gpt-5.6: vendor bit stays false; wire `reasoning_effort: "low"`) |
| — | clone::tests::rebuild_failure_is_wrapped_in_clone_error | new: rebuild failure wraps into `CloneError` carrying the provider ID; `clone_with_options` then returns a failed-clone provider whose `id()` is the original's and whose stream creation fails with the clone error (Go `clone_checked_test.go` `TestCloneErrors` is ported 1:1 as `tests_checked::clone_errors_carry_provider_id` — see `### clone*_test.go (qw-g3)` below) |
| — | clone::tests::missing_rebuilder_fails_with_no_rebuilder_error | new: missing rebuilder fails with the `ErrNoRebuilder` message; `merge_clone_options` snapshots base model options and leaves `max_tokens` unset when no cap applies |

Deviations (clone.go):

1. **No nil guards**: Go's "cannot clone a nil provider" and "rebuild returned a nil
   provider" paths have no Rust counterpart — `Arc<dyn ModelProvider>` is never null
   (same deviation family as factory.rs's nil-Registry note).
2. **Infallible merge**: Go's `ErrUncopyableConfig` wraps `ModelOptions.Clone()` and
   `deepcopy.Value` failures; Rust `ModelConfig`/`ModelOptions` clones are deep and
   infallible, so `merge_clone_options` returns no error and the sentinel is dropped
   (precedent: factory.rs `copy_routed_models`). `ErrNoRebuilder` and `CloneError`
   remain.
3. **Boxed inner error**: `anyhow::Error` is not `Clone`, but Go's
   `failedCloneProvider` hands the same error back on every call; `CloneError` stores
   its inner error as `Arc<dyn Error + Send + Sync>` and implements `Clone`/`Display`
   (`cloning provider {id_string:?}: {err}`, matching Go's `%q` on `ID.String()`) +
   `Error::source` for downcast recovery of `ErrNoRebuilder`. The inner rebuild error
   is a `ruagent_core::Error`, so its Display keeps the `provider: ` prefix Go's raw
   error would not have.
4. **Async rebuild**: Go's `RebuildProviderFunc` is synchronous; the Rust
   `RebuildProviderFn` returns a `BoxFuture`, so `clone`/`clone_with_options` are
   `async`.
5. **`requested` config on error**: Go returns a zero `base.Config{}` on the
   merge-error path (unreachable in Rust, deviation 2) and the computed `requested`
   on the two reachable error paths; the Rust `clone_provider` mirrors that with
   `(Config, CloneError)` — both reachable paths carry the computed `requested`
   (`dispatch_config: None`, `rebuild_provider: None`, env/base_url from the source
   provider's config).

### clone*_test.go (qw-g3) — `provider::clone::{tests_checked, tests_matrix, tests_merge, tests_numeric, tests_routed, tests_thinking, tests_vertex}` (27)

The seven remaining `pkg/model/provider/clone*_test.go` files (30 Go test funcs)
are ported 1:1 as child modules of `clone.rs` (`mod tests_<file>;` under
`#[cfg(test)]`; each file header lists its deviations). 25 Go funcs ported, 5
skipped as unportable, plus 2 new edge cases → 27 Rust tests. With the round-7
inline `tests` above that is 32 of the 37 Go clone funcs (36 Rust tests under the
`provider::clone::` filter).

Helpers: Go `fakeProvider` → `factory::tests::FakeProvider`; `fullTestRegistry()` →
`providers::new_default_registry()`; `NewRegistry(map[string]Factory{…})` →
`Registry::new([…])` + `factory::adapt`; `instrumentTestProvider` → `FakeProvider`
built by a logging factory; `thinkingRoundTripper` / `cloneRoundTripper` (canned
400 / SSE responses) → a short-circuiting `options::with_http_transport_wrapper`
middleware (reqwest has no `RoundTripper`); `yaml.Unmarshal` →
`ruagent_config::strict::from_slice` (already a dependency; stricter on unknown
keys, which the test documents do not contain).

| Go | Rust | Status |
|---|---|---|
| clone_checked_test.go TestCloneErrors | tests_checked::clone_errors_carry_provider_id | ported, both table rows: `missing` → `ErrNoRebuilder` found through `Error::source` (Go `ErrorIs`); `reconstruction` → error text; `ErrorAs(CloneError)` → `downcast_ref::<CloneError>`; the `CloneWithOptions` stand-in fails the stream with the same error and keeps the disabled thinking sentinel. Skipped legs: the optional-interface probes (`EmbeddingProvider`, `ConversationCompactor`, `ContextWindowResolver` — no interface assertions on the Rust clone path) and `Clone(nil)` (`Arc` is never null) |
| clone_checked_test.go TestCloneCumulativeOptionsAreIsolated | tests_checked::clone_cumulative_options_are_isolated | adapted: Go mutates the clone's `BaseConfig()` maps and pointers in place, then re-reads the original; Rust `base_config()` hands out a shared reference over owned state, so both sides are value-asserted before and after the clone chain |
| clone_checked_test.go TestCloneRestrictedRegistryReturnsActionableError | tests_checked::clone_restricted_registry_returns_actionable_error | ported (`Registry::empty()`; `unknown provider type "google"` + `CloneError` downcast) |
| clone_checked_test.go TestClonePreservesEmbeddingCapability | — | skipped: exercises the `instrument.go` wrapper (type-asserted capability), which is not ported yet (`factory.rs` "wave 4") |
| clone_matrix_test.go TestCloneOptionMatrixOnWire (5 shapes) | tests_matrix::clone_option_matrix_on_wire | ported (literal / environment / inherited / custom / routed; `reasoning_effort: "none"`, no `response_format`, 256 floor, `providers()` kept) |
| clone_matrix_test.go TestCloneCopiesYAMLAndHiddenFields | tests_matrix::clone_copies_yaml_and_hidden_fields | ported (YAML legs); the reflection leg (every `json:"-"` field survives) is covered for `name`/`display_model` by `config::tests::model_config_json_tags` |
| clone_matrix_test.go TestClonePreservesStructuredOutputOnWire | tests_matrix::clone_preserves_structured_output_on_wire | ported |
| clone_matrix_test.go TestCloneConfiguredOpenAIThinkingOffOnWire (o3/gpt-4o × 3 shapes × 2 budgets) | tests_matrix::clone_configured_openai_thinking_off_on_wire | ported |
| clone_matrix_test.go TestCloneNumericPrecisionOnWire | tests_matrix::clone_numeric_precision_on_wire | ported (`9007199254740993` reaches the wire as an integer in `extra_body` and in the schema `minimum`) |
| clone_matrix_test.go TestCloneRoutedTokenCapsPreserveConstructionDefaults | tests_matrix::clone_routed_token_caps_preserve_construction_defaults | ported |
| clone_matrix_test.go TestCloneRejectsUncopyableConfigWithoutPanic | — | skipped: `ErrUncopyableConfig` (closures, channels, reference cycles) has no Rust counterpart — deviation 2 above |
| clone_merge_test.go TestMergeCloneOptions_{NoOverrides, MaxTokensOverride, NoThinking, PreservesBaseOptions, LaterOverridesWin} | tests_merge::merge_{no_overrides, max_tokens_override, no_thinking, preserves_base_options, later_overrides_win} | ported (the Go `err` return has no counterpart) |
| clone_merge_test.go TestCloneWithOptions_ErrorProvider | tests_merge::clone_with_options_error_provider | ported (`NotSame` → `!Arc::ptr_eq` + concrete-type check) |
| clone_numeric_test.go TestClonePreservesNumericTypesCumulatively | tests_numeric::clone_preserves_numeric_types_cumulatively | adapted: Go's `IsType` over int8/int64/uint64/float32 maps onto serde_json's number classes (`is_u64` / `is_i64` / `is_f64`); the in-place mutation leg runs on a detached copy |
| clone_numeric_test.go TestClonePreservesYAMLNumericTypes | tests_numeric::clone_preserves_yaml_numeric_types | ported (+ edge case: the nested flow-style list keeps its element classes) |
| clone_numeric_test.go TestCloneRoutedPreservesNumericTypes | tests_numeric::clone_routed_preserves_numeric_types | ported (4 constructed children; mutating `children[3]` leaves `children[0]` and the source untouched) |
| clone_numeric_test.go TestClonePreservesNonFiniteConfigurationScalars | — | skipped: `serde_json::Value` cannot hold NaN/Inf (`Number::from_f64` is `None`) |
| clone_routed_test.go TestCloneRoutedConfigurationsAreIsolated | tests_routed::clone_routed_configurations_are_isolated | ported minus the `chan int` "unused" entry (uncopyable — see the edge case below) and the per-child in-place mutation leg (owned snapshots) |
| clone_routed_test.go TestCloneRejectsUncopyableRoutedChild | — | skipped: `ErrUncopyableConfig`, and its second leg needs `Registry::attach_rebuilder`, which is private in Rust; the `calls == 0` property survives as the edge case below |
| clone_thinking_test.go TestCloneRoutedClaudeStrictOffOnWire (anthropic, amazon-bedrock) | tests_thinking::clone_routed_claude_strict_off_on_wire | ported (400 short-circuit middleware; exactly one wire call per request; bedrock `inferenceConfig.maxTokens` vs anthropic `max_tokens`) |
| clone_thinking_test.go TestCloneConfiguredThinkingOffOnWire (8 shapes) | tests_thinking::clone_configured_thinking_off_on_wire | ported |
| clone_thinking_test.go TestCloneDirectClaudeRetainsExplicitCapOnZero | tests_thinking::clone_direct_claude_retains_explicit_cap_on_zero | ported |
| clone_thinking_test.go TestCloneWithoutThinkingKeepsFallbacks + "configured thinking off still fails" | tests_thinking::clone_without_thinking_keeps_fallbacks | ported (including the startup error text `sends top_k, which fallback "claude-sonnet-5-5" rejects`) |
| clone_vertex_test.go TestCloneVertexNativeDispatch ("contextual token source", 3 locations) | tests_vertex::clone_vertex_contextual_token_source | ported: requests are attributed by `session_id_from_context` (= Go `SessionIDFromContext(req.Context())`); per-location host and path, bearer header, `top_k`/`thinking` split, `sessions == ["", "", "", "base-session", "clone-session"]`, plus the dispatch-config checks (`Provider == "anthropic"`, `CloneSource().Provider == "google"`, project/location, `NoThinking()`) |
| clone_vertex_test.go TestCloneVertexNativeDispatch ("ADC") | — | skipped: no Google auth stack, `GOOGLE_APPLICATION_CREDENTIALS` is never read (see the vertexai deviation list) |
| clone_vertex_test.go TestCloneModelGardenCompatibleTransportAndSiblingAuth | tests_vertex::clone_model_garden_compatible_transport_and_sibling_auth | adapted: (1) the router's google factory rebuilds a client with the injected token source instead of returning the shared leaf (factories are `'static`); (2) no `Authorization` assertion on the Vertex transport — there the wrapper is the outermost middleware and runs before the bearer middleware sets the header, and `openai_base_url` is hard-coded so the request cannot be sent to a mock server; replaced by the token-source counter. The sibling-auth wiremock check is unchanged |
| clone_vertex_test.go TestCloneVertexRejectsUncopyableConfiguration | — | skipped: `ErrUncopyableConfig` (a `func()` provider opt) |
| — | tests_merge::merge_skips_none_opts | new: Go skips nil opts when collecting the explicit cap; two `None` entries leave the base cap and thinking state untouched |
| — | tests_routed::unreferenced_routed_models_are_never_constructed | new: an entry no routing rule references never reaches a factory, at construction or on clone |

## 7. Handoff notes

State (round 2): `provider::{oaistream, openai, anthropic, providers}` ported; `anthropic` is registered in `provider::providers::default_factories`. Next in the coordinator's order: (2) rulebased + base/catalog gaps, (3) gemini, (4) vertexai, (5) bedrock, (6) dmr.

State (round 3, qw-b4): `provider::rulebased` ported (matcher + client, 23 tests). `provider::modelsgateway` now includes normalize, gateway, discovery, and the M3 relay slice; relay details and its 4/4 Go-test accounting are in the modelsgateway section above.

State (round 4, qw-b3): `provider::bedrock` fully ported (increment 2: `awsconfig`, `wrap`, `adapter`, `client` + 64 client tests, `providers.rs` registry wiring for `amazon-bedrock`; `cargo test -p ruagent-model` = 513 passed, clippy `--all-targets -D warnings` clean). Bearer-token-only auth locked. Remaining providers: gemini, vertexai, dmr.

State (round 5, qw-b4): `provider::anthropic::vertex` ported (`vertex.rs`, 10 tests mirroring `vertex/vertex_test.go`; SDK-side rewrite + bearer middlewares ported from the Anthropic Go SDK's `vertex` package; no-ADC typed error + injected `TokenSource` — see the vertex deviation list above). `vertexai`/`modelgarden.go` factory wiring stays with qw-b1. `cargo test -p ruagent-model` = 703 passed, clippy clean.

State (round 6, qw-b4): `provider::vertexai::modelgarden` ported (`mod.rs` + `modelgarden.rs`, 10 tests mirroring `vertexai/modelgarden_test.go`; publisher routing anthropic→vertex / other→OpenAI-compatible client; `provider/mod.rs` gained `pub mod vertexai;`). Google factory publisher routing (`google_factory_test.go`) deferred to a follow-up wiring slice once `factory.rs` is free. `cargo test -p ruagent-model` = 722 passed, clippy clean.

State (round 5, qw-b1): `provider::gemini` slice b LANDED — production wiring (`create_chat_completion_stream` eager dispatch + `api_error` non-2xx classification, Provider/ModelProvider/EmbeddingProvider/BatchEmbeddingProvider impls, `new_client` factory, `providers.rs` `"google"` row + 2 registry tests, `#![allow(dead_code)]` removed) + 12 client-coupled wire tests in `client::wire_tests` (streaming 5 — keepalive carries the x-goog-api-key wire assertion, wrap_transport 4, service_tier wire 1, url_context wire 1, audio 1); `cargo test -p ruagent-model` = 707 passed, clippy `--all-targets -D warnings` clean. Current M2 follow-up: Gemini gateway and structured-output reranking are now ported; `as_reranking` returns the client. Vertex AI publisher routing in `providers.rs` (non-google `publisher` → vertexai) waits for the vertexai module. Next: vertexai (`modelgarden.rs` + anthropic-publisher local client), then dmr factory row if pending.

State (round 7, qw-b4): `provider::clone` ported (`clone.rs`, 9 tests mirroring `clone_test.go`'s 7 funcs + 2 new edge cases; `provider/mod.rs` gained `pub mod clone;` + re-exports). `ErrUncopyableConfig`/deepcopy paths dropped (Rust deep clone is infallible), nil guards N/A (`Arc`), `CloneError` boxes its inner error (`Arc<dyn Error>`) so failed clones can repeat it. `cargo test -p ruagent-model` = 771 passed, clippy `--all-targets -D warnings` clean, `rustfmt` clean on the new files. No `Cargo.toml` dependency additions (anyhow/thiserror/wiremock already present).

State (qw-g3): the remaining seven `clone*_test.go` files ported as `provider::clone::tests_*` child modules (27 tests: 25 Go funcs + 2 edge cases; 5 Go funcs and the ADC subtest skipped as unportable — see `### clone*_test.go (qw-g3)`). `cargo test -p ruagent-model` = 845 passed, clippy `--all-targets -- -D warnings` clean. No `Cargo.toml` dependency additions (YAML decoding reuses `ruagent_config::strict::from_slice`). Build note: sibling worktrees share `target-wt`, and cargo hashes workspace members relative to the workspace root, so identical layouts share one fingerprint slot — a build there can look "fresh" with another tree's binary. Touch a tracked file (e.g. `clone.rs`) before building and confirm the crate's dep-info lists the files you edited. `tests_thinking.rs` matched Go with no edits and is left byte-identical to how it was found (not rustfmt-formatted; left alone); the six edited test files are rustfmt-clean.

Reusable pieces for the next providers:
- HTTP: `ruagent_platform::httpclient::{HttpClient, Middleware, Next, RetryPolicy}`, `oaistream::events_from_response` (bytes ? SSE events). `anthropic::client::Client::{post, send}` show the non-OpenAI pattern: build a `reqwest::Request`, send through `HttpClient::send` with `RetryPolicy::none()` for titles, turn non-2xx into a provider error type.
- Errors: `oaistream::wrap_http_error` (OpenAI SDK text) and `anthropic::wrap::{ApiError, wrap_anthropic_error}` (Anthropic SDK text, in-band type ? status). Both end in `ruagent_core::Error::Status`.
- Anthropic-on-other-hosts (vertexai's Claude path, bedrock's Claude path): Go wires them through `NewClientFromFactory`; in Rust the seam is `anthropic::Client` with its `endpoint`/`api_key`/`http` fields. Add a constructor that takes a ready `HttpClient` + endpoint + auth middleware instead of copying the converter. `convert_messages`, `build_request`, `StreamAdapter` are API-agnostic.
- Claude predicates: `ruagent_platform::modelinfo::{lookup_claude5, rejects_token_thinking, rejects_sampling, supports_adaptive_thinking, …}` and `anthropic::thinking::{uses_default_thinking, requires_thinking, checks_thinking_prefix}`; Bedrock Claude reuses them.
- Provider state: `provider::provider_state` (hash/seal/replay helpers). Tell the runtime owner to seal with `attach_provider_state`.
- Tests: `anthropic::adapter::tests::{sse_event, adapter, drain}` (SSE text ? aggregated message), `anthropic::client::tests` (wiremock harness with header/body/query assertions), `anthropic::thinking::tests::opts(json!)` (provider_opts from JSON).

Proposals sent to the coordinator (core/support changes): move the provider-state helpers to `ruagent_core::chat`; add `MessageStreamResponse.start_usage`/`usage_attempts`, `MessageDelta.server_fallback`, `Message.turn_scoped`; add `ErrSchemaEnforcementFailed` to `ruagent_support::modelerrors`.
## Evaluator provider (`pkg/evaluator/provider` → `crates/model/src/evaluator/provider/`)

Test ledger (all mocked: wiremock or a raw loopback listener, no real API calls):

| Go file | Go tests | Rust | Status |
|---|---|---|---|
| `provider_test.go` | 9 | `tests/provider.rs` | ported |
| `typesafe_test.go` | 11 | `tests/typesafe.rs` | ported |
| `usage_test.go` | 8 | `tests/usage.rs` | ported |
| `openai_test.go` | 3 | `tests/openai.rs` | ported |
| `google_test.go` | 8 | `tests/google.rs` | ported |
| `gateway_test.go` | 8 | `tests/gateway.rs` | ported |
| `endpoint_test.go` | 4 | `tests/endpoint.rs` | ported |
| `main_test.go` | TestMain | — | n/a (harness only) |

Fixes the ported tests surfaced: usage parsing rejects non-object `usage` values (Go `json.Unmarshal` into a struct errors on an array); the gateway URL keeps its query string, as Go's `gatewayURL.String()` does (`TestEvaluateGateway`, `tier=paid`).

Deviations: `TestEvaluateTruncatedResponse` and the cancellation "body" phase use a raw `TcpListener`, because hyper cannot send a short body under a larger `Content-Length`. Go's invalid-value cases (channels, NaN, marshal errors) cannot be built as `serde_json::Value`, so they are not ported.


### anthropic/anthropictest (kr-8) — `provider::anthropic::anthropictest::{server_test,sticky_test}` (5)

`anthropictest` (server.go, billing.go, recovery.go, sticky.go) → `provider::anthropic::anthropictest`: the scripted Messages API SSE server and the reply builders (`text_reply`, `thinking_text_reply`, `compaction_reply`, `fallback_{before_output,mid_output,chain}_reply`, `sticky_reply`, `fallback_billing_reply` + `BillingHop`, `recovery_tool_reply`, `truncate`, `sticky_{truncated,message_usage}_reply`). Compiled for this crate's tests and behind the `anthropictest` feature for other crates' tests (Go: test-only package). Fixture JSON is written like Go's `json.Marshal` of maps (sorted keys, HTML-safe escapes).

Deviations: Go's `httptest.Server` is a minimal HTTP/1.1 server on a tokio listener (one request per connection, `Content-Length` bodies, which reqwest sends); it stops on drop. The SDK's `BetaMessage.Accumulate` is the adapter's `Accumulator`, which now also mirrors the SDK's fallback relabel (last marker's `to` model), `usage.iterations`, `stop_reason`/`stop_details` and `compaction_delta`.

| Go test | Rust test | Status |
|---|---|---|
| server_test.go TestServerRepliesAndRecords | server_test::test_server_replies_and_records | ported (+ path assert) |
| server_test.go TestFallbackRepliesAccumulate (3 rows) | server_test::test_fallback_replies_accumulate | adapted: the reply is fetched from the server and fed to `Accumulator` (the SDK accumulator); model relabel, marker count and non-empty iterations asserted per row |
| sticky_test.go TestTruncate | sticky_test::test_truncate | ported |
| — | server_test::{last_reply_repeats, compaction_and_billing_replies_accumulate} | new: reply repetition and non-JSON bodies; every other builder parses and accumulates |

### anthropic logic status (kr-5)

From this point the coordinator's test-scope policy applies: migrate the Go
logic first and test only the important paths (about 25% of the Go test
count), keeping the tests already written.

Migrated logic (Go file → Rust):
- `attachments.go` + `Client.convertDoc` → `anthropic::attachments` (documents in user turns and tool results, Claude image/PDF fallback, override authority).
- `beta_adapter.go` attribution → `anthropic::attribution` (`ServerFallback` deltas, `UsageAttempts` billing evidence, `ServedBy` through `ServedStream`).
- `conversation_updates.go` + `system_context.go` → `anthropic::conversation_updates` (`cache_preserving_updates`, turn-scoped reminders, construction validation).
- `compaction.go` → `anthropic::compaction` (`compact_conversation`, signed-block replay, `compact-2026-09-04`).
- `beta_client.go` `Rerank` → `anthropic::rerank` (`Provider::as_reranking` returns the client).
- `client.go` request debug log → redacted `Request` event on the standard path.

Migrated later (i-plat): `thinkingTransformations` (see Package B status).

Intentionally left out:
- `contentModeOptions` / content_capture_test.go: it only sets the Go SDK's own OpenTelemetry content mode; the Rust client has no SDK spans.
- wrap_transport_test.go: Go's `http.RoundTripper` wrapper option; Rust builds the HTTP stack through `HttpClient` middleware.
- The remaining features_integration_test.go and beta_client_test.go rows exercise behaviour that is ported and already covered by narrower tests; they are not ported one by one.

- anthropic-sdk-go `internal/auth` (workload identity) → `anthropic::workload_auth`: `/v1/oauth/token` jwt-bearer exchange with the https/loopback endpoint rule, 16 KiB assertion cap, 1 MiB response cap, no redirects; a per-client token cache refreshed inside 2 min of expiry (mandatory under 30 s); bearer middleware for same-origin requests without credentials, with one refresh-and-retry on 401; `OAuthTokenError` text with RFC 6749 fields and body redaction. Deviation: the advisory-window refresh runs on the request instead of in the background, keeping the old token on failure. The SDK's credentials-file and `ant auth login` flows are out of scope (docker-agent never configures them). Tests: `workload_auth::tests` (4).

Nothing in `pkg/model/provider/anthropic` is pending now.

### Package B logic status (kr-5)

Scope: provider root, base, oaistream, options, providerutil, gemini,
anthropic (+ federation). Checked by diffing every non-test Go function in
those packages against the Rust sources; the remaining name mismatches are
merged Beta/standard variants, SDK marshalling helpers or Go-only plumbing.

- oaistream: document conversion is the default (`OpenAIDocuments`, Go `convertDocumentWithCaps`); kr-5 aligned audio MIME parsing with `mime.ParseMediaType` (parameters ignored) and the drop warnings.
- gemini: `GOOGLE_GEMINI_BASE_URL` / `GOOGLE_VERTEX_BASE_URL` fallback (genai `getBaseURL`).
- openai: Gemini 3+ `reasoning_effort` over OpenAI-compatible gateways (Go `geminiChatReasoningEffort`, `usesGeminiReasoningEffort`; test `client::tests::gemini_reasoning_effort_rows`).
- factory: `warnThinkingCannotBeDisabled` (log-only warning for Claude 5 / Gemini 3+ models that cannot turn thinking off).
- options, providerutil, base, defaults: no logic gaps found.

Intentionally left out:
- Anthropic `contentModeOptions`: it only sets the Go SDK's own OpenTelemetry content mode; the Rust client has no SDK spans.
- `instrument.go` → `provider::instrument` (kr-5): `create_direct_provider` wraps every leaf provider (the rule-based router stays bare, as in Go) so chat streams emit the `chat {model}` span and metrics, embeddings an `embeddings` span and rerank a `rerank` span, via `ruagent_platform::telemetry::genai`. One wrapper forwards `as_embedding`/`as_batch_embedding`/`as_reranking` only when the inner provider answers them, and `as_any` returns the inner provider (Go `Unwrap`). Rust-only: Go's `tracedServingStream`/`tracedServedStream` need no counterpart, the serving model is read through `RoutedStream`/`ServedStream` before the trait object. Test: `instrument::tests::chat_embedding_and_error_spans`.
- Anthropic `thinkingTransformations` (i-plat): `thinking::thinking_transformations`; the accumulator keeps `input_transformations` from `message_start` (a non-null `message_delta` list replaces it, SDK `Accumulate`) and `message_stop` warns per dropped block.

- Go tests that only re-check ported behaviour through another harness (remaining features_integration/beta_client rows, oaistream attachments/repro rows, base/options/providerutil rows): not ported one by one under the 25% test-scope policy.

### anthropic/federation (kr-5)

`pkg/model/provider/anthropic/federation` → `provider::anthropic::federation`. File, env, command and URL identity-token sources. `request_options` builds a `RequestOption::FederationTokenProvider` (rule, organization and service account IDs plus the wrapped token function) in place of anthropic-sdk-go's `option.WithFederationTokenProvider`. The client calls it (client.go:222) and hands the token function to `workload_auth::TokenCache` (the SDK's JWT exchange, ported). Deviations: token functions take no context (cancellation drops the future; the 30 s timeouts are kept); httptest is replaced by wiremock; header iteration is ordered (BTreeMap).

| Go test | Rust test | Status |
|---|---|---|
| federation_test.go (19 tests: TestFileSource×3, TestEnvSource×2, TestCommandSource×3, TestURLSource×7, TestTruncateForError, TestRequestOptions×2, TestTokenSource_WrapsFailureMessage) | `federation::tests::*` (19) | ported; command tests `#[cfg(unix)]` like Go's Windows skip; the wraps-failure test also drives the real `request_options` wrapper |

### internal/deepcopy (kr-5)

`pkg/model/provider/internal/deepcopy` → `provider::internal::deepcopy`. Go deep-copies arbitrary values by reflection. The Rust dynamic config values are `serde_json::Value` trees, so `deepcopy::value(&Value)` copies those and keeps Go's depth limit (128), node limit (100 000), breadth pre-checks and `$[k][i]` error paths (`LimitError`, Go `ErrLimit`). `ErrUnsupported` and `ErrCycle` cannot occur for an owned JSON tree and are not modelled. The importers (`clone.go`, `options.go`, `vertexai/modelgarden.go`) stay on infallible `Clone`, as recorded above.

| Go test | Rust test | Status |
|---|---|---|
| TestValuePreservesTypesAndIsolatesReferences | `deepcopy::tests::value_preserves_types_and_isolates_references` | adapted: the JSON number kinds, null, empty containers and shared sub-trees are checked; Go named types, typed nils and pointer arrays/structs have no JSON form |
| TestValuePreservesNonFiniteBits | `deepcopy::tests::value_preserves_non_finite_bits` | adapted: only the -0.0 row; JSON numbers cannot hold NaN or Inf |
| TestValueRejectsUnsupportedValues | — | not portable: a `serde_json::Value` cannot contain funcs, channels, pointers or unexported references, so `ErrUnsupported` has no reachable input. The bounded copy is still covered by `value_bounds_depth_and_breadth` and `value_limit_error_carries_path` |
| TestValueRejectsCycles | — | not portable: an owned JSON tree cannot cycle, so `ErrCycle` has no reachable input. The bounded copy is still covered by `value_bounds_depth_and_breadth` (depth 130 and an 18-level diamond, `LimitError`) and `value_limit_error_carries_path` |
| TestValueBoundsDepthAndBreadth | `deepcopy::tests::value_bounds_depth_and_breadth` | ported (+ extra `value_limit_error_carries_path`) |
