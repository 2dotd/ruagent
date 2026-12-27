# `ruagent-tools::skills` port notes

Owner: `qw-c4` (mgr-coordinated). Crate: `crates/tools`. Ports `pkg/skills` (9 Go source files + 8 Go test files).

Deps added to `crates/tools/Cargo.toml`: `sha2`, `hex`, `flate2`, `tar`, `url`, `reqwest`
(`default-features=false`, `rustls-tls`) + dev-dep `wiremock` — all versions already present in
`Cargo.lock` via other workspace crates (offline-safe).

Seam: exposes sync `load_local_skills(dir) -> Vec<Skill>` for `crates/sandbox/src/kit/seams.rs`
(`LocalSkills::load_local`, `KIT_SKILLS_SUBDIR = "skills"`). The sandbox owner wires the adapter;
`crates/sandbox` is NOT edited here. `crates/sandbox` does not depend on `ruagent-tools`, so the
seam `Skill { name, base_dir }` type stays in sandbox and this module returns its own `Skill`.

Status: **in progress** — slice-by-slice; see "Slice log" at the bottom.

## Module map

| Go file | Rust module |
|---|---|
| `skills.go` | `skills/mod.rs` (package root: `Skill`, `is_http_source`; `Load*` family) |
| `frontmatter.go` | `skills/frontmatter.rs` |
| `local.go` | `skills/local.rs` (✅ wired + real-tree green) |
| `expand.go` | `skills/expand.rs` (✅ wired + real-tree green) |
| `cache.go` | `skills/cache.rs` (✅ wired + real-tree green) |
| `remote.go` | `skills/remote.rs` (✅ wired + real-tree green) |
| `github.go` + `github_archive.go` | `skills/github.rs` (parsing slice ✅; download/archive/load pending) |
| `mcp.go` | `skills/mcp.rs` (⛔ BLOCKED — `ruagent-mcp` has no skill-provider API; see slice 7) |
| `skillsHTTPClient` package var (`cache.go:31-43`) + no-redirect GitHub copy (`github.go:238-240`) | `skills/http.rs` (✅ wired + real-tree green) |

Go `Skill` struct → Rust `skills::Skill` (snake_case fields; `Metadata` is `BTreeMap<String,String>`
for deterministic iteration; `Files`/`AllowedTools`/`Toolsets` are `Vec<String>`, empty == Go nil).

## Deviations

1. **`Load*` is `async`** (Go's is sync): the Rust `environment::Provider::get` is async, and
   GitHub token lookup + remote fetching are I/O. `load_local_skills` (sandbox seam) stays sync.
2. **Timestamps are epoch seconds (f64)** in `cacheMetadata` (`cached_at`, `expires_at`) and
   `githubResolution` (`checked_at`) instead of Go `time.Time` RFC3339. No Go test asserts the
   on-disk format; all semantics (stale-at-expiry, TTL windows) are preserved.
3. **`skillsHTTPClient` package var → injectable `Http`**: Go tests swap the var in `main_test.go`
   (loopback-allowing client); Rust tests construct `Http::for_tests()` and inject it via
   `load_with_warnings_from_dir_with_http`. Production path uses `Http::production()`
   (`client_for_allow_private_ips(30s, false)` = Go `NewSafeClient(30s, false)`; the GitHub client
   is the same SSRF-guarded client with `redirect::Policy::none()`, mirroring Go's
   `CheckRedirect = ErrUseLastResponse` copy).
4. **GitHub test host assertions**: Go's transport preserves `Host: api.github.com` when tests
   rewrite the URL to a loopback server; wiremock cannot assert that directly, so the rewrite
   helper adds an `x-original-host` header (verified empirically that reqwest passes a
   user-set `host` header through untouched — the rewrite restores the original `Host` value and
   records the original host in `x-original-host` for request-sequence assertions).
5. **Strict URL handling** (matching Go `net/url`, not the Rust `url` crate's leniency):
   - explicit port detection via raw-authority substring (the `url` crate normalizes `:443` away
     for https; Go's `u.Port()` keeps it → invalid GitHub source). Verified with go1.26.1.
   - query parsing is a strict manual parser (`Go url.ParseQuery` errors on `%zz`; the `url`
     crate's `query_pairs()` would silently pass it). `+` decodes to space; bare keys → `[""]`.
     Verified with go1.26.1.
   - path segments are percent-decoded manually (Go `url.PathUnescape` errors on malformed
     escapes); `%2F` stays inside one segment (Go splits `EscapedPath` on `/` *before*
     unescaping).
   - `QueryEscape`/`PathEscape` semantics for `cacheKey` and the commits API were verified
     against go1.26.1: QueryEscape leaves `A-Za-z0-9-_.~` and maps space→`+`, everything else
     `%XX`; PathEscape additionally leaves `$&+=` and maps space→`%20`.
6. **singleflight**: Go `golang.org/x/sync/singleflight.Group` for `githubLoads` (shares in-flight
   results *including errors*; `DoChan` semantics) → a small watch-channel-based
   `GitHubLoads` in `github.rs`. `support::memoize` deviates (does not share errors), so it is
   not used. Deviation: when the leading caller cancels, Go's shared work fails via the child
   `loadCtx` for every waiter; here waiters re-run as new leaders (more useful, same observable
   behavior under non-canceling concurrency tests).
7. **`cache_isolation_test.go`** (re-exec infra in Go) adapts to the `paths` override mechanism:
   `paths::set_root`/`set_cache_dir` are process-wide RwLock overrides; the regression assertions
   (cache resolves inside the overridden root, preset roots stay empty) map onto them without a
   child-process re-run. Approved by mgr-c.
8. **Corrupted-checksum error text**: Go `archive/tar`+`gzip` says `invalid checksum`; flate2 says
   `corrupt gzip stream does not have a matching checksum`. The ported test asserts the error
   contains `checksum` (true for both).
9. **Staging dirs in `download()`**: Go `os.MkdirTemp(dir, ".download-")`; `tempfile` is a
   dev-only dep here, so production uses a `rand`-suffixed `create_dir` loop.
10. **Env-var-dependent tests** (Go `t.Setenv("HOME")`, `t.Chdir`): Rust tests pass `dir`
    explicitly via `load_with_warnings_from_dir` and serialize HOME-mutating tests behind a
    mutex guard instead of mutating global state in parallel.
11. **`LoadWithWarningsFromDir` test injection**: Go tests rely on the swapped package var;
    Rust tests call `load_with_warnings_from_dir_with_http(ctx, sources, env, dir, &http)`.
12. **`Runner` is `Arc<dyn Fn(&Context, String) -> BoxFuture<'static, Result<String, Error>> +
    Send + Sync>`**: a plain generic `Fn` bound cannot encode the input-lifetime borrow in a
    boxed future; Go's `func(ctx, command) (string, error)` maps to this.
13. **Go `ExpansionAbort` (open marker interface) → concrete transparent wrapper
    `ExpansionAbortError`**: anyhow cannot downcast to trait objects, so fatal errors are wrapped
    with `expand::abort(err)` and detected with `errors::find::<ExpansionAbortError>`.
14. **`*exec.ExitError` → `expand::ExitError`**; the ported stderr test asserts the message shape
    (`exit status 7: failure`) instead of a typed downcast, because `errors::find` cannot reach
    causes nested inside a `Joined` carried through an anyhow chain (Go's `errors.As` walks
    `Unwrap` trees natively; the port's `find` walks `Joined`/anyhow chains but not
    `Joined`-inside-anyhow-context combos in that test's shape).
15. **`commandOutputBuffer.String` is lossy on invalid UTF-8** (Go hands raw bytes to
    `bytes.Buffer.String`; no Go test exercises invalid UTF-8).
16. **Go's stderr-goroutine "close stdout on read error" safety valve** has no direct tokio
    equivalent; cancellation (select on `ctx.cancelled()`) + `kill_on_drop` covers the hang case,
    and the inherited-pipes tests verify it.
17. **`commandTimeout` via `tokio::time::timeout`**: parent-cancel vs deadline classification
    mirrors Go's `ctx.Err()` / `commandCtx.Err()` check order (cancel checked first, wins).
18. **`TestDiskCache_FileSizeLimit` chunked axis collapses**: Go exercises a chunked response
    (`Flush` before the body); wiremock always sets Content-Length, so the chunked subcases
    repeat the same assertions. reqwest handles transfer framing transparently and the limit
    logic is fully exercised by the size axis (max-1 / max / max+1).
19. **Cancellation during a body *read***: Go's request context also interrupts an in-progress
    `io.ReadAll`; the port races cancellation only around connect/send (`http_get`). A hostile
    stream stays bounded by the 30s client timeout + the 1 MB `read_limited` cap.
20. **wiremock 0.6.5 matcher composition (corrected)**: `MockBuilder::and` DOES exist
    (mock.rs), alongside `matchers::{method, path, path_regex, …}` and a blanket `Match` impl for
    `Fn(&Request) -> bool` closures. The original slice-4 note claimed `.and` was missing — that
    was wrong (slice 5's scratch compile confirms `Mock::given(method("GET")).and(path("/…"))`
    builds fine). cache.rs's oversized test keeps its single-closure form (equivalent, already
    gated); remote.rs tests use the `method(…).path(…)` form. At equal priority, mount order
    decides precedence; unmatched requests get wiremock's documented default 404.

## Test mapping (Go func ↔ Rust test)

Per coordinator gate: every Go `func Test` (+ table subcases) listed with its Rust counterpart.
`✅` = ported and passing; `⏳` = pending slice.

### frontmatter_test.go + skills_test.go (frontmatter parts) — slice 1 ✅

| Go | Rust |
|---|---|
| `frontmatter_test.go:TestSplitKeyValue` (9 subcases) | ✅ `frontmatter::tests::test_split_key_value` (9 cases) |
| `frontmatter_test.go:TestParseFrontmatterMalformed` (4 subcases) | ✅ `frontmatter::tests::test_parse_frontmatter_malformed` (4 cases) |
| `skills_test.go:TestParseFrontmatter` (17 subcases) | ✅ `frontmatter::tests::test_parse_frontmatter` (17 cases) |
| — (edge, not in Go) | ✅ `test_parse_frontmatter_basic`, `test_parse_frontmatter_multiline_blocks`, `test_parse_frontmatter_inline_tools_quoted` |
| `skills_test.go:TestSkill_IsFork` | ✅ (partial — full port in slice 2 with the rest of skills_test.go) `skills`-root `tests::test_is_fork` |
| — (edge) | ✅ `test_is_inline`, `test_expands_commands`, `test_is_http_source` (Go covers these indirectly via Load tests) |

### local.go — slice 2 ✅ (wired + real-tree green) — Load family in skills.go — ⏳

local.go-specific Go tests (skills_test.go), all ported in `local.rs` (14 Rust fns):
`TestLoadSkillsFromDir_Flat`, `_Recursive`, `_NameFromDirectory`, `_SkipHiddenAndSymlinks`,
`_SkipNoDescription`, `_AllOptionalFields`, `_NonExistentDir`, `_RecursiveSymlinkCycle`,
`_RecursiveSymlinkSelfReference`, `TestGitAnchoredDirs` (4 subcases), `TestProjectSearchDirs`
(4 subcases), `TestIsHomeSkillPath`, `TestLoad_KitDirOverridesEverything` (search-path contract),
plus seam/edge fns (`test_load_local_skills_seam`, non-existent-dir loader).

Still pending (need the `Load*` family in `mod.rs`, slices 6–8): `TestLoad_Integration`,
`TestLoad_AgentsSkillsGlobal`, `_GlobalRecursive`, `_ProjectFromNestedDir`,
`TestLoad_GithubSkillsProjectFromNestedDir`, `TestLoad_GithubSkillsPrecedence_AgentsOverridesGithub`,
`TestLoad_AgentsSkillsFromNonGitGroupingParent`, `TestLoad_AgentsSkillsPrecedence_GroupingOverridesGlobal`,
`_ProjectOverridesGlobal`, `_CloserDirWins`, `TestLoadWithWarningsFromDir`,
`TestParseFrontmatter` (→ slice 1 ✅).

### expand.go — slice 3 ✅ (wired + real-tree green)

All 14 Go `func Test`s in `expand_test.go` ported 1:1 (Go `skipOnWindows` → `#[cfg(unix)]`;
the two SHELL-mutating tests serialize behind `ENV_LOCK` + `ShellGuard`, deviation 10):

| Go | Rust |
|---|---|
| `TestExpandCommands` (7 subcases) | ✅ `expand::tests::test_expand_commands` (7 cases) |
| `TestExpandCommands_WorkingDirectory` | ✅ `test_expand_commands_working_directory` |
| `TestExpandCommands_ScriptExecution` | ✅ `test_expand_commands_script_execution` |
| `TestExpandCommands_FailedCommand` | ✅ `test_expand_commands_failed_command` |
| `TestExpandCommands_RefusedCommand` | ✅ `test_expand_commands_refused_command` |
| `TestExpandCommands_AbortsOnFatalError` | ✅ `test_expand_commands_aborts_on_fatal_error` |
| `TestExpandCommands_CancelledContextStopsExpansion` | ✅ `test_expand_commands_cancelled_context_stops_expansion` |
| `TestExpandCommands_PropagatesRunnerCancellation` | ✅ `test_expand_commands_propagates_runner_cancellation` |
| `TestExpandCommands_RunnerSeesCancelledContext` | ✅ `test_expand_commands_runner_sees_cancelled_context` |
| `TestCommandOutputBuffer` | ✅ `test_command_output_buffer` |
| `TestRunCommandDrainsBeyondOutputLimit` | ✅ `test_run_command_drains_beyond_output_limit` |
| `TestRunCommandPreservesStderrError` | ✅ `test_run_command_preserves_stderr_error` (message-shape assert, deviation 14) |
| `TestRunCommandCancellationWithInheritedPipes` (4 subcases) | ✅ `test_run_command_cancellation_with_inherited_pipes` (4 cases) |
| `TestRunCommandPreservesDelayedBackgroundOutput` | ✅ `test_run_command_preserves_delayed_background_output` |

### cache.go — slice 4 ✅ (wired + real-tree green)

All 12 Go `func Test`s in `cache_test.go` ported 1:1 (Go `t.Context()` → `Context::background()`;
`assert.WithinDuration(..., 2s)` → |Δepoch| ≤ 2s f64 asserts per deviation 2):

| Go | Rust |
|---|---|
| `TestDiskCache_FetchAndStore` | ✅ `cache::tests::test_disk_cache_fetch_and_store` |
| `TestDiskCache_Get_NotCached` | ✅ `test_disk_cache_get_not_cached` |
| `TestDiskCache_Get_Cached` | ✅ `test_disk_cache_get_cached` |
| `TestDiskCache_Get_Expired` | ✅ `test_disk_cache_get_expired` |
| `TestDiskCache_NestedFiles` | ✅ `test_disk_cache_nested_files` |
| `TestDiskCache_DifferentURLsGetDifferentDirs` | ✅ `test_disk_cache_different_urls_get_different_dirs` |
| `TestParseCacheControl` (8 subcases) | ✅ `test_parse_cache_control` (8 cases) |
| `TestDiskCache_HTTPError` | ✅ `test_disk_cache_http_error` |
| `TestDiskCache_NoStoreStoresButExpiresImmediately` | ✅ `test_disk_cache_no_store_stores_but_expires_immediately` |
| `TestDiskCache_NoCacheStoresButExpiresImmediately` | ✅ `test_disk_cache_no_cache_stores_but_expires_immediately` |
| `TestDiskCache_FileSizeLimit` (2×3 subcases) | ✅ `test_disk_cache_file_size_limit` (6 cases; chunked axis collapses, deviation 18) |
| `TestDiskCache_OversizedResponsePreservesExistingEntry` | ✅ `test_disk_cache_oversized_response_preserves_existing_entry` |

`cache_isolation_test.go` (2 tests) → deviation 7 (paths-override adaptation), lands with the
Load family (needs the `paths::cache_dir` resolution the Load family wires).

### remote.go — slice 5 ✅ (wired + real-tree green)

5 of the 8 Go `func Test`s in `remote_test.go` ported 1:1; the 3 `TestLoadWith*` funcs call the
`Load` family and land with it (they need `Load` in `mod.rs`, which needs cache+remote+github
wired — see slice log):

| Go | Rust |
|---|---|
| `TestLoadRemoteSkills` (10 subtests) | ✅ `remote::tests::test_load_remote_skills` (10 labeled blocks, same order) |
| `TestLoadWithRemoteSources` | ⏳ lands with the Load family |
| `TestLoadWithMixedSources` | ⏳ lands with the Load family |
| `TestLoadWithEmptySources` | ⏳ lands with the Load family |
| `TestRemoteIndex_JSONParsing` | ✅ `test_remote_index_json_parsing` |
| `TestIsValidFilePath` (12 subcases) | ✅ `test_is_valid_file_path` (12 cases) |
| `TestIsValidSkillName` (14 subcases) | ✅ `test_is_valid_skill_name` (14 cases) |
| `TestLoadRemoteSkills_RejectsSkillNameTraversal` | ✅ `test_load_remote_skills_rejects_skill_name_traversal` (+ edge assert beyond Go: no `evil` inside the cache base, not just its parent — `cacheBase/<hash>/../evil` normalizes to `cacheBase/evil`, which the parent-only check would miss) |

Port notes:
- Go's per-path `httptest` handler → one wiremock mock per path (`method(…).and(path(…))`,
  deviation 20 corrected form); the "server returns 404" subtest mounts nothing and relies on
  wiremock's documented default 404 (== Go's `http.NotFoundHandler`).
- Go's `fetchCount` handler counter → `MockServer::received_requests()` (wiremock records each
  request before generating the response, so counts are race-free once a load returns).
- Edge assert beyond Go: "skips invalid file paths" now checks request count == 2 (Go leaves it
  as a comment); the traversal test also checks inside the cache base.

### github.go + github_archive.go — slice 6 (parsing slice ✅)

Go tests (github_test.go, 21): `TestGitHubSourceParsing` ported 1:1 in slice 6a; the other 20
(`TestGitHubLoadRefsAndWarmCache`, `TestGitHubRejectsNonPublicRepositories`,
`TestGitHubMutableRefRefresh`, `TestGitHubArchiveRootSelection`,
`TestGitHubSnapshotFieldsAndFiles`, `TestGitHubRejectsUnsafeArchives`, `TestGitHubArchiveLimits`,
`TestGitHubInvalidSkillsDoNotPublish`, `TestGitHubDownloadFailureCanRetry`,
`TestGitHubAPIFailuresAndRedirects`, `TestGitHubConcurrentLoads`, `TestGitHubCanceledArchiveWalk`,
`TestGitHubLoadWithWarningsIntegration`, `TestGitHubInvalidCachedRoots`, `TestGitHubBodyReadFailure`,
`TestGitHubInvalidResolvedCommit`, `TestGitHubSelectedDirectoriesHaveSeparateSnapshots`,
`TestGitHubCanceledWaiterDoesNotCancelActiveLoad`, `TestGitHubArchiveChecksum`,
`TestGitHubArchiveGlobalHeader`) need the download/archive/load slices.

| Go | Rust |
|---|---|
| `TestGitHubSourceParsing` (7 valid + 20 invalid + 3 unrecognized rows) | ✅ `github::tests::test_github_source_parsing` (1:1 rows: valid `GitHubSource` fields, invalid `Err(InvalidGitHubSource)`, unrecognized `Ok(None)`) |

Port notes (slice 6a): Go `(githubSource, bool, error)` → `Result<Option<GitHubSource>,
InvalidGitHubSource>` (`Ok(None)` = not a GitHub source; `Err` = recognized-but-invalid).
`url` crate hides default ports (`:443`) and normalizes paths, so the userinfo/explicit-port
checks read the raw input authority; `url.PathUnescape`/`QueryUnescape` reject invalid UTF-8
(strictly safer; untested in Go). `is_valid_skill_name` in `remote.rs` made `pub(crate)` and
reused (no duplicate regex).

### mcp.go — slice 7 ⛔ BLOCKED

Go's `MCPSkillProvider` (and the `FormatMCPSkillRef`/`ParseMCPSkillRef`
helpers around it) has no ruagent counterpart: `ruagent-mcp` implements no
MCP skill discovery (verified by grep 2026-12-27 — no skill-provider API,
only passing mentions in `creator.rs`/`oauthflow.rs`), so there is no
provider to attach and no `mcp:` skill to discover. The consumer side is
equally blocked: teamloader's `agentToolOptions` MCP-skills half
(teamloader.go:942-951, `SetMCPProviders`) is not wired (see
`docs/port/teamloader.md`), and Go's `mcp_skills_test.go` (2 tests) is
unported with it. Revisit when `ruagent-mcp` grows a skill-discovery API.

### main_test.go — test infra ⏳

`TestMain` (client swap) → `Http::for_tests()` + wiremock rewrite helper (deviation 3/4);
`TestTempHomeIsolation` → paths-override isolation assertions (deviation 7).

## Slice log

- **Slice 1 (✅ this commit-set)**: `mod.rs` (Skill type + is_http_source) + `frontmatter.rs`,
  wired via `pub mod skills;` in `crates/tools/src/lib.rs`. Tests: 10 Rust test fns
  = 3 Go funcs 1:1 (30 table subcases total: 9+4+17) + 3 extra frontmatter edge fns
  + 4 Skill/`is_http_source` fns. `cargo test -p ruagent-tools`: 422/422 green
  (with realpath'd TMPDIR; see pre-existing note below). Crate-wide
  `cargo clippy -p ruagent-tools --all-targets --no-deps -- -D warnings`:
  only pre-existing error remains — `start_coordinator.rs:173` `cloned_ref_to_slice_refs`
  (committed in `3a0175d`, outside this port's edit scope; reported to mgr-c with a
  one-line fix suggestion).
- **Slice 2 (local.rs — written, scratch-verified, unwired)**: full port of `pkg/skills/local.go`
  (search-path ordering, kit-dir override, git-anchored ancestor walk, hidden/symlink skips,
  visited-set cycle guards, `loadSkillFile` name fallback) + the sync seam `load_local_skills(dir)`.
  14 Rust test fns covering the 9 `TestLoadSkillsFromDir_*`, `TestGitAnchoredDirs` (4 subcases),
  `TestProjectSearchDirs` (4 subcases), `TestIsHomeSkillPath`, kit-override, and seam edge tests.
  `pub mod local;` NOT re-added to `mod.rs` (mgr-c controls the declaration while slice 1 is
  gated/pushed); fixed the 7 errors mgr-c saw (E0716 ×1 temporary-borrow, E0308 ×6 `&Path` vs
  `PathBuf`/`&String` in tests).
- **Slice 3 (expand.rs — written, scratch-verified, unwired)**: full port of `pkg/skills/expand.go`
  (`ExpandCommandsWithError`, `ShellRunner`/`runCommand`, `commandOutputBuffer`, `ExpansionAbort`)
  + all 14 Go test fns (mapping above). Deviations 12–17.
- **Scratch verification harness** (used while the shared tree is blocked — `ruagent-support` has
  an unrelated compile error on `main` per mgr-c): a cargo workspace OUTSIDE the repo
  (`$TMPDIR/opencode/skills-check`) compiles the REAL `frontmatter.rs`/`local.rs`/`expand.rs` via
  `#[path]` against faithful stubs (real `context.rs`, real `shellpath.rs`, verbatim-copied
  `paths::clean`/`path::is_within`, trimmed `errors.rs` traversal, minimal `core::Error`), with
  the real `walkdir`/`tempfile`/`tokio` versions from `Cargo.lock`. Results: `cargo check
  --all-targets` clean, `cargo clippy --all-targets -- -D warnings` clean, `cargo test` 34/34
  pass (6 frontmatter + 14 local + 14 expand). Real-tree gate (`cargo test -p ruagent-tools` +
  clippy) still pending mgr-c's `ruagent-support` fix; expect ~436+ tests when wired.
- **Slice 2+3 REAL-TREE GATE (✅ after mgr-c pushed `6e80362`)**: `pub mod expand;` +
  `pub mod local;` wired into `skills/mod.rs` (mgr-c greenlit). On `main` with slices 1–3:
  `cargo check -p ruagent-tools --all-targets` clean;
  `TMPDIR=<realpath> cargo test -p ruagent-tools`: **449/449 pass** (mgr-c's 421 + 14 local
  + 14 expand; 38 `skills::` test fns total); `cargo clippy -p ruagent-tools --all-targets
  --no-deps -- -D warnings` clean. Scratch-found fixes (non-mut `stderr` borrow, invalid
  `for data: &[u8] in` syntax, `into_path` deprecations, Runner closure move/lifetime,
  `is_multiple_of`) all carried over — the real tree confirmed them.
- **Slice 4 (cache.rs + http.rs — ✅ wired + real-tree green)**: `pkg/skills/cache.go` port
  (`DiskCache` get/fetch_and_store, `CacheMetadata` epoch-f64 per deviation 2, `CacheDirective`
  + `parse_cache_control`, `MAX_CACHED_FILE_SIZE`/`DEFAULT_CACHE_TTL`, `httpGet` with ctx-race,
  `read_limited` = `io.LimitReader(max+1)` via ungated `resp.chunk()`, atomicfile metadata
  sidecar non-fatal) + `skills/http.rs` (injectable `Http { registry, github }` per deviation 3;
  `production()` = `new_safe_client(30s, false)` + rebuilt no-redirect GitHub client mirroring
  Go's `CheckRedirect = ErrUseLastResponse` copy; `for_tests()` = plain clients per TestMain).
  12 Rust test fns (mapping above). Deviations 18–20. Scratch-verified first (46/46 incl.
  wiremock loopback servers; fixed: `wrap` needs `Send + Sync` context for `anyhow::Context`,
  wiremock-0.6 closure matchers for the two-mock oversized test), then wired `pub mod cache;
  pub mod http;` (mgr-c cleared). Real tree: `cargo check --all-targets` clean;
  `cargo test -p ruagent-tools` **461/461** (449 + 12 cache; 50 `skills::` fns);
  `cargo clippy --all-targets --no-deps -D warnings` clean.
- **Slice 5 (remote.rs — ✅ wired + real-tree green)**: `pkg/skills/remote.go` port
  (`RemoteIndex`/`RemoteSkillEntry` with `#[serde(default)]` = Go zero-value semantics,
  `load_remote_skills` degrading every failure mode to "no skills" + warn, `prefetch_files`
  with cache-hit skip, `is_valid_file_path`, `skill_name_re` behind a `OnceLock`) + 5 Rust test
  fns (mapping above; 3 `TestLoadWith*` deferred to the Load family). `cache.rs`'s
  `http_get`/`read_limited` became `pub(crate)` (Go keeps them package-level; remote.go/github.rs
  share the one port). Deviation 20 corrected (`.and` exists). Scratch-verified first (51/51;
  one scratch-found clippy fix: `manual_range_contains` on the ASCII-range check in
  `is_valid_file_path`), then wired `pub mod remote;` + doc-table row (mgr-c cleared slice 5).
  Real tree: `cargo check -p ruagent-tools --all-targets` clean;
  `TMPDIR=<realpath> cargo test -p ruagent-tools`: **466/466** (461 + 5 remote; 55 `skills::`
  test fns), doctests clean; `cargo clippy -p ruagent-tools --all-targets --no-deps --
  -D warnings` clean.
- **Slice 6a (github.rs parsing — ✅ wired + real-tree green)**: `parseGitHubSource` +
  `validGitHubPath` (github.go:42-104, 266-286) + private `path_clean`/`path_unescape`/
  `query_unescape` helpers; `GitHubSource` + `InvalidGitHubSource`; `remote::is_valid_skill_name`
  → `pub(crate)`. Test: `test_github_source_parsing` = `TestGitHubSourceParsing` 1:1 (7 valid +
  20 invalid + 3 unrecognized rows; `githubTestCommit` → `GITHUB_TEST_COMMIT`). Real tree:
  `cargo test -p ruagent-tools` **467/467** (466 + 1; 56 `skills::` fns);
  `cargo clippy -p ruagent-tools --all-targets --no-deps -- -D warnings` clean.
- **Pre-existing, unrelated**: `support::ignore::tests::vcs_matcher_reads_nested_gitignores`
  fails when `TMPDIR` is the `/var/folders/...` symlink (the matcher canonicalizes the root;
  the test passes unresolved paths). Passes with `TMPDIR` set to the realpath. Not caused by
  this port (file untouched since `3a0175d` era; mtime Dec 25 13:51).
