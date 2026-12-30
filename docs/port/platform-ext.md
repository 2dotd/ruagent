LOGIC: 267/267 Go funcs = 100% (g-base audit: every non-test func of pkg/content, gateway, remote, promptfiles, snapshot, toolinstall, worktree, protect). `remote/transport.go` `NewTransport` → `remote::new_transport` over `ruagent_platform::desktop::transport::new` (i-plat pass; `Registry` itself still uses a direct `reqwest::Client`, see the module deviation). Renamed or inlined, counted as migrated: snapshot `coreArgs`/`cfgArgs`/`quoteArgs` → `CORE_ARGS`/`CFG_ARGS`/`QUOTE_ARGS` consts, `anyClash` → `iter().any(clash)`, `parseNumstat` → `parse().unwrap_or(0)` in the numstat rows; remote `newSession`/`withFallback`/`remoteOptions` → `Session::new`/`retry_with_credentials`/`Options`; toolinstall `NewRegistry`/`setGitHubAuth`/`extractor` → `Registry::new`/`set_github_auth`/archive dispatch; protect `newGCM` → `Aes256Gcm::new`, `rsaPSSOptions` → `sign::pss()`. skills and workspacemedia live in `crates/tools` and `crates/platform`; modelsgateway and evaluator/provider are counted in model.md. N/A by design: none.

# ruagent-platform-ext port

Crate: `crates/platform-ext`. Owner (this round): w-platform-ext. Modules: `content`, `gateway`, `remote`, `promptfiles`, `snapshot`, `toolinstall`, `worktree`, `protect`. Packages from the brief that live in other crates are listed under "Modules from the brief that live in other crates".
Also owned: `crates/platform/src/httpclient/ssrf.rs` (SSRF dial guard, 9 tests).

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/content` (`store.go`, `artifact.go`) | `content`, `content::image` | done |
| `pkg/gateway` (`types.go`, `catalog.go`) | `gateway` | done |
| `pkg/remote` (`pull.go`, `push.go`) | `remote` (+ `remote::name` for the go-containerregistry `name` subset, `remote::registry` for the OCI distribution client) | done |
| `pkg/remote/transport.go` | not ported | blocked on `ruagent_platform::desktop`: its `new_desktop_transport` has no proxy dialer yet, so requests go direct |
| `pkg/protect` | `protect` (`key`, `sign`, `encrypt`, `attestation`, `annotations`, `pem`) | done (see "protect" section) |

## Migration status (behaviour first)

Policy from the user: migrate the main behaviour of each Go package, and test only the important paths (core behaviour, wire/config formats, security, error paths that matter), aiming at about 25% of the Go test count. Existing tests are kept until the user confirms deleting them.

| Module | Behaviour migrated | Intentionally left out |
|---|---|---|
| `content` | OCI artifact store: store/get/list/delete, tag + digest resolution, metadata, size limit | none |
| `gateway` | MCP catalog fetch with ETag cache, stale-cache fallback, memoizing `Loader`, server lookup, env vars | Docker Desktop proxy transport (blocked on platform `desktop`) |
| `remote` | pull/push, anonymous-first then keychain fallback on 401/403/429, Bearer/Basic auth, Docker config keychain + credential helpers, transient retries | Desktop proxy transport (blocked); platform index resolution (no docker-agent caller sets a platform); cross-repo mounts, chunked uploads |
| `promptfiles`, `snapshot` | full | none |
| `toolinstall` | aqua registry, version constraints and overrides, archive extraction with zip-bomb/traversal limits, checksums, installer, resolver | Cygwin/PATHEXT lookup details |
| `worktree` | create/create PR/status/remove, `.worktreeinclude` copy with all safety checks, add serialization | none |
| `protect` | key parsing, sign/verify, encrypt/decrypt, DSSE + in-toto attestation, annotation protect/verify | P-224, FIDO `sk-*` keys, RSA > 4096 bits |

Test count: 302 Rust tests against ~250 Go tests in the packages this crate owns. That is above the 25% target, because these modules were ported test-by-test before the policy changed.

## Public API (for `ru-configload` seams)

- `content::Store`: `new()`, `with_base_dir(dir)`, `store_artifact(&Image, ref)`, `get_artifact_image`, `get_artifact_path`, `get_artifact_metadata`, `get_artifact`, `list_artifacts`, `delete_artifact`, `resolve_identifier`; `content::validate_digest`; `ArtifactMetadata`, `ContentError`.
- `gateway`: `server_spec(ctx, name)`, `required_env_vars(ctx, name)`, `parse_server_ref`, `prefetch(ctx)`, `Loader::{new, new_static, with_fetch}`, `with_loader(ctx, loader)`, `fetch_and_cache[_from]`, `load_from_disk`/`save_to_disk`; types `Server`, `Remote`, `Secret`, `CachedCatalog`.
- `remote`: `pull(ctx, ref, force, &Options) -> digest`, `push(ctx, ref, &Options)`, `fully_qualified_reference`, `is_digest_reference`, `Options { store, keychain, insecure, http }`, `Session`, `Keychain` (`DockerConfigKeychain`, `StaticKeychain`), `parse_reference`/`Reference`.

## Tests

| Module | Tests | Notes |
|---|---|---|
| `content` | 10 | Go `store_test.go` cases |
| `gateway` | 14 | ETag cache, stale cache on failed refresh, server lookup. Go's 21 tests are merged into fewer Rust tests; added this round: `load_from_disk_valid_cache` (`TestLoadFromDisk/valid cache`), `save_to_disk_creates_directory_and_writes_valid_cache`. Skipped: `TestCatalogFetchScenarioHelper` (tests the Go scenario helper itself), `TestLoader_zeroValueUsesProductionFetch` (Rust has no zero-value `Loader`; `Loader::new` is the production fetch) |
| `remote` | 13 (11 in `tests.rs`, 2 in `registry.rs`) | wiremock fake registry |
| `platform::httpclient::ssrf` | 9 | in `crates/platform` |

Transient-failure retries (go-containerregistry default transport: 3 attempts, backoff 1s x3, statuses 408/429/500/502/503/504, connect/timeout errors) are ported in `remote::registry::Registry::send_retrying`; `Options::retry_backoff` mirrors `remote.WithRetryBackoff`. Test: `transient_statuses_are_retried`.

Skipped Go tests in `pkg/remote`: `TestMain`/`TestTempHomeIsolation` (Go test harness), `TestPullIntegration` (needs a live registry), `TestSessionFewerRequestsThanCraneCalls` and `TestSessionDigestResolvesPlatformIndex` (crane request-counting and platform index resolution; index resolution is not ported), `TestStoreArtifactCredentialFallbackOnLayerDownload` is covered by `credential_fallback_for_401_403_429`.

Validation: `cargo test -p ruagent-platform-ext` and `cargo clippy -p ruagent-platform-ext --all-targets -- -D warnings`.

## toolinstall (completed 2026-12-25)

Full port of `pkg/toolinstall` — aqua registry client, version constraints, archive extraction with zip-bomb/path-traversal defenses, checksums, installer, resolver, package hosts.

| Go | Rust | Status |
|---|---|---|
| `registry.go`, `expr.go`, `mastersemver.go`, `versionoverride.go`, `paths.go`, `platform.go` | `registry`, `expr`, `mastersemver`, `versionoverride`, `paths`, `platform` | done (earlier round) |
| `archive.go` | `archive` (Limits bounds, tar.gz/zip extraction, `build_file_map`, `safe_path`, `render_template`) | done |
| `checksum.go` | `checksum` | done |
| `installer.go` | `installer` (`Registry::install`, `resolve_for_platform`, `spool_to_temp`, `go install`, chmod via opened handle) | done |
| `publish_other.go` / `publish_windows.go` | `publish` (symlink unix / hard link windows, tmp+rename) | done |
| `resolver.go` | `resolver` (`ensure_command`, singleflight `resolve`, panic-safe `safe_install`, `do_install`, `lookup_package`, `parse_aqua_ref`, `extract_version_prefix`) | done |
| `hosts.go` | `hosts` | done |

Deviations (documented in code):
- Go `*os.Root` → `cap_std::fs::Dir` (same symlink-enforcement semantics).
- singleflight: self-contained `Group` (watch-channel result sharing) instead of `golang.org/x/sync/singleflight`; cancelled-leader edge documented.
- `safeInstall` panic recovery: Go `recover()` → Rust `tokio::spawn` + `JoinError` payload (nil-deref-style faults are UB in Rust and cannot be caught).
- `announceInstall`: fatih/color + go-isatty → stdlib `IsTerminal` + hand-rolled ANSI; same NO_COLOR/TERM=dumb rules.
- `Error` gained `Clone` (shared across singleflight waiters); cloning an `Io` error degrades to its message text (`io::Error` is not `Clone`).
- `exec.LookPath` → minimal PATH scan (no Cygwin/patheXT handling).

Tests: 127 in `toolinstall` (archive 23, registry 22, installer 25, resolver 19, paths 10, versionoverride 11, checksum 5, hosts 5, gotemplate 3, expr 2, mastersemver 2). Go `_test.go` cases mirrored 1:1; `publish` is covered by `installer::tests::ensure_symlink` and the E2E install tests (Go has no dedicated publish test either). Whole crate: `cargo test -p ruagent-platform-ext` → 193 passed; `cargo clippy -p ruagent-platform-ext --all-targets` clean except one pre-existing warning in `snapshot` (not toolinstall).

Follow-up (this round): the 7 Go E2E cases that were still missing are ported in `toolinstall::installer::tests` with a Go-style `url_registry` (body keyed by URL suffix, 404 otherwise): `TestInstallE2E_ChecksumVerified` → `install_e2e_checksum_verified`, `_ChecksumMismatch` → `install_e2e_checksum_mismatch`, `_ChecksumDisabled` → `install_e2e_checksum_disabled`, `_ChecksumFileMissing_FailsClosed` → `install_e2e_checksum_file_missing_fails_closed`, `_UnsupportedChecksumType_Skips` → `install_e2e_unsupported_checksum_type_skips`, `_VersionOverride_SelectsAsset` → `install_e2e_version_override_selects_asset`, `_VersionOverride_NoAssetFails` → `install_e2e_version_override_no_asset_fails`. All ported. The other Go toolinstall tests are covered under shorter Rust names (e.g. `TestRegistry_LookupByName` → `registry::tests::lookup_by_name`, `TestGithubToken*` → `github_token_sources`, `TestSafeInstall_RecoversFromNilDeref` → `safe_install_recovers_from_panic_payload`, nil-deref adapted because Rust has no recoverable nil deref).

## worktree (done)

Port of `pkg/worktree` — throwaway git worktrees for agent isolation (`.worktreeinclude` copying, add serialization, PR checkouts). No new Cargo deps.

| Go | Rust | Status |
|---|---|---|
| `names-generator.go` | `worktree::namesgenerator` (xorshift64* PRNG, LEFT=108/RIGHT=236 word lists) | done (committed `694d5c9`) |
| `worktree.go` (helpers: `parsePRRef`, `validateName`, `filepath.Base`, `repoRoot`, `repoCommonDir`, `absoluteCommonDir`, `commonDirKey`, `canonicalPath`, `gitOutput`) | `worktree::mod` (Error enum, Worktree/Status, `git_run`/`git_output`, the helpers above, `lock_identity` cfg unix/other) | done (committed `e8392d9`, main `8c2fca1`) |
| `lock_identity_unix.go` / `lock_identity_other.go` | `worktree::mod::lock_identity` (cfg-gated) | done (in `e8392d9`) |
| `include.go`, `include_unix.go`, `include_other.go` | `worktree::include` (warnings budgets 20/512/64, `is_local` port, `check_ignored_paths`/`check_destination_paths` bisection, `open_directory`, `parent_traverse`, `copy_included_file` w/ O_NONBLOCK, `copy_included_files`) | done (committed `e8392d9`, main `8c2fca1`) |
| `worktree.go` (Create/CreatePR/Status/Remove/fetchBase/isRemote/gh/lockAdds) | `worktree::mod` (`create`/`create_pr`, `Worktree::status`/`remove`, `fetch_base`/`is_remote`/`gh_exec`/`git_exec`/`command_exists`, `CreateOptions`, `lock_adds` via `Map<String, Arc<Semaphore>>`) | done — gate GREEN (222 tests, clippy 0 warnings); committed |

Deviations (documented in code):
- Go's `var gitOutput` test seam (global swap + `t.Cleanup`) → fixture-scoped `#[cfg(test)] probe_override` Mutex + Drop guard; only intercepts registered dirs (Rust tests run in parallel, Go tests swap globally).
- `nonblockFlag` (Go: `unix.OpenFile` wrapper) → `cap_std::fs::OpenOptions::_cap_fs_ext_nonblock(true)` — the same `#[doc(hidden)]` wrapper cap-fs-ext calls; no new dep.
- Go `gitOutput` prints signal *names* (`signal: killed`); Rust prints signal numbers (`signal: 9`) — `ExitStatusExt::signal()` gives the number, not the name.
- Windows `perm_bits`/`std_perm_bits` approximate Go's `FileMode.Perm()` (read-only bit → 0o444/0o666); `same_file` on non-unix assumes same file (no identity hook).
- `is_local` windows: Go consults `RtlIsDosDeviceName_U` for reserved-name+extension ("CON.txt"); the port treats those as non-reserved (matches Windows 11+ semantics).
- `copy_included_file`: cap-std `File` closes on drop without surfacing `Close()` errors (Go checks them).
- `bootstrapRepo` (Go: sync.Once template + `os.CopyFS`) → per-test `git init` — same resulting repo, no leaked statics; tempdir canonicalized first (`EvalSymlinks` analogue).
- `git_run` checks `ctx.is_cancelled()` **before** spawn — Go's `exec.CommandContext` refuses to start an already-cancelled command (pinned by `TestCreateCancelledDuringRepoProbe`).
- Go `CreateOption` functional options → `CreateOptions` consuming builder: `with_base` trims (Go `strings.TrimSpace`), `with_root` ignores empty, options apply in call order; default root = `get_data_dir()`.
- Go `exec.LookPath("gh")` → minimal PATH scan `command_exists` (no Cygwin/patheXT handling; same deviation as `toolinstall::resolver::look_path`). Non-unix: any existing file counts as executable (Go resolves PATHEXT instead).
- Go `lockAdds` returns an unlock func → `lock_adds` returns `OwnedSemaphorePermit` (drop = release); map entries persist like Go's (no cleanup on cancel).
- Error wrapping: Go's `fmt.Errorf("prefix: %w", err)` → `wrapped()` keeps `Error::Cancelled` as-is (type fidelity for `errors.Is`) and renders everything else into `Error::Git("prefix: <msg>")`.
- Concurrency tests: Go goroutine+channel+`time.After` → `tokio::spawn` + oneshot + `tokio::time::timeout`, same timings (200ms blocked-check, 10s completion, 2s cancellation).
- Batch 4 (include tests) test seams: Go's `check` func parameter on `checkDestinationPaths` → `pub(super) trait IgnoreCheck` + `CheckFuture` (`Pin<Box<dyn Future + Send>>`); production passes `IgnoredPathsCheck` (real git), tests pass `FakeCheck`/`CountingRealCheck` (counting fakes with cancel-at-N).
- Go instruments mid-copy cancellation via a `contextReader` that stats the destination between reads → `#[cfg(test)] include::copy_trigger` (arm/observed, fires between chunks or after a completed copy, `Guard` disarms). The store is global (Rust tests share a process, Go's seam is per-test values): it holds multiple armed triggers with ids and each `Guard` removes only its own; the two cancellation ports use distinct file rels (`a.env` vs `first.env`/`second.key` instead of Go's `a.env`/`z.key`) so parallel copies can't cross-fire. Same firing positions, same assertions (`0 < observed < file size`).
- Go `t.Setenv("PATH", ...)` (incompatible with `t.Parallel`; the two gh shell-script tests are not parallel in Go) → hand-rolled `PATH_LOCK` Mutex + `PathGuard` (save/restore on drop). No other test invokes `gh`.
- Go `gitBytes` (raw-stdin git runner for `check-ignore -z --stdin` assertions) → `git_bytes` helper (sync `Command` + `wait_with_output`; callers' contexts are never cancelled, so no context needed).
- `t.TempDir()` private ancestors on macOS would mask permission regressions → the two public-ancestor tests use `tempfile::Builder::tempdir_in("/tmp")` (public ancestors) like Go's `os.MkdirTemp("", ...)`, and skip when `public_ancestors` is false (Go `t.Skip`).
- `TestWorktreeIncludeUppercaseActiveAgentsIgnore` skips on case-sensitive filesystems (Go `t.Skip`) by early-returning when lowercase `.agentsignore` is absent.
- `TestWorktreeIncludePrivateDirectories`/`PrivateSourceAncestor`/`PrivateDirectoryWithPublicAncestors`/`PrivateRepositoryRootWithPublicAncestors` and symlink tests early-return where Go `t.Skip`s (non-unix mode bits / symlink failure).

### Test ledger (Go → Rust, 1:1)

Go `pkg/worktree` census: 57 `func Test` (+ `TestMain` harness) — `worktree_test.go` 24, `include_test.go` 31, `absolute_common_dir_test.go` 1, `fallback_key_test.go` 1. Table subtests: `TestParsePRRef` 12, `TestCreateRejectsUnsafeNames` 8, plus `t.Run` at include_test.go:168/209/447/613/657.

| Go test | Rust test | Status |
|---|---|---|
| `TestParsePRRef` (12 subcases) | `worktree::tests::test_parse_pr_ref` (loops all 12) | done |
| `TestAbsoluteCommonDirRejectsOlderGitEcho` | `worktree::tests::test_absolute_common_dir_rejects_older_git_echo` | done |
| `TestRepoCommonDirCanonicalAcrossSpellings` | `worktree::tests::test_repo_common_dir_canonical_across_spellings` | done |
| `TestRepoCommonDirFallbackTiesAliases` | `worktree::tests::test_repo_common_dir_fallback_ties_aliases` | done |
| namesgenerator (Go has NO tests) | `worktree::namesgenerator::tests::{get_random_name_shape, get_random_name_retry_appends_digit, lists_match_go_lengths}` | additions (3) |
| 22 `worktree_test.go` tests: `TestCreateWorktree`, `TestCreateWithName`, `TestCreateWithBaseBranchesFromRef`, `TestCreateWithEmptyBaseUsesHead`, `TestCreateWithInvalidBase`, `TestCreateWithRemoteBaseFetches`, `TestCreateWithRemoteBaseUpdatesTrackingRefWithoutFetchConfig`, `TestCreateFromSubfolder`, `TestCreateOutsideGitRepo`, `TestCreateRejectsUnsafeNames` (8 subcases in one loop), `TestCreateRejectsDuplicateName`, `TestStatusClean`, `TestStatusDetectsUntracked`, `TestStatusDetectsModified`, `TestStatusDetectsNewCommits`, `TestRemove`, `TestRemoveDiscardsDirtyWork`, `TestCreatePRValidatesRefBeforeGit`, `TestCreateWaitsForInflightAdd`, `TestCreateLockSharedAcrossLinkedCheckouts`, `TestLockAddsCancelsWaiter`, `TestCreateCancelledDuringRepoProbe` | `worktree::tests::*` — 1:1 ports, snake_case mirrors of the Go names (+ `git_out`/`is_random_name_shape` helpers) | done — gate GREEN |
| 31 `include_test.go` tests: `TestWorktreeIncludeSelection`, `TestWorktreeIncludeDoesNotOverwriteBase`, `TestWorktreeIncludeSourceAgentsIgnore`, `TestWorktreeIncludeDoesNotCopyAgentsIgnoreVariants`, `TestWorktreeIncludeUppercaseActiveAgentsIgnore`, `TestWorktreeIncludeUnsafePaths`, `TestWorktreeIncludeWarningsDoNotLoseWorktree`, `TestWorktreeIncludePR`, `TestWorktreeIncludeDestinationIgnore`, `TestWorktreeIncludeSourcePathspecMagic`, `TestWorktreeIncludeDoesNotCopyIgnoreFiles`, `TestWorktreeIncludeDestinationSymlinkDoesNotBlockOtherFiles`, `TestCheckDestinationPathsGitBatchSplitting`, `TestCheckDestinationPathsFailures`, `TestCheckDestinationPathsGlobalError`, `TestCheckDestinationPathsBoundedFailures`, `TestCheckDestinationPathsBoundedMixedFailures`, `TestCheckDestinationPathsUnevenAndSparseGitConflicts`, `TestCheckDestinationPathsCancellationAtLimit`, `TestCheckDestinationPathsCancellation`, `TestWorktreeIncludeDestinationCheckFailure`, `TestWorktreeIncludePrivateDirectories`, `TestWorktreeIncludeProtectedDestinationSymlink`, `TestWorktreeIncludeWarningBudget`, `TestWorktreeIncludeCancellationRemovesPartialFile`, `TestIncludeWarningsTruncateUTF8`, `TestWorktreeIncludePrivateSourceAncestor`, `TestWorktreeIncludeCancellationBetweenFiles`, `TestWorktreeIncludeCancelledWithoutConfig`, `TestWorktreeIncludePrivateDirectoryWithPublicAncestors`, `TestWorktreeIncludePrivateRepositoryRootWithPublicAncestors` | `worktree::tests::*` — 1:1 ports, snake_case mirrors (+ helpers `include_file`/`git_bytes`/`make_symlink`/`set_mode`/`perm_of`/`public_ancestors`/`set_path_front`, fakes `FakeCheck`/`CountingRealCheck`) | done — gate GREEN (253 tests, clippy 0 warnings); committed |

Validation: `cargo test -p ruagent-platform-ext` + `cargo clippy -p ruagent-platform-ext --all-targets --no-deps -- -D warnings` (crate-scoped only, per manager instruction).

## protect (done)

Port of `pkg/protect`. Go file → Rust module: `key.go` → `protect::key`, `sign.go` → `protect::sign`, `encrypt.go` → `protect::encrypt`, `attestation.go` → `protect::attestation`, `annotations.go` → `protect::annotations`; Go `encoding/pem.Decode` subset → `protect::pem`.

Crates added (crate `Cargo.toml` only): rsa 0.9, p256/p384/p521 0.13 (ecdsa+ecdh+pkcs8), ed25519-dalek 2, ssh-key 0.6, hmac 0.12, hkdf 0.12, aes-gcm 0.10, rand_core 0.6, subtle 2; `serde_json` gains `raw_value` (predicate kept byte-exact).

Wire formats match Go: DSSE PAE `"DSSEv1 <len> <type> <len> <body>"`; AEAD AAD `"docker-agent/agent-yaml/v1\0encrypt\0<alg>\0"`; HKDF-SHA256 (no salt) info `docker-agent/aes-256-gcm` or `docker-agent/ecies || ephPub || recipientPub`; GCM blob `nonce(12) || ct`; RSA-OAEP-SHA256 label `rsa-oaep-sha256-aes-256-gcm`; PSS salt = 32; ECDSA ASN.1 DER; ECIES uncompressed SEC1 points; algorithm names `ecies-p256|p384|p521-aes-256-gcm`.

Deviations (also in `protect/mod.rs` docs):
- Go sentinel errors → `protect::Error { kind: ErrorKind, message }`; `err.is(ErrorKind::X)` replaces `errors.Is`. Messages keep Go's wrap text.
- `Mode` is an enum with `Unknown(String)` so Go's `Mode("bogus")` stays expressible.
- ECDSA: P-224 unsupported (Go parses it but cannot encrypt to it). SHA-256 prehash is left-padded to the field size (RustCrypto refuses short prehashes on P-521); same integer as Go's `hashToInt`.
- Statement JSON via serde_json: no `<>&` HTML escaping (Go escapes). Verification parses the exact signed bytes, so only byte identity differs. Field names are matched case-sensitively (Go's decoder is case-insensitive) and trailing JSON after the value is rejected (Go ignores it); both are stricter.
- `sk-*` FIDO OpenSSH public keys are refused as unsupported.
- rsa crate caps RSA public keys at 4096 bits (Go accepts larger).

Tests: Go `protect_test.go` 17 + `attestation_test.go` 16 = 33 → 33 ported 1:1 (snake_case `test_*` names), + 6 additions (`pem` 3, `p384_and_p521_round_trip`, `describe_and_debug_never_leak_material`, `is_protected_reports_either_annotation`). Table subtests loop with labelled asserts.

| Go test | Rust test | Status |
|---|---|---|
| `TestParseKey_Symmetric`, `_RejectsShortSecret`, `_OpenSSHWithOptions`, `_SecretsMustNotLookLikeKeys`, `_RejectsSmallRSA`, `_MalformedAsymmetricIsNotASecret` (13 rows), `_RejectsEncryptedAndX25519` | `protect::tests::test_parse_key_*` | ported (encrypted OpenSSH key is a `ssh-keygen -N pw` fixture: creating one needs ssh-key's `encryption` feature) |
| `TestAsymmetric_Capabilities`, `_SignMode`, `_EncryptMode`, `_EncryptedCopyAloneIsNotProof`, `_SwappedEncryptedCopyIsDetected` | `protect::tests::test_asymmetric_*` | ported; RSA keys are `testdata/rsa_{a,b}.pem` fixtures (RSA keygen takes seconds in debug builds); other keys generated per test like Go |
| `TestSymmetric_BothModes`, `TestDomainSeparation`, `TestVerifyAnnotations_Errors`, `TestLoadKey`, `TestResolveKey` | `protect::tests::test_*` | ported (`HOME` via `testenv::lock`) |
| `TestPAEEncoding`, `TestAttestation_WireFormat`, `TestPredicateTypeAnnotation_IsNotTrusted`, `TestAttestation_VerifiableWithoutThisPackage`, `TestEnvelope_AcceptsURLSafeBase64`, `TestEnvelope_KeyIDIsNotTrusted`, `TestAttestation_IsAuthenticated`, `TestPredicate_UnknownFieldsStillVerify`, `TestPredicate_UnknownTypeIsNotFatal`, `TestStatement_RoundTripPreservesUnknownPredicateFields`, `TestAttestation_CheckSubject`, `TestStatement_MultipleSubjects`, `TestStatement_Fields`, `TestStatement_MustDescribeData`, `TestParseStatement_StrictEnvelope` (12 rows), `TestParseEnvelope_Malformed` (8 rows) | `protect::attestation_tests::test_*` | ported |

## Modules from the brief that live in other crates

These Go packages were assigned to platform-ext but were already ported elsewhere before this round. They are not duplicated here; moving them would be a cross-crate refactor outside this lane.

| Go package | Go tests | Where | Rust tests | Status |
|---|--:|---|--:|---|
| `pkg/skills` | 86 (+`TestMain`) | `crates/tools/src/skills` (owner ru-tools, slices in progress) | ~56 | in another crate; 48/87 Go names matched; gap is `github.go` resolution/download + `github_archive.go` (not yet ported there) and the agents-dir precedence tests |
| `pkg/workspacemedia` | 24 | `crates/platform/src/workspacemedia` | 24 | done in platform |
| `pkg/modelsgateway` | 13 | `crates/model/src/provider/modelsgateway` | 14 (+5 relay) | done in model |
| `pkg/evaluator/provider` | 52 (incl. 2 `main_test`) | `crates/model/src/evaluator/provider` | 51 | done in model |

## Risks

- RUSTSEC-2023-0071 (rsa crate, Marvin timing side channel on decryption) applies: `protect` uses `rsa` 0.9 for OAEP decryption of the wrapped AES key. No fixed rsa release exists yet; exposure is local decryption of artifacts the user pulls.
