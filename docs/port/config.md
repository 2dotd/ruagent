# `crates/config` (`ruagent-config`)

Owner: `qw-g4` (parity audit). Ports docker-agent `pkg/config` (versioned schemas `v0..latest`, `latest` = v16), `pkg/config/hcl`, `pkg/config/httprelay`, and `pkg/hooks/events`.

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
| `pkg/config/hcl` | (pending audit) |
| `pkg/config/httprelay` | (pending audit) |
| examples/schema round-trips | `tests/examples_schema.rs` |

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
| TestToolsetMaxOutputBytesValidation | `latest::validate::tests::toolset_max_output_bytes_validation` | ported (all 7 rows; adapted: Rust derived Toolset decoder does not validate — errors surface from `Toolset::validate`/`validate_decoded`/`Config::validate`) |
| TestToolsetMaxOutputBytesRoundTrip | `latest::flex::tests::toolset_max_output_bytes_round_trip` | ported (3 rows × json/yaml) |

Totals (in progress): 93 Go tests ported/adapted (`latest/validate_test.go` ×21, `latest/evaluators_test.go` ×9, `latest/hooks_test.go` ×6, `latest/hooks_flexible_test.go` ×4, `latest/budget_test.go` ×9, `latest/cost_test.go` ×3, `latest/rag_test.go` ×6, `latest/capabilities_test.go` ×6, `latest/output_capabilities_test.go` ×7, `latest/description_test.go` ×1, `latest/context_size_test.go` ×5, `latest/context_window_test.go` ×1, `latest/stream_idle_timeout_test.go` ×4, `latest/routing_test.go` ×3, `latest/redact_secrets_test.go` ×2, `latest/unload_test.go` ×1, `latest/auto_injected_identity_test.go` ×1, `latest/expand_env_test.go` ×1, `latest/lifecycle_test.go` ×1, `latest/openapi_output_test.go` ×2). Remaining: `pkg/config/hcl` (21), `pkg/config/httprelay` (4), `pkg/hooks/events` (1), legacy, examples-schema mapping.