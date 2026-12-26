# ruagent-platform hubauth slice 1 port (owner: ru-platform-b)

Ports `pkg/hubauth` slice 1 — the self-contained, no-network/HTTP-exchange
half — into `crates/platform/src/hubauth/`. Companion to
`docs/port/platform.md`. Slice 2 (token acquisition/exchange: `token.go`,
`exchange.go`, `cache.go`) is deferred.

## 1. Go structure → Rust modules

| Go file | Rust module | Status |
|---|---|---|
| `clock.go` (`skewThreshold`, `clockSkew`, `now`, `learnClockSkew`) | `hubauth::clock` (`SKEW_THRESHOLD`, `CLOCK_SKEW_NANOS`, `now`, `learn_clock_skew`) | **done** |
| `expiry.go` (`ExpiryLeeway`, `Expiry`, `Expiring`, `ExpiringAt`, `parseClaims`) | `hubauth::expiry` (`EXPIRY_LEEWAY`, `expiry`, `expiring`, `expiring_at`, `parse_claims`) | **done** (`renewAt` deferred) |
| `identity.go` (`Identity`, `hubClaim`, `IdentityFromToken`, `stringField`) | `hubauth::identity` (`Identity`, `HUB_CLAIM`, `identity_from_token`, `string_field`) | **done** |
| `credentials.go` (`indexServer`, `tokenPrefix`, `isAccessToken`, `fingerprint`) | `hubauth::credentials` (`INDEX_SERVER`, `TOKEN_PREFIX`, `is_access_token`, `fingerprint`) | **done** (`dockerConfigCredentials` deferred) |
| — | `hubauth::mod` (module docs, re-exports of Go's exported API, test Mutex) | **done** |

Adaptations:

- `learnClockSkew(http.Header)` → `learn_clock_skew(date: Option<&str>)`: takes
  the raw `Date` header value (Go's `header.Get("Date")`) and parses it with
  `httpdate::parse_http_date`; a missing/unparseable value leaves the stored
  skew unchanged.
- Go `Expiry(token) (time.Time, bool)` → `expiry(token) -> Option<DateTime<Utc>>`.
- Go's zero `time.Time` (0001-01-01T00:00:00Z, unix `-62135596800`) is treated
  as expiring by `expiring_at`.
- Deferred: `renewAt` (needs the `token.go` constants `unknownExpiryTTL` /
  `renewBefore`) and `dockerConfigCredentials` (needs the Docker CLI
  credential-helper plumbing).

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

## 4. Follow-ups

- Slice 2: `token.go` / `exchange.go` / `cache.go` — `Token()`/exchange,
  `renewAt`, credential lookup (`dockerConfigCredentials`), and the two
  deferred clock tests above.
