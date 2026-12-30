LOGIC: 201/201 Go funcs = 100% (g-config audit 2027-01: every non-test func of `pkg/config` root, `config/sources`, `config/ocisource`, `pkg/oci` checked against `crates/configload`; small helpers are inlined: `newModelEnvVars` → `ModelEnvVars::default`, `sortedKeys` → `BTreeSet`, `lookupKey` → `Mapping::get`, `cloneBool` → `Option<bool>` copy, `singleSource`/`fileExists`/`dirExists` → `single`/`Path::is_dir`, `hasLocalArtifact` → inline metadata probe in `read_uncached`, `warnMaxTokensEntry` → `max_tokens_entry`, `gatherEnvVarsFor{Model,CompactionModel}` → `gather_env_vars_for_models_impl`). N/A by design, excluded: `removed_field_hint.go` `collectFieldNames`/`yamlFieldName` (Go reflection over the schema structs; replaced by the generated `config::field_names` table).

# ruagent-configload

Ports docker-agent `pkg/config` (root), `pkg/config/sources`, `pkg/config/ocisource` and `pkg/oci`.
Schema types stay in `ruagent-config`; `config::legacy` (v0..v15) was added there for this crate.
Owner: ru-configload.

## Layout (Go → Rust)

| Go | Rust |
|---|---|
| `config/sources.go` | `config::source` (named `source` because `sources` is the sub-package) |
| `config/config.go` `Load`, `versions.go` | `config::load` (`load`, `LoadOptions::{with_flavors, with_versions}`) |
| `config/config.go` validation, `MergeGlobalProviders`, `ValidateProviderConfig` | `config::validate` |
| `toolsets.go`, `toolset_defaults.go`, `mcps.go`, `rags.go`, `commands.go`, `skills.go` | `config::{toolsets, mcps, rags, commands, skills}` |
| `config/gather.go` + `config.go` `CheckRequiredEnvVars` | `config::gather` |
| `config/first_available.go` | `config::first_available` (`resolve_first_available_models`) |
| `config/auto.go` (+ `discovery.go` credential helpers `apiCredentialIndicators`/`credentialConfigured`) | `config::auto` |
| `config/discovery.go` | `config::discovery` (`discovery_available_providers`; the two credential helpers stay in `config::auto`, `pub(crate)`-shared) |
| `config/model_alias.go` | `config::model_alias` (`resolve_model_aliases`; skip check reuses `latest::has_custom_base_url`, alias matching delegates to `modelsdev::Store::resolve_model_alias`) |
| `config/context_window.go`, `context_window_cap.go` | `config::context_window` (`validate_context_windows`, `validate_context_window_caps`) |
| `config/hooks.go`, `hooks_dropin.go` | `config::hooks` |
| `config/requirements.go` | `config::requirements` |
| `config/runtime.go` | `config::runtime` (`Config`, `RuntimeConfig`) |
| `config/compaction.go`, `title.go` effective model refs | `config::effective` |
| `overrides.go` | `config::overrides` (`apply_model_overrides`, `apply_model_override_policy`) |
| `flavors.go` | `config::flavors` |
| `references.go` | `config::references` |
| `removed_field_hint.go` | `config::removed_field_hint` + generated `config::field_names` |
| `expansion_warnings.go`, `max_tokens_warning.go` | `config::{expansion_warnings, max_tokens_warning}` returning `Vec<Warning>` |
| `config/sources/` | `config::sources` (`resolve`, `resolve_sources`, `resolve_with_config`, `resolve_alias`, `builtin_agent_names`) |
| `config/ocisource/` | `config::ocisource` |
| `pkg/oci` | `oci` (`package_file_as_oci_to_store`) |
| go-containerregistry `name.ParseReference` | `name` (minimal, non-strict) |
| `pkg/configsize`, `pkg/reference`, `pkg/memoize` | `ruagent_support::{configsize, reference, memoize}` |
| `config/legacy`, `config/v0..v15` parse/upgrade | `ruagent_config::legacy` (+ generated `legacy/keys.rs`) |

## Public API for teamloader

```rust
use ruagent_configload::config::{self, LoadOptions, Source, Sources};
let src = config::sources::resolve(path, env, &config::sources::ResolveOptions::default())?;
let cfg = config::load(&ctx, &*src, LoadOptions::new()
    .with_flavors(["x"])
    .with_versions(Some(ruagent_config::legacy::register))).await?;
config::apply_model_overrides(&mut cfg, &overrides)?;
config::merge_global_providers(&mut cfg, &user_providers);
```

Also: `new_file_source`, `new_bytes_source`, `new_url_source`, `EncryptedConfigSource` (via
`Source::as_encrypted_config_source`), `is_url_reference`, `is_oci_reference`,
`is_external_reference`, `parse_external_agent_ref`, `stable_source_key`, `validate_provider_config`,
`ocisource::new(r).with_verification_key(k)`, `ocisource::set_default_backend`,
`sources::set_alias_store`, `resolve_first_available_models`, `discovery_available_providers`,
`resolve_model_aliases`,
`Error::{is_source_fetch_failed, is_too_large, missing_model_credentials}`.

## Patterns

- `Source` interface → `Source` trait (async `read`); optional `EncryptedConfigSource` interface →
  capability method `as_encrypted_config_source`.
- Functional options → builders (`LoadOptions`, `ResolveOptions`, `OciSource::with_*`, `PackageOptions`).
- `VersionRegistrar` → `fn(&mut Parsers, &mut Upgraders)` (from `ruagent_config::versions`).
- Sentinel errors (`ErrSourceFetchFailed`, `configsize.ErrTooLarge`, `ErrGatewayAuthentication`) →
  `Error` variants; messages are the Go text.
- Package-level test stubs (`pullOCIArtifact`, `ociReadMemoizer`, `paths.SetDataDir`) → injected per
  instance (`with_backend`, `with_memoizer`, url-source cache dir override).

## Seams (stubs, to swap when the owners land them)

| Go dependency | Seam | Status |
|---|---|---|
| `pkg/httpclient` SSRF transport + redirect policies | `config::ssrf` | **swapped** to `ruagent_platform::httpclient::ssrf` |
| `pkg/content` store | `ocisource::ContentStore`, `oci::ArtifactStore` | trait only (ru-runtime-loop owns content) |
| `pkg/remote.Pull` | `ocisource::Puller`; `FullyQualifiedReference`/`IsDigestReference` via `name` | trait only |
| `pkg/protect.Key` | `ocisource::VerificationKey`, `oci::Protector` | trait only |
| `pkg/userconfig` aliases | `sources::{Alias, AliasStore}` | trait only (`platform::userconfig` is not compiled in) |
| `pkg/config/hcl` (`NewSource` decorator) | `config::hcl_source` | `new_hcl_source` wraps file/URL/OCI sources in `sources::resolve_one` (as Go `resolveOne`/`ociSource`); converter in `ruagent_config::hcl`; `package_file_as_oci_to_store` skips the version sniff for HCL and always pushes the resolved YAML (Go `isHCL`) |

Without a backend, OCI reads fail with "OCI content store is not available in this build".

## Deviations

- serde_yaml re-encodes with single quotes; tests compare re-marshalled YAML as parsed values.
- `removedFieldHint`: Go reflects over each version's zero value. Rust uses key tables generated from the
  Go struct tags (`scripts/gen_field_names.ps1`). They are flat, per version, not path-aware.
- Legacy versions are YAML documents, not typed schemas (`ruagent_config::legacy` module docs). Parsing
  checks the keys of Config/AgentConfig/ModelConfig/ProviderConfig/Toolset per version (generated by
  `crates/config/scripts/gen_legacy_keys.ps1`). Upgrades port the explicit Go migrations (v1 type→provider and
  todo/think/memory→toolsets, v2 env rejection, v7 agent rag→toolsets). The final step decodes leniently into
  latest and runs the latest toolset validation. Per-version `validate.go` is not ported, except the v2..v5
  "memory toolset requires a path" rule.
- Load-time warnings return `Vec<Warning>` (logged by `load`) instead of writing to an injected slog logger.
- Force-handoff cycle detection walks agents in sorted order (Go map order is random).
- `memoize`: waiters queue on a per-key lock instead of sharing one in-flight result, so after a failure the
  next waiter retries instead of receiving the same error.
- URL source tests use a per-source cache dir instead of mutating the global data dir.
- Unknown-field / type-error detection for version hints is text-based (`unknown field "`, `invalid type:`).
- `first_available` missing-credentials error: Go's unexported `*firstAvailableMissingEnvError`
  (carrying `MissingModelCredentials() bool`) → `Error::FirstAvailableMissingEnv(String)` with the
  identical Go message plus an `Error::missing_model_credentials()` classifier for callers that keyed
  on the Go interface (setup offer / ACP preflight). `Error::wrap` keeps the variant (Go's
  `model '%s': %w`); `Error::RequiredEnv` carries the same signal as a field, as in Go.
- `first_available` tests: `latest::Config` has a crate-private loader field, so configs are built as
  `Config::default()` + field assignment instead of struct literals (Go's literals bypass
  `Config::validate` exactly the same way). The ChatGPT custom-endpoint test injects a fixed token
  source via `ChatGPTLoginProvider::with_source` where Go writes a credentials file +
  `SetCredentialsPathForTests` (the Rust default login source reports not-logged-in until ru-model
  lands the ChatGPT token port). `gather.rs` helpers (`ModelEnvVars`, `add_for_model_config`,
  `gather_missing_env_vars`, `Providers`) are `pub(crate)` — visibility only, no behavior change.
- `discovery`: Go's `map[string]bool` result (only `true` is ever stored) → `BTreeSet<String>`, the same
  mapping as the first_available selector sets. Go's concurrent `lookupEnvironmentValues`
  (`sync.WaitGroup` + `concurrent.Map`) → tokio `JoinSet` + `BTreeMap` — per-name concurrency kept, no
  new dependency. The cloud table is read through the public `cloud_provider_env_vars()`;
  `auto.rs`'s `api_credential_indicators`/`credential_configured` are now `pub(crate)` — visibility
  only, no behavior change.
- `model_alias`: Go's `ctx` argument is only passed to `slog.DebugContext`, so the Rust signature
  drops it (this crate keeps `ctx` only where it carries real work). The alias-matching itself lives
  in `ruagent_platform::modelsdev::Store::resolve_model_alias` (port of
  `pkg/modelsdev/store.go:538-580`, gated by its own tests in platform): Go's `getProvider` may fetch
  the catalogue over HTTP first; the in-memory store never does, so the provider probe is the exact
  ID followed by the canonical (legacy-mapped) ID, in Go's lookup order. Go returns a random map
  match when several pinned variants share the base display name; the sorted pick keeps the result
  stable.

## Not ported yet (pkg/config root)

Production not ported: none — `model_alias.go` was the last file. The effective-ref tables of
`compaction.go`/`title.go` live in `config::effective`. `first_available.go`,
`discovery.go`, `model_alias.go`, `auto.go`, `context_window.go`,
`context_window_cap.go`, `gather.go`, `hooks.go`,
`hooks_dropin.go`, `requirements.go` and `runtime.go` ARE ported.

Deferred tests below fall in two groups: (1) `latest.*` schema-type tests whose production lives in
`crates/config` (`types_test`, `lifecycle_test`, `hooks_yaml_test` except the merge test,
`evaluators_test`, `task_budget_test`, `datetime_test`) or need a JSON-schema validator plus
`agent-schema.json` (`schema_test`, deferred per mgr-g) — attribution pending with mgr-g;
(2) single-file tests with no production code in this crate's scope (`auth_test`,
`catalog_fallback_test`, `cloudgpu_test`, `doc_yaml_test`, `inference_test`,
`lunaroute_test`, `model_config_clone_test`, `nodecode_test`, `random_test`,
`redact_secrets_upgrade_test`, `scrokroad_test`, `stream_idle_timeout_schema_test`,
`trustedrouter_test`, HCL halves of `routing_test`).

## Test ledger

Status: P = ported, A = adapted (see note), D = deferred (code not ported). Rust tests live beside the code
(`src/config/*_tests.rs`, `src/oci_tests.rs`, module `tests`). Counts: configload 426 pass, config legacy 10
pass, support configsize/reference/memoize 17 pass, 0 ignored.

| Go file | Go tests | Rust | Status |
|---|---|---|---|
| `config/sources_test.go` | all 33 (URLSource read/cache/ETag/304/self-heal/encrypted config/auth/SSRF/redirects, IsURLReference, isGitHubURL, IsTrustedDockerURL, isLocalhostHTTPHost, urlWithSendEncrypted) | `config::source::tests` (39) | P; `RejectsHTTPRedirect` A (asserts the https→IP-literal fetch fails); size-limit "unknown length" row uses a raw chunked TCP server |
| `config/versions_test.go` | 8 | `config::load::tests` | P; `MigrationError` A (text match instead of `errors.Is`) |
| `config/removed_field_hint_test.go` | 7 | `config::load::tests` | A (stub parser map, generated key tables) |
| `config/config_bom_test.go` | `TestLoad_UTF8BOM`, `TestLoad_BOMOnlyAtStartIsStripped` | `config::load::tests`, `config::hooks::tests` | P; `TestReadHookDropIn_UTF8BOM` → `test_read_hook_drop_in_utf8_bom` |
| `config/instruction_file_test.go` | 15 | `config::load::tests` | P; marshal tests A (serde `to_value`); symlink test skips without symlink privilege like Go |
| `config/flavors_test.go` | 24 | `config::flavors::tests` | P; `AppendPromotesScalarBase` A (crates/config error text lacks the field name) |
| `config/config_test.go` | AutoRegister*, Alloy*, Migrate_* (11), ApplyModelOverrides*, ValidateConfig_*, Providers_Validation, MergeGlobalProviders, Load*Hint* | `config::validate::tests`, `config::overrides::tests` | P; `MergeGlobalProviders` A (nil map = empty BTreeMap) |
| `config/config_test.go` | CheckRequiredEnvVars* (6) | `config::gather::tests` (6) | P; `BypassModelsGatewayRouting` 2 subtests (bypass router propagates / non-bypass router + bypass child) |
| `config/gather_auth_test.go`, `gather_alias_env_test.go`, `gather_mcp_env_test.go`, `gather_vertex_test.go` | 2 + 2 + 1 + 1 | `config::gather::tests` | P; `TestGoogleVertexFlag` `AvailableProviders` half D (auto.go now ported — flipping this half rides with the next gather batch) |
| `config/hooks_test.go` | 13 | `config::hooks::tests` | P; `SkipsEmptyCommands` A (merged into `test_hooks_from_cli_empty_and_blank`); `DoesNotMutateOriginals` A (merged into `test_merge_hooks_both_non_nil`); `MergesEveryHookField` A (reflection → EVENTS const); `RuntimeConfig_CLIHooks` + `Clone_CopiesHooks` A (merged into `test_runtime_config_cli_hooks_and_clone`) |
| `config/hooks_dropin_test.go`, `hooks_dropin_strict_test.go` | 8 + 1 | `config::hooks::tests` | P; `UsesConfigDir` takes the `testutil::GLOBAL` lock (Go marks it non-parallel) |
| `config/routing_test.go` | 5 | `config::hooks::tests`, `config::requirements::tests` | `MergeHooksKeepsControlEvents` A (merged into `test_merge_hooks_merges_every_hook_field`); `InheritedControlHooksAreNotSilentlyDropped` P; `RoutingRequirements` P; YAML+HCL and HCL-block-form P (merged into `config::hooks::tests::test_routing_loads_from_yaml_and_hcl`) |
| `config/requirements_test.go` | 3 | `config::requirements::tests` | P |
| `config/runtime_test.go`, `runtime_clone_test.go`, `runtime_env_override_test.go` | 3 + 5 + 5 | `config::runtime::tests` (13) | P; env-file tests take the `testutil::GLOBAL` lock |
| `config/compaction_test.go` | 4 | `config::first_available::tests` | `TestEffectiveCompactionModelRef` P (`config::hooks::tests`), `TestGatherEnvVarsForModels_CompactionModel` P (`config::gather::tests`); `ResolveFirstAvailableModels_ProviderCompactionModel` + `_AgentCompactionModel` P |
| `config/title_test.go` | 6 | `config::first_available::tests` | `TestEffectiveTitleModelRef` P (`config::hooks::tests`); `ResolveFirstAvailableModels_*` ×5 P (TitleModel, TitleModelPrecedence, TitleModelWithoutCredentials, TitleModelFromSelectedCandidate, UnusedFallbackTitleModel) |
| `config/first_available_test.go` | 21 of 22 (`TestValidateFirstAvailable` already P in crates/config as `model_config_validate_first_available`) | `config::first_available::tests` (21 + 1 Rust edge case) | P; subtests are table iterations with name-tagged asserts; ChatGPT custom-endpoint test A (fixed token source injected via `ChatGPTLoginProvider::with_source` instead of Go's credentials-file fixture); env-mutating tests take the `testutil::GLOBAL` lock (Go `t.Setenv`) |
| `config/discovery_test.go` | 1 (`TestDiscoveryAvailableProviders` — 12 table rows) | `config::discovery::tests` (1) | P; subtests are table iterations with name-tagged asserts; fixed-map env via `MapEnvProvider` (Go `NewMapEnvProvider`); `environment.DockerDesktopTokenEnv` → `DOCKER_DESKTOP_TOKEN_ENV` |
| `config/model_alias_test.go` | 2 (`TestResolveModelAliases` — 12 table rows, `TestHasCustomBaseURL` — 6 table rows) | `config::model_alias::tests` (2) | P; subtests are table iterations with name-tagged asserts; Go's `modelsdev.NewDatabaseStore` literal ≡ in-memory `Store::new().with_model(…)` (same 2 entries); configs assemble on `Config::default()` + assignment (private bookkeeping field); `TestHasCustomBaseURL` exercises `latest::has_custom_base_url` (crates/config) reused by the module's skip logic |
| `config/validation_test.go` | 12 | `config::validate::tests` | P (+ latest-version variants) |
| `config/overrides_test.go` | 6 | `config::overrides::tests` | P; `assert.Same` → `Arc::ptr_eq` |
| `config/references_test.go` | 6 | `config::references::tests` | P |
| `config/mcps_test.go` | 10 | `config::resolve_tests` | P |
| `config/commands_test.go` | 4 | `config::resolve_tests` | P; `DisplayText` A (local helper: `Command::display_text` missing in crates/config) |
| `config/skills_config_test.go` | 19 | `config::resolve_tests` | P; `RemoteURLs` / `UnmarshalResetsReceiver` A (empty Vec vs nil; serde builds fresh values) |
| `config/shared_definitions_test.go`, `shared_toolsets_test.go` | 4 + 3 | `config::resolve_tests` | P |
| `config/expansion_warnings_test.go`, `max_tokens_warning_test.go` | 8 + 6 | `config::resolve_tests` | A (`render(&warnings)` replaces `captureWarnings`) |
| `config/toolset_validate_test.go` | 8 | `config::resolve_tests` | A (decoded through `latest::parse`) |
| `config/sources/sources_test.go` | 36 | `config::sources::tests` | P; alias tests A (`AliasStore` fake instead of userconfig on disk; option variants reduce to `has_options`); `TestDefaultAgent_ClaudeCandidate` D (first_available.go) |
| `config/ocisource/ocisource_test.go` | 10 | `config::ocisource::tests` | A (fake store/puller/key replace content/remote/protect) |
| `oci/package_test.go` | 10 | `oci::tests` | A (fake store/protector; legacy-version fixtures use v16; HCL test P (`test_package_file_as_oci_to_store_hcl_inlines_local_files`); protect envelope assertions D (protect)) |
| `memoize/memoize_test.go` | 11 | `ruagent_support::memoize::tests` | P (paused tokio time replaces synctest) |
| `reference/reference_test.go` | 1 + fuzz | `ruagent_support::reference::tests` | P (fuzz → invariant test over seeds) |
| `config/auto_test.go` | 18 of 19 top-level tests | `config::auto::auto_tests` (20 Rust fns) | P; `TestDefaultModelsExistInModelsDev` D (Rust modelsdev Store has no embedded snapshot) |
| `config/context_window_test.go` | 2 (`TestContextWindowValidation` 16 table rows, `TestContextWindowMigrationRequiresCurrentVersion`) | `config::context_window::context_window_tests` | P; Go's nil `providers` map ≡ empty `BTreeMap` (both miss the lookup in `apply_provider_defaults`); zero/negative + `first_available`-conflict rows are caught by `Config::validate` first, exactly like the Go harness (`cfg.Validate()` then `ValidateContextWindows` only if nil) |
| `config/context_window_cap_test.go` | 4 (`TestValidateContextWindowCaps` 12 table rows, `…WithoutCatalogue`, `…DefersModelEnvironment` 7 rows, `…StaticDisplayIdentity`) | `config::context_window::context_window_caps_tests` | P; Go `capStore` (`NewDatabaseStore` from a `Database` literal) ≡ in-memory `Store::new().with_model(…)` with the same 4 entries; Go nil `providers` ≡ empty `BTreeMap` |
| `auth_test`, `catalog_fallback_test`, `cloudgpu_test`, `datetime_test`, `doc_yaml_test`, `inference_test`, `lifecycle_test`, `lunaroute_test`, `model_config_clone_test`, `nodecode_test`, `random_test`, `redact_secrets_upgrade_test`, `schema_test`, `scrokroad_test`, `stream_idle_timeout_schema_test`, `task_budget_test`, `trustedrouter_test` | — | — | D — production not ported in this crate, or `latest.*` schema tests belonging to crates/config (attribution pending with mgr-g; `evaluators_test`/`types_test` resolved in the rows below + `docs/port/config.md`) |
| `config/hooks_yaml_test.go` | 8 | — | `TestMergeHooksIncludesEveryEvent` A (covered by `test_merge_hooks_merges_every_hook_field`); 7 schema round-trips D (HooksConfig/HookDefinition live in crates/config — attribution pending) |
| `evaluators_test.go` (root pkg) | `TestEvaluatorCredentialsRespectModelsGateway` | `tests/root_parity.rs` | P; config built via `latest::parse` YAML (Go struct literals) + `merge_agent_hooks` + `Config::validate`; evaluator-only missing asserted as `missing_model_credentials == false` (the gather_tests `missing()` helper's `true` assertion is model-cred specific). File total 5: ×2 JSON-schema tests D (agent-schema.json + validator blocker — see `docs/port/config.md`) |
| `evaluators_test.go` (root pkg) | `TestGoogleEvaluatorCredentialsMatchGoogleModels` | `tests/root_parity.rs` | P; all 6 GOOGLE/GEMINI fallback rows + gateway-supplies-credential rows |
| `evaluators_test.go` (root pkg) | `TestGoogleEvaluatorPreflightRejectsBlankKeys` | `tests/root_parity.rs` | P; both rows (blank GOOGLE; blank GOOGLE+GEMINI) → missing exactly `[GOOGLE_API_KEY]` |
| `types_test.go` | `TestLoad_RAGStrategyLimit_OlderVersion` | `tests/root_parity.rs` | P (both rows; v15 `limit` extracted, no params leak; zero → "limit must be an integer of at least 1, got 0" through the upgrade chain) |
| `types_test.go` | `TestAgents_InstructionListHintsAtNewerVersion` | — | D — parity gap reported to mgr-g 2026-12-26: the legacy parser is key-only (deviation: "frozen versions are YAML documents, not typed schemas"), so a v14 doc with an instruction list LOADS and joins (via latest `join_instruction_list`) instead of erroring with the "config version 15" bump hint (Go's typed v14 schema rejects `!!seq` → `newerVersionHint`). Faithful port blocked on a decision: type-aware frozen parsing (production work) vs adapt vs keep deferred |
| `config/examples_test.go` | 5 | — | P in crates/config (`tests/examples_schema.rs`, see `docs/port/config.md`) |

Extra Rust edge-case tests (not in Go) cover malformed/empty YAML, unicode, cancellation of URL reads,
force re-pull on store corruption, missing OCI backend, IDN/whitespace names, `test_parse_go_bool`
(strconv.ParseBool semantics), `test_merge_agent_hooks` and the strict drop-in loader.

## Tooling note

`cargo test -p ruagent-configload` and `cargo clippy -p ruagent-configload --all-targets --no-deps --
-D warnings` are the crate gate and run clean (426 tests, 0 warnings). Six pre-existing test lints
(`no_effect_replace` in the WIF table, two `type_complexity`, three `field_reassign_with_default` in
runtime/ocisource tests) were fixed alongside the routing/compaction test ports.
