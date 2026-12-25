# ruagent-support httpsec port (owner: qw-c3)

Ports Go `pkg/httpsec` (DNS-rebinding host guard, static bearer auth, CORS
origin matcher, listener auth check) into `crates/support/src/httpsec/`.
Go ships these as `http.Handler` wrappers on Echo/net-http; this port exposes
each check as plain predicates plus tower `Layer`/`Service` pairs that compose
with any service stack (axum's `Router::layer` included — one composition test
in `mod.rs` proves it).

## 1. Go structure → Rust modules

| Go file(s) | Rust module | Status |
|---|---|---|
| `httpsec.go` (`ParseOrigins`/`OriginMatcher`/`validateOrigin`) | `httpsec::origin` (`parse_origins`, `OriginMatcher`) | **done** (commit `7338ff8`) |
| `httpsec.go` (`BearerAuth`) | `httpsec::auth` (`bearer_authorized`, `request_authorized`, `unauthorized_response`, `bearer_auth` Layer/Service) | **done** |
| `host.go` (`LoopbackHost`/`isLoopbackHost`) | `httpsec::host` (`host_header_allowed`, `is_loopback_host`, `loopback_host` Layer/Service) | **done** |
| `host.go` (`ValidateListenerAuth`) | `httpsec::host` (`ListenerAddr`, `validate_listener_auth`) | **done** |
| `httpsec_test.go` `TestPackageDoesNotDependOnEcho` | — | n/a (see §4) |

Public API (`mod.rs` re-exports): `parse_origins`, `OriginMatcher`,
`bearer_auth`, `bearer_authorized`, `request_authorized`,
`unauthorized_response`, `BearerAuthLayer`, `BearerAuthService`,
`loopback_host`, `host_header_allowed`, `is_loopback_host`,
`validate_listener_auth`, `ListenerAddr`, `LoopbackHostLayer`,
`LoopbackHostService`.

## 2. Patterns and their mapping

- **`http.Handler` wrapper → tower `Layer`/`Service`.** Go's
  `LoopbackHost(next)` / `BearerAuth(token)(next)` become
  `loopback_host()` / `bearer_auth(token)` layers. Design: generic
  `type Response = Response<ResBody>` (the tower-http
  `ValidateRequestHeader` pattern) — a boxed-body design was tried and
  abandoned because axum-core 0.5.6 has no `IntoResponse` for `BoxBody`, so
  `Response<BoxBody>` fails `Router::layer`'s bounds. Rejections short-circuit
  via `Box::pin(std::future::ready(Ok(...)))`; pass-through forwards the
  unboxed inner future. Bounds: `S::Error: Send + 'static`,
  `S::Future: Send + 'static`, `ResBody: Send + 'static` plus
  `From<&'static str>` (host) / `Default` (auth) for the rejection body.
- **`r.Host` → `request_host(&Request)`.** `http::Request` has no `.host()`
  method; the helper reads the `Host` header, falling back to
  `uri().authority()` (HTTP/2 delivers `:authority` there). A missing Host
  maps to Go's `r.Host == ""` → reject; a present-but-non-UTF-8 header yields
  `None` → reject (fail closed).
- **`LoopbackHost` check → `host_header_allowed`.** Go:
  `url.Parse("//" + r.Host)`, then `err != nil || u.Host != r.Host ||
  u.User != nil || !isLoopbackHost(u.Hostname())` → 403. Port: authority =
  host up to first `['/', '?', '#']`; any `@` in the authority → false
  (covers both userinfo and invalid-authority rejects); `parse_host("",
  authority)` err → false; `cleaned != host.as_bytes()` → false (unescape
  only shrinks, so equality ⇒ authority == host, escape-free; catches tails
  and percent-cleaning); then `is_loopback_host(hostname_of(authority))`.
  Rejection mirrors Go's `http.Error(w, "invalid Host header", 403)` exactly:
  status, `Content-Type: text/plain; charset=utf-8`,
  `X-Content-Type-Options: nosniff`, `"invalid Host header\n"` body — pinned
  by `rejection_response_shape` and the composition test.
- **`net.ParseIP`/`IsLoopback` → `go_parse_ip`/`ip_is_loopback`.** Go 1.17+
  `ParseIP` delegates to `netip.ParseAddr` then rejects zones; no string
  parses as both v4 and v6, so try-`Ipv4Addr`-then-`Ipv6Addr` mirrors the
  dispatch (std matches netip acceptance: leading zeros, five-octet v4,
  `127.1`, `%` zones all reject — verified empirically against Go 1.26).
  `IsLoopback`: `To4()` is IPv4-mapped only, so 4-in-6 (`::127.0.0.1`) is
  **not** loopback in Go; `to_ipv4_mapped().is_some_and(is_loopback) ||
  is_loopback()` mirrors that exactly.
- **`BearerAuth` credential check → `bearer_authorized`/`request_authorized`.**
  Go: `strings.CutPrefix(header, "Bearer ")` + `subtle.ConstantTimeCompare`.
  Port: `strip_prefix` (case-sensitive, same as CutPrefix) + `subtle::ct_eq`
  (same length short-circuit — the length itself is not secret). Signatures
  match the temporary `crates/serve/src/mcp/httpsec.rs` (Team F) drop-in:
  `bearer_authorized(Option<&str>, &str) -> bool` and
  `request_authorized(&HeaderMap, &str) -> bool`. Go's 401 writes **no body**
  (`w.WriteHeader(401)` only), so `unauthorized_response<ResBody: Default>()`
  builds an empty-body 401 with `WWW-Authenticate: Bearer` — faithful, and
  generic because Team F's module returned an axum `Response` (unmirrorable
  without an axum dep; infers in axum return position or via turbofish).
- **`ValidateListenerAuth` type switch → `ListenerAddr` enum.** Go's
  `net.Addr` (`*net.TCPAddr` / `*net.UnixAddr`) → `ListenerAddr::Tcp(SocketAddr)`
  / `Unix(PathBuf)`. Guard: `token.is_empty() && !ip_is_loopback(&socket.ip())`
  → `Err` with Go's exact message ("non-loopback TCP listeners require
  --auth-token; use a loopback address or local socket for unauthenticated
  access"), pinned by `listener_error_message_exact`. Checking the bound
  address also covers inherited-fd listeners (Go doc comment).
- **Deps** (lib): `http`, `tower-layer`, `tower-service`, `subtle`, plus the
  crate's existing `regex` (origin patterns). Dev-only: `axum`, `bytes`,
  `http-body-util` for the composition test. No web framework in the lib
  build — the spirit of `TestPackageDoesNotDependOnEcho`.

## 3. Deviations from Go

1. **Unicode `EqualFold` (stricter, fail closed).** Go's `isLoopbackHost`
   compares "localhost" with `strings.EqualFold` (Unicode simple case
   folding): fullwidth `ＬＯＣＡＬＨＯＳＴ` → 204. The port folds ASCII only
   → 403. Clients never send non-ASCII Host headers (IDNA hosts are punycode
   on the wire); pinned by `unicode_localhost_is_stricter`.
2. **Zone IDs.** Go's `ParseIP("fe80::1%en0")` parses then rejects via the
   `Zone() != ""` check → not loopback; std's `Ipv6Addr` rejects `%` at parse
   → same result. Bracketed `[fe80::1%25en0]`: Go's `parseHost` accepts it but
   `LoopbackHost` rejects anyway (`u.Host "[fe80::1%en0]" != r.Host`) → 403;
   the port's predicate rejects → identical middleware outcome. Pinned by
   `bracketed_zone_id_rejected`.
3. **netip error text.** Go's bracketed invalid-IP error is
   `invalid host: ParseAddr(...)`; the port's `parse_host` error text differs
   (`invalid host: invalid address "..."`). Same `Err` outcome at every call
   site; only the message string differs.
4. **Nil-IP listener (unrepresentable).** Go's `*net.TCPAddr{}` test case
   carries a nil IP; `SocketAddr` always has a concrete IP. Nil-IP behaves
   identically to unspecified in Go (non-loopback → error), so the wildcard
   cases (`0.0.0.0` / `::`) cover the semantics — `go_unspecified` documents
   the collapse.
5. **Non-UTF-8 Host header.** `http::Request` rejects such headers at parse
   time (Go's real net/http server does too — only `httptest.NewRequest`
   bypasses); `request_host` returns `None` → reject. Control-byte hosts are
   covered at predicate level only (`control_character_host`).
6. **Empty configured token.** `bearer_authorized(Some("Bearer "), "")` →
   `true`: Go's `ConstantTimeCompare("", "") == 1`, so the port is faithful,
   not a bug — pinned by `empty_configured_token_authenticates_bare_prefix`.
7. **Origin slice (commit `7338ff8`)**: regex error text differs from Go's
   (`invalid CORS regex: ...` wraps the `regex` crate's message); `Literals()`
   returns a borrow (`&[String]`) where Go clones; the `url` crate was dropped
   in favour of hand-rolled parsing matching `net/url` semantics.

## 4. `TestPackageDoesNotDependOnEcho`

No direct Rust analog: the module's non-test dependencies are `http`,
`tower-layer`, `tower-service`, `subtle`, and the crate's existing `regex` —
no web framework. `axum` appears only as a dev-dependency for the single
composition test. Noted in `mod.rs` docs.

## 5. Test inventory (gate: Go subcases ↔ Rust tests)

Go side (counted per ported file): `TestLoopbackHost` 21 subcases,
`TestValidateListenerAuth` 8, `TestBearerAuth` 5, `TestParseOrigins` 14,
`TestPackageDoesNotDependOnEcho` 1 (n/a). Rust side: **106 httpsec tests**
(`cargo test -p ruagent-support httpsec`), full crate suite **319 passed**.

| Go subcase | Rust test(s) |
|---|---|
| TestLoopbackHost ×21 (1:1) | `go_loopback_case!` ×21: `go_localhost`, `go_local_host_upper_port`, `go_ipv4_loopback_port`, `go_ipv4_127_0_0_2`, `go_bracketed_v6_port`, `go_bracketed_v6`, `go_bracketed_v4_mapped`, `go_attacker_port`, `go_subdomain_attacker`, `go_private_port`, `go_wildcard_v4_port`, `go_wildcard_v6_port`, `go_underscore`, `go_agent`, `go_empty_host`, `go_userinfo_attacker`, `go_userinfo_host`, `go_path`, `go_query`, `go_fragment`, `go_bad_port` |
| TestValidateListenerAuth ×8 (1:1, each run with token `""` and `"secret"`) | `go_ipv4_loopback`, `go_ipv6_loopback`, `go_ipv4_wildcard`, `go_ipv6_wildcard`, `go_unspecified` (collapse, §3.4), `go_private`, `go_public`, `go_unix` |
| TestBearerAuth ×5 (1:1) | `go_missing`, `go_wrong_scheme`, `go_wrong_token`, `go_empty_token`, `go_matching_token` |
| TestParseOrigins ×14 (1:1) | `origin::tests` — 48 tests (commit `7338ff8`; subcase-per-test plus `Match`/`MatchPattern`/`Literals`/`HasPatterns` edge tables) |
| — edges beyond Go | host: `rejection_response_shape`, `localhost_with_empty_port`, `port_only_hostnames`, `trailing_dot_host`, `percent_escaped_host_rejected`, `control_character_host`, `bare_ipv6_needs_brackets`, `unclosed_bracket_host`, `leading_zero_ipv4`, `bracketed_zone_id_rejected`, `unicode_localhost_is_stricter`, `userinfo_with_at_in_tail_only`, `is_loopback_host_table` (20 rows vs Go 1.26), `listener_error_message_exact`, `mapped_loopback_listener`; auth: `bearer_authorized_table` (10 rows), `empty_configured_token_authenticates_bare_prefix`, `request_authorized_reads_header`, `unauthorized_response_shape`, `unauthorized_response_body_is_empty` |
| — axum composition (mod.rs) | `authorized_loopback_request_reaches_handler`, `rebinding_host_is_rejected_before_auth`, `missing_token_is_rejected_after_host_check`, `missing_host_header_is_rejected` |

Per-file Rust counts: `origin` 48, `host` 44 (21+8 Go + 15 edges), `auth` 10
(5 Go + 5 edges), `composition_tests` 4. Go subcases for host+auth: 34 →
Rust: 29 Go-mirror + 20 edges + 4 composition = 53 ≥ 34. Middleware tests
drive the `Service` directly (framework-free); the single axum `Router` test
covers layer composition and ordering (loopback outermost, matching a
Go-style `LoopbackHost(BearerAuth(handler))` stack).

## 6. Validation

- `cargo test -p ruagent-support` → 319 passed, 0 failed.
- `cargo clippy -p ruagent-support --all-targets --no-deps -- -D warnings` → clean.
- `cargo clippy -p ruagent-support --all-targets -- -D warnings` → clean.