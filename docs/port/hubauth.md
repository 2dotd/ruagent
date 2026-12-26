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

## 5. Follow-ups

- Slice 2b: fake-hub test harness (`helpers_test.go`), `TestToken`/
  `TestInvalidate`, exchange rejection/retry/redirect tests, the deferred
  clock/expiry tests, and wiring `token()` into the servers/CLI (then drop the
  `allow(dead_code)` attributes).
