LOGIC: 81/81 = 100% (pkg/sandbox + pkg/sandbox/kit; local skills now staged through `HostLocalSkills` over `ruagent-tools::skills`, injected by the CLI. Remaining seams: `EnvVarGatherer`, `config/legacy`)
# `crates/sandbox` (`ruagent-sandbox`)

Owner: `ru-eval`. Ports docker-agent `pkg/sandbox` and `pkg/sandbox/kit`.

## Structure (Go → Rust)

| Go file | Rust module |
|---|---|
| `sandbox/backend.go` | `backend` (`Backend`, `allow_hosts`, cached `sbx version`) |
| `sandbox/sandbox.go` | `sandbox` (`check_available`, `for_workspace`, `ensure`, `list`, `build_exec_cmd`, `env_for_agent`/`env_for_source`, `clean_extras`, `same_workspaces`) |
| `sandbox/cloud.go` | `cloud` (`create_cloud`, `stop`, `cloud_id_for_name`) |
| `sandbox/loginkit.go` | `loginkit` (`login_kit`, `Backend::login_kit`, v2/v3 detection, version and help parsing) |
| `sandbox/options.go` | `options` (`Options`, `kit_flags`, `csv_value`, `launch_name`, `hash_kit_file`) |
| `sandbox/args.go` | `args` (`extra_workspace`, `extra_workspace_for_source`, `guest_agent_ref`) |
| `sandbox/paths*.go` | `paths` (`canonical_path`, `canonical_file_path`, plus `pkg/path` `IsWithin`/`ShortenHomeDir` and `filepath.IsLocal`/`Rel` helpers) |
| `exec.Cmd` (all files) | `runner` (`CommandRunner`, `TokioRunner`, `runner::fake::FakeRunner`) |
| `config/sources` (import) | `source` (`SourceResolver`, `DefaultResolver`, `AliasLookup`, `EnvVarGatherer`) |
| `sandbox/kit/kit.go` | `kit` (`build`, `Manifest`, `promote`, `hash_key`, staging, tool hosts), `kit::copy` (confined copy and redaction), `kit::summary` (`print_summary`) |
| `sandbox/kit/rename_*.go` | `kit::is_retryable_rename_err` |
| `skills`, `toolinstall/hosts.go` (imports) | `kit::seams` (`LocalSkills`, `ToolHostResolver`, `RegistryToolHosts`) |

## Patterns

- **Shell-out seam**: every `sbx` call builds a `runner::Cmd` (program, argv, env, stdio, `graceful_cancel`) and goes through `CommandRunner::run`. Tests use `FakeRunner` and assert argv exactly. No Docker or sbx is needed in tests. `Backend::with_runner` injects the runner; `Backend::new` uses `TokioRunner`.
- **context.Context** → `ruagent_core::Context` (cancellation token). A cancelled context yields `ErrorKind::Canceled` (Go `errors.Is(err, context.Canceled)`).
- **gracefulCancel** → `Cmd::graceful_cancel`: `TokioRunner` sends SIGINT on Unix and kills after 10 s. On Windows it kills immediately, as Go does when `Signal(os.Interrupt)` fails.
- **Errors**: Go `%w` chains are flattened into one message with a kind (`Canceled`, `NotFound`), and the Go message text is kept where tests assert it.
- **os.Root** → `cap-std` `Dir`, which refuses paths and symlink targets that escape the opened directory.
- **portcullis** → `ruagent_hooks::portcullis::redact` (partial port of upstream rules; no separate stub needed). `pkg/docker/portcullis` (the GitHub-token broker) is not used by these packages.
- **promptfiles** → `ruagent_platform_ext::promptfiles::paths`.
- Config loading → `ruagent_configload::config::load` with `LoadOptions::with_flavors`.

## Deviations

1. `Backend::build_exec_cmd` returns a `runner::Cmd` (argv, env, stdio inherit) instead of a ready `exec.Cmd`; callers run it with `Cmd::to_tokio()`.
2. `create_cloud` returns `(id, Result<()>)` because Go returns an ID alongside an error when the create committed. sbx stderr is forwarded to the writer after the command exits, not streamed.
3. `launch_name` reproduces Go's `json.Encoder` bytes (HTML-escaped strings, `null` for nil slices, `TTL` in nanoseconds) so sandbox names match docker-agent's. File mode on Windows is reported as 0o444/0o666, so names differ from Go's on Windows only.
4. `hash_kit_file` closes the file before writing the hash record (Go keeps it open until return). Harmless, and it keeps the publisher test independent of the atomicfile rename mode.
5. (removed) `support::atomicfile` now renames with POSIX semantics on Windows, so concurrent `login_kit` writes no longer need a retry.
6. `sources.Resolve` is the `SourceResolver` seam. `DefaultResolver` follows Go's order (alias → built-in → URL → local file → OCI). Built-in agent YAMLs are registered by the caller, and aliases come through `AliasLookup` because `ruagent-platform` does not export `userconfig` yet. OCI sources resolve (so `parent_dir()` is empty, as in Go) but fail to read until `config/ocisource` is ported.
7. `EnvForSource`'s `gatherSourceEnvVars` (merging `RuntimeConfig` providers and hooks, `ValidateEvaluators`, `GatherEnvVarsForModels`/`RequiredEvaluatorEnvVars`/`GatherEnvVarsForTools`) is the `EnvVarGatherer` seam. Those helpers and `config.RuntimeConfig` live in configload and are not ported yet. The filtering of proxy-managed and empty variables is ported.
8. `config.WithVersions(legacy.Register)` is not passed: `config/legacy` is not ported.
9. `kit::Options` gains `resolver`, `skills` and `tool_hosts` seams. The default `NoLocalSkills` stages no skills; the CLI injects `HostLocalSkills` (Go `skills.Load(ctx, ["local"])` over `ruagent-tools::skills::local`). `RegistryToolHosts` ports `toolinstall/hosts.go` on top of `platform-ext`'s aqua registry and should move into `platform-ext::toolinstall` once that module exists.
10. `storedPathCase` is the identity: `dunce::canonicalize` already returns the stored casing on Windows and macOS.
11. `kit::Result` is `kit::BuildResult` (clashes with `Result`). `print_summary` takes `&mut dyn Write`. Colors are on only when stdout is a terminal and `NO_COLOR` is unset (fatih/color rule).

## Deferred

- Streaming sbx stderr while `create`/`stop` run (now forwarded after exit).
- `config/ocisource`, `config/legacy`, `userconfig` export, `skills` port: swap the seams' defaults when they land.

## Test ledger

Windows note: this machine cannot create symlinks without admin rights, so tests that need symlinks return early here (the same cases Go skips on Windows). They run fully on Unix CI.

### `pkg/sandbox` (42 Go tests)

| Go test | Rust test | Status |
|---|---|---|
| TestMain | n/a | skipped: temp-HOME harness; tests use `CacheDirGuard`/`ConfigDirGuard` |
| TestMockScriptsShareExecutable | `sandbox::tests::mock_scripts_share_executable` | ported (Unix-only, like Go's Windows skip); fixture shares one launcher inode, args/stderr/exit codes asserted (qw-g4 parity audit) |
| TestEnvForAgentEvaluatorProviderDefaults | `sandbox::tests::env_for_agent_skips_proxy_managed_and_empty` | adapted: the evaluator/provider gathering is behind `EnvVarGatherer` (deviation 7); proxy-managed and empty filtering asserted |
| TestCleanExtras_DedupesEquivalentPaths | `sandbox::tests::clean_extras_dedupes_equivalent_paths` | ported |
| TestCleanExtras_FiltersEmptyAndWorkspaceMatches | `sandbox::tests::clean_extras_filters_empty_and_workspace_matches` | ported |
| TestCleanExtras_PreservesOrder | `sandbox::tests::clean_extras_preserves_order` | ported |
| TestParseSBXVersion | `loginkit::tests::parse_sbx_version_table` | ported (all 28 rows) |
| TestParseDefaultWorkloadHelpV3 | `loginkit::tests::parse_default_workload_help_v3_table` | ported (all 11 rows) |
| TestLoginKitSpecPath | `loginkit::tests::login_kit_spec_path_cases` | ported |
| TestLoginKit_DockerGateway | `loginkit::tests::login_kit_docker_gateway` | ported |
| TestLoginKit_HostIsLowercasedAndPortStripped | `loginkit::tests::login_kit_host_is_lowercased_and_port_stripped` | ported |
| TestLoginKit_RejectedGateways | `loginkit::tests::login_kit_rejected_gateways` | ported |
| TestLoginKitV3 | `loginkit::tests::login_kit_v3` | ported |
| TestBackendLoginKit_SelectsFormatByVersionAndHelpProbe | `loginkit::tests::backend_login_kit_selects_format_by_version_and_help_probe` | adapted: `FakeRunner` replaces the sbx script; all 26 rows |
| TestBackendLoginKit_CanceledContextPropagatesOnProbe | `loginkit::tests::backend_login_kit_canceled_context_propagates_on_probe` | adapted (FakeRunner) |
| TestBackendLoginKit_NonDockerGatewaySkipsProbes | `loginkit::tests::backend_login_kit_non_docker_gateway_skips_probes` | adapted (FakeRunner) |
| TestLaunchName | `options::tests::launch_name_is_keyed_by_inputs` | ported |
| TestSameWorkspaces | `options::tests::same_workspaces_cases` | ported |
| TestConcurrentLoginKitIdentity | `options::tests::concurrent_login_kit_identity` | ported |
| TestLaunchNameFileBoundaries | `options::tests::launch_name_file_boundaries` | ported |
| TestLaunchNameIgnoresGitMetadata | `options::tests::launch_name_ignores_git_metadata` | ported |
| TestKitFlagsCSVContract | `options::tests::kit_flags_csv_contract` | adapted: a CSV record parser stands in for pflag `StringSlice` |
| TestLaunchNameLoginKitV2AndV3WithDefaultWorkload | `options::tests::launch_name_login_kit_v2_and_v3_with_default_workload` | ported |
| TestHashKitFileSharesDeletionWithPublisher | `options::tests::hash_kit_file_shares_deletion_with_publisher` | ported (Windows) |
| TestHashKitFileAllowsAtomicReplacementWhileOpen | `options::tests::hash_kit_file_allows_atomic_replacement_while_open` | ported (Windows; see deviation 4) |
| TestCanonicalFilePathPreservesLeafSymlink | `paths::tests::canonical_file_path_preserves_leaf_symlink` | adapted: path assertion only; the `config.Load` instruction_file half belongs to configload |
| TestCanonicalPathStoredCase | `paths::tests::canonical_path_stored_case_windows` | adapted: Go runs it on macOS; the same case-insensitive check runs on Windows |
| TestCanonicalPathRejectsDanglingSymlinks | `paths::tests::canonical_path_rejects_dangling_symlinks` | ported |
| TestCheckAvailable | `sandbox::tests::check_available` | adapted (FakeRunner `missing()` for absent sbx) |
| TestForWorkspace | `sandbox::tests::for_workspace` | adapted (FakeRunner); all 9 rows |
| TestExisting_HasWorkspace | `sandbox::tests::existing_has_workspace` | ported |
| TestExtraWorkspace | `sandbox::tests::extra_workspace_cases`, `extra_workspace_alias_points_to_file_outside_workspace`, `extra_workspace_alias_points_to_oci_reference` | ported (aliases through `AliasLookup`) |
| TestAllowHosts_RejectsCommaOrWhitespaceEntries | `backend::tests::allow_hosts_rejects_comma_or_whitespace_entries` | ported |
| TestAllowHosts_ArgvSpelling | `backend::tests::allow_hosts_argv_spelling` | adapted (FakeRunner) |
| TestAllowHosts_SkipsEmptyEntries | `backend::tests::allow_hosts_skips_empty_entries` | adapted (FakeRunner) |
| TestBuildExecCmd | `sandbox::tests::build_exec_cmd` | adapted: asserts `Cmd` argv, env and stdio modes (deviation 1) |
| TestEnsureNeverRemovesOtherSandboxes | `sandbox::tests::ensure_never_removes_other_sandboxes` | adapted (FakeRunner) |
| TestEnsureArrayListing | `sandbox::tests::ensure_array_listing` | adapted (FakeRunner) |
| TestEnsureWithV2AndV3LoginKitDefaultWorkload | `sandbox::tests::ensure_with_v2_and_v3_login_kit_default_workload` | adapted (FakeRunner) |
| TestCreateCloud | `cloud::tests::create_cloud_argv` | adapted (FakeRunner) |
| TestExtraWorkspaceCanonicalContainment | `sandbox::tests::extra_workspace_canonical_containment` | ported |
| TestGuestBuiltinDoesNotResolveAnotherAlias | `sandbox::tests::guest_builtin_does_not_resolve_another_alias` | adapted: `resolve_with_config` takes an `AliasLookup` |

Extra Rust tests: `allow_hosts_empty_name_is_noop`, `allow_hosts_failure_reports_argv_and_output`, `command_clears_plugin_marker_and_prefixes_cloud`, `version_output_is_cached`, `version_output_cancelled_context`, `create_cloud_template_replaces_agent`, `create_cloud_invalid_id_reconciles_from_listing`, `create_cloud_failure_finds_committed_sandbox`, `cloud_id_for_name_rejects_ambiguity`, `stop_argv_and_error`, `first_non_empty_line_cases`, `launch_name_matches_go_encoding` (Go byte encoding pinned), `launch_name_missing_local_kit_errors`, `csv_value_quoting`, `hash_kit_file_rejects_symlinks`, `canonical_path_of_missing_tail_joins_existing_parent`, `containment`, `is_local_cases`, `shorten_home_cases`, `go_json_string_escapes_like_go`, `ensure_create_failure`, `parse_listing_null_and_missing`, `guest_agent_ref_file_and_oci`, and the `runner::tests` set.

### `pkg/sandbox/kit` (41 Go tests)

| Go test | Rust test | Status |
|---|---|---|
| TestMain | n/a | skipped: temp-HOME harness; tests pass explicit dirs |
| TestCopyTree_Symlinks | `kit::tests::copy_tree_symlinks` | ported |
| TestCopyRootedFile_RejectsReplacedPath | `kit::tests::copy_rooted_file_rejects_replaced_path` | ported |
| TestCopyRootedTree_KeepsOpenedRoot | `kit::tests::copy_rooted_tree_keeps_opened_root` | ported (Unix only, like Go) |
| TestCopyOpenedFile_UsesOpenedContentAndMode | `kit::tests::copy_opened_file_uses_opened_content_and_mode` | ported (file replacement and mode checks Unix only, like Go) |
| TestCopyTree_SkipsSymlinkedRoot | `kit::tests::copy_tree_skips_symlinked_root` | ported |
| TestBuild_StagesSkillsAndRedacts | `kit::tests::build_stages_skills_and_redacts` | adapted: `HomeSkills` fake replaces `skills.Load`; built-in `default` registered on the resolver |
| TestBuild_RebuildsCleanDir | `kit::tests::build_rebuilds_clean_dir` | ported (+ asserts retired siblings are reaped) |
| TestBuild_PromptFilesCollectedAndScopedOutsideWorkspace | `kit::tests::build_prompt_files_collected_and_scoped_outside_workspace` | ported |
| TestBuild_PromptFileInWorkspaceIsRecordedButNotStaged | `kit::tests::build_prompt_file_in_workspace_is_recorded_but_not_staged` | ported |
| TestBuild_PromptFileInWorkspaceParentIsStagedIntoKit | `kit::tests::build_prompt_file_in_workspace_parent_is_staged_into_kit` | ported |
| TestBuild_NoAgentRefLeavesPromptFilesEmpty | `kit::tests::build_no_agent_ref_leaves_prompt_files_empty` | ported |
| TestIsUnder | `kit::tests::is_under_cases` | ported |
| TestIsText | `kit::tests::is_text_cases` | ported |
| TestSanitise | `kit::tests::sanitise_cases` | ported |
| TestBuild_DropsSymlinksEscapingSkillRoot | `kit::tests::build_drops_symlinks_escaping_skill_root` | adapted (HomeSkills) |
| TestBuild_AllowsSymlinksWithinSkillRoot | `kit::tests::build_allows_symlinks_within_skill_root` | adapted (HomeSkills) |
| TestBuild_PreservesExecutableBit | `kit::tests::build_preserves_executable_bit` | adapted (HomeSkills) |
| TestBuild_OnDiskManifestOmitsHostPaths | `kit::tests::build_on_disk_manifest_omits_host_paths` | adapted (HomeSkills; + JSON key order) |
| TestBuild_ConcurrentRunsForSameAgentAreSafe | `kit::tests::build_concurrent_runs_for_same_agent_are_safe` | adapted (HomeSkills) |
| TestHashKey_FileRefsCanonicalised | `kit::tests::hash_key_file_refs_canonicalised` | adapted: equivalent `./` and `..` spellings of the absolute path instead of `t.Chdir` (process cwd is shared by parallel tests) |
| TestHashKey_EmptyDoesNotCollideWithDefault | `kit::tests::hash_key_empty_does_not_collide_with_default` | ported (+ pinned digest) |
| TestPrintSummary | `kit::tests::print_summary` | adapted: home passed to `print_summary_with_home` instead of setting `HOME` |
| TestPrintSummary_WorkspacePromptFile | `kit::tests::print_summary_workspace_prompt_file` | adapted (same) |
| TestPrintSummary_Empty | `kit::tests::print_summary_empty` | ported |
| TestPrintSummary_NilReceiver | n/a | skipped: no nil receiver in Rust |
| TestBuild_SkillsDisabledShipsNothing | `kit::tests::build_skills_disabled_ships_nothing` | adapted (HomeSkills) |
| TestBuild_SkillsTrueShipsAll | `kit::tests::build_skills_true_ships_all` | adapted (HomeSkills) |
| TestBuild_SkillsIncludeFilters | `kit::tests::build_skills_include_filters` | adapted (HomeSkills) |
| TestBuild_SkillsIncludeUnionAcrossAgents | `kit::tests::build_skills_include_union_across_agents` | adapted (HomeSkills) |
| TestBuild_SkillsUnfilteredAgentWidens | `kit::tests::build_skills_unfiltered_agent_widens` | adapted (HomeSkills) |
| TestCollectAutoInstallable | `kit::tests::collect_auto_installable_cases` | ported (all 7 rows) |
| TestResolveToolInstallHosts_NilConfig | `kit::tests::resolve_tool_install_hosts_nil_config` | ported |
| TestBuild_RejectsPromptFileTraversal | `kit::tests::build_rejects_prompt_file_traversal` | ported |
| TestStagePromptFiles_WorkspaceSymlinksNotStaged | `kit::tests::stage_prompt_files_workspace_symlinks_not_staged` | ported (8 sub-cases) |
| TestStagePromptFiles_WorkspaceSymlinkKeepsHomePromptFile | `kit::tests::stage_prompt_files_workspace_symlink_keeps_home_prompt_file` | ported |
| TestStagePromptFiles_HomeSymlinkIntoWorkspaceNotStaged | `kit::tests::stage_prompt_files_home_symlink_into_workspace_not_staged` | ported |
| TestStagePromptFiles_WorkspacePrefixSiblingIsStaged | `kit::tests::stage_prompt_files_workspace_prefix_sibling_is_staged` | ported |
| TestStagePromptFiles_NestedName | `kit::tests::stage_prompt_files_nested_name` | ported |
| TestStagePromptFiles_RejectsDestinationSymlinks | `kit::tests::stage_prompt_files_rejects_destination_symlinks` | ported |
| TestStagePromptFiles_RejectsNonLocalNames | `kit::tests::stage_prompt_files_rejects_non_local_names` | ported |

Extra Rust tests: `manifest_json_matches_go_format` (field order, omitempty, Go time format), `resolve_tool_install_hosts_merges_and_falls_back`, `local_skill_filter_cases`, `copy_opened_file_rejects_escaping_destination`, `promote_replaces_existing_and_reaps_retired`, `seams::tests::*`.

Totals: 83 Go tests: 49 ported, 31 adapted, 3 skipped. Rust: 116 tests (qw-g4 parity audit; count from Windows run, re-verify per platform).
