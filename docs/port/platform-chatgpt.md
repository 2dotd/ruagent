# Port: `platform::chatgpt`

Owner: qw-e2 (team E). Crate: `crates/platform`. Ports
`docker-agent/pkg/chatgpt` — "Sign in with ChatGPT" OAuth 2.0 authorization-code
+ PKCE login, credential store and transparent token refresh for the `chatgpt`
model provider.

Reference (read-only): `../docker-agent/pkg/chatgpt/`.

## Status

| Go file (pkg/chatgpt) | Rust module (`crates/platform/src/chatgpt/`) | Status |
|---|---|---|
| `chatgpt.go` | `mod.rs`, `store.rs`, `claims.rs`, `error.rs`, `browser.rs` | production ported; tests pending (see below) |
| `token.go` | `token.rs` | production ported; tests partial |
| `login.go` | `login.rs` | production ported; **all 23 Go tests ported 1:1** |
| `lock.go`, `lock_unix.go`, `lock_windows.go` | `lock.rs` | production ported (Go `lock_js.go` wasm no-op not applicable) |
| `seams_test.go` (test seams, 0 test funcs) | `seams.rs`, `test_support.rs` | helpers only |

Slice state (push 1 — login slice): login tests are complete (37 Rust tests
for the 23 Go `login_test.go` funcs + all their subtests). `chatgpt_test.go`
(25 funcs) + `lock_process_test.go` (`TestCredentialFileLockAcrossProcesses`)
are being ported next into the `store`/`token`/`lock` test mods.

## Dependencies

`chrono` added to `crates/platform/Cargo.toml` (RFC3339 credential timestamp
formatting; same convention as `platform-ext`/`runtime`/`hooks`).

## Test mapping: `login_test.go`

Go: 23 `func Test`, 18 explicit `t.Run` subtests (+ table rows).
Rust (`chatgpt::login::tests`): 37 `#[test]`.

| Go test (`login_test.go`) | Rust test(s) |
|---|---|
| `TestLogin_EndToEnd` | `login_end_to_end` |
| `TestLogin_StateMismatchIsRejected` | `login_state_mismatch_is_rejected` |
| `TestLogin_AuthorizationErrorIsSurfaced` | `login_authorization_error_is_surfaced` |
| `TestStartLogin_ManualURLWithoutBrowserAndReLoginReplacesCredentials` | `start_login_manual_url_without_browser_and_relogin_replaces_credentials` |
| `TestStartLogin_CancelPreservesExistingCredentials` (subtests "cancel via context", "cancel via Close unblocks Wait and keeps credentials") | `start_login_cancel_preserves_existing_credentials_via_context`, `start_login_cancel_via_close_unblocks_wait_and_keeps_credentials` |
| `TestStartLogin_CancelDuringTokenExchangePreservesExistingCredentials` | `start_login_cancel_during_token_exchange_preserves_existing_credentials` |
| `TestStartLogin_FailuresPreserveExistingCredentials` (table) | `start_login_failures_preserve_existing_credentials` |
| `TestStartLogin_PortAlreadyInUsePreservesCredentials` | `start_login_port_already_in_use_preserves_credentials` |
| `TestStartLogin_SaveFailureReturnsHTTPErrorToBrowser` | `start_login_save_failure_returns_http_error_to_browser` |
| `TestCancelPreservesSettledLoginFailure` | `cancel_preserves_settled_login_failure` |
| `TestStartLogin_CancelAfterCommitReportsCommittedResult` | `start_login_cancel_after_commit_reports_committed_result` |
| `TestLoadSnapshot_DoesNotBlockBehindTokenRefresh` | `load_snapshot_does_not_block_behind_token_refresh` |
| `TestStartLogin_CancelWhileCallbackBlockedBehindTokenRefresh` | `start_login_cancel_while_callback_blocked_behind_token_refresh` |
| `TestStartLogin_CancelDoesNotBlockBehindGracefulShutdown` | `start_login_cancel_does_not_block_behind_graceful_shutdown` |
| `TestStartLogin_OverlappingCallbacksSettleAtomically` (2 subtests) | `overlapping_callbacks_failure_settled_first_prevents_saving`, `overlapping_callbacks_commit_winning_returns_committed_result` |
| `TestStartLogin_ListenerFreedImmediatelyOnCancelCloseErrorSuccess` (subtests cancel/close/error/success) | `listener_freed_immediately_on_cancel`, `_on_close`, `_on_error`, `_on_success` |
| ↳ subtest "committed cancel waits for shared listener close while Wait shuts down and 200 OK completes" | `committed_cancel_waits_for_shared_listener_close` |
| ↳ subtest "losing overlapping token exchange does not delay Wait after commit" | `losing_overlapping_token_exchange_does_not_delay_wait_after_commit` |
| `TestStartLogin_CancelPromptlyWhileExternalFileLockHeld` | `start_login_cancel_promptly_while_external_file_lock_held` |
| `TestStartLogin_RequiresRemovalOfUnreadableEntry` | `start_login_requires_removal_of_unreadable_entry` |
| `TestStartLogin_CrossProcessCASPreventsResurrectionAndClobber` (subtests) | `cas_does_not_resurrect_credentials_after_cross_process_logout`, `cas_rejects_stale_callback_when_credentials_appeared_and_were_removed`, `cas_does_not_clobber_newer_login_committed_by_another_process`, `cas_rejects_stale_callback_replacing_generation`, `cas_allows_commit_after_routine_same_account_token_refresh` |
| `TestStartLogin_CancelReturnsPromptlyWhileRevalidatePaused` | `start_login_cancel_returns_promptly_while_revalidate_paused` |
| `TestOnceCloseListener_ConcurrentCloseWaitsForUnderlyingClose` (2 subtests) | `once_close_listener_concurrent_close_waits_for_underlying_close` |
| `TestStartLogin_SanitizesAndBoundsUntrustedCallbackError` | `start_login_sanitizes_and_bounds_untrusted_callback_error` |
| `TestStartLoginSnapshotsAfterCancelledLogoutRollsBack` | `start_login_snapshots_after_cancelled_logout_rolls_back` |

## Test mapping: `chatgpt_test.go` (partial — in progress)

| Go test | Rust test(s) |
|---|---|
| `TestParseClaims` | `claims::tests::parse_claims_extracts_openai_metadata` |
| `TestAccountIDFromToken` | `claims::tests::account_id_extracted_from_access_token` |
| `TestCredentialsStoreRoundTrip` | `store::tests::credentials_json_round_trip` |
| `TestExpiryFromToken` | `token::tests::expiry_from_token_prefers_expires_in` |
| `TestCredentialsExpired` | `store::tests::credentials_expired_rules` |
| (no Go counterpart) | `claims::tests::malformed_inputs_yield_zero_claims`, `token::tests::apply_claims_id_token_wins_and_keeps_existing`, `store::tests::fingerprint_matches_rules`, `error::tests::*` (3), `browser::tests::*` (3), `lock::tests::*` (5) |

Remaining Go funcs (25 in `chatgpt_test.go` + `TestCredentialFileLockAcrossProcesses`
in `lock_process_test.go`) still to port: token refresh/logout/CAS family,
`TestLoadCorruptFile`, `TestHasCredentialsFile`, `TestLogoutContext_*`,
`TestLogoutRestoresGenerationWhenRemovalFails`,
`TestRefreshedLoginGenerationAllowsPreviouslyUnknownIdentity`,
`TestRefreshDoesNotReplaceNewLogin`, `TestAccessToken_*`,
`TestCredentialStorageUnavailableUnderTestsWithoutOverride`,
`TestAcquireStoreFileLock_PlatformBehavior`,
`TestCredentialFileLockAcrossProcesses`.

## Verification

```
cd .wt/qw-e2
cargo test -p ruagent-platform                                   # 234 passed, 0 failed (55 chatgpt filter incl. 1 environment::chatgpt)
cargo clippy -p ruagent-platform --all-targets --no-deps -- -D warnings   # exit 0
```
