# ruagent-a2a port

Owner: `qw-d4`. Crate: `crates/a2a`.
Source of truth: `docker-agent/pkg/a2a` + the a2a-go v2.6.0 SDK surface it exercises
(`github.com/a2aproject/a2a-go/v2@v2.6.0`: `a2a/`, `internal/jsonrpc`, `internal/sse`, `errordetails/`).
Deps: core, runtime, teamloader, tools, platform, support, configload + rusqlite (bundled), uuid, axum, tower-http, chrono, base64, url, regex, futures.

Landed so far: skeleton (`Cargo.toml`, `lib.rs`), module 1 (`error`, `types`, `jsonrpc`,
`sse`, `seam`, `ctx`), support module `gourl`, module 2 (`a2astore`). Pending: `pushsender`,
`approval`, `executor_wrapper`, `adapter`, `server` (commented out in `lib.rs` until written).

## Go → Rust mapping

| Go | Rust | Status |
|---|---|---|
| a2a-go `a2a/core.go` (Message, Task, TaskStatus, Artifact, events, StreamResponse, requests) | `types.rs` | done (serde wire names 1:1 vs struct tags; `Part` untagged-enum codec via `PartVisitor`) |
| a2a-go `a2a/agent.go`, `push.go` (AgentCard, AgentInterface, AgentCapabilities, AgentExtension, AgentSkill, PushConfig, PushAuthInfo) | `types.rs` | done (security requirements/schemes kept as raw `Value` pass-through) |
| a2a-go `a2a/errors.go` + `errordetails/` (ErrorInfo, Typed details, 17 sentinels) | `error.rs` | done |
| a2a-go `internal/jsonrpc` (envelope, RpcError, IsValidID, decode-error classification) | `jsonrpc.rs` | done |
| a2a-go `internal/sse` (headers, data frames, keep-alive, event parsing) | `sse.rs` | done |
| docker-agent `pkg/httpsec` (ParseOrigins, BearerAuth, validateOrigin) — provisional | `seam.rs` (`HttpSec`, `FallbackHttpSec`, `OriginMatcher`) | done; full port lands in `crates/support` (qw-c3), seam collapses to re-export |
| a2asrv `Ctxt` (typed context subset used by a2a) | `ctx.rs` | done (subset) |
| Go `net/url` semantics used by `a2astore.validateConfig` + `httpsec.validateOrigin` | `gourl.rs` | done — see Deviations |
| `pkg/a2a/a2astore` (`lock.go`, `lock_unix.go`, `private_unix.go`, `push.go`, `tasks.go`) | `a2astore/` (`mod`, `lock`, `private`, `push`, `tasks`) | done (Unix only) |
| `pkg/a2a/pushsender/sender.go` | `pushsender` | pending |
| `pkg/a2a/approval*.go` | `approval` | pending |
| `pkg/a2a/executor_wrapper.go` | `executor_wrapper` | pending |
| `pkg/a2a/adapter*.go` | `adapter` | pending |
| `pkg/a2a/server*.go` + a2asrv handler | `server` | pending |
| testdata YAMLs | `crates/a2a/tests/testdata/*.yaml` | copied byte-identical (md5 verified) |

## Test ledger (gate rule: Go `func Test` + subcases → matching Rust tests)

### Module 2 — `a2astore` (24 Rust vs 19+2-subcase Go; Windows file N/A)

| Go (`pkg/a2a/a2astore/`) | Rust (`crates/a2a/src/a2astore/`) |
|---|---|
| `lock_test.go` `TestNewRejectsStoreInUse` | `tests::new_rejects_store_in_use` (+ extra `lock::tests::lock_is_exclusive_per_directory` covering exclusivity & release-on-drop directly) |
| `private_unix_test.go` `TestStoreFilesAreOwnerOnly` | `tests::store_files_are_owner_only` + `private::tests::prepare_private_tightens_permissions` |
| `private_unix_test.go` `TestNewRejectsSymlinkedDir` | `tests::new_rejects_symlinked_dir` + `private::tests::prepare_private_rejects_symlinked_dir` |
| `private_windows_test.go` `TestStoreFilesAreOwnerOnly` (2 subcases) | N/A — Windows-only (LockFileEx); port targets Unix, deviation below |
| `push_test.go` `TestSaveGeneratesIDAndRoundTrips` | `push::tests::save_generates_id_and_round_trips` |
| `push_test.go` `TestSavePreservesProvidedIDAndAuth` | `push::tests::save_preserves_provided_id_and_auth` |
| `push_test.go` `TestSaveUpsertsExistingConfig` | `push::tests::save_upserts_existing_config` |
| `push_test.go` `TestGetMissingReturnsNotFound` | `push::tests::get_missing_returns_not_found` |
| `push_test.go` `TestListMultipleAndEmpty` | `push::tests::list_multiple_and_empty` |
| `push_test.go` `TestDeleteIsIdempotent` | `push::tests::delete_is_idempotent` |
| `push_test.go` `TestDeleteAll` | `push::tests::delete_all` |
| `push_test.go` `TestValidationErrors` (t.Run ×8 map cases) | `push::tests::validation_errors` (same 8 cases; wire-parse via `gourl`) |
| `push_test.go` `TestPersistenceAcrossReopen` | `push::tests::persistence_across_reopen` |
| `push_test.go` `TestReturnedConfigIsCopy` | `push::tests::returned_config_is_copy` (owned values ⇒ copy by construction) |
| `tasks_test.go` `TestTaskCreateGetRoundTrip` | `tasks::tests::task_create_get_round_trip` |
| `tasks_test.go` `TestTaskOwnershipIsMasked` | `tasks::tests::task_ownership_is_masked` |
| `tasks_test.go` `TestTaskUpdateVersioning` | `tasks::tests::task_update_versioning` |
| `tasks_test.go` `TestTaskListFiltersAndPaginates` | `tasks::tests::task_list_filters_and_paginates` |
| `tasks_test.go` `TestFailInterrupted` | `tasks::tests::fail_interrupted` |
| `tasks_test.go` `TestTaskPersistenceAcrossReopen` | `tasks::tests::task_persistence_across_reopen` |
| — (Go `DirFor` untested) | extra: `tests::dir_for_appends_suffix` |
| — (Go `sqliteFiles` untested) | extra: `private::tests::sqlite_files_lists_sidecars` |

### Module 1 — wire types / errors / jsonrpc / sse / seam / ctx (48 Rust vs 25 Go funcs + subcases)

Go-side sources are the SDK's own tests (the types are hand-rolled serde mirrors of the
Go struct tags) plus docker-agent `pkg/httpsec` for the seam:

| Go | Rust |
|---|---|
| errordetails `TestErrorDetailsJSONCodec` (+2 subcases) | `error::tests::{error_info_round_trip, error_info_with_metadata_round_trip, typed_missing_at_type_defaults_to_struct, typed_non_string_at_type_kept_and_defaults_to_struct, typed_serialize_does_not_mutate_source, error_info_meta_merges_into_existing_detail}` + extras `kind_code_reason_table_consistent`, `a2a_error_display_prefers_message` |
| `a2a/json_test.go` `TestContentPartsJSONCodec` (+`…UnknownType`) | `types::tests::{part_text_round_trip_flattened, part_data_round_trip, part_raw_is_base64_on_the_wire, part_with_filename_and_media_type, part_empty_url_skipped_on_serialize, part_requires_exactly_one_content}` |
| `a2a/json_test.go` `TestTaskState`, `TestMessageRole` | `types::tests::{task_state_wire_strings, message_role_wire_strings}` |
| `a2a/json_test.go` `TestAgentCardParsing` | `types::tests::agent_interface_defaults_protocol_version` (card wire names incl. `protocolBinding`/`protocolVersion` camelCase) |
| `a2a/json_test.go` `TestSecurityScheme*`, `TestSecurityRequirements*` | covered by raw `Value` pass-through fields (no behavior to mirror; noted as deviation) |
| `a2a/event_json_test.go` `TestEventJSON`, `TestEventMarshalJSON`, `TestUnmarshalEventJSON` (×2), `TestEventMarshalUnmarshalRoundtrip` | `types::tests::{stream_response_single_key_wrapper, stream_response_rejects_zero_and_two_events, send_message_result_serializes_as_stream_response, task_serialization_omits_empty_collections, new_submitted_task_fills_ids, list_tasks_request_omits_unspecified_status_and_zeroes, send_message_request_config_key, push_config_wire_names}` |
| `a2a/metadata_test.go` `TestMetadataCarrierImplementation` | `types::tests::uuid_ids_are_v7_strings` + metadata `Option<Map>` attrs (extra: `service_params_lowercases_keys`) |
| `internal/jsonrpc` `TestJSONRPCError`, `TestFromJSONRPCError` (+4 subcases) | `jsonrpc::tests::{to_jsonrpc_error_maps_kind_to_code_and_details, to_jsonrpc_error_keeps_extra_details_and_meta, from_jsonrpc_error_round_trip, from_jsonrpc_error_lenient_data_shapes, plain_error_becomes_internal_error, server_request_id_validity, decode_error_classification}` |
| `internal/sse` `TestSSE_Success`, `TestSSE_LargePayload`, `TestSSE_MultiLineDataFieldsJoined`, `TestSSE_NoSpaceCompatibility` | `sse::tests::{data_frame_shape, parse_single_event, parse_joins_multiline_data, parse_no_space_after_colon, parse_body_sync_helper, parse_flushes_at_eof_without_trailing_blank, parse_no_empty_events, parse_skips_comments_and_id_lines}` |
| `pkg/httpsec` `TestParseOrigins`, `TestBearerAuth` | `seam::tests::{fallback_parse_origins_literals_and_patterns, fallback_parse_origins_rejects_bad_specs, fallback_bearer_matches}` (full httpsec suite lands with qw-c3's support port) |
| — | extra: `ctx::tests::{ctxt_builders, user_message_joins_text_parts}`, `gourl::tests::go_url_parse_cases` |

Validation state: `cargo test -p ruagent-a2a` → **72 passed, 0 failed**;
`cargo clippy -p ruagent-a2a --all-targets --no-deps -- -D warnings` → clean.

## Deviations

- **No ADK in Rust**: docker-agent's adapter speaks `google/adk-go` events. The Rust
  `adapter`/`executor` abstraction produces A2A events directly from the ruagent runtime
  event stream (pumpEvents mapping documented when `adapter` lands).
- **`gourl.rs` instead of the `url` crate for validation**: the `url` crate is WHATWG-based
  and diverges from Go `net/url` on inputs the ported validators must classify identically:
  `https:///cb` (crate host `cb`, Go `""` → missing-host error), `https://a.example.com`
  (crate path `"/"`, Go `""` → valid bare origin), `https://hook.example/%zz?sig=leak`
  (crate accepts, Go rejects `invalid URL escape`), `not a url` (crate errors, Go parses as
  relative reference with empty scheme). `gourl.rs` reimplements only the parse subset the
  validators need; `validateConfig` and `validateOrigin` consume it.
- **Windows files N/A**: `a2astore/lock_windows.go` + `private_windows.go` (LockFileEx /
  Windows ACLs) are not ported; Unix behavior only, marked in `a2astore` doc comments.
- **rusqlite is synchronous**: Go's `context.Context` cancellation has no rusqlite
  equivalent; store methods take no ctx (documented per-method). Blocking calls are short
  (local SQLite); the async server layer will call them via `spawn_blocking` where needed.
- **uuid 1.30 quirks**: `now_v4` does not exist (use `new_v4`); UUIDv7 = `now_v7`
  (`Version::SortRand`), v4 = `new_v4` (`Version::Random`). Task/push IDs generated as
  UUIDv7 strings when empty, matching Go `a2astore` behavior.
- **`UpdateRequest` without Event/PrevTask**: rusqlite `RETURNING version` covers the Go
  `(prev=0 OR version=prev)` optimistic-concurrency path; the SDK's event/notification
  fields are handled by the `server` layer when it lands.
- **TaskStatusUpdateEvent has no `final` field**: a2a-go v2.6.0's struct doesn't carry one
  (docker-agent's `isFinalStatus` is local logic); Rust mirrors the SDK exactly.
- **SecurityRequirements / SecuritySchemes** kept as raw `Value` pass-through (SDK tests for
  those types exercise marshaling we don't otherwise mirror).

## Seams (upstream APIs pending — notices sent)

- `seam::TeamSource` — `teamloader::load` (qw-a1); a2a depends on the trait, not the impl.
- `seam::SessionStoreExt::get_session_by_origin` — **landed on main** (`77fbf71`, qw-d1):
  empty id → "session ID cannot be empty"; unknown id OR origin mismatch →
  "session not found: <id>". `seam::is_session_not_found` keys off that text; adapter will
  wire the real store when it lands.
- `seam::HttpSec` — temporary `FallbackHttpSec` until qw-c3 ports `pkg/httpsec` →
  `crates/support/src/httpsec`.
