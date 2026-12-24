# Port: `crates/model` (owner: ru-model)

Sources (docker-agent, read-only): `pkg/model/provider/**`, `pkg/rag/{types,prompts}` → `crates/model`; `pkg/httpclient`, `pkg/modelinfo`, `pkg/modelsdev`, `pkg/chatgpt`, `pkg/model/provider/catalog` → `crates/platform` (layout v2; ru-model owns those dirs plus platform's lib.rs/Cargo.toml).
Size: ~27k Go source lines, ~50k Go test lines (211 test files). Porting happens in waves, in priority order.

## 1. Go structure → Rust modules

| Go package / file | Rust module | Wave | Status |
|---|---|---|---|
| `provider/contracts` (`Config`, `Provider`, `ServingStream`, embedding/rerank ifaces) | `provider::contracts` | 1 | ported (embedding/rerank traits declared, unimplemented) |
| `provider/options` (`ModelOptions`, `Opt`, `With*`, `Apply`, `FromModelOptions`, `Clone`) | `provider::options` | 1 | ported |
| `provider/base` (`Config` alias, desktop-token message) | `provider::base` | 1 | ported (gateway/opencode deferred) |
| `provider/catalog` + `providers.json` | `ruagent_platform::catalog` (re-exported as `provider::catalog`) | 1 | ported |
| `provider/providerutil` (`GetProviderOpt*`, sampling keys, `MergeExtraBody`) | `provider::providerutil` | 1 | ported |
| `provider/factory.go`, `defaults.go`, `provider.go` (`Registry`, `Factory`, `applyProviderDefaults`, `resolveProviderType`) | `provider::factory`, `provider::defaults`, `provider` | 1 | ported (router branch → wave 4) |
| `provider/oaistream` (stream adapter, message conversion, merge, error-body middleware, error wrap, reasoning replay) | `provider::oaistream::{adapter,messages,middleware,wrap,reasoning_replay}` | 2 | ported (document attachments deferred) |
| `provider/openai` Chat Completions path | `provider::openai::{client,headers,sampling_opts,service_tier}` | 2 | ported |
| `provider/openai` Responses API (`response_stream.go`, `response_state.go`) | `provider::openai::responses` | 2b | deferred → returns typed "not ported" error |
| `provider/openai` WebSocket transport, ChatGPT auth, prompt cache, tool search | `provider::openai::*` | 2c | deferred |
| `provider/anthropic` | `provider::anthropic` | 3 | in progress |
| `provider/gemini`, `vertexai`, `bedrock`, `dmr` | `provider::{gemini,vertexai,bedrock,dmr}` | 4–5 | not started |
| `provider/rulebased`, router in `factory.go`, `clone.go`, `context_window.go`, `instrument.go` | `provider::{rulebased,clone,context_window,instrument}` | 4 | not started |
| `httpclient` (client builder, SSE filter, SSRF guard, desktop transport, egress) | `ruagent_platform::httpclient::{sse}` | 1 | SSE decoder + middleware chain (with `Context`) + SDK-equivalent retry ported; SSRF/egress/desktop deferred |
| `modelinfo` (name predicates, attachment caps, support resolution) | `ruagent_platform::modelinfo` | 1 | predicates + `ModelCapabilities`/`resolve_caps`/support resolution ported |
| `modelsdev` (`ID`, `CanonicalProviderID`, `Store`) | `ruagent_platform::modelsdev` | 1 (subset) | `ID`, canonical IDs, in-memory `Store` stub |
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

## 5. Deferred (tracked)

Responses API + WebSocket pool, ChatGPT subscription auth, models gateway (`base/gateway.go`) + Docker Desktop token, OpenCode session, prompt-cache breakpoints, hosted tool search / deferred tools, Claude structured-output instruction shim, embeddings, rerank, instrumentation (OTel GenAI spans), SSRF/egress guards, full `modelsdev.Store` (HTTP fetch + cache), thinking-level resolution against the store, rule-based router + instrument wrapper (factory returns a typed error for `routing:` today), document attachments.

## 6. Test ledger

Status: ported = same scenario + expectations; adapted = same intent, Rust-specific harness; new = edge case Go lacks; skipped = reason given.

### oaistream/adapter_test.go
| Go | Rust | Status |
|---|---|---|
| TestStreamAdapter_ReasoningContent | oaistream::adapter::tests::reasoning_content | ported |
| TestStreamAdapter_ReasoningField | …::reasoning_field | ported |
| TestStreamAdapter_ContentChunkWithUsageIsNotTerminal | …::content_chunk_with_usage_is_not_terminal | ported |
| TestStreamAdapter_UsagePromptCacheBuckets | …::usage_prompt_cache_buckets | ported |
| TestStreamAdapter_NoReasoningContent | …::no_reasoning_content | ported |
| TestStreamAdapter_ServiceTier (9 rows × track on/off) | …::service_tier | ported |
| TestStreamAdapter_HeldFinishReason (12 rows) | …::held_finish_reason | ported |
| TestStreamAdapter_HeldFinishReasonNotEmittedOnTransportError | …::held_finish_reason_not_emitted_on_transport_error | adapted (raw TCP server, truncated body) |
| TestStreamAdapter_Refusal | …::refusal | ported |
| TestStreamAdapter_RefusalPerChoice (4 rows × 2) | …::refusal_per_choice | ported |
| — | …::tool_call_ids_remembered_across_deltas | new |
| — | …::tool_call_arguments_split_across_chunks | new |
| — | …::malformed_json_chunk_errors | new |
| — | …::non_string_reasoning_ignored | new |
| — | …::in_band_error_event | new |

### httpclient (SSE decoder: new; Go relies on SDK ssestream)
| Go | Rust | Status |
|---|---|---|
| sse_filter_test.go (SSE comment filter for gzip/proxy) | httpclient::sse::tests::* | adapted: comments ignored by decoder |
| — | partial_frames_across_chunks, crlf_and_cr_line_endings, multiline_data, trailing_frame_without_blank_line, utf8_split_across_chunks, comments_and_unknown_fields, event_type_and_id | new |
| — | retry::tests::retries_429_then_succeeds, retries_5xx_exhausted, honours_x_should_retry_false, no_retry_policy, retry_after_ms_parsing | new (SDK behaviour) |
| — | cancellable_stream_ends_with_cancelled | new |

### oaistream other files
| Go | Rust | Status |
|---|---|---|
| middleware_test.go TestHasErrorObject / TestWrapErrorBody / TestErrorBodyMiddleware | oaistream::middleware::tests::* | ported |
| wrap_test.go TestWrapOpenAIErrorStreamError (type/code map) | oaistream::wrap::tests::* | ported. TestWrapOpenAIError adapted to our HTTP error type |
| reasoning_replay_test.go (3) | oaistream::reasoning_replay::tests::* | ported |
| messages_test.go TestConvertMessages / TestMergeConsecutiveMessages (+ExactContent, KeepsAssistantAndToolTurns, DoesNotHoistLateSystem, PreservesMultimodalOrder, Idempotent, DoesNotMutateInput, MergeMixedContentPreservesOrder) / TestToolAttachmentsFollowCompleteResults / TestConvertToolImagesAsAttachments / TestConvertMessages_ReasoningContentWireFormat / TestConvertMessages_AssistantAlwaysMarshalable / TestConvertMultiContent | oaistream::messages::tests::* | ported. Metadata-barrier tests skipped: our params carry no name/extra-field metadata |
| attachments_test.go, generated_media_placeholder_test.go, repro_issue2741_test.go | — | deferred (needs core `Document`) |

### provider (root), options, catalog, providerutil
| Go | Rust | Status |
|---|---|---|
| options/options_test.go, options/apply_test.go | provider::options::tests::* | ported |
| catalog/catalog_test.go, catalog/providers_test.go, catalog_test.go, catalog_defaults_test.go, canonical_provider_test.go | provider::catalog::tests::* | ported |
| providerutil/*_test.go (provider_opts, extra_body) | provider::providerutil::tests::* | ported (prefill/rerank deferred) |
| provider_defaults_test.go, model_defaults_test.go, resolve_test.go, factory_test.go (non-router rows), factory_env_test.go, custom_provider_test.go | provider::defaults::tests::*, provider::factory::tests::* | ported subset; see file headers for row mapping |
| router_*/clone_*/context_window/instrument/gateway/message_merge_live | — | wave 4 |

### openai (chat completions)
| Go | Rust | Status |
|---|---|---|
| headers_test.go | openai::headers::tests::* | ported |
| sampling_opts_test.go, extra_body_test.go | openai::client::tests::sampling_* / extra_body_* | ported (exact body assertions via wiremock) |
| service_tier_test.go (chat rows) | openai::client::tests::service_tier_* | ported |
| max_tokens_test.go | openai::client::tests::max_tokens_* | ported |
| tool_choice_test.go | openai::client::tests::tool_choice_auto_with_tools | ported |
| client_auth_test.go, keyless_alias_test.go | openai::client::tests::auth_* | ported |
| api_type_test.go | openai::client::tests::api_type_* | ported for chat. Responses rows assert the deferred error |
| system_message_merge_test.go | openai::client::tests::merge_* | ported |
| — | openai::client::tests::{retries_on_429, retries_on_503_then_streams, cancellation_mid_stream, error_body_wrapped_with_request_id} | new |
| response_*, ws_*, chatgpt_*, prompt_cache, tool_search, schema_* | — | deferred (wave 2b/2c) |

### modelinfo / effort / modelsdev
| Go | Rust | Status |
|---|---|---|
| effort/effort_test.go | effort::tests::* | ported |
| modelinfo predicate tests (SupportsResponsesAPI, UsesReasoningEffort, OpenAISupportsNoneEffort, IsOpenAIVendor, gptGeneration) | modelinfo::tests::* | ported subset |
| modelsdev/id_test.go | modelsdev::tests::* | ported |
