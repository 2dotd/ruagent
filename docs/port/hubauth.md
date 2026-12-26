# ruagent-platform hubauth slice 1 port (owner: ru-platform-b)

Ports `pkg/hubauth` into `crates/platform/src/hubauth/`. Companion to
`docs/port/platform.md`. Slice 1: the self-contained half (clock/expiry/
identity/credentials). Slice 2a: the mint machinery (token/exchange/cache +
`dockerConfigCredentials`); the fake-hub behavioural tests are deferred to 2b.

## 1. Go structure → Rust modules

| Go file | Rust module | Status |
|---|---|---|
| `clock.go` (`skewThreshold`, `clockSkew`, `now`, `learnClockSkew`) | `hubauth::clock` (`SKEW_THRESHOLD`, `CLOCK_SKEW_NANOS`, `now`, `learn_clock_skew`) | **done** |
| `expiry.go` (`ExpiryLeeway`, `Expiry`, `Expiring`, `ExpiringAt`, `parseClaims`) | `hubauth::expiry` (`EXPIRY_LEEWAY`, `expiry`, `expiring`, `expiring_at`, `parse_claims`) | **done** (`renew_at` in slice 2a) |
| `identity.go` (`Identity`, `hubClaim`, `IdentityFromToken`, `stringField`) | `hubauth::identity` (`Identity`, `HUB_CLAIM`, `identity_from_token`, `string_field`) | **done** |
| `credentials.go` (`indexServer`, `tokenPrefix`, `isAccessToken`, `fingerprint`) | `hubauth::credentials` (`INDEX_SERVER`, `TOKEN_PREFIX`, `is_access_token`, `fingerprint`) | **done** (`dockerConfigCredentials` in slice 2a) |
| — | `hubauth::mod` (module docs, re-exports of Go's exported API, test Mutex) | **done** |

Adaptations:

- `learnClockSkew(http.Header)` → `learn_clock_skew(date: Option<&str>)`: takes
  the raw `Date` header value (Go's `header.Get("Date")`) and parses it with
  `httpdate::parse_http_date`; a missing/unparseable value leaves the stored
  skew unchanged.
- Go `Expiry(token) (time.Time, bool)` → `expiry(token) -> Option<DateTime<Utc>>`.
- Go's zero `time.Time` (0001-01-01T00:00:00Z, unix `-62135596800`) is treated
  as expiring by `expiring_at`.
- Slice 2a added `renew_at` (`expiry.rs`) and `docker_config_credentials`
  (`credentials.rs`); both slice-1 "deferred" items are now done.

## 2. Test ledger

Legend: ✅ ported 1:1 · ⏸ DEFERRED (slice 2).

Gate: `cargo test -p ruagent-platform --lib` (323 passing) and
`cargo clippy -p ruagent-platform --all-targets --no-deps -- -D warnings`
(clean), run in worktree `.wt/qw-d3`.

All 9 Go `func Test` in `pkg/hubauth/{clock,expiry,identity}_test.go`:
**7 ported 1:1, 2 deferred**.

| Go test | Rust test | Status |
|---|---|---|
| TestLearnClockSkew | `clock::tests::clock_skew_learns_from_date_header` | ✅ |
| TestExpiringAt | `expiry::tests::expiring_at_uses_leeway` | ✅ |
| TestExpiringAtClockSkew | `expiry::tests::expiring_at_clock_skew` | ✅ |
| TestExpiringUnknownExpiry | `expiry::tests::expiring_unknown_expiry` | ✅ |
| TestIdentityFromToken | `identity::tests::identity_from_token_reads_account` | ✅ |
| TestIsAccessToken | `identity::tests::is_access_token_rejects_passwords` | ✅ |
| TestFingerprintSeparatesFields | `identity::tests::fingerprint_separates_fields` | ✅ |
| TestExpiryDecisionsFollowTheIssuersClock | — | ⏸ needs `Token()`/exchange (slice 2) |
| TestClockSkewIsLearnedFromTokenResponsesOnly | — | ⏸ needs `Token()`/exchange (slice 2) |

Rust test fns are renamed from the Go names where a test fn would otherwise
collide with the fn it tests (Rust resolves an in-module call to the local
item); coverage is 1:1.

### Test lock

`clock_skew_learns_from_date_header`, `expiring_at_uses_leeway`, and
`expiring_at_clock_skew` mutate the process-global `clock::CLOCK_SKEW_NANOS`.
Rust runs tests in parallel, so these serialize on a hubauth-local
`#[cfg(test)] pub(crate) mod test_lock` (a static `Mutex` in `mod.rs`) rather
than the crate-wide `test_lock`: only hubauth mutates this global, and a local
lock keeps the cases from being blocked by unrelated crate tests (e.g. the
`chatgpt::login` flake). The previous skew is saved and restored around each
case.

## 3. Dependencies

- New: `httpdate = "1"` in `crates/platform/Cargo.toml` (Go `http.ParseTime`
  for the issuer's `Date` header). `Cargo.lock` was auto-updated by cargo
  during the build; it was not hand-edited and is left uncommitted for the
  owner to stage.

## 4. Slice 2a: exchange, cache, token

Ported `docker-agent/pkg/hubauth/{exchange,cache,token,credentials}.go` into
`crates/platform/src/hubauth/{exchange,cache,token}.rs` + the
`docker_config_credentials` addition to `credentials.rs`.

| Go file | Rust module | Notes |
|---|---|---|
| `exchange.go` (`loginEndpoint`, `isDockerHost`, `staging`, `isStagingEndpoint`, `exchangeDisabled`, `exchangeWithRetry`, `retryDelay`, `exchange`, `statusError`, `retryAfterFrom`, `sentAt`, `validate`) | `hubauth::exchange` | 1:1; `Retry-After` rides alongside the error in a private `ExchangeError{error, retry_after}` (Rust has no error+metadata side channel); `loginEndpoint`/`lookupCredentials` package vars → `seams` module (test overrides with restore closures; production cfg builds direct calls) |
| `cache.go` (`cacheEntry`, `cachePath`, `load`, `store`, `forget`) | `hubauth::cache` | 1:1; 0700 dir via `create_dir_all` + `set_permissions` (umask-safe), file mode 0600 via `ruagent_support::atomicfile::write`; `load` re-runs `exchange::validate` on the cached token |
| `token.go` (`Token`, `Invalidate`, `freshToken`, `record`, singleflight) | `hubauth::token` | `Token()` → `token(ctx)`; singleflight via `tokio::sync::watch` (retains the outcome for late subscribers, like Go's closed `done` channel); mint runs detached under `ctx.without_cancel()` + `MINT_BUDGET` timeout; constants `CRED_CHECK_TTL`/`MINT_BUDGET`/`FAILURE_COOLDOWN`/`REJECTED_COOLDOWN` 1:1 |
| `credentials.go` `dockerConfigCredentials` | `hubauth::credentials::docker_config_credentials` | reads `$DOCKER_CONFIG/config.json` or `~/.docker/config.json`, per-server `credHelpers` → `auths` → `credsStore`; credential helper is `docker-credential-<name> get` over stdin (no platform-ext dependency, per `registry.rs` pattern) |

`exchange.rs` and `token.rs` carry `#![allow(dead_code)]` — the mint
machinery lands before its callers (servers/CLI) exist; the attribute comes
off when they wire `token()` in.

`HubError` (`mod.rs`): `Rejected{status}` / `Transient{status}` /
`TransientCause{cause}` / `NoCredentials` / `Other(String)`, mirroring Go's
`errRejected`/`errTransient`/`errNoCredentials` sentinels with `is_rejected`,
`is_transient`, `is_no_credentials` helpers.

### Slice 2a test ledger

Go `func Test` in `pkg/hubauth/{cache,exchange}_test.go`:
**4 ported, rest deferred to 2b** (they need the fake-hub harness in
`helpers_test.go`).

| Go test | Rust test | Status |
|---|---|---|
| TestSharedCache (7 subtests) | `cache::tests::shared_cache` | ✅ (round-trip, foreign fingerprint, due-for-renewal, wrong issuer, missing/corrupt file, 0600/0700 modes on unix, forget idempotence) |
| TestRetryAfterFrom | `exchange::tests::retry_after_from_header` | ✅ (seconds/date forms, negative clamp, server-clock offsets ±1h) |
| TestLoginEndpointOverride | `exchange::tests::login_endpoint_override` | ✅ (5 cases incl. case preservation of a valid override) |
| TestIsStagingEndpoint (12 cases) | `exchange::tests::is_staging_endpoint_cases` | ✅ |
| TestToken / TestInvalidate | — | ⏸ slice 2b (fake-hub harness) |
| TestExchangeRejectsUnusableTokens / RetriesTransientFailures / DoesNotFollowRedirects | — | ⏸ slice 2b (fake-hub harness) |
| cache `Token` tests (3), TestExpiryDecisionsFollowTheIssuersClock, TestClockSkewIsLearnedFromTokenResponsesOnly | — | ⏸ slice 2b |

Tests that mutate global state (`test_lock`, cache dir, `CLOCK_SKEW_NANOS`)
hold the hubauth `test_lock` and use RAII guards to restore state.

## 5. Slice 2b: fake-hub harness + remaining Go tests

Ported `docker-agent/pkg/hubauth/helpers_test.go` into
`crates/platform/src/hubauth/test_helpers.rs` (`#[cfg(test)] pub(crate) mod
test_helpers`) and the remaining 10 `func Test` from
`{exchange,cache,clock,token}_test.go`, 1:1 including all subtests.

### Harness (`helpers_test.go` → `test_helpers.rs`)

| Go helper | Rust equivalent | Notes |
|---|---|---|
| `testToken` | `TEST_TOKEN` | `tokenPrefix + "pat_secret"`; `concat!` needs literals so `"dckr_pat_secret"` is spelled out |
| `fakeHub` (+ `ServeHTTP`) | `FakeHub` + `received`/`serve`/`fail`/`respond_with` | same mutex-guarded record-and-answer behaviour |
| `newServer` | `new_server(handler) -> Server` | Go's `httptest.NewServer` becomes a minimal HTTP/1.1 server on std threads (one thread per connection, `Connection: close`); Go's URL-resolver func becomes `Server.url` |
| `installFakeHub` / `installInMemoryHub` | `install_fake_hub` / `install_in_memory_hub` | Go's in-memory transport existed so `synctest` fake time could drive the exchange; Rust has no `synctest`, so both start the same localhost server (documented deviation) |
| `installSecret` | `install_secret` | lookup override via `exchange::seams`; restored by the next `reset_state` (Go's captured `t.Cleanup`) |
| `resetState` | `reset_state() -> ResetGuard` | RAII guard replaces the `t.Cleanup` stack: throw-away cache dir (`tempfile`), zeroed `CLOCK_SKEW_NANOS`, cleared seams, fresh `token` state; restored on drop |
| `expireCredentialCheck` / `expireRenewal` | same names, delegating to `#[cfg(test)]` hooks in `token.rs` (`reset_state`, `expire_credential_check`, `expire_renewal`, `next_attempt_in` for Go's direct `state` access) | |
| `longLived` / `makeToken` | `long_lived` / `make_token` | trusted issuer/audience so a fresh token passes `exchange::validate` |

`crates/platform/Cargo.toml` needed no new deps: the harness uses std threads
plus the existing `tempfile` dev-dep (no `wiremock`, no `tokio::net`).

### Slice 2b test ledger

Go `func Test` in `pkg/hubauth/{exchange,cache,clock,token}_test.go` — the
10 remaining after slice 2a. **10 ported 1:1** (all subtests):

| Go test | Rust test | Status |
|---|---|---|
| TestExchangeRejectsUnusableTokens (5 subtests) | `exchange::tests::exchange_rejects_unusable_tokens` | ✅ |
| TestExchangeRetriesTransientFailures (5 subtests) | `exchange::tests::exchange_retries_transient_failures` | ✅ (real-time retry delays ~0.2–0.8s; Go's `synctest` has no Rust equivalent) |
| TestExchangeDoesNotFollowRedirects | `exchange::tests::exchange_does_not_follow_redirects` | ✅ |
| TestTokenReusesAnotherProcessesToken | `cache::tests::token_reuses_another_processes_token` | ✅ |
| TestTokenPublishesForOtherProcesses | `cache::tests::token_publishes_for_other_processes` | ✅ |
| TestInvalidateRemovesTheSharedToken | `cache::tests::invalidate_removes_the_shared_token` | ✅ |
| TestExpiryDecisionsFollowTheIssuersClock | `clock::tests::expiry_decisions_follow_the_issuers_clock` | ✅ |
| TestClockSkewIsLearnedFromTokenResponsesOnly (2 subtests) | `clock::tests::clock_skew_is_learned_from_token_responses_only` | ✅ |
| TestToken (14 subtests) | `token::tests::token_orchestration` | ✅ (renamed: a test fn called `token` would shadow the fn it tests) |
| TestInvalidate (2 subtests) | `token::tests::invalidate_orchestration` | ✅ (renamed for the same reason) |

Implementation changes forced by ported assertions:

- Go's `freshToken` wraps a credential-store failure as
  `fmt.Errorf("%w: %w", errNoCredentials, err)`, so
  `TestToken/"credential store failure is reported"` asserts the cause
  (`"boom"`) rides along. `HubError` gains `NoCredentialsCause { cause }`
  (`mod.rs`), matched by `is_no_credentials`; `fresh_token` now returns it.
- `TestToken/"a usable token survives a failed renewal"` exposed a fidelity
  bug in slice 2a's `token.rs`: Go's `await` re-reads the shared state when
  the attempt completes (a surviving `state.token` serves the caller even
  when the renewal itself failed), while the port returned the raw mint
  outcome. `await_inflight` now mirrors Go: state token if usable, else
  `last_err`.

`exchange.rs`/`token.rs` keep `#![allow(dead_code)]` until the servers/CLI
wire `token()` in (unchanged from 2a).

The four `tests` modules carry a module-level
`#![allow(clippy::await_holding_lock)]`: the hubauth test lock is a std
`Mutex` held across awaits on purpose — it serializes cases that mutate
process-global state (Go runs a package's tests sequentially), and each
`#[tokio::test]` runs on its own thread, so a blocked locker never stalls
the holder.

Gate: `cargo test -p ruagent-platform --lib hubauth` (21 passing) and the
full `cargo test -p ruagent-platform --lib` (337 passing), plus
`cargo clippy -p ruagent-platform --all-targets --no-deps -- -D warnings`
(clean), run in worktree `.wt/qw-d3`.

## 6. Follow-ups

- Wire `token()` into the servers/CLI, then drop the `allow(dead_code)`
  attributes on `exchange.rs`/`token.rs`.
