# Port: `crates/model` (owner: ru-model; wave-3 gaps: ru-memory-model)

Sources (docker-agent, read-only): `pkg/model/provider/**`, `pkg/rag/{types,prompts}` â†’ `crates/model`; `pkg/httpclient`, `pkg/modelinfo`, `pkg/modelsdev`, `pkg/chatgpt`, `pkg/model/provider/catalog` â†’ `crates/platform` (layout v2; ru-model owns those dirs plus platform's lib.rs/Cargo.toml).
Size: ~27k Go source lines, ~50k Go test lines (211 test files). Porting happens in waves, in priority order.

## 1. Go structure â†’ Rust modules

| Go package / file | Rust module | Wave | Status |
|---|---|---|---|
| `provider/contracts` (`Config`, `Provider`, `ServingStream`, embedding/rerank ifaces) | `provider::contracts` | 1 | ported (embedding/rerank traits declared, unimplemented) |
| `provider/options` (`ModelOptions`, `Opt`, `With*`, `Apply`, `FromModelOptions`, `Clone`) | `provider::options` | 1 | ported |
| `provider/base` (`Config` alias, desktop-token message) | `provider` (`NO_DESKTOP_TOKEN_ERROR_MESSAGE`); `Config` lives in `provider::contracts` | 1 | partial: no `provider::base` module; gateway/opencode pending |
| `provider/catalog` + `providers.json` | `ruagent_platform::catalog` (re-exported as `provider::catalog`) | 1 | ported |
| `provider/providerutil` (`GetProviderOpt*`, sampling keys, `MergeExtraBody`) | `provider::providerutil` | 1 | ported |
| `provider/factory.go`, `defaults.go`, `provider.go` (`Registry`, `Factory`, `applyProviderDefaults`, `resolveProviderType`) | `provider::factory`, `provider::defaults`, `provider` | 1 | ported (router branch â†’ wave 4) |
| `provider/oaistream` (stream adapter, message conversion, merge, error-body middleware, error wrap, reasoning replay) | `provider::oaistream::{types,adapter,messages,middleware,wrap,reasoning_replay}` | 2 | ported (wave 3, ru-memory-model). Document attachments go through the `DocumentConverter` seam; default `DropDocuments` until `pkg/attachment` lands in platform |
| `provider/openai` Chat Completions path (`client.go`, `headers.go`, `auth.go`, `sampling_opts.go`, `service_tier.go`, `claude_structured_output.go`, `schema.go`) | `provider::openai::{client,headers,schema}` | 2 | ported (wave 3). Gemini-via-OpenAI `reasoning_effort` pending (needs `modelinfo` thinking levels) |
| `provider/openai` Responses API (`response_stream.go`, `response_state.go`) | `provider::openai::responses` | 2b | deferred â†’ returns typed "not ported" error |
| `provider/openai` prompt cache (`prompt_cache.go`), tool search / deferred tools (`tool_search.go`, `injectDeferredToolLoads`, `filterToolSearchHistory`) | `provider::openai::{prompt_cache,tool_search,state}` | 2c | ported (wave 3) |
| `provider/openai` WebSocket transport and pool (`ws_pool.go`, `ws_stream.go`, `buildWSHeaderFn`, `webSocketEnabled`) | `provider::openai::ws` (tokio-tungstenite) | 2c | ported (wave 3); dial failures fall back to SSE as in Go |
| `provider/openai` ChatGPT auth (`chatgpt.go`, `applyChatGPTResponsesPolicy`) | — | 2c | pending; the `chatgpt` provider and `with_gateway` return typed "not supported yet" errors at construction |
| `provider/anthropic` | `provider::anthropic` | 3 | not started (no code in tree) |
| `provider/gemini`, `vertexai`, `bedrock`, `dmr` | `provider::{gemini,vertexai,bedrock,dmr}` | 4â€“5 | not started |
| `provider/providers` (`NewDefaultRegistry`, `DefaultFactories`) | `provider::providers` | 3 | ported for openai/openai_chatcompletions/openai_responses; other factories added as clients land |
| `provider/rulebased`, router in `factory.go`, `clone.go`, `context_window.go`, `instrument.go` | `provider::{rulebased,clone,context_window,instrument}` | 4 | not started |
| `httpclient` (client builder, SSE filter, SSRF guard, desktop transport, egress, session ID) | `ruagent_platform::httpclient::{sse,session}` | 1 | SSE decoder + middleware chain (with `Context`) + SDK-equivalent retry ported; `ContextWithSessionID`/`SessionIDFromContext` added in wave 3; SSRF/egress/desktop deferred |
| `modelinfo` (name predicates, attachment caps, support resolution) | `ruagent_platform::modelinfo` | 1 | predicates + `ModelCapabilities`/`resolve_caps`/support resolution ported; `is_claude` (nil-store name form) and `supports_deferred_tools` (OpenAI/ChatGPT branch) added in wave 3. Anthropic branch of `SupportsDeferredTools`, `UsesThinkingLevel`, `SupportedThinkingLevels` pending |
| `modelsdev` (`ID`, `CanonicalProviderID`, `Store`) | `ruagent_platform::modelsdev` | 1 (subset) | `ID`, canonical IDs, in-memory `Store` stub |
| `pkg/effort`, `pkg/modelerrors` (owned by ru-support) | `effort`, `modelerrors` re-export `ruagent_support` | â€” | switched |
| `pkg/config/latest` model types (owned by ru-config) | `config` re-exports `ruagent_config::latest` + `ModelConfigExt` | â€” | switched |
| `pkg/environment` `Provider` (owned by ru-config) | `config::environment` (local mirror) | â€” | swap to `ruagent_platform::environment` when it exists |

## 2. Design patterns and how they map

| Go pattern | Where | Rust mapping |
|---|---|---|
| Small interface `Provider` (`ID`, `CreateChatCompletionStream`, `BaseConfig`) | contracts | `ruagent_core::provider::Provider` + extension trait `contracts::ModelProvider: Provider` adding `base_config()` and `as_any()` (core trait has no `BaseConfig`; see Deviations) |
| Optional interfaces via type assertion (`SetDispatchConfig`, `SetProviderRebuilder`, `ContextWindow`, `ServingStream`) | factory | Methods on `ModelProvider` with no-op defaults. Capability traits later as needed |
| Registry/factory `map[string]Factory`, `openai_*` fallback to `openai` | factory.go/defaults.go | `Registry { factories: HashMap<String, Factory> }`, `Factory = Arc<dyn Fn(cfg, env, opts) -> BoxFuture<Result<Arc<dyn ModelProvider>>>>`; same lookup fallback and error text |
| Functional options `Opt func(*ModelOptions)` | options | `Opt = Arc<dyn Fn(&mut ModelOptions) + Send + Sync>`, constructors `with_gateway()`, â€¦, `apply(&[Opt])`, `from_model_options()`; fields private with getters, same names and defaults |
| SDK request middleware (`option.Middleware`: ErrorBodyMiddleware, tokenAuthMiddleware) | oaistream/openai | `httpclient::middleware::{Middleware, Next}` async chain over `reqwest::Request` â†’ `reqwest::Response`. Per-request behaviour stays in middleware and never goes into client construction |
| `WithHTTPTransportWrapper(RoundTripper)` | options | `with_http_middleware(Arc<dyn Middleware>)`: reqwest has no RoundTripper, so the wrapper becomes an outermost middleware |
| `ssestream.Stream[T]` + `Recv()/Close()` adapters | oaistream/anthropic | `httpclient::sse::Decoder` (spec-compliant incremental parser over a byte stream). Adapters keep `recv() -> Option<Result<_>>` and are exposed as `MessageStream` via `futures::stream::unfold`. `io.EOF` â†’ stream end (`None`) |
| SDK retry loop (openai-go/anthropic-sdk-go: 2 retries, 408/409/429/5xx, `x-should-retry`, `retry-after(-ms)`, exponential backoff 0.5sâ†’8s with jitter) | SDKs | `httpclient::retry::send_with_retry`, same policy. `WithMaxRetries(0)` for title generation maps to `RetryPolicy::none()` |
| `context.Context` cancellation + values | everywhere | `ruagent_core::Context` is passed to `create_chat_completion_stream`, every middleware and `HttpClient::send`. `ctx.cancelled()` aborts in-flight requests and streams with `Error::Cancelled`. Per-request values (session id, â€¦) ride on `ctx.value::<T>()`. Dropping the stream also aborts the body |
| `*modelerrors.StatusError` (status, Retry-After) | wrap.go | `ruagent_support::modelerrors::StatusError` â†’ `ruagent_core::Error::Status { status, retry_after, message }` via core `From<StatusError>` |
| Embedded `providers.json` (`//go:embed`) | catalog | `include_str!` + `OnceLock` |
| `slog.Debug/Warn` | everywhere | `tracing::debug!/warn!` with the same message text |

## 3. Behaviours and edge cases preserved (wave 1â€“2)

- **Defaults pipeline** (`applyProviderDefaults`): custom provider beats catalog alias. Model fields win over provider fields. `api_type` defaults to `openai_responses` for Responses-only models on OpenAI-compatible custom providers. Catalog alias fills `base_url` (except native-SDK providers openai/anthropic/google) and `token_key` (except unauthenticated custom endpoints and google). `thinking_budget: 0/none` normalises to nil unless genuine OpenAI vendor + `none`-capable model. o-series gets `medium` by default. Claude sets `interleaved_thinking`.
- **Provider type** = `provider_opts.api_type` > catalog `api_type` > provider name. `openai_*` falls back to the `openai` factory.
- **Stream adapter**: only the first choice index is passed through. `content_filter` maps to refusal, and a refusal delta turns `stop` into `refusal`. With `track_usage`, stop/length/refusal are held until the usage chunk and flushed at EOF. A transport error never flushes a held reason. Usage-only chunk (no choices) synthesises a finish. A content chunk that carries usage is not terminal. Tool-call IDs are remembered by index across deltas. Reasoning is read from `reasoning_content` then `reasoning`, and non-string values are ignored. Cache buckets: `input = prompt - cached - cache_write`. Service tier is sticky until overwritten, and `null` keeps the previous tier.
- **SSE**: `data: [DONE]` ends the stream. A top-level `error` key in an event is an in-band error, mapped to an HTTP-equivalent `StatusError` by type/code. CRLF/CR/LF line endings, `:` comments, multi-line `data`, frames split across TCP chunks, and a trailing frame without a blank line are all handled.
- **Errors**: a non-2xx body without an `{"error":{â€¦}}` object is wrapped as `{"error":<body>}` (or `{"error":{"message":â€¦}}` for non-JSON). An empty body uses the status text. `X-Request-Id` is appended as `(Request-ID: â€¦)`.
- **Chat request**: `stream_options.include_usage = track_usage`. `tool_choice: "auto"` is sent whenever tools are present. `max_completion_tokens` replaces `max_tokens` for Responses-API-family models. max_tokens is clamped to context window âˆ’ 1024. The NoThinking floor is 256. Sampling `provider_opts` (`top_k`, `repetition_penalty`, `min_p`, `typical_p`) are forwarded as extra fields, `seed` natively. `extra_body` is merged last. Header names are canonicalised and CR/LF stripped, user headers win over catalog headers. `query_params` come from the catalog.
- **Auth precedence**: token source > `token_key` (with catalog alternatives) > custom provider without key (no auth) > keyless alias (no auth) > `OPENAI_API_KEY` from the env provider.

## 4. Deviations

1. **Core `Provider` lacks `BaseConfig()`.** Added `contracts::ModelProvider: Provider + Any` (`base_config`, `set_dispatch_config`, `set_provider_rebuilder`, `as_any`) in place of Go's optional-interface type assertions. Registry returns `Arc<dyn ModelProvider>`.
2. **`catalog` lives in `ruagent_platform`**, not `crates/model`: Go `modelinfo` imports `provider/catalog`, and modelinfo sits in platform, so leaving catalog in model would create a crate cycle. `model::provider::catalog` re-exports it.
3. **`From<StatusError> for core::Error` lives in core** (orphan rule forbids it in model/platform); core depends on support for it.
4. **`CapsWith` is variadic in Go** (`image, pdf, audio...`); Rust `caps_with(image, pdf, audio, video)` takes all four explicitly.
5. **Capability lookups have no 10s timeout**: the Rust `Store` is in-memory, so there is nothing to bound. This will be revisited when the HTTP-backed store is ported.
6. **RoundTripper wrapper** â†’ outermost middleware (reqwest has no transport injection point).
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
16. **Construction errors for pending paths**: `with_gateway(…)` and the `chatgpt` provider return `provider: … is not supported yet` from `openai::Client::new` instead of building a half-working client.

## 5. Deferred (tracked)

In the order of the ru-memory-model brief:
1. Responses API: **done** over SSE, including `response_state.go`.
2. Prompt-cache breakpoints, hosted tool search and deferred tools: **done**.
3. WebSocket transport and pool: **done** (`provider::openai::ws`).
4. Models gateway (`base/gateway.go`, `pkg/modelsgateway`) and ChatGPT subscription auth (`pkg/chatgpt`, `chatgpt.go`): pending; typed errors at construction.
5. OpenCode session and Docker Desktop token: pending.

Also pending: Gemini-via-OpenAI `reasoning_effort` (`geminiChatReasoningEffort`, needs `modelinfo` thinking levels), embeddings and rerank on the OpenAI client, request/response debug logging with redaction (`attachment.RedactRequest`, `response_logging.go`), other providers (anthropic, gemini, vertexai, bedrock, dmr), instrumentation (OTel GenAI spans), SSRF/egress guards, full `modelsdev.Store` (HTTP fetch + cache), rule-based router and instrument wrapper (the factory returns a typed error for `routing:` today).

## 6. Test ledger

Status: ported = same scenario + expectations; adapted = same intent, Rust-specific harness; new = edge case Go lacks; skipped = reason given.
Counts (wave 3): `cargo test -p ruagent-model` ? 191 passed (oaistream 46, openai::schema 31, openai::client 33, openai::headers 4, openai::responses 27, providers 2, the rest from waves 1–2). clippy/fmt not run (not installed on this machine's toolchain).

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
| attachments_test.go, generated_media_placeholder_test.go, repro_issue2741_test.go | — | pending (`pkg/attachment`) |
### provider (root), options, catalog, providerutil
| Go | Rust | Status |
|---|---|---|
| options/options_test.go, options/apply_test.go | provider::options::tests::* | ported |
| catalog/catalog_test.go, catalog/providers_test.go, catalog_test.go, catalog_defaults_test.go, canonical_provider_test.go | provider::catalog::tests::* | ported |
| providerutil/*_test.go (provider_opts, extra_body) | provider::providerutil::tests::* | ported (prefill/rerank deferred) |
| provider_defaults_test.go, model_defaults_test.go, resolve_test.go, factory_test.go (non-router rows), factory_env_test.go, custom_provider_test.go | provider::defaults::tests::*, provider::factory::tests::* | ported subset; see file headers for row mapping |
| router_*/clone_*/context_window/instrument/gateway/message_merge_live | â€” | wave 4 |

### openai (Chat Completions client) ? `openai::client::tests`, `openai::headers::tests`
| Go | Rust | Status |
|---|---|---|
| client_auth_test.go TestNewClient_RefreshesConfiguredTokenSource | new_client_refreshes_configured_token_source | ported |
| client_auth_test.go TestNewClient_NoTokenKeyUsesEnvProvider | new_client_no_token_key_uses_env_provider | ported |
| client_auth_test.go TestNewClient_NoTokenKeyFallsBackToOSEnv | — | skipped: needs process-env mutation (races with parallel tests); the fallback is one `std::env::var` call in `Client::new` |
| client_auth_test.go TestNewClient_GitHubCopilotFallsBackToGHToken | new_client_github_copilot_falls_back_to_gh_token | ported (also checks the catalog Copilot header) |
| keyless_alias_test.go | keyless_alias_omits_openai_key | adapted: checks the HTTP request (WebSocket header fn not ported) |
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
| chat_tools_reasoning_test.go, context_window_test.go, copilot_endpoint_test.go, catalog_alias_test.go, canonical_provider_test.go, audio_test.go, attachments_test.go, request_logging_test.go, sse_comment_test.go, wrap_transport_test.go, declaration_order_test.go, embed_test.go, client_test.go, opencode_test.go | — | pending (not yet reviewed row by row) |

### openai schema ? `openai::schema::tests` (31)
| Go | Rust | Status |
|---|---|---|
| schema_test.go (all 30 tests, incl. TestIsStrictCompatible 27 rows, _Invariant, _NullableContainers 8 rows, _EnumConstNullability 12 rows, _MCPEventsSubscribeArguments) | same names, snake_case | ported; the two payload-validation tests use a small test-only JSON Schema validator instead of google/jsonschema-go (adapted) |
| schema_anyof_test.go | convert_parameters_to_schema_any_of_property_keeps_no_sibling_type | ported |
| schema_order_test.go | — | skipped: needs the filesystem toolset's `WriteFileArgs` (crates/tools) |

### openai Responses API ? `openai::responses::tests` (27)
| Go | Rust | Status |
|---|---|---|
| response_stream_test.go TestResponseStream_FunctionCallName (rows) | response_stream_function_call_name | ported (escaped-name row is covered by JSON decoding) |
| …_ArgumentsOnlyInDoneEvent, _LateDeltaAfterArgumentsDoneIgnored, _ArgumentsOnlyInOutputItemDoneSnapshot, _StreamedDeltasNotDuplicatedByDoneEvents, _LateDeltaAfterStreamedDeltasAndDoneIgnored, _InterleavedCallsMixedArgumentDelivery, _FinalArgumentsBufferedBeforeOutputItemAdded (3 rows) | same names, snake_case (the two streamed-deltas tests share one test with a `late` row) | ported |
| …_CopilotUnstableItemIDsOutputTextNotDuplicated, _Refusal, _SnapshotParts | same names | adapted: scenario fixtures condensed to the event sequences each Go case asserts |
| …Adapter_ArgumentsNotLogged, _RawDumpsRedactArguments | — | pending (debug logging with redaction not ported) |
| response_stream_terminal_test.go (Incomplete×2, Failed×4, ServiceTier, TrackingDisabled) | response_stream_incomplete_*, response_stream_failed_*, response_stream_service_tier, response_stream_tracking_disabled | ported |
| tool_choice_responses_test.go | responses_api_tool_choice_auto_explicit_and_strict_flag, responses_api_no_tool_choice_without_tools | ported |
| — | reasoning_deltas_and_structural_events, in_band_top_level_error_event, responses_reasoning_and_max_output_tokens, responses_input_conversion, responses_tool_result_multimodal_output, image_detail_mapping | new |
| response_compatibility_test.go | — | pending (WebSocket continuation and logging rows) |
| chatgpt*_test.go | — | pending (brief item 4) |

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
| ws_custom_provider_test.go (3) + keyless_alias_test.go | build_ws_header_fn_auth_rows | ported (custom without key, custom token_key, token source) |

### openai response state, tool search, deferred tools ? `openai::state::tests` (19)
| Go | Rust | Status |
|---|---|---|
| response_state_test.go TestResponseStateReplay, _DoesNotBypassEdits (8 rows), _Stream (2 rows), TestCacheDiagnosticsScopedToHistory (8 rows), TestToolSearchReplayHonorsCurrentCatalog, _RejectsRedactedReasoning, _UsesResolvedModel, _PreservesMultipleAssistantPhases, _OrphanFunctionCall, _KeepsCompletedReasoningItem | response_state_replay, response_state_does_not_bypass_edits, response_state_stream, cache_diagnostics_scoped_to_history, tool_search_replay_honors_current_catalog, response_state_rejects_redacted_reasoning, response_state_uses_resolved_model, response_state_preserves_multiple_assistant_phases, response_state_orphan_function_call, response_state_keeps_completed_reasoning_item | ported ("invalid item" adapted, Deviation 17; "chatgpt" diagnostics row replaced by a vendor-switch row because the chatgpt provider cannot be built yet) |
| TestResponsesShortlistWire | responses_shortlist_wire | adapted: asserts the request body from `build_responses_request` on the first-party endpoint (a wiremock URL is never first-party) |
| TestResponseStateOpenAIBaseURLEnv | self_hosted_endpoint_disables_state_and_merges | adapted: custom base_url instead of mutating `OPENAI_BASE_URL` |
| TestCacheDiagnosticsLogging | cache_diagnostics_logging_ignores_missing_payload | adapted: smoke test (no log capture) |
| TestResponseStateChatGPTDefaultEndpoint | — | pending (chatgpt provider) |
| tool_deferrals_test.go TestSupportsDeferredToolsCompatibility, TestResponsesAPI_LoadsDeferredToolsThroughClientToolSearch | supports_deferred_tools_compatibility, responses_api_loads_deferred_tools_through_client_tool_search | ported (second asserts on the built body) |
| tool_search_test.go | hosted_tool_search_off_drops_search_only_tools, hosted_tool_search_on_sorts_and_clears_client_marks | ported |
| — | replayable_item_rules, inject_deferred_tool_loads_is_deterministic_and_noop_without_deferrals | new |

### openai prompt cache ? `openai::prompt_cache::tests` (14)
| Go | Rust | Status |
|---|---|---|
| TestChatCompletions_PromptCacheBreakpoint_GPT56, _MultipartMessage, _NamedCustomProvider; TestChatCompletions_NoPromptCacheBreakpoint_OlderModel, _UnrelatedAlias, _SelfHostedMergePath | chat_completions_* (older model and alias share one test) | ported |
| TestResponses_PromptCacheBreakpoint_GPT56, _MultipartMessage, _ProviderQualifiedModel, _NamedCustomProvider; TestResponses_NoPromptCacheBreakpoint_* | responses_* | ported |
| TestSendsExplicitCacheBreakpoints_Gating (8 rows) | sends_explicit_cache_breakpoints_gating | ported |
| TestConvertMessages_CacheControlToolAttachment | convert_messages_cache_control_tool_image_attachment | adapted: image attachment instead of a text document (documents pending) |
| TestConvertMessages_CacheControlEmptyMessages | convert_messages_cache_control_empty_messages | ported |
| TestConvertMessagesToResponseInput_CacheControlToolItems, TestResponses_PromptCacheBreakpoint_ToolResult | responses_prompt_cache_breakpoint_tool_result_and_tool_items | ported |
| TestChatCompletions_ToolImagesKeepBatchAndCacheOrigins, TestResponses_ToolImagesKeepCallAndCacheOrigins, TestResponses_UsageMapsCacheWriteTokens | — | pending review (usage mapping is covered by response_stream_incomplete_max_output_tokens) |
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
| modelsdev/id_test.go | modelsdev::tests::* | ported |

## 7. Handoff notes (wave 3 ? next session)

State at hand-off: `provider::{oaistream, openai, providers}` ported; next is the coordinator's provider order (1) anthropic, (2) rulebased + base/catalog gaps, (3) gemini, (4) vertexai, (5) bedrock, (6) dmr. Each one is registered in `provider::providers::default_factories`.

Reusable pieces for the next providers:
- HTTP: `ruagent_platform::httpclient::{HttpClient, Middleware, Next, RetryPolicy}` (SDK retry policy, per-request middleware with `Context`), `httpclient::sse::EventStream` + `oaistream::decode_sse_json` (SSE ? JSON, in-band `error` handling), `httpclient::session_id_from_context`.
- Errors: `oaistream::wrap_http_error(method, url, status, headers, body)` builds SDK-style text + `StatusError` ? `core::Error::Status`. Anthropic needs its own variant: the anthropic-sdk-go error text and in-band `{"type":"error","error":{"type":"overloaded_error"}}` mapping (`oaistream::wrap::status_code_for_stream_error` already covers the Anthropic error types).
- Schemas: `openai::schema` holds the OpenAI-specific normalizer; Anthropic has its own `strict_tools.go`. Core `ruagent_core::schema::{schema_to_map, ordered_schema_properties, without_search_only}`.
- Tests: `openai::client::tests::{server, sse, mc, client, drain, last_body}` show the wiremock harness pattern; `oaistream::adapter::tests::events(sse, trailing_err)` turns SSE text into an event stream without HTTP.
- Go anthropic package: ~6k source lines, ~10k test lines (`client.go`, `beta_client.go`, `adapter.go`/`beta_adapter.go`, `beta_converter.go`, `thinking*.go`, `strict_tools.go`, `cache_control.go`, `conversation_updates.go`, `fallbacks.go`, `compaction.go`, `retry.go`, `wrap.go`, `anthropictest/` fake server). Port the non-beta client + adapter + thinking + cache_control + wrap first, then beta/strict tools/conversation updates.
