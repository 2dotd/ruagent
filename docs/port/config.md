LOGIC: 53/53 applicable Go source files = 100% (g-config audit 2027-01: latest 12, types 3, legacy 1, hcl 3, httprelay 1, hooks/events 1, frozen v0–v15 parse.go 16 + types.go 16 as document parsers/key tables; Go `MarshalJSON`/`UnmarshalJSON`/`UnmarshalYAML` methods are serde impls, hcl `checkLabels`/`errf`/`convertExpr`/`newEvalContext` are folded into `convert_body`/`merge_block` over hcl-rs). N/A by design, excluded: the 44 frozen v2–v15 validate/auth/lifecycle/model_ref/base_url files, collapsed into their `latest` equivalents because Go's load path validates only the upgraded `latest` config. Counting them: 53/97 = 55%.

# `crates/config` (`ruagent-config`)

Owner: `w-config` (previously `qw-g4` parity audit). Ports docker-agent `pkg/config` (versioned schemas `v0..latest`, `latest` = v16), `pkg/config/hcl`, `pkg/config/httprelay`, and `pkg/hooks/events`.

## Structure (Go → Rust)

| Go file | Rust module |
|---|---|
| `pkg/config/latest/{types,internal_state}.go` | `latest::types`, `latest::methods` |
| `pkg/config/latest/flex*.go` (SafetyMode, Duration, StreamIdleTimeout, budgets, hooks flexible forms, RAG) | `latest::flex` |
| `pkg/config/latest/validate.go` | `latest::validate` |
| `pkg/config/latest/auth.go` | `latest::auth` |
| `pkg/config/latest/evaluators.go` | `latest::evaluators` |
| `pkg/config/latest/hooks.go` | `latest::hooks` |
| `pkg/config/latest/lifecycle.go` | `latest::lifecycle` |
| `pkg/config/latest/routing.go` | `latest::routing` |
| `pkg/config/v0..v15` (frozen) | `legacy::*` |
| `pkg/config/strict.go` (unknown-key rejection) | `strict` |
| `pkg/hooks/events` (contracts) | `hook_events` |
| `pkg/config/hcl/{hcl,hcl_file,source}.go` | `hcl` (`mod.rs`, `file.rs`, `source.rs`; tests in `hcl/tests.rs`) |
| `pkg/config/httprelay` | `httprelay` |
| examples/schema round-trips | `tests/examples_schema.rs` |
| `agent-schema.json` (repo root, copied unchanged from docker-agent) + schema tests in `pkg/config/{schema_test,evaluators_test}.go` | `tests/schema_test.rs` |
| `pkg/config/legacy` (register.go, no Go tests) | `legacy::tests` (10 Rust-side pins; Go migration tests tracked in the configload area) |

## Patterns

- Go `*float64`/`*bool` optionals → `Option<T>`; Go zero-value struct literals → `Default::default()` + struct update syntax.
- Table-driven Go tests with `t.Run` subtests → single Rust test looping over a `Vec` of cases with `case {i}:` panic/assert messages (one ledger row per Go test, not per subtest).
- Error assertions use `ErrorContains` semantics: `err.contains(want)` (Rust port flattens Go's `%w` chains into one message, same as sandbox ledger).
- Ledger rows are keyed by Go test NAME only; v9–v15 packages duplicate `latest` test names and are covered by the same row.

## Deviations

1. Go `validatePathRootEntries` and `validateNonEmptyEntries` are one Rust fn `validate_non_empty_entries` (identical message shape); `TestValidatePathRootEntries` runs through it.
2. Go `validateCompactionThreshold` (fraction-only) is folded into `validate_compaction_thresholds(fraction, tokens)`; the fraction-only test passes `tokens: None`.
3. `validate_callback_redirect_url` re-wraps IPv6 hosts in brackets before the loopback check (Go passes `url.URL.Host` verbatim; `url::Url::host_str()` strips brackets). Bug found and fixed by qw-g4 parity audit, approved by mgr-g 2026-12-25.
4. `valid_endpoint` (evaluators) adds a Go-matching scan rejecting any `%` not followed by two hex digits: the `url` crate tolerates invalid percent-escapes that Go's `url.Parse` rejects. Bug found and fixed by qw-g4 parity audit, approved by mgr-g 2026-12-25.
5. `agent-schema.json` (repo root, unchanged copy) is validated with the `jsonschema` crate `"0.33"` dev-dep — the newest release whose MSRV (1.71) fits the workspace's 1.80 (0.34+ requires 1.83/1.85). Format assertions are off (`should_validate_formats(false)`) to match gojsonschema, which does not validate `format` by default (example `${...}` template URLs would otherwise fail `format: uri`). qw-g2, 2026-12-26.
6. `TestSchemaMatchesGoTypes` → `schema_matches_rust_types`: Go reflects over `json:"..."` tags; Rust has no runtime reflection for serde, so the port extracts field names from `latest/{types,flex}.rs` source (`#[serde(rename = "...")]` honored; `#[serde(skip)]` / `#[serde(skip_serializing)]` fields excluded — they never appear in the serialized form, e.g. `AgentConfig::name`). 28 entries: root + 20 definitions + 7 inlines; deterministic order vs Go's random map iteration. qw-g2, 2026-12-26.
7. `TestEvaluatorSchemaRejectsInvalidDefinitions`: the Go wrapper config omits the schema-required `agents`, so Go's assertion holds even if the evaluator rules were removed. The Rust port keeps the 1:1 assertion and adds a valid-`agents` wrapper plus a valid-boolean control, so each invalid definition must be rejected by the evaluator rules themselves. qw-g2, 2026-12-26.
8. `httprelay`: Go `http.Handler`/`ResponseWriter` → `Handler::serve(&http::Request<()>) -> (http::Response<Vec<u8>>, Option<Error>)` (response + Go `Serve`'s detailed cause), so any server crate can adapt it. `WithClient(*http.Client)` → `with_client(reqwest::ClientBuilder)`: reqwest fixes the redirect policy at build time, so the relay takes a builder and forces `Policy::none()` (Go clones the client and replaces `CheckRedirect`). Go's `create agent configuration request` branch is unreachable (target is already a parsed `Url`). `readBounded` stops at the first chunk past the cap (same error). Port resumed from the paused `wt/paused-httprelay` branch (qw-g3), w-config.
9. `hcl`: hashicorp/hcl + go-cty → `hcl-rs` 0.20 (parse, expression/template evaluation incl. heredocs, `$${` escapes, `%{ for ~}` directives). Differences: (a) `hcl-rs` functions are `fn` pointers, so `file()`'s base directory is a thread-local scoped by `to_map` (Go closes over it); (b) diagnostics carry no source ranges — format is `<file>: <Summary>; <Detail>`, multiple diags join as Go's `…, and N other diagnostic(s)`; parse errors use `hcl-rs`'s text; (c) `to_map` returns one `serde_yaml::Mapping` type for both Go `map[string]any` (keys sorted, as Go's marshaller does) and `yaml.MapSlice` (declaration order); (d) `os.OpenRoot` → canonicalize + `starts_with(root)` (symlink escapes rejected with Go's `path escapes from parent`); (e) cty unknown values do not exist — `render_template` rejects `null`/non-object instead; (f) Go `NewSource` decorates `config.Source`, which lives in `ruagent-configload` (higher crate): this crate exposes the read step `hcl::read_source(name, data)` + `is_hcl_source`; the decorator is `ruagent_configload::config::new_hcl_source`, wired into `sources::resolve_one` (file/URL/OCI) and OCI packaging. Go's remaining caller `cmd/root/resume_instance.go` (`hcl.NewSource(NewFileSource(state.Agent))`) belongs to the cli crate and is not wired. w-config.

## Tests

| Go test | Rust test | Status |
|---|---|---|
| TestValidateCompactionThreshold | `latest::validate::tests::validate_compaction_threshold` | ported (all 9 rows) |
| TestValidateCompactionThresholdTokens | `latest::validate::tests::validate_compaction_threshold_tokens` | ported (all 6 rows) |
| TestModelConfigValidateFirstAvailable | `latest::validate::tests::model_config_validate_first_available` | ported (all 28 rows) |
| TestAgentConfigValidateFallback | `latest::validate::tests::agent_config_validate_fallback` | ported (all 6 rows) |
| TestAgentConfigValidateHarness | `latest::validate::tests::agent_config_validate_harness` | ported (all 33 rows) |
| TestToolsetValidateAttributeTypeMismatch | `latest::validate::tests::toolset_validate_attribute_type_mismatch` | ported (all 44 rows) |
| TestToolsetValidateTypeRequirements | `latest::validate::tests::toolset_validate_type_requirements` | ported (all 12 rows) |
| TestToolsetValidateOAuth | `latest::validate::tests::toolset_validate_oauth` | ported (all 16 rows) |
| TestToolsetValidateValidToolsets | `latest::validate::tests::toolset_validate_valid_toolsets` | ported (all 27 rows) |
| TestToolsetValidateUnknownType | `latest::validate::tests::toolset_validate_unknown_type` | ported |
| TestValidateNonEmptyEntries | `latest::validate::tests::validate_non_empty_entries` | ported (all 4 rows) |
| TestValidatePathRootEntries | `latest::validate::tests::validate_path_root_entries` | adapted (deviation 1; all 4 rows) |
| TestValidateDomainPatterns | `latest::validate::tests::validate_domain_patterns` | ported (all 14 rows) |
| TestIsLoopbackHost | `latest::validate::tests::is_loopback_host` | ported (all 14 rows; pre-existing short `loopback` test kept) |
| TestValidateCallbackRedirectURL | `latest::validate::tests::validate_callback_redirect_url` | ported (all 11 rows; drove deviation 3 fix) |
| TestConfigValidateErrorWrapping | `latest::validate::tests::config_validate_error_wrapping` | ported (all 13 rows) |
| TestConfigValidateValidConfig | `latest::validate::tests::config_validate_valid_config` | ported |
| TestSafetyModeValidate | `latest::validate::tests::safety_mode_validate` | ported (all 11 rows) |
| TestStructuredOutputValidateMode | `latest::validate::tests::structured_output_validate_mode` | ported (all 6 rows) |
| TestConfigValidateStructuredOutputMode | `latest::validate::tests::config_validate_structured_output_mode` | ported |
| TestStructuredOutputToolMode | `latest::validate::tests::structured_output_tool_mode` | ported |
| TestEvaluatorConfigValidation | `latest::evaluators::tests::evaluator_config_validation` | ported (all 16 rows) |
| TestEvaluatorResolve | `latest::evaluators::tests::evaluator_resolve` | ported |
| TestEvaluatorPolicyValidation | `latest::evaluators::tests::evaluator_policy_validation` | ported (all 8 rows) |
| TestEvaluatorConfigRoundTripAndReferences | `latest::evaluators::tests::evaluator_config_round_trip_and_references` | adapted (deviation: Go errors surface from Unmarshal, Rust from `latest::parse`; all 4 invalid-reference rows) |
| TestEvaluatorCostValidation | `latest::evaluators::tests::evaluator_cost_validation` | ported (4×4 bad rows + 3 round-trips) |
| TestEvaluatorURLValidation | `latest::evaluators::tests::evaluator_url_validation` | ported (2 fields × 12 rows; drove deviation 4 fix) |
| TestEvaluatorResolveEndpoint | `latest::evaluators::tests::evaluator_resolve_endpoint` | ported |
| TestEvaluatorResolveGoogle | `latest::evaluators::tests::evaluator_resolve_google` | ported |
| TestEvaluatorResolveGoogleChoiceKeys | `latest::evaluators::tests::evaluator_resolve_google_choice_keys` | ported (5 bad keys + valid pair) |
| TestHooksConfigClone | `latest::hooks::tests::hooks_config_clone` | adapted (Go pointer-receiver nil-Clone → `Option<HooksConfig>`; NotSame unrepresentable; all 3 rows) |
| TestHooksEventsEmpty | `latest::hooks::tests::hooks_events_empty` | ported (3 configs) |
| TestHooksEvents | `latest::hooks::tests::hooks_events` | ported |
| TestHooksEventsStopEarly | `latest::hooks::tests::hooks_events_stop_early` | adapted (Rust `events()` returns a Vec, no iter.Seq2 early-exit; first-event invariant asserted) |
| TestHooksValidateContracts | `latest::hooks::tests::hooks_validate_contracts` | ported (all 6 rows; Go `command: true` bool-coercion → quoted `"true"`) |
| TestModelGuardConfiguration | `latest::hooks::tests::model_guard_configuration` | adapted (Go YAML + post_tool_use replacement → direct struct build; all 10 rows) |
| TestHookDefinitions_UnmarshalYAML | `latest::hooks::tests::hook_definitions_unmarshal_yaml` | ported (all 3 rows) |
| TestHookMatcherConfigs_UnmarshalYAML | `latest::hooks::tests::hook_matcher_configs_unmarshal_yaml` | ported |
| TestHookDefinitions_UnmarshalJSON | `latest::hooks::tests::hook_definitions_unmarshal_json` | ported |
| TestHookDefinitions_MarshalAsList | `latest::hooks::tests::hook_definitions_marshal_as_list` | ported |
| TestHooksConfig_TurnStart_YAMLRoundTrip (`hooks_yaml_test.go`) | `latest::hooks::tests::hooks_config_turn_start_yaml_round_trip` | ported |
| TestHookDefinition_Args_YAMLRoundTrip | `latest::hooks::tests::hook_definition_args_yaml_round_trip` | ported |
| TestHookDefinition_BuiltinTypeAccepted | `latest::hooks::tests::hook_definition_builtin_type_accepted` | ported (all 4 subcases) |
| TestHooksConfig_IsEmptyConsidersTurnStart | `latest::hooks::tests::hooks_config_is_empty_considers_turn_start` | ported |
| TestHooksConfig_OnErrorAndOnMaxIterations_YAMLRoundTrip | `latest::hooks::tests::hooks_config_on_error_and_on_max_iterations_yaml_round_trip` | ported |
| TestHooksConfig_BeforeAndAfterLLMCall_YAMLRoundTrip | `latest::hooks::tests::hooks_config_before_and_after_llm_call_yaml_round_trip` | ported |
| TestHooksConfig_ToolInputTransformAndToolGuard_YAML | `latest::hooks::tests::hooks_config_tool_input_transform_and_tool_guard_yaml` | ported (incl. preempt_yolo rejections + malformed entries) |
| TestBudgetConfigValidate | `latest::methods::tests::budget_config_validate` | ported (all 6 rows) |
| TestConfigValidateRejectsNegativeBudget | `latest::methods::tests::config_validate_rejects_negative_budget` | ported |
| TestNamedBudgetValidationNamesTheBudget | `latest::methods::tests::named_budget_validation_names_the_budget` | ported |
| TestCostConfigValidate | `latest::methods::tests::cost_config_validate` | ported (all 7 rows) |
| TestConfigValidateRejectsNegativeCost | `latest::methods::tests::config_validate_rejects_negative_cost` | ported |
| TestBudgetParsesDurationFromYAML | `latest::flex::tests::budget_parses_duration_from_yaml` | ported |
| TestBudgetAbsentIsUnbudgeted | `latest::flex::tests::budget_absent_is_unbudgeted` | ported |
| TestNamedBudgetsParseAndBind | `latest::flex::tests::named_budgets_parse_and_bind` | ported |
| TestAgentBudgetsRejectsUnknownName | `latest::flex::tests::agent_budgets_rejects_unknown_name` | adapted (Go rejects at Unmarshal, Rust at `Config::validate`; same message) |
| TestAgentWithoutBudgetsIsValid | `latest::flex::tests::agent_without_budgets_is_valid` | ported |
| TestBudgetPartialLeavesOthersUnlimited | `latest::flex::tests::budget_partial_leaves_others_unlimited` | ported |
| TestModelConfigCostYAMLRoundTrip | `latest::flex::tests::model_config_cost_yaml_round_trip` | ported |
| TestRAGConfig_GetIndexingTimeout | `latest::methods::tests::rag_config_get_indexing_timeout` | ported (all 3 rows) |
| TestRAGConfig_Validate_IndexingTimeout | `latest::methods::tests::rag_config_validate_indexing_timeout` | ported (all 4 rows) |
| TestConfigValidate_RAGTopLevelIndexingTimeout | `latest::validate::tests::config_validate_rag_top_level_indexing_timeout` | ported |
| TestRAGToolset_MarshalYAML_IndexingTimeout | `latest::flex::tests::rag_toolset_marshal_yaml_indexing_timeout` | ported (all 3 rows) |
| TestRAGToolset_UnmarshalYAML_IndexingTimeout | `latest::flex::tests::rag_toolset_unmarshal_yaml_indexing_timeout` | ported |
| TestRAGConfig_UnmarshalYAML_InlineIndexingTimeout | `latest::flex::tests::rag_config_unmarshal_yaml_inline_indexing_timeout` | ported (all 3 rows) |
| TestModelConfigCapabilitiesYAMLRoundTrip | `latest::flex::tests::model_config_capabilities_yaml_round_trip` | ported |
| TestModelConfigCapabilitiesAudioVideoYAMLRoundTrip | `latest::flex::tests::model_config_capabilities_audio_video_yaml_round_trip` | ported |
| TestModelConfigCapabilitiesAudioVideoOmittedDefaultsFalse | `latest::flex::tests::model_config_capabilities_audio_video_omitted_defaults_false` | ported |
| TestModelConfigShorthandOnlyWithoutCapabilities | `latest::flex::tests::model_config_shorthand_only_without_capabilities` | ported |
| TestModelConfigBypassModelsGatewayYAMLRoundTrip | `latest::flex::tests::model_config_bypass_models_gateway_yaml_round_trip` | ported |
| TestModelConfigCloneCopiesCapabilities | `latest::methods::tests::model_config_clone_copies_capabilities` | adapted (Rust Clone is value-based deep copy; pointer-sharing impossible by construction) |
| TestModelConfigOutputCapabilitiesYAMLRoundTrip | `latest::flex::tests::model_config_output_capabilities_yaml_round_trip` | ported |
| TestModelConfigOutputCapabilitiesFalseYAMLRoundTrip | `latest::flex::tests::model_config_output_capabilities_false_yaml_round_trip` | ported |
| TestModelConfigShorthandOnlyWithoutOutputCapabilities | `latest::flex::tests::model_config_shorthand_only_without_output_capabilities` | ported |
| TestModelConfigOutputCapabilitiesOmittedStaysNil | `latest::flex::tests::model_config_output_capabilities_omitted_stays_nil` | ported |
| TestModelConfigOutputCapabilitiesEmptyBlockLeavesImageUnset | `latest::flex::tests::model_config_output_capabilities_empty_block_leaves_image_unset` | ported |
| TestModelConfigCloneCopiesOutputCapabilities | `latest::methods::tests::model_config_clone_copies_output_capabilities` | adapted (value-based Clone) |
| TestModelConfigCloneNilOutputCapabilities | `latest::methods::tests::model_config_clone_nil_output_capabilities` | adapted (value-based Clone; None stays None) |
| TestModelConfigDescriptionYAMLRoundTrip | `latest::flex::tests::model_config_description_yaml_round_trip` | ported |
| TestContextSizeFromProviderOpts | `latest::methods::tests::context_size_shapes` | adapted (pre-existing port; serde_json::Number collapses int/int64/int32/uint/uint64/float64 rows) |
| TestContextSizeFromProviderOpts_YAMLRoundTrip | `latest::methods::tests::context_size_from_provider_opts_yaml_round_trip` | ported |
| TestDeclaredContextWindow | `latest::methods::tests::declared_context_window` | ported (all 5 rows) |
| TestEffectiveContextWindow | `latest::methods::tests::effective_context_window` | ported (all 8 rows) |
| TestContextWindowDecodeDefersProviderValidation | `latest::validate::tests::context_window_decode_defers_provider_validation` | ported |
| TestModelConfigContextWindowYAMLRoundTrip | `latest::flex::tests::model_config_context_window_yaml_round_trip` | ported |
| TestStreamIdleTimeoutParsingAndRoundTrip | `latest::flex::tests::stream_idle_timeout_parsing_and_round_trip` | ported (14 inputs × yaml/json) |
| TestStreamIdleTimeoutInConfig | `latest::validate::tests::stream_idle_timeout_in_config` | ported (2 fields × 6 values + 3 Validate rows) |
| TestFlexibleModelTimeoutRoundTrip | `latest::flex::tests::flexible_model_timeout_round_trip` | ported |
| TestStreamIdleTimeoutOmittedAndNullInherit | `latest::flex::tests::stream_idle_timeout_omitted_and_null_inherit` | ported (yaml+json × omitted/null) |
| TestRoutingConfigRoundTrip | `latest::routing::tests::routing_config_round_trip` | ported |
| TestRoutingConfigValidation | `latest::routing::tests::routing_config_validation` | ported (all 16 rows; Go errors at Unmarshal, Rust at `latest::parse`; same messages) |
| TestRoutingCompositionValidation | `latest::routing::tests::routing_composition_validation` | ported (all 12 subtests) |
| TestRedactSecretsEnabledDefault | `latest::methods::tests::redact_secrets_enabled_default` | ported (4 rows; nil-receiver row → default block) |
| TestRedactSecretsYAMLRoundTrip | `latest::methods::tests::redact_secrets_yaml_round_trip` | ported (all 3 rows) |
| TestModelConfigUnloadAPI | `latest::methods::tests::model_config_unload_api` | ported (all 4 rows) |
| TestAutoInjectedIdentityIsNotConfigurable | `latest::flex::tests::auto_injected_identity_is_not_configurable` | ported (strict rejects; lenient ignores; `#[serde(skip)]` mirrors Go's runtime-only marker) |
| TestModelConfig_ExpandEnv | `latest::methods::tests::model_config_expand_env` | ported (all 5 subtests; nil-receiver/nil-expander rows adapted) |
| TestEffectiveCallTimeout | `latest::lifecycle::tests::effective_call_timeout` | ported (all 4 assertions) |
| TestLifecycleConfig_DefaultsAreNil (`lifecycle_test.go`) | `latest::lifecycle::tests::lifecycle_config_defaults_are_nil` | ported (A: Go validates inside `yaml.Unmarshal`; Rust parses then `Toolset::validate` via a shared helper) |
| TestLifecycleConfig_RoundTrips | `latest::lifecycle::tests::lifecycle_config_round_trips` | ported (profile/required/30s/60s/restart/5/backoff 1s/32s/2/0.2; `InDelta` → 1e-9) |
| TestLifecycleConfig_ProfileDefaults | `latest::lifecycle::tests::lifecycle_config_profile_defaults` | ported (strict→true, resilient/best-effort/""→false; Go nil-receiver "" row → `is_required(None)` + empty-profile row) |
| TestLifecycleConfig_ExplicitRequiredOverridesProfile | `latest::lifecycle::tests::lifecycle_config_explicit_required_overrides_profile` | ported |
| TestLifecycleConfig_RejectsBadProfile | `latest::lifecycle::tests::lifecycle_config_rejects_bad_profile` | ported (error text contains "profile") |
| TestLifecycleConfig_RejectsBadRestart | `latest::lifecycle::tests::lifecycle_config_rejects_bad_restart` | ported (contains "restart") |
| TestLifecycleConfig_RejectsBadJitter | `latest::lifecycle::tests::lifecycle_config_rejects_bad_jitter` | ported (contains "jitter") |
| TestLifecycleConfig_RejectsOnNonMcpLsp | `latest::lifecycle::tests::lifecycle_config_rejects_on_non_mcp_lsp` | ported (contains "lifecycle") |
| TestCommandsUnmarshal_Map (`types_test.go`) | `types::tests::commands_unmarshal_map` | ported |
| TestCommandsUnmarshal_List | `types::tests::commands_unmarshal_list` | ported |
| TestCommandsUnmarshal_URL | `types::tests::commands_unmarshal_url` | ported (A: Go `Command.DisplayText` not ported to production — local helper mirrors description>instruction>URL>agent, same adaptation as configload's resolve_tests helper) |
| TestThinkingBudget_MarshalUnmarshal_String | `latest::flex::tests::thinking_budget_marshal_unmarshal_string` | ported |
| TestThinkingBudget_MarshalUnmarshal_Integer | `latest::flex::tests::thinking_budget_marshal_unmarshal_integer` | ported |
| TestThinkingBudget_MarshalUnmarshal_NegativeInteger | `latest::flex::tests::thinking_budget_marshal_unmarshal_negative_integer` | ported |
| TestThinkingBudget_MarshalUnmarshal_Zero | `latest::flex::tests::thinking_budget_marshal_unmarshal_zero` | ported |
| TestThinkingBudget_IsDisabled | `latest::flex::tests::thinking_budget_is_disabled` | ported (all 7 rows; Go nil receiver → None) |
| TestThinkingBudget_UnmarshalYAML_InvalidEffort | `latest::flex::tests::thinking_budget_unmarshal_yaml_invalid_effort` | ported (both rows) |
| TestThinkingBudget_UnmarshalYAML_AdaptiveWithEffort | `latest::flex::tests::thinking_budget_unmarshal_yaml_adaptive_with_effort` | ported (all 6 rows) |
| TestThinkingBudget_UnmarshalJSON_InvalidEffort | `latest::flex::tests::thinking_budget_unmarshal_json_invalid_effort` | ported |
| TestThinkingBudget_IsAdaptive | `latest::flex::tests::thinking_budget_is_adaptive` | ported (all 9 rows) |
| TestThinkingBudget_AdaptiveEffort | `latest::flex::tests::thinking_budget_adaptive_effort` | ported (all 9 rows; Go (effort, ok) → Option<String>) |
| TestThinkingBudget_EffortTokens | `latest::flex::tests::thinking_budget_effort_tokens` | ported (all 9 rows; Bedrock table via ruagent_support::effort) |
| TestAgents_UnmarshalYAML_RejectsUnknownFields | `latest::flex::tests::agents_unmarshal_yaml_rejects_unknown_fields` | ported (Go `yaml.Strict()` → `strict::from_slice`; `unknown field "instructions"`) |
| TestAgents_UnmarshalYAML_AcceptsValidConfig | `latest::flex::tests::agents_unmarshal_yaml_accepts_valid_config` | ported |
| TestAgents_UnmarshalYAML_InstructionList | `latest::flex::tests::agents_unmarshal_yaml_instruction_list` | ported (block-scalar trailing \n + "\n\n" join → 3 newlines; marshal emits the joined string) |
| TestAgents_UnmarshalYAML_InstructionListRejectsNonStrings | `latest::flex::tests::agents_unmarshal_yaml_instruction_list_rejects_non_strings` | ported |
| TestRAGStrategyConfig_MarshalUnmarshal_FlattenedParams | `latest::flex::tests::rag_strategy_config_marshal_unmarshal_flattened_params` | ported (params flattened, no "params:" key; `InEpsilon` → 1e-9) |
| TestRAGStrategyConfig_MarshalUnmarshal_WithDatabase | `latest::flex::tests::rag_strategy_config_marshal_unmarshal_with_database` | ported |
| TestRAGStrategyConfig_Unmarshal_Limit | `latest::flex::tests::rag_strategy_config_unmarshal_limit` | ported (all 23 subcases; A: Go's JSON path surfaces the raw `json.RawMessage` token for decimal limits, Rust buffers into serde_yaml::Value so JSON decimals report "a decimal number" — accept/reject parity preserved, 3 rows assert the common prefix) |
| TestLoad_RAGStrategyLimit_OlderVersion | configload `tests/root_parity.rs` | assigned to configload (Load + `legacy.Register` pipeline; mgr-g decision 2026-12-26 — port lands in `crates/configload/tests/root_parity.rs`, ledger row in `docs/port/configload.md`) |
| TestAgents_InstructionListHintsAtNewerVersion | configload `tests/root_parity.rs` | assigned to configload (Load-level version-bump hint; mgr-g decision 2026-12-26 — same destination) |
| TestEvaluatorCredentialsRespectModelsGateway (`evaluators_test.go`) | configload `tests/root_parity.rs` | assigned to configload (root-pkg `RequiredEvaluatorEnvVars`/`CheckRequiredEnvVars`/`MergeAgentHooks` → configload `config::gather`/`config::hooks`; mgr-g decision 2026-12-26, gate `cargo test -p ruagent-configload`) |
| TestEvaluatorHookSchemaEventRestrictions | `tests/schema_test.rs::evaluator_hook_schema_event_restrictions` | ported (all 6 events; evaluator hooks valid only on `tool_guard`; qw-g2 2026-12-26) |
| TestEvaluatorSchemaRejectsInvalidDefinitions | `tests/schema_test.rs::evaluator_schema_rejects_invalid_definitions` | ported + strengthened (3 definitions; deviation 7; qw-g2 2026-12-26) |
| TestGoogleEvaluatorCredentialsMatchGoogleModels | configload `tests/root_parity.rs` | assigned to configload (same root-pkg gather functions; mgr-g decision 2026-12-26) |
| TestGoogleEvaluatorPreflightRejectsBlankKeys | configload `tests/root_parity.rs` | assigned to configload (same; mgr-g decision 2026-12-26) |
| TestToolsetMaxOutputBytesValidation | `latest::validate::tests::toolset_max_output_bytes_validation` | ported (all 7 rows; adapted: Rust derived Toolset decoder does not validate — errors surface from `Toolset::validate`/`validate_decoded`/`Config::validate`) |
| TestToolsetMaxOutputBytesRoundTrip | `latest::flex::tests::toolset_max_output_bytes_round_trip` | ported (3 rows × json/yaml) |
| TestDocumentedEventContracts (`pkg/hooks/events/contracts_test.go`) | `hook_events::tests::documented_event_contracts` | adapted (Go asserts docker-agent's docs table matches `All()`; ruagent has no user-facing hooks doc, so the rendered table is pinned against a golden string transcribed from contracts.go and re-verified by w-config to be contained in docker-agent `docs/configuration/hooks/index.md` (the Go assertion) — same drift protection for name/order/Sequential/CanBlock/FailClosed/Context/Rewrite; pre-existing `lookup_known_and_unknown` pins count=32 + flags) |
| TestParseExamples (`examples_test.go`) | `tests/examples_schema.rs::every_example_parses_against_latest` | partial (all checks over `examples/`: parse, agents non-empty, first-agent description, harness→model, instruction/instruction_file, models provider/model skipping first_available; modelsdev catalog-ref check not portable — config has no store; the Load-level version is tracked in the configload area; root `golang_developer.yaml` keeps the lighter original checks — its `extramax` is a Load-time model composition Go's collectExamples never sees) |
| TestParseExamplesAfterMarshalling | `tests/examples_schema.rs::examples_round_trip_through_yaml` | ported (serde_yaml round-trip equality per example) |
| TestExamplesAgainstLiveModelsDev | — | skipped (live network; Go skips unless `CHECK_MODELS_DEV_LIVE=1`) |
| TestHCLExamplesMatchYAML | `tests/examples_schema.rs::hcl_examples_match_yaml` | adapted (gopher/pirate `.hcl` copied to testdata; compares `latest::parse` results instead of `Load`; `TestParseExamples`/`AfterMarshalling` ports now also read `.hcl` via `hcl::read_source`) |
| TestExampleProvidersCanonical | — | deferred per mgr-g 2026-12-26 (needs `modelsdev.CanonicalProviderID`; ruagent-config has no platform dependency — test-only scope stays clean) |
| TestLoadOpenAPIMaxOutputBytes (`schema_test.go`) | `tests/examples_schema.rs::load_openapi_max_output_bytes` | ported (all 5 rows; Go `Load(..., WithVersions(legacy.Register))` → versioned-pipeline helper + `Config::validate`) |
| TestJsonSchemaRejectsNonPositiveContextWindow | `tests/schema_test.rs::json_schema_rejects_non_positive_context_window` | ported at schema level (all 4 rows; the parse-level adaptation `examples_schema.rs::context_window_non_positive_rejected_via_parse` stays as a complement; qw-g2 2026-12-26) |
| TestJsonSchemaWorksForExamples | `tests/schema_test.rs::json_schema_works_for_examples` | ported (all testdata examples incl. the 3 `.hcl` ones converted via `hcl::to_yaml`, as Go; merge keys resolved via `strict::parse_document` as goccy does) |
| TestJsonSchemaRejectsZeroAgents | `tests/schema_test.rs::json_schema_rejects_zero_agents` | ported (both rows; qw-g2 2026-12-26) |
| TestJsonSchemaRejectsMalformedCapabilities | `tests/schema_test.rs::json_schema_rejects_malformed_capabilities` | ported (all 4 rows; qw-g2 2026-12-26) |
| TestJsonSchemaAcceptsAudioVideoCapabilities | `tests/schema_test.rs::json_schema_accepts_audio_video_capabilities` | ported (qw-g2 2026-12-26) |
| TestJsonSchemaRejectsMalformedOutputCapabilities | `tests/schema_test.rs::json_schema_rejects_malformed_output_capabilities` | ported (qw-g2 2026-12-26) |
| TestJsonSchemaAcceptsOutputCapabilities | `tests/schema_test.rs::json_schema_accepts_output_capabilities` | ported (all 4 rows; qw-g2 2026-12-26) |
| TestJsonSchemaOpenAPIMaxOutputBytes | `tests/schema_test.rs::json_schema_openapi_max_output_bytes` | ported (all 9 rows × inline/named configs; the Load-level counterpart TestLoadOpenAPIMaxOutputBytes stays in examples_schema.rs; qw-g2 2026-12-26) |
| TestSchemaMatchesGoTypes | `tests/schema_test.rs::schema_matches_rust_types` | adapted (source-level serde field extraction instead of Go reflection; 28 entries; deviation 6; qw-g2 2026-12-26) |
| TestHCLBlockRulesCoverSchemaMaps | `tests/schema_test.rs::hcl_block_rules_cover_schema_maps` | ported |
| TestToYAML_Pirate (`hcl/hcl_test.go`) | `hcl::tests::to_yaml_pirate` | ported (all 7 substrings) |
| TestToYAML_LabeledBlocksBecomeKeyedMaps | `hcl::tests::to_yaml_labeled_blocks_become_keyed_maps` | ported (+ 2-model count) |
| TestToYAML_ToolsetLabelBecomesType | `hcl::tests::to_yaml_toolset_label_becomes_type` | ported |
| TestToYAML_PreservesAgentDeclarationOrder | `hcl::tests::to_yaml_preserves_agent_declaration_order` | ported |
| TestToYAML_CommandShortcutOnlySupportedAsBlock | `hcl::tests::to_yaml_command_shortcut_only_supported_as_block` | ported |
| TestToYAML_PermissionsSingleton | `hcl::tests::to_yaml_permissions_singleton` | ported |
| TestToYAML_DuplicateLabeledBlock | `hcl::tests::to_yaml_duplicate_labeled_block` | ported |
| TestToYAML_EscapedInterpolation | `hcl::tests::to_yaml_escaped_interpolation` | adapted (MapSlice type assertion → mapping; deviation 9c) |
| TestLooksLikeHCL | `hcl::tests::looks_like_hcl_cases` | ported (all 7 rows) |
| TestToYAML_ToolPhaseHookBlocksAggregateIntoLists | `hcl::tests::to_yaml_tool_phase_hook_blocks_aggregate_into_lists` | ported |
| TestToYAML_FileFunction (`hcl/hcl_file_test.go`) | `hcl::tests::to_yaml_file_function` | ported |
| TestToYAML_FileFunctionTemplate | `hcl::tests::to_yaml_file_function_template` | ported |
| TestToYAML_FileFunctionTemplateHasNoFunctions | `hcl::tests::to_yaml_file_function_template_has_no_functions` | ported |
| TestToYAML_FileFunctionTemplateDirectives | `hcl::tests::to_yaml_file_function_template_directives` | ported |
| TestToYAML_FileFunctionTemplateMissingVariable | `hcl::tests::to_yaml_file_function_template_missing_variable` | ported |
| TestRenderTemplateRejectsUnknownVars | `hcl::tests::render_template_rejects_unknown_vars` | adapted (cty unknown → `null`; deviation 9e) |
| TestToYAML_FileFunctionTemplateVarsMustBeObject | `hcl::tests::to_yaml_file_function_template_vars_must_be_object` | ported |
| TestToYAML_FileFunctionWithoutVarsKeepsInterpolationLiteral | `hcl::tests::to_yaml_file_function_without_vars_keeps_interpolation_literal` | ported |
| TestToYAML_FileFunctionMissingFile | `hcl::tests::to_yaml_file_function_missing_file` | ported |
| TestToYAML_FileFunctionRejectsTraversal | `hcl::tests::to_yaml_file_function_rejects_traversal` | ported |
| TestToYAML_FileFunctionRejectsSymlinkEscape | `hcl::tests::to_yaml_file_function_rejects_symlink_escape` | ported (`#[cfg(unix)]`; Go skips when symlinks are unsupported) |
| — (edge cases) | `hcl::tests::{to_map_rejects_label_mismatches_and_duplicate_singletons, to_map_converts_values_and_defaults_unknown_blocks, labeled_keyed_map_out_keys_cover_top_level_maps, read_source_converts_only_hcl}`, `hcl::file::tests::is_local_matches_go` | added (label errors, duplicate singleton, parse error prefix, number/object conversion, default rules, source sniffing, `filepath.IsLocal`) |
| TestHandlerRelaysConfiguration (`httprelay_test.go`) | `httprelay::tests::handler_relays_configuration` | ported (GET+HEAD; Content-Length pinned too) |
| TestHandlerRejectsInvalidResponses | `httprelay::tests::handler_rejects_invalid_responses` | ported (empty/oversized/status rows) |
| TestHandlerRefusesRedirects | `httprelay::tests::handler_refuses_redirects` | adapted (deviation 8: caller builder enables following; relay still never hits `/target`) |
| TestHandlerMethodAndOptions | `httprelay::tests::handler_method_and_options` | ported (error texts pinned) |
| — (edge cases) | `httprelay::tests::handler_rejects_invalid_targets` | added (userinfo/ftp/file targets, failing source) |

## Frozen versions audit (v0..v15 vs latest) — w-config

Source: `reports/go-ref-config.tsv` (Go `go test -json` reference run), top-level test names per package.

| Go package | Go tests | Names also in `latest` | Rust coverage |
|---|---|---|---|
| `pkg/config/v0..v8` | 0 | — | `legacy::tests` + configload migration tests |
| `pkg/config/v9` | 3 | 3 | via `latest` rows |
| `pkg/config/v10` | 3 | 3 | via `latest` rows |
| `pkg/config/v11` | 10 | 10 | via `latest` rows |
| `pkg/config/v12` | 42 | 42 | via `latest` rows |
| `pkg/config/v13` | 42 | 42 | via `latest` rows |
| `pkg/config/v14` | 43 | 43 | via `latest` rows |
| `pkg/config/v15` | 48 | 48 | via `latest` rows |
| `pkg/config/latest` | 93 | — | 93/93 rows above |

Every one of the 119 distinct top-level Go test names in `pkg/config/**` and `pkg/hooks/events` has a row in the Tests table (checked by script against the TSV). The real gap is structural, not missing rows: the 191 v9–v15 test functions exercise each frozen package's own typed `Validate`/methods/YAML codecs, while the Rust port keeps frozen versions as key-checked YAML documents migrated to `latest` (see `legacy/mod.rs` and docs/port/configload.md). Those tests have no per-version Rust target; their behavior is asserted once, on `latest`. A config that a frozen version's `Validate` accepts but `latest::Config::validate` rejects (or vice versa) would not be caught — no such divergence is known, and porting typed v9–v15 schemas would be a redesign, so it stays a documented deviation.

Inventory check (w-config): every exported and unexported Go func/type/const in `latest`, `types`, `hooks/events`, `hcl`, `httprelay` was matched by name against `crates/config/src` (scripted, snake_case + acronym aliases); the only unmatched names are Go-idiom helpers folded into serde impls (`InstructionFiles.unmarshal`, `nonEmptyInstructionFiles`, `skillsFormatError`, `buildFlattenedMap`, `unmarshalDatabaseConfig/ChunkingConfig`, `HookDefinitions/HookMatcherConfigs.unmarshal`), `Clone` (derived), `Bool` (`Some(..)`), `CloneThroughJSON` (replaced by document migration) and `httprelay.Option` (→ `RelayOption`). Frozen upgraders with real logic (v1, v2, v4, v7) are covered: v1/v2/v7 by `legacy::upgrade_*`, v4's agent-order rebuild by the order-preserving YAML mapping. A key-table scan found no field that an intermediate version drops and a later version re-adds (only `agents.name`, which is always rebuilt from the map key), so keeping removed fields in the document until the final lenient decode cannot resurrect values Go's JSON clone would drop.

## Migrated logic vs intentionally left out (w-config)

Migrated (production code): `latest` schema + validation + flexible YAML/JSON forms; frozen v0–v15 as key-checked documents with Go's migrations; `strict` unknown-key rejection; `types`; `hooks/events` contracts; `hcl` converter (labeled-block rules, `file()` with templates and directory confinement, content sniffing, YAML emission) and its loader wiring in configload (file/URL/OCI sources, OCI packaging); `httprelay` (method gate, trusted-target check, no-redirect client, size cap, generic 502 facade, header allow-list).

Intentionally left out:
- Typed per-version schemas for v9–v15 (see the frozen-versions audit): behavior is asserted once on `latest`.
- `TestExampleProvidersCanonical` / live models.dev check: need `modelsdev` from `ruagent-platform`, which this schema crate must not depend on.
- HCL wiring for `cmd/root/resume_instance.go`: that command's loader is not ported in the cli crate.
- Test policy from 2026 coordinator direction: new tests cover core paths only (wire formats, security confinement, error facades); existing per-case ports are kept until the user confirms pruning.

Totals: 171 Go tests ported/adapted (`latest/*` ×126 as listed above, `pkg/config/types` ×3, `pkg/hooks/events` ×1, `pkg/config/httprelay` ×4, `pkg/config/hcl` ×21, `examples_test.go` ×3, `schema_test.go` ×11, `evaluators_test.go` ×2). Deferred per mgr-g 2026-12-26: `examples_test.go` ×1 (canonical-providers), `examples_test.go` ×1 skipped (live models.dev, same as Go default). `pkg/config/legacy` has no Go tests; `legacy::tests` (10) pins the document-based port and the Go migration/versions tests are tracked in the configload area. Config-root schema tests (`types_test`, `hooks_yaml_test`, `evaluators_test`, `lifecycle_test`) are tracked in this ledger per mgr-g 2026-12-26 assignment; `hooks_yaml_test.go`'s `TestMergeHooksIncludesEveryEvent` targets root-pkg `MergeHooks` (ported as configload `merge_hooks`) and is tracked as adapted in the configload ledger. Resolution of the remaining cross-crate tests (mgr-g decisions 2026-12-26): `types_test.go` ×2 Load-level tests and `evaluators_test.go` ×3 root-pkg gather tests port into `crates/configload/tests/root_parity.rs` (ledger in `docs/port/configload.md`); the `schema_test.go` ×9 schema-level tests and `evaluators_test.go` ×2 JSON-schema tests ported into `crates/config/tests/schema_test.rs` on 2026-12-26 (`agent-schema.json` copied unchanged to the repo root, `jsonschema` 0.33 dev-dep — deviations 5–7).