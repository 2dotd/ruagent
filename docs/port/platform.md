LOGIC: 720/720 = 100% (727 Go funcs; N/A by design: 6 js/wasm-only funcs and 1 test-only seam, see `## Function audit`)

# Port: `crates/platform` — ru-platform-b modules

Owner: ru-platform-b. Covers the modules that were commented out in
`crates/platform/src/lib.rs`: `useragent`, `cache`, `upstream`, `attachment`,
`promptattach`, `hubauth`, `telemetry`, `desktop` (and `js`/`harness` only if
feasible). Sources (docker-agent, read-only): `pkg/<name>` → same-named Rust
module.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/useragent` (`useragent.go`) | `useragent` | done |
| `pkg/cache` (`cache.go`, `lock_unix.go`, `lock_windows.go`) | `cache` | done |
| `pkg/upstream` (`headers.go`) | `upstream` | done |
| `pkg/attachment` (`attachment.go`, `redact.go`) | `attachment` | done |
| `pkg/promptattach` (`promptattach.go`) | `promptattach` | done; Go stdlib `mime` parse/format hand-ported in `mediatype.rs` |
| `pkg/chatgpt` (`chatgpt.go`, `token.go`, `login.go`, `lock*.go`) | `chatgpt` | done — production + all test files ported (`login_test.go` 23/23, `chatgpt_test.go` 25/25, `lock_process_test.go` 1/1); ledger below |
| `pkg/hubauth` | `hubauth` | done (slices 1/2a/2b) — see [hubauth.md](hubauth.md) |
| `pkg/telemetry` | `telemetry` | slices 1-3 done (`types.go`/`utils.go`/`context.go` + the `Record*` bookkeeping from `events.go`; slice 2: `client.go` → `client.rs`, `global.go` → `global.rs`; slice 3: `events.go` → `events.rs` (track machinery), `http.go` → `http.rs` (create/send)); `genai/` ported (kr-5, see `### telemetry/genai` below); `mcp/` ported (qw-f2, `telemetry::mcp`) |
| `pkg/js` (`expand.go`, `expand_off.go`, `braces.go`) | `js::{Evaluator, Expander, expand_map_func}` | done: command evaluator (`args`, tool bindings) plus the `NewJsExpander` template expander (`Expand`/`ExpandMap`/`ExpandCommands`, lazy `env` dynamic object) and `ExpandMapFunc`; `--no-default-features` gives the engine-free `expand_off.go` behaviour |
| `pkg/desktop` | `desktop` | ported (kr-5) — see `### desktop` below |
| `pkg/environment/expand.go` (+ `pkg/path` subset: `NormalizeEnvRefs`, `ExpandHomeDir`, `ValidatePathInDirectory`) | `environment::{expand, path_util}` | done; `normalize_env_refs`/`expand_home_dir` re-exported from `ruagent_support::path` (DEDUPE 2026-12-26) |
| `pkg/evaluator` (`evaluator.go`, `terminal.go`, `usage.go`) | `evaluator` | done (core only; `pkg/evaluator/provider` NOT ported — see the evaluator ledger below) |

## Tests

| Module | Tests | Notes |
|---|---|---|
| `useragent` | 8 | Go `TestSetIdentity` + desktop-seam/override/replace edges; global provider state under `crate::test_lock`; slice 2 adds the `desktop.GetUUID` provider seam (`desktop_uuid_defaults_empty_and_provider_wins`) for telemetry's `new_client` |
| `cache` | 24 | All 16 Go `cache_test.go` tests 1:1 (subtests of `storeMakesSiblingEntriesVisible` split into two) + 5 edge tests (empty file, JSON null/bad shapes, deleted file, trim-before-lower, sibling-key preservation); threads for the concurrency tests; no global state touched, so no `test_lock` needed |
| `upstream` | 18 | All 11 Go `headers_test.go` test funcs 1:1 (redirect-behavior matrix driven by a local `drive_redirects` helper — reqwest follows redirects internally so per-hop header forwarding is tested by resolving on redirect and comparing what the mock saw) + 7 edge tests (bracket-notation rewrite, expander edge cases, origin normalization incl. IPv4-mapped IPv6 + default ports, downgrade guard, invalid header skip, custom resolver per-request invocation); wiremock for HTTP; no global state, no `test_lock` |
| `environment::expand` | 8 | Go `refs_test.go` `TestRefs` (1 func / 7 subcases) → `refs_cases` (same 7 rows); Go `env_files_test.go` `TestExpandAll`, `TestExpandAll_Error`, `TestExpandAll_EmptyValue`, `TestExpand_JSEnvRefAlias` (4 funcs) → `expand_all_os_env`, `expand_all_error`, `expand_all_empty_value`, `expand_js_env_ref_alias`; extra: `os_expand_edge_cases` (stdlib `os.Expand`/`getShellName` rows: lone `$`, `${}`, unterminated `${`, special vars `$1 $@ ${*}`, UTF-8), `normalize_refs`, `to_values_sorted` (Go has no `ToValues` test) |
| `environment::path_util` | 3 | `validate_path` covers the Go `pkg/path/path_test.go` rows through the local `PathBuf`-returning copy (full 1:1 parity lives in `ruagent_support::path::tests`, audited in `tools.md`); `validate_path_rooted_without_volume_joins_like_go` (Windows-only, Go `filepath.Join` semantics for rooted volume-less paths); `expand_home_passthrough` smoke for the re-export |
| `attachment` | 20 | All 13 Go test funcs 1:1 with every table subcase kept — `decide_test.go` (2): TestDecide (8 cases) → `decide`, TestDecideExplicitTextIgnoresBinaryMIMECapabilities (4 MIMEs) → `decide_explicit_text_ignores_binary_mime_capabilities`; `envelope_test.go` (8): → `txt_envelope_body_cannot_close_the_envelope`, `txt_envelope_no_delimiter_survives_in_the_body` (14 variants), `txt_envelope_nested_delimiters_leave_no_residue`, `txt_envelope_unrelated_markup_is_preserved` (6 fragments), `txt_envelope_prefix_extending_tag_is_defused`, `txt_envelope_shape`, `txt_envelope_distinct_documents_get_distinct_tags`, `txt_envelope_empty_body`; `redact_test.go` (3): TestRedactPayloads (6 cases + invalid) → `redact_payloads`, TestRedactRequest → `redact_request`, TestRedactPayloadsRegistered (8 cases) → `redact_payloads_registered`. Plus 7 edge tests: `slugify_cases`, `defuse_delimiters_scope_and_stability`, `redact_envelope_cases`, `redact_string_data_uri_cases`, `mentions_and_redacts_arguments`, `redact_payloads_decodes_first_value_only`, `with_plain_text_marks_context_only`. JSON assertions compare parsed `Value`s (testify `JSONEq` semantics); the two tests that MUTATE the global redaction registry hold `crate::test_lock` |
| `promptattach` | 6 | All 3 Go `promptattach_test.go` test funcs 1:1 with every table subcase kept — TestDecodeDataURI (9 cases) → `decode_data_uri_cases`; TestDecodeDataURIRejects (9 cases; errors must never quote the URI) → `decode_data_uri_rejects`; TestDocumentErrorCategories (4 cases) → `document_error_categories`. Plus 3 tests pinning the hand-rolled `mime` port (Go stdlib owns mime's own tests; semantics verified against Go 1.24 directly via a probe): `parse_media_type_cases` (16 rows), `parse_media_type_rejects` (6 rows), `format_media_type_cases` (10 rows). No global state touched, so no `test_lock` needed |
| `evaluator` | 4 | All 3 Go `evaluator/usage_test.go` tests 1:1 + 1 bonus (no Go test for `terminal.go`/`ProbabilitySumWithin`); full-name ledger below. `evaluator/provider`'s 52 Go tests are BLOCKED — production not ported |
| `js` command evaluator | 4 default-feature + 1 engine-free | Go `eval_test.go` `TestEvaluate` ported 1:1 with all 14 rows; extras pin `args` array expressions, optional-null tool argument filtering, Goja argument conversion/header-name collisions, and the `--no-default-features` no-op evaluator |
| `chatgpt` | 82 | Port of `pkg/chatgpt` (claims/store/token/lock/browser/error/login). Full-name ledger for `chatgpt_test.go` (25 funcs — ALL ported) below; `login_test.go` funcs are covered by the 35 `login::tests` (login.rs port); `lock_process_test.go` covered by `lock::tests::credential_file_lock_across_processes` |
| `telemetry` | 34 | slices 1-3: both Go `sanitize_test.go` test funcs 1:1 (`TestSanitizeLogValue` + `TestSanitizeLogArgs`' 8 subtests) + `telemetry_test.go` ports `TestClientContext`, `TestGetTelemetryEnabled`, `TestGetTelemetryEnabledFromEnv`, `TestNewClient` (full, slice 2), `TestGlobalTelemetryFunctions` (slice 2), `TestSessionTracking` (HTTP half), `TestAllEventTypes`, `TestTrackSkipsHTTP`, `TestHTTPRequestVerification`, `TestCreateEventTelemetryTags`, `TestTelemetryTagsIncludedInRequest`, `TestNon2xxHTTPResponseHandling` (slice 3) + 12 bonus/edge tests; the env-mutating + global-state tests hold `crate::test_lock`; full-name ledger below |

### Tests: `evaluator` ledger

Core `pkg/evaluator` → `crates/platform/src/evaluator` (audited 2026-12-26,
qw-g4): 3/3 Go tests ported, 3/3 passing; Go has 55 evaluator tests total,
the other 52 live in `pkg/evaluator/provider`, whose production code was
never ported (see Deviations).

| Go test | Rust test | Status |
|---|---|---|
| `TestUsageObserverContext` | `evaluator::tests::usage_observer_context` | ported |
| `TestUsageObserverCopiesValues` | `evaluator::tests::usage_observer_copies_values` | ported |
| `TestResultCostJSON` | `evaluator::tests::result_cost_json` | ported |
| (no Go test) | `evaluator::tests::terminal_errors_are_detected_through_context` | bonus — `is_terminal` through `anyhow` context chain + `probability_sum_within` boundary rows |

`pkg/evaluator/provider` (52 tests, most `httptest`-driven) — BLOCKED on
unported production; kept here as full-name rows so a future port has an
exact checklist:

| Go test (`pkg/evaluator/provider`) | File | Status |
|---|---|---|
| `TestNewDefaults` | `provider_test.go` | blocked |
| `TestNewCustomSettings` | `provider_test.go` | blocked |
| `TestNewRejectsInvalidConfig` | `provider_test.go` | blocked |
| `TestNewRejectsInvalidBaseURL` | `provider_test.go` | blocked |
| `TestNewRejectsMissingEnvironment` | `provider_test.go` | blocked |
| `TestEvaluateMissingKey` | `provider_test.go` | blocked |
| `TestEvaluateCanceledBeforeLookup` | `provider_test.go` | blocked |
| `TestEvaluateTimeoutIncludesKeyLookup` | `provider_test.go` | blocked |
| `TestEvaluateRejectsInvalidState` | `provider_test.go` | blocked |
| `TestEvaluatePrimitives` | `typesafe_test.go` | blocked |
| `TestEvaluateRejectsInvalidAnswers` | `typesafe_test.go` | blocked |
| `TestEvaluateInvalidResponses` | `typesafe_test.go` | blocked |
| `TestScoreAllowsBoundaryRounding` | `typesafe_test.go` | blocked |
| `TestEvaluateTruncatedResponse` | `typesafe_test.go` | blocked |
| `TestEvaluateHTTPFailures` | `typesafe_test.go` | blocked |
| `TestEvaluateDoesNotFollowRedirects` | `typesafe_test.go` | blocked |
| `TestEvaluateCancellationAndTimeout` | `typesafe_test.go` | blocked |
| `TestEvaluateConcurrentRequestCredentials` | `typesafe_test.go` | blocked |
| `TestNewSnapshotsCriteria` | `typesafe_test.go` | blocked |
| `TestEvaluateTransportErrorRedaction` | `typesafe_test.go` | blocked |
| `TestOpenAIPrimitives` | `openai_test.go` | blocked |
| `TestOpenAIRejectsInvalidAnswers` | `openai_test.go` | blocked |
| `TestOpenAIEndpointAndPricing` | `openai_test.go` | blocked |
| `TestNewExactEndpoint` | `endpoint_test.go` | blocked |
| `TestNewRejectsInvalidEndpoint` | `endpoint_test.go` | blocked |
| `TestEvaluateLayaEndpoint` | `endpoint_test.go` | blocked |
| `TestEvaluateExactEndpointFailures` | `endpoint_test.go` | blocked |
| `TestEvaluateGateway` | `gateway_test.go` | blocked |
| `TestGatewayAuthRetry` | `gateway_test.go` | blocked |
| `TestGatewayBypass` | `gateway_test.go` | blocked |
| `TestGatewayTrustAndValidation` | `gateway_test.go` | blocked |
| `TestGatewayExactEndpoint` | `gateway_test.go` | blocked |
| `TestGatewayFailureNeverCallsUpstream` | `gateway_test.go` | blocked |
| `TestGatewayPreservesEvidenceOnAuthRetry` | `gateway_test.go` | blocked |
| `TestGatewayEscapedPrefixes` | `gateway_test.go` | blocked |
| `TestGoogleRequestShape` | `google_test.go` | blocked |
| `TestGoogleCredentials` | `google_test.go` | blocked |
| `TestGoogleTokenSourceUsesBearer` | `google_test.go` | blocked |
| `TestGoogleDocumentedAnswers` | `google_test.go` | blocked |
| `TestGoogleRejectsInvalidResponses` | `google_test.go` | blocked |
| `TestGoogleDoesNotFollowRedirects` | `google_test.go` | blocked |
| `TestGoogleEndpointAndPricing` | `google_test.go` | blocked |
| `TestReportedGoogleUsage` | `google_test.go` | blocked |
| `TestEvaluateUsagePresence` | `usage_test.go` | blocked |
| `TestEstimateCost` | `usage_test.go` | blocked |
| `TestEvaluateObservesFailureUsage` | `usage_test.go` | blocked |
| `TestEvaluateConcurrentObservers` | `usage_test.go` | blocked |
| `TestNewSnapshotsCost` | `usage_test.go` | blocked |
| `TestEvaluateResolvedPricing` | `usage_test.go` | blocked |
| `TestEvaluateObservesOnlyAttemptedRequests` | `usage_test.go` | blocked |
| `TestReportedOpenAIUsage` | `usage_test.go` | blocked |
| `TestTempHomeIsolation` | `main_test.go` | blocked |

### Tests: `chatgpt` ledger (`chatgpt_test.go`, 25 funcs)

Core `pkg/chatgpt/chatgpt_test.go` → `crates/platform/src/chatgpt` (batch
ports by team D, qw-d2). Go `httptest.NewServer` → `test_support::
IssuerServer`; Go `useTempCredentials`/`writeCredentials` →
`test_support::TempCreds` (holds `crate::test_lock` like Go's sequential
`go test`); Go `saveWithFileLockForTests` → `test_support::
save_with_file_lock_for_tests`.

| Go test | Rust test | Status |
|---|---|---|
| `TestParseClaims` | `chatgpt::claims::tests::parse_claims_extracts_openai_metadata` + `malformed_inputs_yield_zero_claims` | ported |
| `TestAccountIDFromToken` | `chatgpt::claims::tests::account_id_extracted_from_access_token` | ported |
| `TestCredentialsStoreRoundTrip` | `chatgpt::store::tests::credentials_store_round_trip` | ported (batch 1) |
| `TestLoadCorruptFile` | `chatgpt::store::tests::load_corrupt_file` | ported (batch 1) |
| `TestCredentialStorageUnavailableUnderTestsWithoutOverride` | `chatgpt::store::tests::credential_storage_unavailable_under_tests_without_override` | ported (batch 1) |
| `TestAccessToken_ValidTokenIsReturnedWithoutRefresh` | `chatgpt::token::tests::access_token_valid_token_is_returned_without_refresh` | ported (batch 1) |
| `TestAccessToken_NotLoggedIn` | `chatgpt::token::tests::access_token_not_logged_in` | ported (batch 1) |
| `TestAccessToken_RefreshesExpiredToken` | `chatgpt::token::tests::access_token_refreshes_expired_token` | ported (batch 2) |
| `TestAccessToken_RefreshRejectedSuggestsSigningInAgain` | `chatgpt::token::tests::access_token_refresh_rejected_suggests_signing_in_again` | ported (batch 2) |
| `TestAccessToken_ExpiredWithoutRefreshToken` | `chatgpt::token::tests::access_token_expired_without_refresh_token` | ported (batch 2) |
| `TestExpiryFromToken` | `chatgpt::token::tests::expiry_from_token_prefers_expires_in` | ported |
| `TestCredentialsExpired` | `chatgpt::store::tests::credentials_expired_rules` | ported |
| `TestRefreshDoesNotReplaceNewLogin` | `chatgpt::token::tests::refresh_does_not_replace_new_login` (sync seam hook mirrors `save`'s atomic 0600 write under the cross-process file lock; the async `save` cannot be awaited from `Fn()`) | ported (batch 2) |
| `TestAcquireStoreFileLock_PlatformBehavior` | `chatgpt::lock::tests::second_acquire_blocks_until_first_released`, `cancelled_context_returns_cancelled`, `noop_mode_creates_no_sentinel_and_honours_cancel`, `unsupported_mode_fails_closed`, `platform_defaults_are_consistent` (js/wasm branches N/A — crate is native-only) | ported |
| `TestHasCredentialsFile` | `chatgpt::store::tests::has_credentials_file_rules` (no-override phase under `crate::test_lock`, then `TempCreds::with_guard`) | ported (batch 2) |
| `TestLogoutContext_RemovesCorruptFile` | `chatgpt::store::tests::logout_context_removes_corrupt_file` | ported (batch 3) |
| `TestLogoutContext_PreCanceledLeavesCredentialsIntact` | `chatgpt::store::tests::logout_context_pre_canceled_leaves_credentials_intact` | ported (batch 3) |
| `TestLogoutContext_CancelsWhileRefreshHoldsStoreLock` | `chatgpt::store::tests::logout_context_cancels_while_refresh_holds_store_lock` (Go channels/goroutines → `tokio::spawn` + `test_support::Gate`; `Context::clone` shared so the test cancels after the logout task is spawned) | ported (batch 3) |
| `TestLogoutContext_SerializedAfterRefreshPreventsResurrection` | `chatgpt::store::tests::logout_context_serialized_after_refresh_prevents_resurrection` | ported (batch 3) |
| `TestAccessToken_CrossProcessUnlinkDuringRefreshDoesNotResurrect` | `chatgpt::token::tests::access_token_cross_process_unlink_during_refresh_does_not_resurrect` (Go `removeCredentialsFile(ctx, nil)` → `store::remove_credentials_file(Some(ctx), None)`) | ported (batch 3) |
| `TestAccessToken_CrossProcessReplacementDuringRefreshDoesNotClobber` | `chatgpt::token::tests::access_token_cross_process_replacement_during_refresh_does_not_clobber` | ported (batch 4) |
| `TestLogoutIfMatchesContext_GuardsAgainstStaleConfirmationAndAllowsSameAccountRefresh` | `chatgpt::store::tests::logout_if_matches_rejects_replacement_account`, `logout_if_matches_corrupt_confirmation_rules`, `logout_if_matches_rejects_stale_same_account_relogin`, `logout_if_matches_legacy_change_requires_fresh_confirmation`, `logout_if_matches_allows_same_account_refresh`, `logout_if_matches_email_fallback_and_enrichment`, `logout_if_matches_cancels_while_file_lock_held_externally`, `logout_if_matches_unreadable_paths_fail_closed` (unix-only like Go's `GOOS != "windows"` branch; root skips the chmod-000 case), `logout_if_matches_cancel_after_generation_write` — one Rust test per Go subtest; `fingerprint_matches_rules` additionally covers the `matches` rules, commit-side CAS covered by `chatgpt::login::tests::cas_*` | ported (batch 4) |
| `TestAccessToken_CallerCancelAfterExchangeStillPersistsRotatedRefreshToken` | `chatgpt::token::tests::access_token_caller_cancel_after_exchange_still_persists_rotated_refresh_token` (Go `onBeforePersistRefresh` hook cancels the caller ctx; Rust persists via `ctx.without_cancel()`) | ported (batch 4) |
| `TestLogoutRestoresGenerationWhenRemovalFails` | `chatgpt::store::tests::logout_restores_generation_when_removal_fails` (non-empty directory at the credentials path makes unlink fail) | ported (batch 4) |
| `TestRefreshedLoginGenerationAllowsPreviouslyUnknownIdentity` | `chatgpt::store::tests::fingerprint_matches_rules` | ported |

`lock_process_test.go` (separate Go file, batch 5):

| Go test | Rust test | Status |
|---|---|---|
| `TestCredentialFileLockAcrossProcesses` | `chatgpt::lock::tests::credential_file_lock_across_processes` (Go `os.Executable` + `-test.run` self-re-exec → `std::env::current_exe` + test-filter arg with `--nocapture` — libtest captures `println!` by default; Go's "locked" handshake line is scanned past libtest's `\nrunning 1 test` banner; Go `DOCKER_AGENT_TEST_CREDENTIAL_LOCK_PATH` → `RUAGENT_TEST_CREDENTIAL_LOCK_PATH`; Go `context.DeadlineExceeded` vs `context.Canceled` both map to Rust's cancelled sentinel) | ported (batch 5) |

### Tests: `telemetry` ledger (slices 1-3)

Core `pkg/telemetry` slices 1-3 → `crates/platform/src/telemetry` (audited
2026-12-27, qw-d3): slice 1 — `types.go`, `utils.go`, `context.go`, plus
the `Client.Record*` bookkeeping from `events.go` (context.go hard-depends
on it); slice 2 — `client.go` (→ `client.rs`: `TelemetryLogger` +
`new_client`) and `global.go` (→ `global.rs`: the process-wide
convenience layer); slice 3 — `events.go` (→ `events.rs`: `Track`/
`TrackSynchronous`/`track`) and `http.go` (→ `http.rs`: `createEvent`/
`printEvent`/`sendEvent`/`performHTTPRequest`). `genai/`, `mcp/` still
defer.

Gate: `cargo test -p ruagent-platform` (402 passing; the count includes
other modules' post-rebase tests — telemetry contributes 34) and
`cargo clippy -p ruagent-platform --all-targets -- -D warnings` (clean),
run in worktree `.wt/qw-d3`. No test sends network traffic: the
client-building tests are disabled (`telemetry_enabled()` is false under
`cargo test`), and slice 3's HTTP tests stand up `wiremock` capture
servers (dev-dependency) and point the client endpoints at them.

All 2 Go test funcs in `pkg/telemetry/sanitize_test.go`: **ported 1:1**
(`TestSanitizeLogArgs`' 8 subtests):

| Go test | Rust test | Status |
|---|---|---|
| `TestSanitizeLogValue` | `telemetry::utils::tests::sanitize_log_value_cases` | ported (7 cases inline) |
| `TestSanitizeLogArgs/"nil args returned unchanged"` | `telemetry::utils::tests::sanitize_log_args_nil_unchanged` | ported (nil≡empty `Vec` — promptattach precedent) |
| `TestSanitizeLogArgs/"empty slice returned unchanged"` | `telemetry::utils::tests::sanitize_log_args_empty_unchanged` | ported |
| `TestSanitizeLogArgs/"plain string values are sanitized"` | `telemetry::utils::tests::sanitize_log_args_plain_strings` | ported |
| `TestSanitizeLogArgs/"numeric and bool values pass through unchanged (preserve log typing)"` | `telemetry::utils::tests::sanitize_log_args_numeric_and_bool_passthrough` | ported |
| `TestSanitizeLogArgs/"named string types (EventType) are sanitized via default branch"` | `telemetry::utils::tests::sanitize_log_args_named_string_types` | ported (serde renders `EventType` to `Value::String` before the fn — the string branch covers it; see Deviations) |
| `TestSanitizeLogArgs/"error values are sanitized via default branch"` | `telemetry::utils::tests::sanitize_log_args_errors` | ported (same collapse) |
| `TestSanitizeLogArgs/"fmt.Stringer values with newlines are sanitized via default branch"` | `telemetry::utils::tests::sanitize_log_args_stringer_with_newlines` | ported (same collapse) |
| `TestSanitizeLogArgs/"mixed args: strings sanitized, numerics unchanged, named types sanitized"` | `telemetry::utils::tests::sanitize_log_args_mixed` | ported |

Bonus early ports — `telemetry_test.go` tests that exercise slice-1 files:

| Go test | Rust test | Status |
|---|---|---|
| `TestClientContext` (telemetry_test.go:158) | `telemetry::context::tests::client_context_round_trip` | ported (`assert.Same` → `Arc::ptr_eq`; + child/without_cancel propagation) |
| `TestGetTelemetryEnabled` (:167) | `telemetry::utils::tests::telemetry_enabled_is_disabled_under_test` | ported (`cfg(test)` bypass stands in for `flag.Lookup("test.v")`; holds `crate::test_lock`) |
| `TestGetTelemetryEnabledFromEnv` (:177) | `telemetry::utils::tests::telemetry_enabled_from_env_rows` | ported (holds `crate::test_lock`) |
| `TestSessionTracking` (:119, partial — bookkeeping) | `telemetry::types::tests::session_tracking_bookkeeping` | partial — the HTTP-capture half ports in slice 3 (`session_tracking_http`) |

Slice 2 ports — `telemetry_test.go` tests covering `client.go`/`global.go`:

| Go test | Rust test | Status |
|---|---|---|
| `TestNewClient` (:100, full) | `telemetry::client::tests::test_new_client` | ported — replaces slice 1's partial (`disabled_client_record_paths_do_not_panic`, deleted); disabled client via `new_client`, the `track` seam was still a stub then (slice 3 replaced it; panic check unaffected: Go's disabled client likewise does nothing observable); keeps slice 1's bonus bookkeeping assertions |
| `TestGlobalTelemetryFunctions` (:429) | `telemetry::global::tests::test_global_telemetry_functions` | ported — Go's `t.Parallel()` + unsynchronized global reset is a race in Go too; the port serializes under `crate::test_lock` with a `GlobalsGuard` save/reset/restore helper mirroring Go's defer block (incl. the `sync.Once{}` reset-to-fresh) |

Slice-2 bonus (no Go test; pins slice-2 behaviour):

| Rust test | Pins |
|---|---|
| `telemetry::client::tests::telemetry_logger_prefixes_and_sanitizes` | `TelemetryLogger` stamps `[Telemetry]`, sanitizes msg + every arg before the sink (client.go:69-86; Go has no direct wrapper test — `sanitize_test.go` covers the helpers) |
| `telemetry::global::tests::set_global_telemetry_version_updates_initialized_client` | `SetGlobalTelemetryVersion` updates an initialized client's version (global.go:65-67 — untested branch in Go) |
| `telemetry::global::tests::track_command_error_without_error_is_no_op` | `TrackCommandError` returns before init when err is nil (global.go:27-29): Once stays unfired, no client |
| `useragent::tests::desktop_uuid_defaults_empty_and_provider_wins` | `desktop.GetUUID` seam: provider wins, default `""` (Go when Desktop is down) |

Slice-1 bonus (no Go test; pins slice-1 behaviour):

| Rust test | Pins |
|---|---|
| `telemetry::types::tests::record_error_guards` | `RecordError` session_ended/empty-id guards (events.go:80) |
| `telemetry::types::tests::session_end_event_fields_follow_go` | end-event wire shape + the zero `cost`/`error_count` Go quirk + hardcoded `Action: "end"` |
| `telemetry::types::tests::payload_omitempty_matches_go_tags` | omitempty/skip translation; `SessionEndEvent.error` has no omitempty |
| `telemetry::types::tests::client_default_is_zero_value` | `Client::default()` ≡ Go's `new(Client)` |
| `telemetry::utils::tests::struct_to_map_round_trip` | `structToMap` round-trip + omitempty (Go exercises it through Track — slice 2) |
| `telemetry::utils::tests::system_info_shape` | `getSystemInfo` shape (os_version `""`, LANG fallback, GOOS naming) |
| `telemetry::context::tests::record_helpers_without_client_are_no_ops` | context.go nil-client guards |
| `telemetry::context::tests::record_helpers_delegate_to_client` | context helpers → client bookkeeping through the seam |
| `telemetry::context::tests::record_session_start_wrapper_preserves_go_wiring` | Go's `(sessionID, agentName)` arg-swap quirk (see Deviations) |

Slice 3 ports — `telemetry_test.go` tests covering `events.go`/`http.go`:

| Go test | Rust test | Status |
|---|---|---|
| `TestSessionTracking` (:119, HTTP-capture half) | `telemetry::events::tests::session_tracking_http` | ported — completes slice 1's partial; Go's `MockHTTPClient` → wiremock capture server, `require.Eventually` → `drain_telemetry_sends` barrier (see Deviations) |
| `TestAllEventTypes` (:208) | `telemetry::events::tests::test_all_event_types` | ported — Go's `t.Run` subtests inlined; the full-URL assertion becomes a path assertion (wiremock records origin-form requests without the dial authority) |
| `TestTrackSkipsHTTP` (:526) | `telemetry::events::tests::test_track_skips_http` | ported — Go's `synctest.Wait()` → `drain_telemetry_sends`; the fake endpoint stays fake in spirit, pointed at a wiremock server so a hypothetical leak lands on localhost |
| `TestHTTPRequestVerification` (:458) | `telemetry::http::tests::test_http_request_verification` | ported — Go's per-subtest mock reset → a fresh wiremock server per test (recording is per-server); fake-URL assertion → path assertion |
| `TestCreateEventTelemetryTags` (:561) | `telemetry::http::tests::test_create_event_telemetry_tags` | ported — 9 subtests inline; Go's per-subtest `t.Setenv` → sequential `EnvGuard` blocks under `crate::test_lock` |
| `TestTelemetryTagsIncludedInRequest` (:664) | `telemetry::http::tests::test_telemetry_tags_included_in_request` | ported — Go's `synctest.Test` + `require.Len(bodies, 1)` → track once + drain; body parsed as `serde_json::Value` (`EventPayload` is Serialize-only) |
| `TestNon2xxHTTPResponseHandling` (:689) | `telemetry::http::tests::test_non_2xx_http_response_handling` | ported — Go flips the mock response mid-test (`SetResponse`); wiremock mocks are static per mount, so one server mounts `/500` + `/404` and the client endpoint is reassigned between tracks |

Still deferred:

| Item | Status |
|---|---|
| `TestMain` / `TestTempHomeIsolation` (`main_test.go`) | deferred — binary-wide HOME isolation; the port isolates per client construction (`enabled_client`'s temp config dir) |
| `mcp/` tests | not ported (production ported by qw-f2; no new tests in that pass) |

## Deviations

- `useragent`: Go's `Header` package var → `header()` fn (OnceLock, computed
  once). Go's `SetIdentity` is synchronous; the Rust port is async because
  the Desktop version lookup is an HTTP call. `pkg/desktop` is not ported
  yet, so `desktop.GetVersion` goes through a settable `DesktopVersion`
  provider seam (default: none → empty, matching Go when Desktop is down);
  the `desktop` module will install the real provider when it lands.
  GOOS/GOARCH are mapped to Go names (`macos`→`darwin`, `x86_64`→`amd64`,
  `aarch64`→`arm64`) so the header string matches Go byte-for-byte.
  Pre-existing (not touched here): `httpclient::user_agent()` uses
  `CARGO_PKG_VERSION` and raw Rust OS/ARCH consts instead of the injected
  app version — ru-model owns that dir.
- `cache`: Go's `lock_js.go` (wasm no-op lock) not ported — the crate does
  not target wasm; `fs4` covers unix flock + Windows LockFileEx. Go's
  `isTransientSharingViolation` (Windows-only torn-write test tolerance)
  not ported — POSIX renames never make the destination unopenable, so the
  torn-file test only tolerates `NotFound` as on unix Go. JSON files are
  written with sorted keys (BTreeMap) to match Go's `encoding/json` map
  ordering; JSON `null` loads as empty (Go `json.Unmarshal` nil-map
  semantics, via `Option<HashMap>`). API stays synchronous like Go
  (blocking `std::fs` + blocking flock). `New` returning `(nil, nil)` when
  disabled → `Result<Option<Cache>>`.
- `upstream`: Go delegates `${headers.NAME}` expansion to `pkg/js`
  (`ExpandMapFunc` via goja); the Rust workspace has no goja and
  `pkg/attachment`/`pkg/promptattach` never import `pkg/js`, so the
  engine-less expansion (`expand_off.go` + `braces.go` under the
  no-js build tag) is inlined privately here. If a future `js` module
  lands, this should move there. No `http.Handler` type exists in the
  workspace, so the server-entry seam is
  `with_request_headers(ctx, &HeaderMap) -> Context`; the public API
  returns `Option<HeaderMap>` and the carrier is a `UpstreamHeaders`
  newtype (TypeId-keyed `Context` avoids collisions with other
  `HeaderMap` values). Redirect handling: reqwest follows redirects
  internally, so `HeaderTransport::round_trip(ctx, req, redirect_from)`
  takes the previous hop URL (Go reads `req.Response.Request.URL`, set
  by net/http client.go:667). Deviations: Go's nil-vs-empty map collapse
  is unified in `resolve_headers`; invalid header names/values are
  skipped with `tracing::debug!` (Go's `Header.Set` fails on the wire);
  `try_clone` requires a replayable body (Go shares the body stream);
  the downgrade-guard log message uses `{:?}` of the URL instead of
  Go's `Redacted()`.
- `environment::expand` / `environment::path_util` (DEDUPE 2026-12-26):
  `normalize_env_refs` and `expand_home_dir` re-export the canonical
  `ruagent_support::path` (the canonical regex is byte-identical to Go
  `pkg/path/expand.go` `jsEnvRef`; the removed hand-rolled parser matched
  on every test row and only differed on exotic whitespace — the regex
  crate's `\s` is Unicode-aware, Go's `\s` is ASCII `[\t\n\f\r ]`).
  `os_expand`/`shell_name` stay local: faithful `os.Expand`/`getShellName`
  ports taking a caller-supplied mapping (the async `Provider` resolves
  names first), which no support module offers. `validate_path_in_directory`
  stays local: returns `Result<PathBuf, String>` (Go returns a string;
  `env_files.rs` needs the typed path) and joins rooted, volume-less Windows
  paths (`\x`) under the base like Go `filepath.Join`, where the support copy
  uses `Path::join` and returns `Result<String, String>`.
- `attachment`: Go `Decide(doc chat.Document, …)` takes the document by
  value → Rust `&Document`; the drop reason is `""` on positive decisions,
  like Go. Go's private `plainTextKey{}` + bool → a private unit struct
  `PlainText` (presence = marked) in the TypeId-keyed `Context`. The redaction
  registry (Go `sync.RWMutex` + slice) → `std::sync::RwLock<Vec<Redaction>>`
  with a snapshot clone per read (the registry is tiny) and `into_inner`
  poison recovery; tests that mutate it hold `crate::test_lock`, readers rely
  on the lock plus fixture names unique per test — the same exposure the Go
  tests have under `t.Parallel()`. JSON handling: Go `json.Decoder` with
  `UseNumber` + `json.Marshal` (alphabetical keys, HTML-escaped `<`) →
  `serde_json` `Value` with the workspace's `preserve_order` (insertion
  order, no `<` escaping); tests compare parsed values so byte-level
  ordering/escaping differences are invisible. Integers up to u64/i64 stay
  exact without `arbitrary_precision` (Go's `9007199254740993` case round-
  trips); only fractional or overflowing numbers would lose precision —
  Go's `big.Float` keeps them, a documented non-goal for provider-request
  logs. Go `Decode` consumes one value and ignores trailing bytes →
  `serde_json::Deserializer::…into_iter::<Value>().next()` mirrors it;
  markerless input (empty included) is returned verbatim without reaching
  the decoder, exactly like Go's early exit. `delimiterPlaceholder` is kept
  byte-identical to Go's, including the "docker-agent" wording. `slugify`:
  Go `unicode.IsLetter`/`IsDigit` → `is_alphabetic`/`is_numeric` (the Rust
  latter is slightly wider, Nl/No besides Nd — exotic numerals in file names
  only). Go's `%q` reason formatting → `{:?}` (identical for ASCII MIME
  types).
- `promptattach`: Go's stdlib `mime` package (`ParseMediaType`,
  `FormatMediaType`, plus the percent/hex helpers) is hand-ported in
  `mediatype.rs` rather than using the `mime` crate: Go accepts a bare-token
  media type (`"text"`), trims surrounding whitespace, and rejects
  `"image/"`, `"foo="` (empty value) and `"text/plain;;"`, while the crate
  diverges on several of these — promptattach's error categories depend on
  Go's exact dispositions (verified against Go 1.24 directly via a probe).
  Go's `params` is a map (random iteration order); this port keeps insertion
  order and `format_media_type` sorts names like Go's
  `slices.Sorted(maps.Keys(param))`, so output is identical. Go's
  `url.PathUnescape` is hand-ported in `mod.rs` returning `Vec<u8>` — Go
  strings hold arbitrary bytes and a data-URI payload may be non-UTF-8 after
  unescaping (precedent: `a2a::gourl`, `server::security::mime`).
  `PromptAttachError` uses a hand-rolled `Display` (not thiserror) because
  Go's `fmt.Errorf("%w: …")` wrapping adds context at some sites and not
  others; an empty context renders the bare sentinel message. Deviations:
  (1) `DecodeDataURI`'s MIME rejection includes the parse cause via
  `InvalidMimeType(MediaTypeError)` — Go returns the bare sentinel; the
  cause is strictly more informative. (2) Go distinguishes nil vs empty
  `InlineData`; Rust's `Vec<u8>` cannot, so `is_empty()` stands in for
  `== nil` — observable only for empty-but-non-nil image data, which Go runs
  through content detection and image decoding while this port treats it as
  absent. (3) `Document` sets `mime_type` to the parsed essence (lowercased,
  params stripped) while `DecodeDataURI` returns the header-derived media-
  type string with params — both mirror Go exactly. (4) `AudioMIME`'s
  canonical form is deterministic (sorted params) vs Go's random map order;
  no Go tests cover `AudioMIME`. (5) Go's `!utf8.ValidString(InlineText)`
  check in `Document` is unreachable in Rust (a `String` is always valid
  UTF-8) — only the size bound remains. (6) `DecodeDataURI`'s base64 branch
  gates on `String::from_utf8` before decoding (Go hands arbitrary bytes to
  the decoder; a non-UTF-8 payload is not valid base64 either way). The core
  `chat` helpers consumed here (`decode_base64_bounded`,
  `detect_mime_type_by_content`, `process_attachment_with_metadata`,
  `format_dimension_note`, `MAX_INLINE_BINARY_SIZE`/`MAX_INLINE_FILE_SIZE`)
  are not a platform module; they landed with the image/attachment helpers
  in `b26584e`.

- `evaluator`: core ported 1:1 — Go `Result` → `EvaluatorResult` (serde
  `skip_serializing_if` on `cost`/`confidence`/`probabilities` matches Go's
  `omitempty` pointer semantics; `result_cost_json` pins the wire shape),
  `ProbabilitySumWithin` → `probability_sum_within` (same `+1e-9` slack),
  `TerminalError`/`IsTerminal` → `TerminalError(anyhow::Error)`/`is_terminal`
  via `Error::chain` (Go walks `errors.As`), and the usage-observer trio
  (`UsageRecord`, `WithUsageObserver`, `ObserveUsage`) →
  `with_usage_observer`/`observe_usage`; the observer receives a clone, so
  it cannot mutate the caller's record — Go achieves the same via deep-copy
  through its pointer fields, pinned by `usage_observer_copies_values`.
  `pkg/evaluator/provider` (~800 LOC: typesafe/Laya + OpenAI + Google +
  gateway + exact-endpoint clients, 52 tests) is NOT ported: INVENTORY.md
  plans it as `model::evaluator::provider` (must sit above `model`), and
  WAVES.md §0 lists it as unassigned. Until it lands, the `crates/eval`
  judge tests inject a recording `FakeEvaluatorFactory`
  (`crates/eval/src/evaluation/tests/judge_factory.rs`) instead of the real
  HTTP client.

- `telemetry`: slice 1 lands `types.go`/`utils.go`/`context.go` plus the
  `Client.Record*` bookkeeping from `events.go` (context.go hard-depends on
  it); slice 2 lands client.go (→ `client.rs`: `TelemetryLogger` +
  `new_client`) and global.go (→ `global.rs`); slice 3 lands events.go
  (→ `events.rs`: the track machinery) and http.go (→ `http.rs`:
  `createEvent`/`printEvent`/`sendEvent`/`performHTTPRequest`); deferred:
  `genai/`, `mcp/`.
  The sanitize helpers (`sanitizeLogValue`/`sanitizeLogArgs`) live in
  client.go in Go, but slice 1's ledger (`sanitize_test.go`) targets them
  and they have no other home until client.go lands, so they are ported in
  `utils.rs` (slice 2's `TelemetryLogger` reuses them there — no
  duplication). Deviations:
  - `sanitize_log_args` takes `Vec<serde_json::Value>`: String → sanitize;
    Number/Bool → passthrough; Null/Object/Array → render + sanitize (Go's
    default branch). Go's named-string-type (EventType), error and
    `fmt.Stringer` cases collapse to `Value::String` before reaching the fn
    (serde/Display), so the string branch covers them — behaviour
    identical, branch nuance documented in the ledger. Rust's `Vec` cannot
    distinguish nil from empty (promptattach precedent).
  - `RecordSessionStart`'s arg-swap is preserved bug-for-bug: context.go's
    wrapper takes `(sessionID, agentName)` but passes them positionally
    into the client method's `(agentName, sessionID)` params (events.go:53),
    and Go's only caller — the runtime's `defaultTelemetry`
    (runtime/telemetry.go:39, fed from loop.go:222) — applies the same swap,
    so the two swaps cancel and the client receives correct values. The port
    keeps the positional wiring so the runtime port can mirror Go
    line-for-line; pinned by
    `record_session_start_wrapper_preserves_go_wiring`. A future "cleanup"
    that renames the params without fixing the runtime call would silently
    swap agent/session in telemetry events.
  - `telemetry_enabled()`: Go's `flag.Lookup("test.v")` test bypass →
    `#[cfg(test)] false` / `#[cfg(not(test))]` env logic. Deviation:
    downstream crates' test binaries get the env logic, not the bypass (Go's
    check is package-scoped for this package's tests, binary-wide for the
    test flag).
  - Go's single `sync.RWMutex` (version + session) → split into
    `RwLock<String>` + `Mutex<SessionState>`: disjoint state, no Go critical
    section spans both. Poison recovery via `into_inner`.
  - Go's zero `time.Time` → `DateTime::<Utc>::MIN_UTC` (never observable:
    every `Record*` guard rejects an empty id/agent_name before start_time
    is read).
  - `record_session_end` leaves the event's `cost`/`error_count` zero even
    though the session tracked both (events.go:104-115 quirk) — preserved
    bug-for-bug so slice 3's wire shape matches Go.
  - Context stores `Arc<Client>` (Go shares `*Client`); `from_context` →
    `Option<Arc<Client>>`.
  - `EventType`'s Go `const` values → assoc fns (`String` is not
    const-constructible); `StructuredEvent::ToStructuredProperties() any` →
    `Value` (Go's structToMap marshaling collapses into the conversion).
  - serde: Serialize-only in slice 1 (Go's payload structs are
    marshal-only); `Duration` fields → `duration_ms` rename; `omitempty` →
    `skip_serializing_if`; SessionStart/EndPayload hardcode
    `action: "start"/"end"` regardless of the event's own action field
    (types.go:193/237); the workspace's `preserve_order` keeps field order
    where Go re-marshals maps with sorted keys — observable on the wire
    since slice 3: the port's `properties` object keeps struct field order
    plus appended tag/system keys, JSON key order is semantically
    irrelevant to the events API (tests assert values, not bytes).
  - `get_system_info` → `(String, String, String)` tuple; LANG via
    `env::var().ok().filter(non-empty)` (Go `cmp.Or` semantics);
    `struct_to_map` → `anyhow::Result<Map>` carrying the two Go context
    strings.
  - Slice 2 (`client.rs`): Go's `*slog.Logger` → a `TelemetrySink` trait +
    `TracingSink` default (ruagent logs through `tracing`, which has no
    logger object); the wrapper flattens Go's structured key-value pairs
    into the rendered message string because `tracing` macros cannot take
    dynamic keys with JSON values — every value still crosses the
    sanitize barrier. `Enabled` → `tracing::enabled!` with one const-level
    arm per variant (the macro builds a callsite, so a runtime level is a
    compile error). Go's zero-value `Client` carries a nil logger (method
    calls panic); the port's `Client::default()` gets `TracingSink` —
    same construction path, no panic path.
  - `new_client` is `pub(crate)` (Go's `newClient` is package-private);
    `customHTTPClient ...*http.Client` → `Option<reqwest::Client>` — Go's
    `HTTPClient` field is an interface and Go tests inject a mock
    `RoundTripper`; reqwest has no transport injection, so slice 3's mock
    tests go through `wiremock` (already a dev-dependency). The default
    30s-timeout client uses `builder().build().expect(...)` (Go's
    `&http.Client{Timeout: 30s}` cannot fail; reqwest only fails on a
    misconfigured TLS backend, which the crate pins). `Client` fields are
    `pub(super)` so `client.rs` can build the struct literal the way
    Go's same-package constructor does — the module tree stands in for
    Go's package boundary.
  - `desktop.GetUUID(ctx)` (client.go:126, a memoized HTTP call to the
    Desktop backend) → the `DesktopUuid` provider seam in `useragent.rs`
    (next to `DesktopVersion` — same pkg/desktop stand-in convention):
    synchronous, default none → `""` (what Go returns when Desktop is
    down); ctx rides along for the future real lookup. `getUserUUID` →
    slice 1's `utils::get_user_uuid` (`ruagent_support::userid`).
  - Slice 3 (`events.rs`/`http.rs`): the slice-1/2 `Track` seam is gone —
    `track`/`track_synchronous`/`track_impl` moved to `events.rs` with real
    bodies (Go's file boundaries; the `Record*` bookkeeping stays in
    `types.rs` where `context.rs` reaches it). Deviations:
    - Go dispatches with `go tc.sendEvent(...)` — a goroutine independent
      of the caller; the port spawns the detached send on a dedicated
      single-worker `TELEMETRY_RUNTIME` instead of the caller's runtime (a
      caller shutting its runtime down mid-send must not cancel the event,
      and a `current_thread` caller must not stall it).
      `TrackSynchronous` from inside a runtime worker hops to a dedicated
      thread and joins (`block_on` panics on workers); off a runtime it
      blocks on `TELEMETRY_RUNTIME` directly.
    - Go's `sendEvent`/`performHTTPRequest` are `Client` methods reading
      fields under `tc.mu`; a Rust `&self` cannot cross the spawn boundary,
      so `track_impl` snapshots them into a `SendState` (logger, endpoint,
      api_key, header, version, enabled, http_client) and the send consumes
      the snapshot. Go reads `endpoint`/`apiKey`/`enabled` at send time;
      the port captures them at dispatch time (no test mutates them in
      between). Go's `sendEvent` holds `tc.mu` across the whole HTTP send;
      the port holds no lock across the send — the split locks in
      `types.rs` protect disjoint state and the snapshot is immutable for
      the send's lifetime.
    - Go threads `ctx` through for cancellation + `logger.Enabled`; the
      detached spawn drops caller cancellation (Go: `context.WithoutCancel`
      on the async path) and reqwest requests carry no context, so the
      send's only bound is the 10s deadline via `tokio::time::timeout`.
    - `createEvent`: Go's `strings.Cut` → `split_once('=')` + trim (first-
      `=` split preserved: `"k=v=ue"` keeps `"v=ue"`); malformed/empty-key
      pairs skipped; tags overwrite user properties, system metadata is
      inserted after tags so it cannot be overwritten (Go's layering
      order); `TELEMETRY_TAGS` read per event via `env::var`.
    - Error-response body: Go reads one 1024-byte chunk (which may return
      less); the port collects the body and truncates to 1024 bytes.
    - Test determinism: Go's `synctest` bubble drains the test's goroutines
      before asserting; the port's detached sends run outside any bubble,
      so tests call `testing::drain_telemetry_sends` (waits for an
      in-flight-send counter to reach zero, 15s bound) before reading the
      capture server. Without it, a finished test's leftover sends could
      poison a later test's wiremock server on port reuse — observed as a
      one-off `TestHTTPRequestVerification` failure before the barrier.
      Go's `MockHTTPClient` harness (mock `http.RoundTripper`) → wiremock
      capture servers (reqwest has no transport injection;
      `upstream/tests.rs` precedent).
  - Slice 2 (`global.rs`): Go's bare `globalToolTelemetryClient` pointer
    (unsynchronized reads race the `Once` write in theory) →
    `RwLock<Option<Arc<Client>>>`. `sync.Once` → `Mutex<bool>` with the
    same blocking semantics, resettable for tests (std's `Once` cannot
    reset; Go tests reset theirs), flag set before the body so a panic
    mid-init never retries — matching `sync.Once`. Go's `globalMu` + the
    two values it protects → one `Mutex<GlobalSettings>` (`LazyLock` for
    the `"unknown"` default), preserving Go's atomicity across
    `SetGlobalTelemetryVersion`'s critical section; lock order is
    GLOBAL_ONCE → GLOBAL_SETTINGS → GLOBAL_CLIENT → Client.version (never
    inverted — Client never takes the global locks). `TrackCommand`'s
    `args []string` → `&[String]` (copied into the event's `Vec` — Go
    shares the slice); `TrackCommandError`'s `err error` →
    `Option<&anyhow::Error>`. The global tests serialize under
    `crate::test_lock` (Go's `t.Parallel()` + global reset is a race in
    Go too).
  - `#![allow(dead_code)`: `types.rs`'s came off with slice 3 (the track
    machinery wires the helpers in); `utils.rs` keeps it until `CommandInfo`
    gets consumers (hubauth exchange.rs/token.rs precedent).

Validation: `cargo test -p ruagent-platform` (never --workspace).
## modelsdev embedded snapshot + generator (kr-5)

| Go | Rust |
|---|---|
| `pkg/modelsdev/types.go` (prerequisite, wire types only) | `modelsdev::types` (`Database`, `Provider`, `Model`, `Cost`, `Rates`, `CostTier`, `TierSpec`, `Limit`, `Modalities`, `CachedData`, `Cost::rates_for`, plus `Database::to_store` bridging to the in-memory `Store`) |
| `pkg/modelsdev/embedded` | `modelsdev::embedded` (`snapshot()` is a `OnceLock` singleton over `include_str!("embedded/snapshot.json")`; `snapshot_date()` returns `Option<DateTime<Utc>>`, Go's zero time is `None`) |
| `pkg/modelsdev/internal/gen` (`package main`) | `modelsdev::internal::gen` + bin `modelsdev-gen` (`cargo run -p ruagent-platform --bin modelsdev-gen`, Go `go generate ./pkg/modelsdev/...`) |

Deviations:
- The snapshot lives at `crates/platform/src/modelsdev/embedded/` (copied from docker-agent at 2026-12-14T06:28:02Z). `snapshot_dir` looks for that path from the workspace root.
- `snapshot_dir` takes the working dir as an argument instead of reading the process cwd, so its test does not `chdir`.
- `store.go` is ported in `modelsdev::store` (qw-f2, see the audit below). `Cost`'s unexported `fastMultiplier` is left out of the wire type.
- The JSON float formatting of a regenerated snapshot can differ from Go's encoder; the values are the same.

| Go test | Rust test | Status |
|---|---|---|
| internal/gen `TestSnapshotDir` (3 subtests) | `internal::gen::tests::snapshot_dir_cases` | ported (passes wd instead of `t.Chdir`) |
| embedded `TestEmbeddedSnapshotIncludesGPT56Family`, `…ClaudeOpus5`, `…Gemini4Family`, `…KeepsLongContextTiers`, `…Parses`, `…Exported`, `TestSnapshotDateParses`, `TestSnapshotDateIsFresh` (opt-in via `CHECK_MODELS_SNAPSHOT_FRESHNESS`), `TestEmbeddedSnapshotHaiku55ContextTier` | `embedded::tests::*` (9, + `malformed_snapshot_yields_empty_database`) | ported |
| embedded `TestColdCacheFallsBackToSnapshot`, `TestSnapshotFallbackIsNotMemoized` | — | deferred: need `modelsdev.NewStore` with `WithCache`/`WithFetcher`/`WithFallback` (store.go not ported) |
| embedded catalog_cost_test `TestVercelAstraContextBoundary` | — | deferred: needs `NewDatabaseStore`/`NewStore` + `GetModel`'s `Cost.forModel` rewrite (store.go, catalog_cost.go not ported) |

### telemetry/genai (kr-5)

`pkg/telemetry/genai` → `telemetry::genai` (all 14 source files): semconv
attribute names, `ProviderNameForConfig`, conversation ID, content capture
switches, `ClassifyError`, the client metrics, the `chat`/`embeddings` CLIENT
spans, structured input/output messages, the stream wrapper, and the runtime
spans (fallback, retrieval, cache, sandbox exec), trace-context env injection,
the evaluation-result event and the semconv stability switch. Built on the
`opentelemetry` 0.27 API only; spans and metrics are no-ops until the process
installs an SDK provider.

Deviations:
- The conversation ID is a typed `Context` value, not OTel baggage, and the
  active span rides the `Context` as `OtelParent` (the Rust `Context` is not
  an OTel context).
- Streams have no `Close`: the wrapped stream ends its span when exhausted,
  on an error item, or on drop. Go's optional `StreamAttributer` is passed
  explicitly through `wrap_stream_with_attributer`.
- Metric instruments bind on first use (Go's global meter delegates).
- `EmitEvaluationResult` emits a `tracing` INFO event on target
  `gen_ai.evaluation.result` (0.27 has no global logger provider; logs are
  bridged from `tracing`).
- `ClassifyError` reads `ruagent_core::Error` (`Cancelled`, `CallTimeout`,
  `Status`), `reqwest` and `io` errors through the source chain.

Tests (key paths, `telemetry::genai::tests`, 5): the chat span over a wrapped
stream (usage incl. Anthropic cached input, finish reasons, TTFC, single end),
content capture opt-in and forced off (error text kept off the span), span
nesting with a stream error, the embedding span, and error classification.
`telemetry::genai::testing` is an in-memory tracer provider other crates use
to assert spans.

### desktop (kr-5)

`pkg/desktop` → `desktop`: socket paths per OS (`paths`, `is_wsl`), the
backend API client (`RawClient`, `client_backend`; HTTP/1.1 over the backend
socket or named pipe, with Go's short-symlink retry for overlong unix paths),
`is_docker_desktop_running`, `get_version` (5 min memo), `get_uuid`, the
token chain (`get_token_with_source`: secrets engine, then Desktop, then the
minted token, then a forced Desktop refresh; 30 s cache, refused tokens via
`invalidate_token`), `get_user_info`, and `secrets_engine_error`. The
`transport` detection seam now probes Desktop (1 min cache, stale answers
served during a background refresh).

The secrets engine uses a port of the `github.com/docker/secrets-engine/client`
subset docker-agent needs (`desktop::secrets_client`): Connect unary RPC over
the engine socket with hand-rolled protobuf for `Authorize`, `GetSecrets`
and `GetVersion`, `ConnectError` with its hints, pattern match/expand, the
Docker Hub realms and the default-profile → session lookup with the JWT
shape check.

`desktop::Desktop` implements the `environment::DesktopInfo` and
`useragent::DesktopVersion` seams; it is not installed by default (callers
opt in), so existing behaviour does not change.

Deviations:
- HTTP is a minimal one-request-per-connection HTTP/1.1 client
  (`desktop::http1`) instead of `net/http` (no `hyper` dependency).
- Callers wait for a secrets-engine lookup up to its 5 s budget (Go also
  caps the wait at half the caller's deadline; Rust has no context
  deadline).
- `paths()` stays empty instead of panicking when the home directory is
  unknown.
- `NewDesktopTransport` → `desktop::proxy::FallbackTransport`: reqwest
  cannot dial a proxy over a socket, so the hop is hyper over
  `httpproxy.sock` (absolute-form for `http`, `CONNECT` + rustls/webpki
  roots for `https`), responses streamed; an unreachable socket falls back
  to direct for 30 s. Loopback hosts always go direct (coordinator
  decision, Go `ProxyFromEnvironment` semantics; `DesktopAwareTransport`
  enforces it too). Streaming request bodies go direct; the proxied
  `reqwest::Response` carries no URL. `NewWithDirectTransport` →
  `desktop::transport::new_with_direct_transport`.

Tests (`desktop::tests`, 6, unix only): the backend client over a scripted
unix-socket server (JSON, chunked bodies, error status text, missing
socket), the Desktop token when the engine is down plus refused tokens,
the secrets-engine session winning over Desktop, the Connect proto wire
format and `ConnectError` hint, and pattern matching.

## Function audit (qw-f2)

Every non-test `func` in `pkg/{environment,httpclient,chatgpt,modelsdev,modelinfo,desktop/**,hubauth,useragent,telemetry/**,attachment,evaluator/**,js,upstream,cache,harness,promptattach,userconfig}`
(727 funcs) was matched to Rust by name inside the corresponding module, then
each miss was checked by hand. Counted as migrated: direct ports, idiomatic
equivalents (`Error`/`Unwrap` → `Display`/`source`, unlock funcs → `Drop`,
nil-safe getters → plain fields, `NewX` → `X::new`) and logic that lives in
another crate:

| Go | Rust home |
|---|---|
| `httpclient/client.go` gateway options (`WithProxiedBaseURL`, `WithProvider`, `WithModel*`, `WithQuery`, `WithEncryptedConfigBody`, `injectEncryptedConfigBody`), `authretry.go` | `ruagent-model` `provider/modelsgateway/gateway.rs` middlewares (`RemoveEncryptedConfig` in `ruagent-fake`) |
| `httpclient/sse_filter.go` | `httpclient::sse::Decoder` (comments/data-less events dropped; Gemini adapter ignores keepalive events) |
| `harness/harness.go` | `ruagent-runtime` `runtime/harness.rs` |
| `evaluator/provider/**` | `ruagent-model` `evaluator/provider` |

Migrated in this pass:

- `pkg/js` `expand.go`/`expand_off.go` → `js::expander{,_off}` (`braces.go`
  shared in `js::braces`). Deviation: the async env provider is read on a
  short-lived runtime on another thread per `env.X` access (Go's `Get` is
  synchronous).
- `pkg/modelsdev/store.go` → `modelsdev::store` (`NewStore` + options,
  `NewDatabaseStore`, `GetDatabase`, `Refresh`, `Fetch`, `fetchFromAPI`
  through the Desktop-aware transport, ETag/304, 24 h cache, fallback never
  memoized, known-provider gating, google-vertex `@region` fallback).
  Deviations: lookups stay synchronous, so the default fetcher blocks on a
  helper thread; `all_models` (borrowed view) is memoized on first use.
- `pkg/modelinfo` `LookupFamily`, `IsClaudeFamily`, store-aware `IsClaude`
  (`is_claude_with_store`; `is_claude` keeps the nil-store form).
- `pkg/telemetry/mcp` → `telemetry::mcp` (spans, duration histograms,
  `_meta` inject/extract/ensure, conversation ID).
- `pkg/httpclient/egress.go` (+ `wrapBrowserEgress`) and the OTel transport
  wrapper (`SetOTelTransportWrapper`, `WrapWithOTel`, `TracedDefaultClient`
  → `traced_default_transport`) → `httpclient::egress`.
- `pkg/userconfig` `Settings.GlobalHooks` → `Settings::global_hooks`.

Migrated in the i-plat pass:

- `telemetry/genai/errors.go` `applyExtraAttribute` → `telemetry::genai::errors::apply_extra_attribute`
  with `StreamKeyValue`/`StreamValue` (Go `KeyValue` with `any` narrowed to the
  converted types) and the `StreamAttributer` trait. Deviation: `MessageStream`
  is type-erased, so Go's `inner.(StreamAttributer)` assertion becomes
  `wrap_stream_with_attributer`; attributes are applied when the span ends.
- `httpclient/client.go` `TracedClient` → `httpclient::egress::traced_client`:
  the transport is the client in Rust, so each option wraps or replaces the
  traced default transport.
- `desktop/transport` `New` → `desktop::transport::new` (environment-proxied
  direct transport as the fallback, Go `directTransport(nil)`).

N/A by design (7): the platform crate is host-only (wasm32 is covered by
`crates/wasm`, see [wasm.md](wasm.md)), and test seams are not production logic.

| Go | Reason |
|---|---|
| `desktop/connection_js.go` `dialBackend`, `desktop/sockets_js.go` `getDockerDesktopPaths` | js/wasm build only |
| `cache/lock_js.go` `lockExclusive`, `unlockFile` | js/wasm no-op lock |
| `httpclient/egress_js.go` `wrapBrowserEgressWith`, `isNodeProcess` | js/wasm fetch plumbing (the proxy transport itself is ported) |
| `desktop/transport` `resetDesktopDetectionForTest` | test-only |
