# ruagent-cli — port of `main.go`, `cmd/root`, `pkg/teamloader`, `pkg/cli`, `pkg/userconfig`, `pkg/version`

Owner: `ru-cli`. Build: `CARGO_TARGET_DIR=target/ru-cli cargo test -p ruagent-cli`.

## Status

| Area | Go source | Rust module | State |
|---|---|---|---|
| Entry point | `main.go` | `src/main.rs` | ported (`StatusError` → exit code); `signal.NotifyContext` (SIGINT/SIGTERM → cancel) not ported to the CLI yet — `serve a2a` wires SIGINT locally (see Deviations) |
| Root command | `cmd/root/root.go` | `cmd::root` | ported: persistent flags, dir precedence, first-run banner, groups help, default→`run`, unknown command → status 1 |
| Command tree + flags | `cmd/root/*.go` | `cmd::root::{run,new,eval,serve,…}` | **all commands/flags/defaults/help text** parsed; backends stubbed |
| `version` | `cmd/root/version.go`, `pkg/version` | `cmd::root::version`, `version` | ported |
| `alias add/list/remove` | `cmd/root/alias.go` | `cmd::root::alias` | ported (real) |
| `toolsets` | `cmd/root/toolsets.go`, `pkg/teamloader/toolsets/catalog.go` | `cmd::root::toolsets`, `teamloader::toolsets::catalog` | ported (real) |
| `sandbox allow/deny/list` | `cmd/root/sandbox_cmd.go` | `cmd::root::sandbox_cmd` | ported (userconfig allowlist) |
| `run` pre-dispatch validation | `cmd/root/run.go`, `flags.go` | `cmd::root::run`, `cmd::root::flags` | ported: safety, `--last`/`--exec`, `--remote-auth-token`, session-workingdir-root, theme `auto`, gateway/default-model precedence, `--env-from-file`, `--working-dir` chdir, `--on-event` parsing |
| `run --exec` / TUI | `run.go`, `pkg/cli/runner.go`, `printer.go` | `cmd::root::run_exec`, `cmd::root::run_state`, `runner`, `runner::printer` | **staged**: local agent files run end to end (load → `LocalRuntime` → runner). User config loads first and fails loudly (`loading user config: …`); user settings + alias options layer onto the run flags (`run_state::RunFlags`), and fresh-session safety resolves user choice → agent YAML → runtime YAML (`effective_new_session_safety`). TUI not ported, so interactive `run` uses the runner's prompt loop. agent file auto-discovered when omitted (project `docker-agent.yaml` or built-in default); `--remote`, `--sandbox`/`--cloud`, `--session`, `--last`, `--dry-run` return "not ported yet"; `/commands` and `/attach` in input are sent as plain text; confirmations read a line (Go reads a raw key); `--on-event` hooks fire from the runner's event loop (Go installs them on the TUI App fan-out, a no-op under `--exec` there) |
| `run --worktree` family | `run.go` (`setupWorktree`, `loadTeamInWorktree`, `printWorktreeStatus`, `cleanupWorktree`, `promptRemoveDirtyWorktree`, `dispatchWorktreeCreate`), `pkg/worktree` | `cmd::root::run_worktree`, `platform_ext::worktree` | ported: worktree created before the team loads (ordering regression covered), status print, `worktree_create` hooks, dirty prompt, interactive-only cleanup (`--exec` keeps it). Deviations: interactive-login startup check skipped (login flows unported); load step is a closure seam for tests (Go: `backend` interface) |
| `run --listen` control plane | `run_listen.go` | `cmd::root::run_listen` | ported (staged): session-manager attach + recall routing, HTTP control plane (`listen` → `validate_listener_auth` → runregistry record → axum serve of `Server::router`), `detach_on_close`. Wired into `run_exec` (coordinator up before the run, torn down after). App-side wiring deferred (see Deviations) |
| `serve api` | `cmd/root/api.go` | `cmd::root::serve` (`run_api_command`) | ported: fake/record proxy setup, listener + auth validation, "Listening on" print, sqlite session store, agent sources, `new_session_manager` + `Server::serve`. Deviations below |
| `serve a2a` | `cmd/root/a2a.go`, `pkg/a2a` | `cmd::root::serve`, `ruagent-a2a` | ported: validation → `ruagent_server::listen` (Go `newListener`) → `ruagent_a2a::server::run` on a tokio runtime + `block_on` (the `run_exec` pattern), SIGINT → server cancel; see Deviations for the `unix://`, SIGTERM and safety-callback seams |
| `serve acp/ag-ui/ahp/chat/mcp` | `cmd/root/{acp,…}.go` | `cmd::root::serve` | flags + preflight validation (loopback/auth/safety); `acp` ports the CLI half of `acp.go` (`AcpCmd::prepare`: agent arg + tilde-expanded session db) and stops at the backend seam (`ruagent_acp::run`, pkg/acp `agent.go`/`run.go`/`registry.go` — qw-a4); the other servers are not implemented yet |
| `doctor` | `cmd/root/doctor.go`, `pkg/codingharness/claudecli.go` (probe) | `cmd::root::doctor` | ported: provider credential sources (no secret values), DMR status, auto model selection, agent-file env requirements, Claude Code harness probe; text + `--json` reports; issues → status 1 |
| `share push/pull`, `new`, `eval`, `models`, `setup`, `debug *`, `plans *`, `sessions diff`, `board`, `getting-started`, `__askpass` | resp. files | resp. modules | flags complete, backends return `not implemented yet` |
| userconfig | `pkg/userconfig` | `userconfig` | ported: load/save/update with file lock, legacy migration, aliases, sandbox allowlist, settings, safety validation |
| teamloader | `pkg/teamloader` | `teamloader` | catalog only; loader waits for ru-config / ru-model / ru-tools APIs |
| pkg/cli printer | `pkg/cli/printer.go` | `cli::printer` | `Printer` ported; tool call formatting deferred with runner |

## Patterns and mapping

| Go pattern | Rust mapping |
|---|---|
| cobra command tree (`newXxxCmd()` per file) | clap derive: one `Args`/`Subcommand` struct per Go file, same `Use`, `Short`, `Long`, `Example`, aliases, hidden flags |
| `PersistentFlags()` on root | `#[arg(global = true)]` on `RootFlags` |
| `PersistentPreRunE` chain (root → gateway pre-run) | explicit `root::pre_run()` then `flags::gateway_pre_run()` called in the same order before dispatch (`runParentPreRun` ordering preserved) |
| `cobra.Group` ("Core/Diagnose/Advanced Commands:") | `root::GROUPS` table + generated root help via `override_help` |
| `cmd.Flags().Changed(x)` | `Changed` set built from `ArgMatches::value_source == CommandLine` |
| `NoOptDefVal` (`--fake-stream`, `--record`, `--agent-picker`, `--worktree`, mcp `--attach`) | `num_args(0..=1)` + `default_missing_value` + `require_equals(true)` (pflag only takes the value from `--flag=value`) |
| Go bools accepting `--flag=false` | `go_bool` arg style (`num_args 0..=1`, `require_equals`, `default_missing_value "true"`) on run/alias/sandbox flags |
| `StringSlice` vs `StringArray` | `value_delimiter(',')` + append vs plain append |
| `time.Duration` flags | `flags::parse_go_duration` (`1h30m`, `500ms`, `0`) |
| `MarkFlagsMutuallyExclusive` / `MarkFlagsOneRequired` / `MarkFlagRequired` | `conflicts_with_all` / `ArgGroup(required)` / `required = true` |
| `cli.StatusError{StatusCode}` | `error::StatusError { code, status }`, mapped to the process exit code in `main` |
| `RuntimeError` wrapper | `error::RuntimeError` |
| `paths.SetXxxDir` overrides (atomic globals) | `compat::paths` (same API names as ru-config `paths::*`) |
| `environment.Provider` / `MapEnvProvider` / env files | `compat::environment` (same names as ru-config) |
| `userconfig.Update` + flock | `userconfig::update` with `fs2`-free `libc::flock` retry loop (5s timeout, 20ms) |
| `atomicfile.Write` | write temp file in same dir + rename, mode 0600 |
| `telemetry.TrackCommand` | no-op (telemetry crate is a later wave) |

## Deviations

- **Shims** `compat::{paths, environment, safety}`: ru-config is not compiled yet; the shim mirrors its announced API (`paths::{cache_dir, config_dir, data_dir, home_dir, set_*}`, `environment::{Provider, MapEnvProvider, OsEnvProvider}`) and will be replaced by `ruagent_config::*` when it lands. Other ruagent crates are not depended on yet so their in-progress state cannot break this crate's build.
- **Help layout**: clap renders flags differently from cobra; command names, descriptions, groups, examples and flag help strings are identical, column layout is not.
- **Error text for flag conflicts / unknown flags** comes from clap, not cobra (tests assert presence + flag names only).
- **userconfig comments**: goccy/go-yaml preserves comments on round trip; serde_yaml cannot. Unknown keys are preserved (`#[serde(flatten)] extra`), comments are not.
- **userconfig typed config fields** (`default_model`, `providers`, `settings.permissions`, `settings.hooks`, `markdown_transformers`) are kept as `serde_yaml::Value` until ru-config's `latest` types land; `default_model` shorthand `provider/model` is still interpreted.
- Docker CLI plugin mode (`plugin.Run`, `docker agent` naming) is not ported: ruagent always runs standalone; `version` prints `ruagent version …`.
- **Self-update** (`pkg/selfupdate` → `src/selfupdate/`): ported in slices (mgr-e gate). Slice 1 = pure helpers + env gate; slice 2 = the `Updater` (release lookup, download+stage, SHA-256 verify, atomic replace + restore, re-exec) + `exec_unix.rs`/`exec_windows.rs` (Go build-tag mirrored via `cfg`) + `Io.stdin` → `&mut dyn Stdin` + the `Execute()` hook (`cleanup()` + opt-in `run()` before clap parsing). Slice 3 (OTel, DMR docker connection, keyring registration): still deferred. Constants kept **verbatim from Go** (owner `docker` / repo `docker-agent`, `DOCKER_AGENT_*` env names) for 1:1 fidelity pending a coordinator rename decision. Failures go to stderr (`ruagent:` prefix, not Go's `docker-agent:`) instead of slog (cli has no logging dependency yet). Version parsing ports Masterminds/semver v3.5.0's lenient `NewVersion` (lowercase `v` prefix, partial versions coerce to `x.y.0`, 256-byte cap) onto dtolnay's strict `semver` via the same regex (`parse_version`); residual prerelease-validation differences are possible on exotic tags.
- **Self-update slice-2 deviations** (all documented, none semantic):
  - `run()` builds a fresh current-thread tokio runtime + `block_on` (Go's `Execute` is synchronous); must not be called from inside an existing runtime.
  - Download streams via `Response::chunk()` with a `MAX_BINARY_SIZE` guard instead of `io.Copy` + `LimitReader` (reqwest's `stream` feature is not enabled); release metadata is a bounded (4 MiB) `bytes()` + `from_slice` instead of Go's streaming `json.Decoder`.
  - Temp files are hand-rolled (`pid+nanos+attempt`, `create_new`/O_EXCL, 1000 retries) because `tempfile` is a dev-dependency only; Go's `CreateTemp` uses a random suffix.
  - Go's `tmp.Close()` error check stands in as `sync_all()` (Rust closes on drop, no recoverable error).
  - `validate_download_url` compares the raw path tail of `Url::as_str()` (percent-encodings intact) because the url crate's `path()` decodes and would dissolve a smuggled `%2F`; empty-userinfo (`https://@host/…`) is indistinguishable from no-userinfo in the url crate (Go tests never cover it).
  - `Cleanup()` takes no ctx (Go's is slog-only) and swallows removal failures silently.
  - The re-exec env strips invalid-UTF-8 entries (Go keeps raw bytes); the markers this package appends are always valid UTF-8.
  - Go's `programresume` handoff token (`reExecEnv`) is not ported yet: the `Execute()` hook passes `&[]`.
  - Tests serialize on the crate-wide lock wherever process env is observable (std env mutation/iteration is not thread-safe the way Go's runtime env is); Go marks only `t.Setenv` tests non-parallel.
  - wiremock counts asset downloads via `received_requests()` (no mutable responder); Go uses an `atomic.Int64`.
  - `exec_windows.rs` is `cfg(windows)`-only (mirrors Go's build tag) and is not compiled by the macOS CI gates.
- **`--on-event` event hooks** (`cmd/root/run_event_hooks.go` → `cmd::root::run_event_hooks`; parsing half stays in `cmd::root::run`): Go installs them as an `app.Opt` on the interactive App's event fan-out, so they are a documented no-op under `--exec`. The TUI is not ported; the runner's event loop is the fan-out stand-in, so hooks fire for every event the runner observes — interactive and `--exec` alike. `runner::run`/`one_loop` carry an extra `event_hooks` observer parameter Go's `cli.Run` lacks (`allow(clippy::too_many_arguments)`, repo pattern). Hook subprocesses are detached `std::thread`s (Go goroutines); failures go to `tracing::warn!` (Go `slog.Warn`); the output cap is the same soft cap as Go's, over `ruagent_support::concurrent::Buffer` exactly as Go uses `concurrent.Buffer`; `shellpath.DetectShell` reuses `ruagent_support::shellpath::detect_shell` (already a 1:1 port). `runEventHook`'s `exec.CommandContext(context.Background(), …)` becomes a plain `Command` — Go deliberately detaches hooks from the run context.
- **`run --listen` (`run_listen.go` → `cmd::root::run_listen`)** — staged port; the recall/control-plane substance is faithful, the App-side half is deferred:
  - **App wiring deferred**: Go's `withCoordinator` returns an `app.Opt` that (a) installs the stream guard, (b) registers the App as the per-session event source, and (c) registers `a.InjectUserMessage` as the follow-up injector. `ruagent run` drives `runner` directly (no `App`), and `app::App::inject_user_message` is pending (app ledger PENDING #6), so the runner has no UI to inject into. What lands: the `SessionManager` + `RuntimeAttachment` (attach installs the manager's recall handler on the runtime, so runtime→manager recall routing works) and a manager-level follow-up injector slot. The stream guard / event source / `InjectUserMessage` wiring returns when the App lands on the run path.
  - **`Server::serve` (was: cli served `Server::router()` with `axum::serve`)**: `ruagent-server` has since landed `Serve` (server ledger §1), so the cli drives `Server::serve(&ctx, ln)` in the spawned task; the axum-serve workaround and the cli's `axum` dependency are gone. Go closes the listener immediately on ctx cancel; the port stops accepting on the same signal and drains in-flight connections first (documented in the module doc).
  - **Finite run**: Go's `srv.Serve` goroutine is keyed off the run context and the TUI keeps the control plane alive for an idle UI. The runner's run is finite, so `run_exec` tears the coordinator down (detach → registry cleanup → stop serving) when the run ends; the control plane does not outlive the runner.
  - **Runtime adapter**: Go's `AttachRuntime` takes `runtime.Runtime` and resolves the optional `recallHandlerSetter` by type assertion. ruagent carries that capability as the `ServerRuntime` trait, so a `LocalRuntimeServer` wrapper delegates every `Runtime` method to the inner `LocalRuntime` and bridges the seam's future-returning `RecallHandler` to `LocalRuntime`'s synchronous one via `block_in_place` (the recall call site is tool execution on a multi-thread runtime worker).
  - **Registry cleanup closure**: `ruagent-support`'s `Registry::write` returns `Box<dyn Fn()>` (not `Send`), which cannot be moved into the spawned cancel-watcher task. The cleanup is rebuilt from the public registry layout (`{dir}/{pid}.json`, best-effort removal, NotFound ignored) so it is `Send + Sync`. This duplicates the record-filename convention; if `runregistry` changes its on-disk layout this cleanup must follow. `Coordinator::drop` also runs the cleanup as a safety net.
  - **`detach_on_close`**: ported as the sync half (Go's `sync.Once` ordering: detach before cleanup). The runner path's real teardown is the async `Coordinator::detach` + `cleanup_registry`; the composed sync closure cannot await the async detach, so `detach_on_close` is the shape the TUI-era wiring uses.
  - **Signal teardown not wired yet**: the cli crate has no SIGINT/SIGTERM → cancel wiring (main.go's handler is a separate ledger row), so a killed process leaves the discovery record stale. `Registry::list` prunes dead-pid records on the next read (self-healing); the cancel watcher in `start_session_coordinator` fires as soon as signal→cancel lands. Verified live: `run --listen 127.0.0.1:<port>` prints "Control plane listening on …", `GET /api/sessions` answers with the attached session, and a normal run-end removes the record.
- **`serve api` (`api.go` → `cmd::root::serve::run_api_command`)** — ported with documented deviations:
  - **Ordering preserved**: validate workingdir root → fake proxy → record proxy → pull-interval guard (in `ApiCmd::validate`) → listener → auth check → "Listening on" print → session store → agent sources → session manager → serve. The pull-interval guard lives in `ApiCmd::validate` (Go: inside `runAPICommand`); the observable error and exit are identical.
  - **Telemetry not ported**: Go's `telemetry.TrackCommand` / OTel export is a no-op here (telemetry crate is a later wave).
  - **`os.Stdin = nil` has no counterpart**: Go closes stdin for the server process; ruagent doesn't read stdin on the serve path, so there is nothing to close.
  - **pprof hidden flag parsed but not acted on**: Go's `profiling.StartPprofServer` has no ruagent counterpart.
  - **`--max-request-size` not wired**: Go hands it to the server's `BodyLimit`; the Rust `Server` has no BodyLimit seam yet — lands with that slice.
  - **fake/record `EvaluatorOptions` transport wrappers not ported**: Go appends replay/recording transports to `EvaluatorOptions`; the evaluator transport seam is not ported. The proxies themselves ARE wired: `--fake` overrides `models_gateway` with the replay proxy URL, `--record` wraps the (fake-adjusted) gateway with the recording proxy URL.
  - **No signal→cancel wiring**: Go's cobra context is cancelled by main.go's signal handler; the cli has no such wiring yet (same ledger row as `run --listen`), so `serve api` blocks until the process is signalled and the tokio runtime is dropped.
  - **Deferred proxy cleanup**: Go defers store.Close + proxy cleanup on every exit path; the port runs them after `serve` returns (errors logged, mirroring Go's defer-error-logging). On success `serve` blocks forever, so the cleanups only run on early-exit paths.

- **Doctor** (`cmd::root::doctor`, ported with the ruagent-platform / ruagent-configload / ruagent-model crates now available; new deps `ruagent-platform`, `async-trait`):
  - `telemetry.TrackCommand` is a no-op (later wave) and cobra `ValidArgsFunction` shell completion is dropped.
  - Go's `codingharness.ClaudeCLIStatus` / `ProbeClaudeCLI` (`pkg/codingharness`, INVENTORY: teamloader) are not ported yet, so the status type, states, constants and the bounded (`claude auth status --json`, 15s, `kill_on_drop`) probe live inside the doctor module until that slice lands. Only non-identifying fields (`loggedIn`, `authMethod`, `apiProvider`, `subscriptionType`) are parsed; email/org/token material is never retained. Tests inject the probe via a seam and never exec `claude`.
  - Go matches the DMR failure against the `dmr.ErrNotInstalled` sentinel (`errors.Is`); the Rust error carries no identity, so doctor matches the not-installed message text (`is_dmr_not_installed`). Go's separate `dmr.IsNotInstalledError` ("unknown flag: --json") is applied inside `list_models` itself, as in Go.
  - Go's userconfig parses `providers` into typed configs at load time; the Rust userconfig keeps raw `serde_yaml::Value`s, so doctor converts them (`serde_yaml::from_value::<ProviderConfig>`) and skips invalid entries with a warning, mirroring `MergeGlobalProviders`' validation skip. Same for `settings.hooks` → `HooksConfig` (invalid → skipped with a warning, like Go's `GlobalHooks`).
  - The compat `RuntimeConfig.default_model` is a `(provider, model)` pair, so the auto-model diagnosis sees a bare `ModelConfig` (same deviation as `run_exec.rs`).
  - Text tables are hand-aligned (`{:<w$}`, widest cell + 3) instead of Go's `text/tabwriter`; Go tests assert with whitespace-tolerant regexes, so layout differences are invisible to them.
  - Platform change made for doctor: `environment::ChatGPTLoginProvider`'s default token source now reads the stored ChatGPT login (`chatgpt::access_token`) instead of the "always not logged in" stub — faithful to Go's `chatgpt-login` default source; under `cargo test` the store stays hermetically "not signed in" (existing `cfg(test)` guard), and `chatgpt::set_credentials_path_for_tests` is exported (Go exports `SetCredentialsPathForTests` unconditionally) so cross-crate tests can point it at a temp file.

- **Agent-file auto-discovery + runtime opts** (`cmd/root/run.go` `discoverRunAgentArgs`/`discoverProjectDefaultAgentFile`/`runtimeOpts`, `cmd/root/sandbox.go` `resolveSandboxDefault`/`loadAgentConfig` → `cmd::root::run` + `run_exec`):
  - Project default filenames kept **verbatim from Go** (`docker-agent.yaml`/`docker-agent.yml`/`docker-agent.hcl`) — same policy as the selfupdate constants, pending a coordinator rename decision. Discovery order, the stat-error-shadows-later-candidates rule (a self-referential symlink or unreadable file wins instead of falling through) and the directory/NotFound skips are 1:1.
  - The staged port's `missing agent file` usage error is removed: an undiscovered empty ref now falls through to the built-in default agent (`sources::resolve("")` → `default`), matching Go's `runRunCommand` (which never errors there). Verified: bare `ruagent run` in an empty dir loads the built-in default.
  - `runtimeOpts` is staged: only `WithSessionStore` + `WithCurrentAgent` have ruagent-runtime builder counterparts. `bootstrap.RuntimeOpts` (model switcher + budgets), `WithWorkingDir`, `WithTracer` and `WithDeferredChatGPTAuth` are pending — `with_working_dir` is tracked as the runtime builder wave in `docs/port/serve-embeddedchat.md` §5. `exec_async` now builds the runtime through `runtime_opts` (like Go's `createLocalRuntimeAndSession`) instead of calling `LocalRuntime::builder` directly.
  - `resolveSandboxDefault`'s alias branch is inlined as `resolve_alias_sandbox` against the cli's own `userconfig` (`cmp.Or(ref, "default")` + `Load` + `GetAlias` + `HasOptions` + `sandbox`): configload's `Alias` trait hides the sandbox field behind `as_any`, and the concrete `ruagent_platform` type is not nameable from this crate.
  - The sandbox-default call site lives at the top of `exec_async` (async config load there; Go resolves synchronously pre-dispatch — unobservable ordering, and the resolved value feeds nothing until the sandbox wave lands). A config-declared `runtime.sandbox` opt-in (with `--sandbox` not passed) surfaces as `not implemented` instead of being silently dropped.
  - Test adaptations: Go's reflection assert on `LocalRuntime`'s private `workingDir` field is impossible (no field, no builder opt, no getter) → the ported test pins the wiring that exists (session store + current agent, successful build from the loaded team); the symlink subtest is gated `#[cfg(unix)]`, mirroring Go's Windows skip.

- **`serve a2a` wiring** (`cmd/root/a2a.go` → `cmd::root::serve`): Go's command ctx comes from `main.go`'s `signal.NotifyContext(SIGINT, SIGTERM)`; the Rust CLI has no ctx/signal plumbing yet, so `A2aCmd::serve` builds its own tokio runtime (the `run_exec` pattern) and wires SIGINT (`tokio::signal::ctrl_c`) to the server's `CancellationToken` — SIGTERM is not handled. `--listen unix://…` is refused with "not implemented yet": `ruagent-a2a`'s `run` takes a `TcpListener` (Go's `newListener` also accepts unix sockets); the refusal happens before binding, so a rejected config leaves no stale socket file. `RunOptions.on_safety_policy` must be `'static + Send + Sync`, so the `Tool safety policy: … (source: …)` line goes to the process stdout — the same fd the command printer wraps in production — instead of the ctx writer. The session-db `~` expansion happens inside the backend, as in Go's `a2a.Run`.
- **`serve acp` seam** (`cmd/root/acp.go` → `cmd::root::serve`): the CLI half is ported (`AcpCmd::prepare`: the agent arg defaults to `""`, the session-db path is tilde-expanded exactly like Go's `ExpandHomeDir(sessionDBPath(...))`); the backend (`ruagent_acp::run`, pkg/acp `agent.go`/`run.go`/`registry.go` — owner qw-a4) is not ported yet, so dispatch resolves the values for parity, drops them, and still returns "not implemented yet". When the backend lands, drive it with the same tokio-runtime pattern as `A2aCmd::serve` and port `TestACPWithoutAgent` (starts the server with empty stdin, asserts `session.db` is created).

## Test ledger

| Go test | Rust test | Status |
|---|---|---|
| config_dir_test `TestResolveConfigDir_Precedence` | `root::tests::resolve_config_dir_precedence` | ported |
| data_dir_test `TestResolveDataDir_Precedence` | `root::tests::resolve_data_dir_precedence` | ported |
| data_dir_test `TestDataDir_RootCommand` (8 rows) | `tests/cli_dirs.rs::data_dir_*` | adapted: asserts data dir + session.db path; history part skipped (pkg/history not ported) |
| safety_test `TestValidateSafetyFlag` | `run::tests::validate_safety_flag` | ported |
| selfupdate_test `TestIsManagementInvocation` | `root::tests::is_management_invocation` | ported (`__complete*` + `docker-cli-plugin-metadata` names kept) |
| selfupdate_test `TestIsTruthy` (10 rows) | `selfupdate::tests::is_truthy_rows` | ported (slice 1) |
| selfupdate_test `TestEnabled` | `selfupdate::tests::enabled` | ported (slice 1) |
| selfupdate_test `TestAnswerIsYes` (10 rows) | `selfupdate::tests::answer_is_yes_rows` | ported (slice 1) |
| selfupdate_test `TestParseSHA256Digest` (2 valid + 6 invalid rows) | `selfupdate::tests::parse_sha256_digest_cases` | ported (slice 1) |
| selfupdate_test `TestVerifyEnv` | `selfupdate::tests::verify_env_allowlist` | ported (slice 1) |
| — (no standalone Go test; Masterminds `NewVersion` is a library call exercised via tryUpdate tests) | `selfupdate::tests::parse_version_rows` | Rust-only: pins v-prefix + partial-version coercion + rejections (slice 1) |
| selfupdate_test `TestAssetName` | `selfupdate::tests::asset_name_rows` | ported (slice 2) |
| selfupdate_test `TestVerifyChecksum` | `selfupdate::tests::verify_checksum_cases` | ported (slice 2) |
| selfupdate_test `TestTryUpdateSuccess` | `selfupdate::tests::try_update_success` | ported (slice 2) |
| selfupdate_test `TestTryUpdateUppercaseDigest` | `selfupdate::tests::try_update_uppercase_digest` | ported (slice 2) |
| selfupdate_test `TestTryUpdatePassesReExecEnvOnlyToReExec` | `selfupdate::tests::try_update_passes_re_exec_env_only_to_re_exec` | ported (slice 2) |
| selfupdate_test `TestTryUpdateDeclinedDoesNotUpdate` | `selfupdate::tests::try_update_declined_does_not_update` | ported (slice 2) |
| selfupdate_test `TestConfirmUpdateNonInteractiveAutoConfirms` | `selfupdate::tests::confirm_update_non_interactive_auto_confirms` | ported (slice 2) |
| selfupdate_test `TestTryUpdateAlreadyLatest` | `selfupdate::tests::try_update_already_latest` | ported (slice 2) |
| selfupdate_test `TestTryUpdateDevVersionNeverUpdates` | `selfupdate::tests::try_update_dev_version_never_updates` | ported (slice 2) |
| selfupdate_test `TestTryUpdateChecksumMismatch` | `selfupdate::tests::try_update_checksum_mismatch` | ported (slice 2) |
| selfupdate_test `TestTryUpdateBadDigestFailsClosed` (5 subcases) | `selfupdate::tests::try_update_bad_digest_fails_closed` | ported (slice 2; 5 subcases in one test) |
| selfupdate_test `TestTryUpdateReExecFailureRestoresPreviousBinary` | `selfupdate::tests::try_update_re_exec_failure_restores_previous_binary` | ported (slice 2) |
| selfupdate_test `TestTryUpdateDownloadNotFound` | `selfupdate::tests::try_update_download_not_found` | ported (slice 2) |
| selfupdate_test `TestRunSwallowsErrors` | `selfupdate::tests::run_swallows_errors` | ported (slice 2) |
| selfupdate_test `TestLatestReleaseAuthHeader` | `selfupdate::tests::latest_release_auth_header` | ported (slice 2) |
| selfupdate_test `TestLatestReleaseRejectsBadDigest` | `selfupdate::tests::latest_release_rejects_bad_digest` | ported (slice 2) |
| selfupdate_test `TestLatestReleaseRejectsUntrustedDownloadHost` | `selfupdate::tests::latest_release_rejects_untrusted_download_host` | ported (slice 2) |
| selfupdate_test `TestValidateDownloadURL` (3 valid + 15 invalid rows) | `selfupdate::tests::validate_download_url_rows` | ported (slice 2; all 18 rows) |
| selfupdate_test `TestNewHTTPClientRedirectPolicy` (3 asserts) | `selfupdate::tests::redirect_policy_rows` | ported (slice 2; via pure `redirect_action`, Go calls `CheckRedirect`) |
| selfupdate_test `TestSelfUpdateEnvStripsMarkers` | `selfupdate::tests::self_update_env_strips_markers` | ported (slice 2) |
| selfupdate_test `TestVerifyBinaryProvidesHome` (cfg unix) | `selfupdate::tests::verify_binary_provides_home` | ported (slice 2) |
| selfupdate_test `TestCleanupRemovesBackup` | `selfupdate::tests::cleanup_removes_backup` | ported (slice 2) |
| selfupdate_test `TestCleanupIgnoresForeignBackupPath` | `selfupdate::tests::cleanup_ignores_foreign_backup_path` | ported (slice 2) |
| selfupdate_test `TestIsOwnedBackupPath` (5 rows) | `selfupdate::tests::is_owned_backup_path_rows` | ported (slice 2; all 5 rows) |
| selfupdate_test `TestSwapBinary` | `selfupdate::tests::swap_binary_replaces_dst` | ported (slice 2) |
| — (Rust-only: `Execute()` hook wiring, Go covered by manual review of `cmd/root`) | `root::tests::self_update_hook_runs_when_enabled` | Rust-only: enabled+non-management args → hook fires; `version` → skipped (slice 2) |
| — (Rust-only: `Stdin` trait default) | `selfupdate::tests::stdin_trait_defaults_to_non_terminal` | Rust-only: trait default `is_terminal() == false` (slice 2) |
| askpass_test `TestIsAskpassInvocation`, `TestAskpassIsManagementInvocation` | `root::tests::askpass_*` | ported |
| program_resume_test `TestIsResumeInstanceInvocation` | `root::tests::is_resume_instance_invocation` | ported |
| session_db_test `TestSessionDBPath_FollowsDataDir`, `_ExplicitFlagWins` | `flags::tests::session_db_path_*` | ported; `TestCreateSessionRequest_*` deferred (backend) |
| session_workingdir_root_test (3) | `serve::tests::api_session_workingdir_root_flag`, `run::tests::run_session_workingdir_root_hidden`, `flags::tests::validate_session_workingdir_root` | ported |
| — (Rust-only: Go's inline pull-interval guard in `runAPICommand` has no standalone Go test) | `serve::tests::api_pull_interval_requires_remote_ref` | Rust-only: local file + `--pull-interval` → error; OCI ref passes; `--fake`/`--record` mutual exclusion |
| run_last_test `TestRunLastRequiresExec` | `run::tests::last_requires_exec` | ported; `TestRunLastFlagConfig` adapted (flag parse); `TestRunLastWithRecordedThinking` deferred (needs runtime + cassette) |
| run_listen_test `TestStartSessionCoordinatorWithoutListenRoutesIdleRecallToApp` | `run_listen::tests::start_session_coordinator_without_listen_routes_idle_recall` | adapted: recall asserted through the manager's follow-up injector (App `InjectUserMessage` pending — app ledger PENDING #6); Go asserts a TUI `SendMsg` |
| run_listen_test `TestStartSessionCoordinatorRejectsNonLocalListener` | `run_listen::tests::start_session_coordinator_rejects_non_local_listener` | ported (`0.0.0.0:0` → "require --auth-token"); Go's Nil(opt)/Nil(detach) = the `Err` return |
| run_listen_test `TestStartSessionCoordinatorListenUsesIsolatedRegistry` | `run_listen::tests::start_session_coordinator_listen_uses_isolated_registry` | adapted: record + active-session + detach assertions ported; `WaitSessionAttached` skipped (not ported in ruagent-server); cancel→record-removal asserted via Eventually-style poll |
| run_listen_test `TestDetachOnCloseRunsDetachOnceBeforeCleanup` | `run_listen::tests::detach_on_close_runs_detach_once_before_cleanup` | ported |
| run_listen_test `TestInitialAndSpawnedTabCloseDetachFromListenManager` | `run_listen::tests::initial_and_spawned_session_close_detach_from_listen_manager` | adapted: no TUI supervisor/spawner — the "spawned tab" attaches through the manager directly; lifecycle substance (per-session detach, last detach releases, close ≠ delete) preserved |
| — (Rust-only edge cases) | `run_listen::tests::listen_unix_socket_writes_discovery_record`, `run_listen::tests::registry_write_failure_still_serves` | Rust-only: unix-socket listener branch (`http://<path>` record addr) + registry-write failure keeps serving |
| backend_auth_test `TestRemoteAuthTokenRequiresRemote` | `run::tests::remote_auth_token_requires_remote` | ported; `TestRemoteBackendAuthentication` deferred |
| run_autodiscovery_test `TestDiscoverRunAgentArgs` (9 subtests) | `run::tests::discover_run_agent_args` (8 subcases), `run::tests::discovered_config_participates_in_sandbox_default_resolution`, `run::tests::stat_errors_shadow_later_candidates` | ported (sandbox subcase a separate `#[tokio::test]` — config load is async; symlink subtest `#[cfg(unix)]` mirroring Go's Windows skip) |
| run_runtime_opts_test `TestRuntimeOptsPassesRunConfigWorkingDirToRuntime` | `run::tests::runtime_opts_passes_run_config_working_dir_to_runtime` | adapted: no working-dir builder opt yet → pins session-store + current-agent wiring + build from the loaded team; the working-dir reflection assert is deferred to the runtime builder wave |
| flags_test `TestGatewayLogic` (8 rows) | `flags::tests::gateway_logic_*` | ported |
| flags_test `TestCanonize` (7 rows) | `flags::tests::canonize` | ported |
| flags_test `TestDefaultModelLogic` (4 rows) | `flags::tests::default_model_logic` | ported |
| flags_test `TestEnvFromFileErrorsAbortPreRun` (2) | `flags::tests::env_from_file_*` | ported |
| flags_test `TestSetupWorkingDirectory_*` (2) | `flags::tests::setup_working_directory_*` | ported |
| flags_test `TestGatewayFlags_CallsAncestorPersistentPreRunE`, `_RunsParentBeforeMaterialisingEnvProvider` | `flags::tests::pre_run_order` | adapted (ordering is explicit in Rust) |
| flags_test `TestGatewayFlags_SeedsUserConfigProviders` | `flags::tests::seeds_user_config_providers` | ported (providers as Value) |
| a2a_test `TestIsLoopbackListenAddr` (9 rows) | `serve::tests::is_loopback_listen_addr` | ported |
| acp_test `TestACPArgs` (5 rows) | `serve::tests::acp_args` | ported; `TestACPWithoutAgent` deferred until qw-a4's `ruagent_acp::run` lands |
| — (Rust-only: `serve a2a` wiring e2e — ephemeral 127.0.0.1 bind, "Listening on" announcement, agent card served, `session.db` created, clean stop on cancel; mirrors crates/a2a's `run_stops_on_context_cancel`; Go's cmd/root layer has no counterpart) | `serve::tests::serve_a2a_binds_serves_and_stops_on_cancel` | Rust-only |
| — (Rust-only: CLI half of `runACPCommand` — agent arg defaults to `""`, session-db tilde expansion; Go covers it through `TestACPWithoutAgent`, which needs the unported acp backend) | `serve::tests::acp_prepare_expands_session_db` | Rust-only |
| alias_test (4) | `alias::tests::*` | ported |
| toolsets_cmd_test (4) | `toolsets::tests::*` | ported |
| catalog_test `TestBuiltinToolsetsHaveSummaries` | `teamloader::toolsets::catalog::tests::have_summaries` | ported; registry-sync test deferred to ru-tools registry; docs-nav test skipped (docs not ported) |
| run_event_hooks_test `TestParseOnEventFlags`, `_BadFormat` | `run::tests::parse_on_event_*` | ported (parsing half lives in `cmd::root::run`) |
| run_event_hooks_test `TestBoundedWriter_CapsAtMaxHookOutput` | `run_event_hooks::tests::bounded_writer_caps_at_max_hook_output` | ported |
| — (Rust-only: `*`/typed match rules, nil-for-empty hooks, oversized/empty/concurrent writes, stdin piping, log-only failure, `dispatch` fan-out) | `run_event_hooks::tests::*` | Rust-only edge cases |
| eval_test (7 flag tests) | `eval::tests::*` | ported |
| eval_baseline_test `TestEvalCmd_BaselineFlagsAreRegistered`, `TestEvalCmd_RejectsTooLargeTolerance` | `eval::tests::baseline_*` | ported; `TestCheckBaseline_*` deferred (evaluation pkg) |
| sessions_test `TestSessionsCmd_HasDiffSubcommand`, `TestSessionsDiffCmd_FlagsAreRegistered` | `sessions::tests::*` | ported; replay tests deferred |
| getting_started_test `TestGettingStarted_RegisteredOnRoot` | `root::tests::getting_started_registered` | ported |
| plans_test `TestPlansCommand_RegisteredOnRoot` + guard flag validation | `plans::tests::*` | ported; plan store tests deferred |
| debug_test `TestDebug_ListedInRootHelp`, `TestDebug_VisibleInAdvancedGroup`, `TestDebug_JSONFlagsAreIndependent` | `debug::tests::*` | ported; `TestDebugConfig_*` deferred (ru-config) |
| mcp_test `TestMCPHTTPSafetyAndAuthenticationFlagsRequireHTTP`, `TestMCPKeepAlive*` (3), `TestMCPHTTPRejectsUnauthenticatedNonLoopbackBind` | `serve::tests::mcp_*` | ported (validation layer) |
| chat_test, ahp_test, agui_test validation tests | `serve::tests::{chat,ahp,agui}_*` | ported where validation is pre-backend |
| userconfig_test (alias / migration / atomic write / gateway / sandbox hosts / credential helper / safety) | `userconfig::tests::*` | ported; Hooks/Permissions/MarkdownTransformers/AnthropicSpeed round-trips adapted to `Value` |
| sandbox_cmd_test `TestSandboxAllowDenyList` | `sandbox_cmd::tests::allow_deny_list` | ported |
| run_worktree_test (3) + run_worktree_order_test (4, incl. subtests) | `run_worktree::tests::{cleanup_worktree_*, load_team_in_worktree_*, print_worktree_status_warnings}` | ported 1:1 (git-gated like Go's `initTestRepo`; fake-`gh` PR kind `cfg(unix)` like Go's Windows skip; stdin = `Cursor` instead of os.Stdin swap) + Rust-only edge cases for `setup_worktree` error mapping (4) |
| run_user_settings_test (4 tests, 17 rows) | `run_user_settings_test::{apply_user_settings_lean, apply_user_settings_safety, apply_alias_options_safety, user_safety_policy_rows}` | ported (all rows; Go `""` policy = Rust `SafetyPolicy::Legacy`) |
| run_working_dir_test `TestExplicitDefaultWorkingDir` (3 asserts) | `run_working_dir_test::explicit_default_working_dir` | ported |
| run_user_config_test (3 tests) | `run_user_config_test::{invalid_user_config_fails_clearly, invalid_alias_safety_fails_clearly, alias_options_rows}` | ported |
| run_config_propagation_test `TestCLIRuntimeConfig_SelectedAgentSessionDefaultsAndWorkingDir` (3 rows) | `run_config_propagation_test::selected_agent_session_defaults_and_working_dir` | ported; fixture deviations: unreachable dummy provider URL (Rust OpenAI client rejects a configured models gateway; Go uses an httptest server), no models.dev store override (embedded fallback), stub `filesystem` toolset via `ToolsetRegistry` |
| run_config_propagation_test `_ModelSwitchingPropagatesLoadedConfiguration`, `_EnforcesManifestRunAndNamedBudgets`, 4× ChatGPT login tests | — | deferred: `set_agent_model` (non-empty ref unsupported), `AvailableModels` catalog, pkg/budget, pkg/chatgpt deferred-auth not ported |
| doctor_test (41) | `doctor::tests::*` | ported 41/41 (+ Rust-only `args_and_flags` clap surface); hermetic via seams: map-backed secret sources, stubbed DMR lister, userconfig loader, hook drop-ins, Claude probe (`set_credentials_path_for_tests` for the chatgpt-login endpoint test) |
| all other cmd/root tests (TUI, picker, sandbox, setup, models, debug tool, resume, worktree, plans store, otel, dmr…) | — | deferred: backend packages not ported (tracked per wave in INVENTORY.md) |
| pkg/teamloader tests (34 files) | — | deferred until ru-config/ru-model/ru-tools land |
| e2e/ | `tests/e2e_cli.rs` | CLI-surface e2e via `assert_cmd` now; cassette-replay exec tests deferred to runtime |

Added Rust-only edge cases (`tests/cli_surface.rs`): unknown flag, unknown command (status 1), missing positional, too many args, `-a` without value, invalid `--safety`, invalid `--format`, invalid duration, mutually exclusive flags, `--env-from-file` missing file, config/data dir env precedence, unicode alias names rejected, empty alias list JSON is `[]`.
