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
| `pkg/promptattach` | pending | |
| `pkg/hubauth` | pending | |
| `pkg/telemetry` | pending | |
| `pkg/desktop` | pending | |

## Tests

| Module | Tests | Notes |
|---|---|---|
| `useragent` | 7 | Go `TestSetIdentity` + desktop-seam/override/replace edges; global provider state under `crate::test_lock` |
| `cache` | 24 | All 16 Go `cache_test.go` tests 1:1 (subtests of `storeMakesSiblingEntriesVisible` split into two) + 5 edge tests (empty file, JSON null/bad shapes, deleted file, trim-before-lower, sibling-key preservation); threads for the concurrency tests; no global state touched, so no `test_lock` needed |
| `upstream` | 18 | All 11 Go `headers_test.go` test funcs 1:1 (redirect-behavior matrix driven by a local `drive_redirects` helper — reqwest follows redirects internally so per-hop header forwarding is tested by resolving on redirect and comparing what the mock saw) + 7 edge tests (bracket-notation rewrite, expander edge cases, origin normalization incl. IPv4-mapped IPv6 + default ports, downgrade guard, invalid header skip, custom resolver per-request invocation); wiremock for HTTP; no global state, no `test_lock` |
| `attachment` | 20 | All 13 Go test funcs 1:1 with every table subcase kept — `decide_test.go` (2): TestDecide (8 cases) → `decide`, TestDecideExplicitTextIgnoresBinaryMIMECapabilities (4 MIMEs) → `decide_explicit_text_ignores_binary_mime_capabilities`; `envelope_test.go` (8): → `txt_envelope_body_cannot_close_the_envelope`, `txt_envelope_no_delimiter_survives_in_the_body` (14 variants), `txt_envelope_nested_delimiters_leave_no_residue`, `txt_envelope_unrelated_markup_is_preserved` (6 fragments), `txt_envelope_prefix_extending_tag_is_defused`, `txt_envelope_shape`, `txt_envelope_distinct_documents_get_distinct_tags`, `txt_envelope_empty_body`; `redact_test.go` (3): TestRedactPayloads (6 cases + invalid) → `redact_payloads`, TestRedactRequest → `redact_request`, TestRedactPayloadsRegistered (8 cases) → `redact_payloads_registered`. Plus 7 edge tests: `slugify_cases`, `defuse_delimiters_scope_and_stability`, `redact_envelope_cases`, `redact_string_data_uri_cases`, `mentions_and_redacts_arguments`, `redact_payloads_decodes_first_value_only`, `with_plain_text_marks_context_only`. JSON assertions compare parsed `Value`s (testify `JSONEq` semantics); the two tests that MUTATE the global redaction registry hold `crate::test_lock` |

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

Validation: `cargo test -p ruagent-platform` (never --workspace).