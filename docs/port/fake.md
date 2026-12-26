# ruagent-fake port (`pkg/fake` + `pkg/recording` → `fake`)

Owner: `qw-g1`. Crate: `crates/fake` (`ruagent-fake`). Go reference: `docker-agent/pkg/fake`
(29 test funcs: 12 in `proxy_test.go`, 15 in `proxy_gateway_test.go`, 2 harness in
`main_test.go`) plus `pkg/recording`.

## Structure / Go → Rust mapping

| Go file | Rust module (`crates/fake/src/`) |
|---|---|
| `proxy.go` (Proxy, record/replay transports, gateway auth, encrypted-config scrub) | `proxy.rs` |
| `streaming_recorder.go` | `streaming_recorder.rs` |
| `pkg/recording/recording.go` (cassette format, recorder) | `recording.rs`, `vcr/` (`cassette.rs`, `recorder.rs`) |
| (HTTP plumbing shared with gateway/evaluator logic) | `transport.rs` (`RoundTripper`, `ProxyRequest`/`ProxyResponse`, `HttpTransport`) |
| (`pkg/environment` helpers used by the proxy) | `environment.rs` (`is_trusted_docker_url`, `remove_encrypted_config`, `ENCRYPTED_CONFIG_DIGEST_HEADER`) |
| (request matching) | `matcher.rs` (`default_matcher`, `evaluator_matcher` paths) |

Integration tests live in `crates/fake/tests/` (`proxy_test.rs`, `proxy_gateway_test.rs`,
`common/mod.rs`) — chosen over a `proxy/tests.rs` unit-test module so the port touches no
production file (`proxy.rs` has no `mod tests` declaration to edit). `common/mod.rs` is the
`httptest.NewServer` / `hostRewriteRoundTripper` equivalent (`spawn_server`, `HostRewrite`).

## Design patterns mapping

- Go `t.Setenv` → `_with` seams: `api_key_header_updater_with` / `gateway_auth_header_updater_with`
  take an `EnvLookup` closure instead of mutating process env.
- `httptest.NewServer` → `common::spawn_server` (hyper server on an ephemeral loopback port).
- `hostRewriteRoundTripper` → `common::HostRewrite`.
- `context.Context` cancellation in `stream_copy` → `Writer` + cancel token
  (`GateFuture` / `StreamEventGate` gates the gated-copy test).
- `testing/synctest`-style time control → real tokio time (`simulated_stream_copy` test asserts
  elapsed ≥ 3× the 10 ms event delay; deterministic under tokio's test timer).
- Go `interfaceRoundTripper` closures → `RoundTripper` trait objects (`SharedTransport`).

## Deviations

- **Production fix (`proxy.rs`, reported to `mgr-g`)**: the HTTP response body
  stream never terminated after the copy task finished — `Writer`'s monitor task
  holds the channel's last sender until the receiver drops, so `channel_body`
  never saw EOF and any client reading the response body (`resp.text()`,
  `collect()`) hung forever. Go's `net/http` ends the response when the handler
  returns; the port lacked that end-of-stream signal (untested until now — the
  `proxy.rs` TODO said the proxy tests were never ported). Fix: the copy task
  cancels the writer's token after completing, releasing the monitor and ending
  the stream. Three lines + comment in `Handler::handle`.
- **Coordinator rule (mgr-g)**: every async test in `proxy_gateway_test.rs` that
  waits on a server is wrapped in `common::deadline` (10s) so a hang fails fast
  instead of stalling the suite.
- **Evaluator-client tests (4)** are adapted at the transport/proxy level, not ported against a
  Go-style `evaluatorprovider` client: there is no Rust `evaluatorprovider` crate; the Rust
  equivalents exercise `recording_transport` / `replay_transport` + `start_streaming_recording_proxy*`
  directly. The behavioural guarantees (env provider key preserved, private origin stays direct,
  redirects never followed, custom gateway record/replay) are asserted identically.
- **`TestStartRecordingProxy_NoUpstreamScrubsEncryptedConfig`** passes in Go via the unknown-host
  400 path (upstream never reached, empty cassette saved). The Rust port asserts the 400
  explicitly — same mechanism, slightly stronger.
- **Matcher tests** (`default_matcher_normalizes_prompt_file_paths`,
  `evaluator_matcher_preserves_evidence`) were already ported inside `src/matcher.rs` as unit
  tests; their Rust fn names predate this ledger and do not normalize-match the Go names
  (`DefaultMatcher…` prefix dropped). Ledger rows below list the real Rust names.
- `streaming_recorder.rs` intentionally records no headers (security) and records the canonical
  provider URL in `record_url`; assertions follow the Rust behaviour where Go asserted on
  header round-trips that cannot leak.

## Test ledger

| Go test | Rust test | status |
|---|---|---|
| TestAPIKeyHeaderUpdater | `api_key_header_updater` | ported |
| TestAPIKeyHeaderUpdater_UnknownHost | `api_key_header_updater_unknown_host` | ported |
| TestTargetURLForHost | `target_url_for_host` | ported |
| TestTargetURLForHost_RewritesRequestURL | `target_url_for_host_rewrites_request_url` | ported |
| TestIsStreamResponse | `is_stream_response` | ported |
| TestStreamCopy_ContextCancellation | `stream_copy_context_cancellation` | ported |
| TestStreamCopy_NormalCompletion | `stream_copy_normal_completion` | ported |
| TestSimulatedStreamCopy_SSEEvents | `simulated_stream_copy_sse_events` | ported |
| TestSimulatedStreamCopy_ContextCancellation | `simulated_stream_copy_context_cancellation` | ported |
| TestDefaultMatcherNormalizesPromptFilePaths | `normalizes_prompt_file_paths` (in `src/matcher.rs`) | ported — fn name pre-dates ledger; see Deviations |
| TestGatedStreamCopy | `gated_stream_copy` | ported |
| TestEvaluatorMatcherPreservesEvidence | `evaluator_matcher_preserves_evidence` (in `src/matcher.rs`) | ported — fn name pre-dates ledger; see Deviations |
| TestStartRecordingProxy_EncryptedConfigSecrecy | `start_recording_proxy_encrypted_config_secrecy` | ported |
| TestStartRecordingProxy_NoUpstreamScrubsEncryptedConfig | `start_recording_proxy_no_upstream_scrubs_encrypted_config` | ported — see Deviations (400 path) |
| TestGatewayTargetURL | `gateway_target_url` | ported |
| TestGatewayAuthHeaderUpdater | `gateway_auth_header_updater` | ported |
| TestStartRecordingProxy_UpstreamGateway | `start_recording_proxy_upstream_gateway` | ported |
| TestStartRecordingProxy_UpstreamGateway_UnknownHost | `start_recording_proxy_upstream_gateway_unknown_host` | ported |
| TestStartRecordingProxy_UpstreamGateway_MissingForwardHeader | `start_recording_proxy_upstream_gateway_missing_forward_header` | ported |
| TestStartStreamingRecordingProxy_InvalidGatewayURL | `start_streaming_recording_proxy_invalid_gateway_url` | ported |
| TestStartRecordingProxy_NoGatewayRejectsUnknownHost | `start_recording_proxy_no_gateway_rejects_unknown_host` | ported |
| TestTypeSafeRecordingAndReplay | `type_safe_recording_and_replay` | ported |
| TestEvaluatorRecordingGatewayDoesNotLeakCredentials | `evaluator_recording_gateway_does_not_leak_credentials` | ported |
| TestEvaluatorRecordingPreservesEnvironmentProviderKey | `evaluator_recording_preserves_environment_provider_key` | adapted — transport-level; see Deviations |
| TestEvaluatorRecordingPrivateOriginStaysDirect | `evaluator_recording_private_origin_stays_direct` | adapted — transport-level; see Deviations |
| TestEvaluatorRecordingNeverFollowsRedirects | `evaluator_recording_never_follows_redirects` | adapted — transport-level; see Deviations |
| TestCustomEvaluatorGatewayRecordingReplay | `custom_evaluator_gateway_recording_replay` | adapted — transport-level; see Deviations |
| TestMain | — | skipped — Go test harness (TestMain), not a test |
| TestTempHomeIsolation | — | skipped — harness env isolation, N/A for Rust per-process env seams |

Counts: 29 Go tests = 23 ported + 4 adapted + 2 skipped.

## Observations for `mgr-g`

- `docker/parity.py` has **no `pkg/fake` entry** in its RULES/CRATES mapping, so the report's
  crate column will not pick these up automatically; the ledger rows above are scanned by
  `ledger()` regardless (it globs `docs/port/*.md`). A mapping entry may be wanted.