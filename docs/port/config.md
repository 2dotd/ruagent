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

Totals (in progress): 36 Go tests ported/adapted (`latest/validate_test.go` ×21, `latest/evaluators_test.go` ×9, `latest/hooks_test.go` ×6). Remaining: hooks flexible forms, budgets, cost, RAG, model-config, routing, stream-idle-timeout, max_output_bytes, hcl, httprelay, hook_events, legacy, examples-schema mapping.