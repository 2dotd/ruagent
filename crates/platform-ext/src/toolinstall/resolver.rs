//! Port of `pkg/toolinstall/resolver.go`: make sure a command binary is
//! available — PATH first, then the tools bin dir, then a singleflight-
//! deduplicated auto-install from the aqua registry. Panic recovery mirrors
//! Go's `safeInstall` (issue #2765): an install that panics becomes an
//! error, never a process crash.

use std::collections::HashMap;
use std::future::Future;
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::watch;

use super::error::{Error, Result};
use super::paths::bin_dir;
use super::platform::{executable_name, is_executable};
use super::registry::{Package, Registry, shared_registry};

/// Go `EnsureCommand`. When auto-install is disabled (globally via
/// `DOCKER_AGENT_AUTO_INSTALL=false` or per-call with version `false`/`off`),
/// the original command is returned with no error.
pub async fn ensure_command(command: &str, version: &str) -> Result<String> {
    if std::env::var("DOCKER_AGENT_AUTO_INSTALL")
        .map(|v| v.eq_ignore_ascii_case("false"))
        .unwrap_or(false)
    {
        return Ok(command.to_string());
    }

    let lower = version.trim().to_lowercase();
    if lower == "false" || lower == "off" {
        return Ok(command.to_string());
    }

    resolve(command, version, do_install)
        .await
        .map_err(|e| Error::msg(format!("auto-installing command {command:?}: {e}")))
}

/// Go `installFunc`: performs the actual package resolution and installation.
/// `do_install` is the production implementation; tests inject their own
/// (e.g. a panicking stub).
type InstallFuture<'a> = Pin<Box<dyn Future<Output = Result<String>> + Send + 'a>>;

/// Go `installGroup`: deduplicates concurrent installations of the same
/// command. If two callers resolve("fzf") simultaneously, only one performs
/// the download and install; the other waits and receives the same result.
static INSTALL_GROUP: OnceLock<Group> = OnceLock::new();

fn install_group() -> &'static Group {
    INSTALL_GROUP.get_or_init(Group::default)
}

#[derive(Default)]
struct Group {
    flights: Mutex<HashMap<String, Arc<Flight>>>,
}

struct Flight {
    /// watch keeps the latest value, so a waiter that subscribes after the
    /// leader already sent still observes the result (no lost wakeup).
    /// `None` means "not published yet".
    tx: watch::Sender<Option<Arc<Result<String>>>>,
}

impl Group {
    /// Run `f` for `key`, deduplicating concurrent callers. The leader runs
    /// the future and publishes the outcome; waiters clone the shared result.
    async fn do_or_join(
        &self,
        key: &str,
        f: impl FnOnce() -> InstallFuture<'static>,
    ) -> Result<String> {
        if let Some(rx) = self.subscribe(key) {
            match Self::wait_outcome(rx).await {
                Some(outcome) => {
                    return match Arc::try_unwrap(outcome) {
                        Ok(r) => r,
                        Err(arc) => (*arc).clone(),
                    };
                }
                None => {
                    // Sender vanished without publishing: drop the stale
                    // flight and lead a fresh one.
                    self.flights.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
                    return Box::pin(self.do_or_join(key, f)).await;
                }
            }
        }

        // Leader: run the install, publish, then drop the flight so the next
        // caller starts a fresh one (Go semantics).
        let outcome = f().await;
        let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(flight) = flights.get(key) {
            let _ = flight.tx.send(Some(Arc::new(outcome.clone())));
        }
        flights.remove(key);
        outcome
    }

    /// Subscribe to an existing flight, or register a new one and return
    /// `None` (the caller becomes the leader).
    fn subscribe(&self, key: &str) -> Option<watch::Receiver<Option<Arc<Result<String>>>>> {
        let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = flights.get(key) {
            return Some(existing.tx.subscribe());
        }
        let (tx, _) = watch::channel(None);
        flights.insert(key.to_string(), Arc::new(Flight { tx }));
        None
    }

    /// Wait until the leader publishes (watch keeps the latest value, so a
    /// late subscriber still observes the result — no lost wakeup). Returns
    /// `None` if the sender vanished without publishing.
    async fn wait_outcome(
        mut rx: watch::Receiver<Option<Arc<Result<String>>>>,
    ) -> Option<Arc<Result<String>>> {
        while rx.borrow().is_none() {
            if rx.changed().await.is_err() {
                return None;
            }
        }
        rx.borrow_and_update().clone()
    }
}

/// Go `resolve`: check system PATH first — return the original command name
/// (not a full path) so the caller uses it as-is via exec. Then the tools
/// bin dir. Then singleflighted install.
async fn resolve<F>(command: &str, version: &str, install: F) -> Result<String>
where
    F: Fn(&str, &str) -> InstallFuture<'static> + Send + Sync + 'static,
{
    if look_path(command).is_some() {
        return Ok(command.to_string());
    }

    // Check if already installed in our bin dir.
    let bin_path = bin_dir().join(executable_name(command));
    if let Ok(info) = std::fs::metadata(&bin_path) {
        if is_executable(&info) {
            return Ok(bin_path.to_string_lossy().into_owned());
        }
    }

    install_group()
        .do_or_join(command, move || {
            safe_install(command.to_string(), version.to_string(), install)
        })
        .await
}

/// Go `safeInstall`: convert a panic inside the install into an error.
/// Deviation: Go uses `recover()` + `debug.Stack()`; Rust isolates the panic
/// in a spawned task and reads the payload off the `JoinError` (memory-safe
/// panic values only — a nil-deref-style fault cannot be caught in Rust).
fn safe_install(
    command: String,
    version: String,
    install: impl Fn(&str, &str) -> InstallFuture<'static> + Send + Sync + 'static,
) -> InstallFuture<'static> {
    Box::pin(async move {
        let fut = install(&command, &version);
        match tokio::spawn(fut).await {
            Ok(result) => result,
            Err(join_err) if join_err.is_panic() => {
                let payload = join_err.into_panic();
                let msg = panic_payload_to_string(&payload);
                tracing::error!(command, panic = %msg, "Panic during tool auto-install");
                Err(Error::msg(format!(
                    "auto-install for {command:?} panicked: {msg}"
                )))
            }
            Err(e) => Err(Error::msg(format!(
                "auto-install for {command:?} failed: {e}"
            ))),
        }
    })
}

fn panic_payload_to_string(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        format!("{payload:?}")
    }
}

/// Go `doInstall`: re-check the bin dir under singleflight (another caller
/// may have just finished installing), then resolve the package and install.
fn do_install(command: &str, version_ref: &str) -> InstallFuture<'static> {
    // Clone into the future: it must be 'static, outliving the &str args.
    let command = command.to_string();
    let version_ref = version_ref.to_string();
    Box::pin(async move {
        let bin_path = bin_dir().join(executable_name(&command));
        if let Ok(info) = std::fs::metadata(&bin_path) {
            if is_executable(&info) {
                return Ok(bin_path.to_string_lossy().into_owned());
            }
        }

        let registry = shared_registry();

        let (pkg, mut version) = lookup_package(registry, &command, &version_ref).await?;

        if version.is_empty() {
            version = resolve_version(registry, &pkg).await.map_err(|e| {
                Error::msg(format!(
                    "resolving latest version for {}/{}: {e}",
                    pkg.repo_owner, pkg.repo_name
                ))
            })?;
        }

        let pkg_name = format!("{}/{}", pkg.repo_owner, pkg.repo_name);
        tracing::info!(command, package = %pkg_name, %version, "Auto-installing missing command");
        announce_install(&command, &pkg_name, &version);

        let binary_path = registry
            .install(&pkg, &version)
            .await
            .map_err(|e| Error::msg(format!("installing {pkg_name}@{version}: {e}")))?;

        tracing::info!(
            command,
            package = %format!("{pkg_name}@{version}"),
            path = %binary_path,
            "Successfully installed command"
        );

        Ok(binary_path)
    })
}

/// Go `announceInstall`: one user-visible line on stderr right before the
/// download chatter, so the user understands what is about to happen. Never
/// stdout (it must not be piped into agent output).
/// Deviation: Go uses fatih/color + go-isatty; Rust uses the stdlib
/// `IsTerminal` and hand-rolled ANSI (Bold \x1b[1m, Faint \x1b[2m), with the
/// same NO_COLOR / TERM=dumb overrides.
fn announce_install(command: &str, pkg_name: &str, version: &str) {
    if stderr_supports_color() {
        eprintln!(
            "Installing \x1b[1m{command}\x1b[0m \x1b[2m({pkg_name}@{version})\x1b[0m"
        );
    } else {
        eprintln!("Installing {command} ({pkg_name}@{version})");
    }
}

/// Go `stderrSupportsColor`: decide based on stderr explicitly (not stdout's
/// TTY state), honouring NO_COLOR and TERM=dumb.
fn stderr_supports_color() -> bool {
    if !std::env::var("NO_COLOR").unwrap_or_default().is_empty()
        || std::env::var("TERM").as_deref() == Ok("dumb")
    {
        return false;
    }
    std::io::stderr().is_terminal()
}

/// Go `lookupPackage`: if `version_ref` is provided (e.g. "owner/repo@v1.0"),
/// parse the reference and look up by name; otherwise search by command name.
pub(crate) async fn lookup_package(
    registry: &Registry,
    command: &str,
    version_ref: &str,
) -> Result<(Package, String)> {
    if version_ref.is_empty() {
        let pkg = registry
            .lookup_by_command(command)
            .await
            .map_err(|e| {
                Error::msg(format!(
                    "looking up command {command:?} in aqua registry: {e}"
                ))
            })?;
        return Ok((pkg, String::new()));
    }

    let (owner, repo, version) = parse_aqua_ref(version_ref)
        .map_err(|e| Error::msg(format!("parsing aqua reference: {e}")))?;

    let pkg = registry
        .lookup_by_name(&format!("{owner}/{repo}"))
        .await
        .map_err(|e| {
            Error::msg(format!("looking up aqua package {owner}/{repo}: {e}"))
        })?;

    Ok((pkg, version))
}

/// Go `resolveVersion`: the latest version for a package.
pub(crate) async fn resolve_version(registry: &Registry, pkg: &Package) -> Result<String> {
    // Check for a version_filter with a "startsWith" prefix (multi-module
    // repos).
    let prefix = extract_version_prefix(&pkg.version_filter);
    if !prefix.is_empty() {
        return registry
            .latest_version_filtered(&pkg.repo_owner, &pkg.repo_name, &prefix)
            .await;
    }

    // For go types, use "latest" and let go install resolve it.
    if pkg.is_go_package() {
        return Ok("latest".to_string());
    }

    registry.latest_version(&pkg.repo_owner, &pkg.repo_name).await
}

/// Go `extractVersionPrefix`: parse an aqua version_filter expression like
/// `Version startsWith "gopls/"` and return the prefix string. "" if the
/// filter does not match.
pub(crate) fn extract_version_prefix(filter: &str) -> String {
    let filter = filter.trim();
    let Some((_, after)) = filter.split_once("startsWith") else {
        return String::new();
    };

    let rest = after.trim();
    if rest.len() >= 2 {
        let bytes = rest.as_bytes();
        if bytes[0] == b'"' || bytes[0] == b'\'' {
            let quote = bytes[0];
            if let Some(end) = rest.as_bytes()[1..].iter().position(|&b| b == quote) {
                return rest[1..=end].to_string();
            }
        }
    }

    String::new()
}

/// Go `parseAquaRef`: parse an aqua reference into owner, repo, version.
/// Format: "owner/repo" or "owner/repo@version".
pub(crate) fn parse_aqua_ref(r: &str) -> Result<(String, String, String)> {
    let r = r.trim();

    let mut at = r.splitn(2, '@');
    let name_part = at.next().unwrap_or("");
    let version = at.next().unwrap_or("");

    let mut parts = name_part.splitn(2, '/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    if owner.is_empty() || repo.is_empty() {
        return Err(Error::msg(format!(
            "invalid aqua reference {r:?}: expected owner/repo[@version] format"
        )));
    }

    Ok((owner.to_string(), repo.to_string(), version.to_string()))
}

/// Go `exec.LookPath`: find an executable command on PATH (or directly if it
/// contains a separator). Deviation: no Cygwin/patheXT handling.
fn look_path(command: &str) -> Option<PathBuf> {
    if command.contains('/') || command.contains('\\') {
        let p = Path::new(command);
        return is_executable_file(p).then(|| p.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(command);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(p: &Path) -> bool {
    std::fs::metadata(p)
        .map(|info| info.is_file() && is_executable(&info))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testenv;
    use crate::toolinstall::registry::tests::fn_registry;
    use crate::toolinstall::registry::HttpResponse;

    // --- EnsureCommand tests (resolver_test.go) ---

    #[tokio::test]
    async fn ensure_command_found_in_path() {
        // Go TestEnsureCommand_FoundInPath.
        let command = "ls";
        if look_path(command).is_none() {
            return; // Go t.Skipf: "ls" not in PATH.
        }
        let result = ensure_command(command, "").await.unwrap();
        assert_eq!(command, result);
    }

    #[tokio::test]
    async fn ensure_command_disabled_globally() {
        // Go TestEnsureCommand_DisabledGlobally.
        let mut env = testenv::lock();
        env.set("DOCKER_AGENT_AUTO_INSTALL", "false");
        let result = ensure_command("nonexistent-command", "").await.unwrap();
        assert_eq!("nonexistent-command", result);
    }

    #[tokio::test]
    async fn ensure_command_disabled_globally_case_insensitive() {
        // Go TestEnsureCommand_DisabledGlobally_CaseInsensitive.
        let mut env = testenv::lock();
        env.set("DOCKER_AGENT_AUTO_INSTALL", "False");
        let result = ensure_command("nonexistent-command", "").await.unwrap();
        assert_eq!("nonexistent-command", result);
    }

    #[tokio::test]
    async fn ensure_command_disabled_per_toolset() {
        // Go TestEnsureCommand_DisabledPerToolset.
        let mut env = testenv::lock();
        for value in ["false", "False", "off", "OFF", " off "] {
            env.set("DOCKER_AGENT_AUTO_INSTALL", "");
            let result = ensure_command("nonexistent-command", value).await.unwrap();
            assert_eq!("nonexistent-command", result, "value {value:?}");
        }
    }

    #[tokio::test]
    async fn ensure_command_soft_fail() {
        // Go TestEnsureCommand_SoftFail: invalid ref → error, wrapped with
        // "auto-installing command".
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());
        env.set("DOCKER_AGENT_AUTO_INSTALL", "");

        let err = ensure_command("nonexistent-tool", "invalid-ref")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("auto-installing command"), "{err}");
    }

    #[tokio::test]
    async fn ensure_command_found_in_bin_dir() {
        // Go TestEnsureCommand_FoundInBinDir.
        let mut env = testenv::lock();
        let tools_dir = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tools_dir.path());
        env.set("DOCKER_AGENT_AUTO_INSTALL", "");

        let bin_dir = tools_dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let fake_bin = bin_dir.join(executable_name("my-tool"));
        write_executable(&fake_bin, "#!/bin/sh\necho test");

        let result = ensure_command("my-tool", "").await.unwrap();
        assert_eq!(fake_bin.to_string_lossy(), result);
    }

    #[tokio::test]
    async fn ensure_command_non_executable_in_bin_dir_is_skipped() {
        // Go TestEnsureCommand_NonExecutableInBinDirIsSkipped: falls through
        // to auto-install → lookup fails → error.
        let mut env = testenv::lock();
        let tools_dir = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tools_dir.path());
        env.set("DOCKER_AGENT_AUTO_INSTALL", "");

        let bin_dir = tools_dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join("not-executable"), "data").unwrap();

        let err = ensure_command("not-executable", "").await.unwrap_err();
        assert!(err.to_string().contains("auto-installing command"), "{err}");
    }

    // --- resolve tests ---

    #[tokio::test]
    async fn resolve_found_in_path() {
        // Go TestResolve_FoundInPath.
        let command = "ls";
        if look_path(command).is_none() {
            return;
        }
        let path = resolve(command, "", do_install).await.unwrap();
        assert!(!path.is_empty());
    }

    #[tokio::test]
    async fn resolve_found_in_bin_dir() {
        // Go TestResolve_FoundInBinDir.
        let mut env = testenv::lock();
        let tools_dir = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tools_dir.path());

        let bin_dir = tools_dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let fake_bin = bin_dir.join(executable_name("my-custom-tool"));
        write_executable(&fake_bin, "#!/bin/sh\necho ok");

        let path = resolve("my-custom-tool", "", do_install).await.unwrap();
        assert_eq!(fake_bin.to_string_lossy(), path);
    }

    #[tokio::test]
    async fn resolve_not_found_anywhere() {
        // Go TestResolve_NotFoundAnywhere: the registry lookup failure is
        // wrapped with "looking up command".
        let mut env = testenv::lock();
        let tools_dir = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tools_dir.path());

        let err = resolve("definitely-nonexistent-tool-xyz123", "", do_install)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("looking up command"), "{err}");
    }

    #[tokio::test]
    async fn resolve_invalid_aqua_ref() {
        // Go TestResolve_InvalidAquaRef.
        let mut env = testenv::lock();
        let tools_dir = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tools_dir.path());

        let err = resolve("sometool", "invalid-ref", do_install)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("parsing aqua reference"), "{err}");
    }

    // --- parseAquaRef tests ---

    #[test]
    fn parse_aqua_ref_table() {
        // Go TestParseAquaRef.
        type Case = (
            &'static str,
            &'static str,
            Option<(&'static str, &'static str, &'static str)>,
        );
        let cases: Vec<Case> = vec![
            ("owner/repo only", "cli/cli", Some(("cli", "cli", ""))),
            (
                "owner/repo@version",
                "cli/cli@v2.50.0",
                Some(("cli", "cli", "v2.50.0")),
            ),
            (
                "with spaces",
                "  junegunn/fzf@0.50.0  ",
                Some(("junegunn", "fzf", "0.50.0")),
            ),
            ("no slash", "justarepo", None),
            ("empty owner", "/repo", None),
            ("empty repo", "owner/", None),
            ("empty string", "", None),
        ];
        for (name, r, want) in cases {
            match want {
                Some((wo, wr, wv)) => {
                    let (o, rp, v) = parse_aqua_ref(r).unwrap_or_else(|e| {
                        panic!("{name}: unexpected error {e}");
                    });
                    assert_eq!(wo, o, "{name}");
                    assert_eq!(wr, rp, "{name}");
                    assert_eq!(wv, v, "{name}");
                }
                None => {
                    assert!(parse_aqua_ref(r).is_err(), "{name}");
                }
            }
        }
    }

    // --- extractVersionPrefix tests ---

    #[test]
    fn extract_version_prefix_table() {
        // Go TestExtractVersionPrefix.
        let cases = [
            (r#"Version startsWith "gopls/""#, "gopls/"),
            (r#"Version startsWith 'cmd/'"#, "cmd/"),
            ("", ""),
            (r#"Version contains "v1""#, ""),
            (r#"  Version startsWith  "tools/"  "#, "tools/"),
        ];
        for (filter, want) in cases {
            assert_eq!(want, extract_version_prefix(filter), "{filter:?}");
        }
    }

    // --- safeInstall / panic-recovery tests (resolver_panic_test.go) ---

    /// Go `panickingInstaller`: an install fn that always panics with the
    /// given value. The panic message is cloned per call so the closure
    /// stays `Fn` (not `FnOnce`).
    fn panicking_install(msg: String) -> impl Fn(&str, &str) -> InstallFuture<'static> {
        move |_, _| {
            let m = msg.clone();
            Box::pin(async move { panic!("{m}") })
        }
    }

    #[tokio::test]
    async fn safe_install_recovers_from_string_panic() {
        // Go TestSafeInstall_RecoversFromStringPanic.
        let err = safe_install("fake-tool".into(), String::new(), panicking_install("boom".into()))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("fake-tool"), "{err}");
        assert!(err.contains("panicked"), "{err}");
        assert!(err.contains("boom"), "{err}");
    }

    #[tokio::test]
    async fn safe_install_recovers_from_panic_payload() {
        // Go TestSafeInstall_RecoversFromNilDeref — deviation: Rust forbids
        // the nil-deref UB that test forces, so recovery is exercised with a
        // non-string panic payload (String) instead.
        let err = safe_install(
            "fake-tool".into(),
            String::new(),
            panicking_install(String::from("runtime fault")),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("panicked"), "{err}");
    }

    #[tokio::test]
    async fn resolve_concurrent_panic_does_not_crash() {
        // Go TestResolve_ConcurrentPanic_DoesNotCrash: 10 concurrent
        // resolves hit singleflight at once, the install panics, and every
        // caller observes an error rather than crashing.
        let mut env = testenv::lock();
        let tools_dir = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tools_dir.path());

        let mut tasks = Vec::new();
        for i in 0..10 {
            tasks.push(tokio::spawn(async move {
                // Each task gets its own panicking install fn (Go shares one
                // installFunc; singleflight deduplicates either way).
                let install = panicking_install("simulated network failure".into());
                let r = resolve("concurrent-panic-tool", "", install).await;
                (i, r)
            }));
        }

        for task in tasks {
            let (i, r) = task.await.unwrap();
            let err = r.expect_err(&format!("goroutine {i} should observe an error"));
            let msg = err.to_string();
            assert!(msg.contains("panicked"), "goroutine {i}: {msg}");
        }
    }

    // --- resolveVersion tests (edge cases; Go exercises it via doInstall) ---

    #[tokio::test]
    async fn resolve_version_go_package_is_latest() {
        // Go: for go types, use "latest" and let go install resolve it.
        let pkg = Package {
            kind: "go_install".into(),
            ..Default::default()
        };
        let registry = fn_registry(|_, _| HttpResponse::from_bytes(200, "{}"));
        assert_eq!("latest", resolve_version(&registry, &pkg).await.unwrap());
    }

    #[tokio::test]
    async fn resolve_version_plain_package_latest_release() {
        let pkg = Package {
            repo_owner: "cli".into(),
            repo_name: "cli".into(),
            ..Default::default()
        };
        let registry = fn_registry(|_, _| {
            HttpResponse::from_bytes(200, r#"{"tag_name":"v2.50.0"}"#)
        });
        assert_eq!("v2.50.0", resolve_version(&registry, &pkg).await.unwrap());
    }

    #[tokio::test]
    async fn resolve_version_filtered_prefix() {
        // version_filter with startsWith → latest_version_filtered.
        let pkg = Package {
            repo_owner: "golang".into(),
            repo_name: "tools".into(),
            version_filter: r#"Version startsWith "gopls/""#.into(),
            ..Default::default()
        };
        let registry = fn_registry(|_, _| {
            HttpResponse::from_bytes(
                200,
                r#"[{"tag_name":"v0.21.1"},{"tag_name":"gopls/v0.21.1"},{"tag_name":"x"}]"#,
            )
        });
        assert_eq!("gopls/v0.21.1", resolve_version(&registry, &pkg).await.unwrap());
    }

    /// Write an executable file (0o755) — mirrors Go's WriteFile + mode.
    fn write_executable(path: &Path, content: &str) {
        std::fs::write(path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}