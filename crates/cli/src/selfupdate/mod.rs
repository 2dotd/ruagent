//! Port of docker-agent `pkg/selfupdate` — an opt-in, fail-safe self-update
//! mechanism: when enabled via [`ENV_AUTO_UPDATE`], the running binary checks
//! GitHub for a newer release, downloads the asset matching the current
//! OS/arch, verifies its SHA-256 digest, atomically replaces itself on disk
//! and re-executes the new binary with the original arguments.
//!
//! The whole mechanism is best-effort: any failure (network, disk,
//! permissions, version parsing, a corrupt download, ...) is reported to
//! stderr and swallowed so the caller always falls back to running the
//! current binary.
//!
//! Port slices (test ledger in `docs/port/cli.md`):
//! - Slice 1 (this file): pure helpers — version parsing/comparison, the env
//!   gate, prompt-answer parsing, digest parsing and the probe env allowlist.
//! - Slice 2: the `Updater` (release lookup, download+stage, verify, install,
//!   re-exec) plus `exec_unix.rs` / `exec_windows.rs`.
//! - Slice 3: the `cmd/root` `Execute` integration.
//!
//! Go source: `../docker-agent/pkg/selfupdate/{selfupdate.go,version.go,
//! exec_unix.go,exec_windows.go}`.
//!
//! Deviations (see docs/port/cli.md): constants are kept verbatim from Go
//! (owner `docker` / repo `docker-agent`, `DOCKER_AGENT_*` env names) for 1:1
//! fidelity pending a coordinator decision; failures go to stderr instead of
//! slog (cli has no logging dependency yet).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::cmd::root::Stdin;

/// Go `EnvAutoUpdate`: enables the self-update mechanism when set to a truthy
/// value ("1", "true", "yes", "on", case-insensitive).
pub const ENV_AUTO_UPDATE: &str = "DOCKER_AGENT_AUTO_UPDATE";

/// Go `envReExecMarker` (unexported there): set on the re-executed child
/// process to prevent an infinite update→re-exec loop. Its presence means "an
/// update has already been attempted in this process tree, do not try again".
pub(crate) const ENV_RE_EXEC_MARKER: &str = "DOCKER_AGENT_SELF_UPDATE_REEXEC";

/// Go `MaxVersionLen` (Masterminds/semver version.go).
const MAX_VERSION_LEN: usize = 256;

/// Go Masterminds/semver v3.5.0 `semVerRegex` (version.go:65), anchored.
/// Masterminds' `NewVersion` is lenient where dtolnay's `semver` is strict:
/// optional leading "v" (lowercase only), minor/patch coerce to 0 when
/// missing ("1.2" → 1.2.0), and a 256-byte cap. docker-agent sets neither
/// `CoerceNewVersion` nor `DetailedNewVersionErrors`, so this is the parse
/// path in use (version.go:176).
const SEMVER_REGEX: &str = concat!(
    r"^v?(0|[1-9]\d*)(?:\.(0|[1-9]\d*))?(?:\.(0|[1-9]\d*))?",
    r"(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?",
    r"(?:\+([0-9a-zA-Z-]+(?:\.[0-9a-zA-Z-]+)*))?$",
);

fn version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(SEMVER_REGEX).expect("valid semver regex"))
}

/// Go `semver.NewVersion` — parses `u.CurrentVersion` and `release.Tag`
/// (selfupdate.go:171,184), coercing Masterminds-style partial versions and
/// accepting the "v" prefix GitHub tags carry. Non-release versions ("dev")
/// fail here: callers must never clobber a local build the developer
/// compiled themselves.
pub fn parse_version(version: &str) -> Result<semver::Version> {
    if version.len() > MAX_VERSION_LEN {
        anyhow::bail!("version {version:?} is too long");
    }
    let caps = version_regex()
        .captures(version)
        .with_context(|| format!("invalid semantic version {version:?}"))?;
    // Re-assemble the lenient match as a strict dtolnay version: missing
    // minor/patch coerce to 0 exactly as Masterminds does (version.go:215).
    let mut text = format!(
        "{}.{}.{}",
        &caps[1],
        caps.get(2).map_or("0", |m| m.as_str()),
        caps.get(3).map_or("0", |m| m.as_str()),
    );
    if let Some(pre) = caps.get(4) {
        text.push('-');
        text.push_str(pre.as_str());
    }
    if let Some(meta) = caps.get(5) {
        text.push('+');
        text.push_str(meta.as_str());
    }
    semver::Version::parse(&text).map_err(|e| anyhow::anyhow!("{version:?}: {e}"))
}

/// Go `Enabled` (selfupdate.go:139): reports whether the self-update
/// mechanism should run for this process. It is false when disabled by env,
/// or when this process is already the re-executed child of a prior update
/// (loop guard).
pub fn is_enabled() -> bool {
    if !std::env::var(ENV_RE_EXEC_MARKER)
        .unwrap_or_default()
        .is_empty()
    {
        return false;
    }
    is_truthy(&std::env::var(ENV_AUTO_UPDATE).unwrap_or_default())
}

/// Go `isTruthy` (selfupdate.go:714): reports whether s represents an
/// enabled boolean flag.
pub fn is_truthy(s: &str) -> bool {
    matches!(
        s.trim().to_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Go `answerIsYes` (selfupdate.go:674): reports whether a prompt answer
/// means "proceed". The prompt defaults to yes, so an empty answer confirms;
/// anything other than y/yes declines.
pub fn answer_is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "" | "y" | "yes")
}

/// Go `parseSHA256Digest` (selfupdate.go:475): extracts the hex digest from a
/// GitHub "sha256:<hex>" asset digest string, rejecting anything that is not
/// exactly a well-formed SHA-256 digest. The returned hex is normalized to
/// lowercase.
pub fn parse_sha256_digest(digest: &str) -> Result<String> {
    if digest.is_empty() {
        anyhow::bail!("GitHub API reported no digest");
    }
    let (_algo, hex_digest) = digest
        .split_once(':')
        .filter(|(algo, _)| *algo == "sha256")
        .with_context(|| format!("unsupported digest {digest:?}, expected sha256:<hex>"))?;
    // Go: hex.DecodeString error OR len(raw) != sha256.Size (32 bytes).
    let raw = hex::decode(hex_digest)
        .ok()
        .filter(|raw| raw.len() == 32)
        .with_context(|| format!("malformed sha256 digest {digest:?}"))?;
    Ok(hex::encode(raw))
}

/// Go `verifyEnv` (selfupdate.go:520): builds the environment for the
/// staged-binary probe. The probe must not read model/provider secrets (API
/// keys, GITHUB_TOKEN, proxy credentials, ...), so instead of filtering the
/// inherited environment it allowlists the few non-secret variables the bare
/// "version" subcommand needs to start: HOME, without which telemetry
/// initialization panics on Unix, and on Windows SYSTEMROOT and PATH for
/// process startup plus USERPROFILE and ProgramData, the counterparts used by
/// os.UserHomeDir and the Docker Desktop paths there. Unset or empty
/// variables are dropped. The re-exec marker is always present so the probe
/// does not recursively attempt its own self-update.
pub fn verify_env(goos: &str, getenv: &dyn Fn(&str) -> String) -> Vec<String> {
    let mut keys = vec!["HOME"];
    if goos == "windows" {
        keys.extend(["SYSTEMROOT", "PATH", "USERPROFILE", "ProgramData"]);
    }
    let mut env = vec![format!("{ENV_RE_EXEC_MARKER}=1")];
    for key in keys {
        let value = getenv(key);
        if !value.is_empty() {
            env.push(format!("{key}={value}"));
        }
    }
    env
}

/// Platform-specific binary swap and process re-exec (Go `exec_unix.go` /
/// `exec_windows.go`, selected by build tag there, by `cfg` here).
#[cfg(unix)]
mod exec_unix;
#[cfg(windows)]
mod exec_windows;
#[cfg(unix)]
use exec_unix::swap_binary;
#[cfg(windows)]
use exec_windows::swap_binary;

/// Go `atomicWriteFromFile` (selfupdate.go:641): copies src into dst
/// atomically (used by the Windows path and by the cross-filesystem rename
/// fallback). ruagent-support's atomicfile mirrors Go's pkg/atomicfile.
pub(super) fn atomic_write_from_file(
    dst: &std::path::Path,
    src: &std::path::Path,
) -> std::io::Result<()> {
    let f = std::fs::File::open(src)?;
    // The replacement binary must be executable (Go passes 0o755).
    ruagent_support::atomicfile::write(dst, f, 0o755)
}

// ---------------------------------------------------------------------------
// Slice 2: the Updater — release lookup, download+stage, verify, install and
// re-exec. Go: pkg/selfupdate/selfupdate.go (Updater, New, Run, tryUpdate,
// latestRelease, validateDownloadURL, downloadAndStage, verifyChecksum,
// verifyBinary, resolveExecutable, installExecutable, backupExecutable,
// Cleanup, confirmUpdate, selfUpdateEnv, setGitHubAuth) +
// pkg/httpclient/ssrf.go (HTTPSOnlyRedirects).
// ---------------------------------------------------------------------------

/// Go `envBackupMarker` (unexported there): points the re-executed child at
/// the previous-binary backup so it can clean up after a successful restart.
pub(crate) const ENV_BACKUP_MARKER: &str = "DOCKER_AGENT_SELF_UPDATE_BACKUP";

/// Go `defaultRepoOwner` / `defaultRepoName` (selfupdate.go:53).
const DEFAULT_REPO_OWNER: &str = "docker";
const DEFAULT_REPO_NAME: &str = "docker-agent";

/// Go `defaultAPIBaseURL` / `defaultDownloadBaseURL` (selfupdate.go:55).
const DEFAULT_API_BASE_URL: &str = "https://api.github.com";
const DEFAULT_DOWNLOAD_BASE_URL: &str = "https://github.com";

/// Go `devVersion` (selfupdate.go:59): marks a local/unreleased build that
/// must never be updated. `pub` because only tests reference it by name —
/// production rejects it via the version parse (tryUpdate).
pub const DEV_VERSION: &str = "dev";

/// Go `httpTimeout` / `downloadTimeout` (selfupdate.go:62). The full update
/// budget is roughly downloadTimeout for the asset plus httpTimeout for
/// metadata.
const HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Go `maxBinarySize` (selfupdate.go:66): caps the downloaded asset to defeat
/// a malicious or broken release from filling the disk.
const MAX_BINARY_SIZE: usize = 512 << 20; // 512 MiB

/// Go `backupFilePrefix` (selfupdate.go:551): the basename prefix of the temp
/// backup created by backupExecutable.
const BACKUP_FILE_PREFIX: &str = ".docker-agent-backup-";

/// Go `os.CreateTemp(dir, ".docker-agent-update-*")` (selfupdate.go:399).
const TEMP_FILE_PREFIX: &str = ".docker-agent-update-";

/// Go `httpclient.HTTPSOnlyRedirects(10)` max hop count (selfupdate.go:130).
const MAX_REDIRECT_HOPS: usize = 10;

/// The restore half of Go's `install` return value: puts the previous binary
/// back if the restart step fails. `FnOnce` mirrors Go's closure, which is
/// only ever called once (guarded there by a `restored` flag).
pub type RestoreFn = Box<dyn FnOnce() -> Result<()>>;

/// Type aliases for the boxed injectable fields (clippy type_complexity
/// would otherwise flag each raw `Box<dyn Fn...>` spelling).
type ResolveExecutableFn = Box<dyn Fn() -> Result<String>>;
type InstallExecutableFn = Box<dyn Fn(&Path, &Path) -> Result<(RestoreFn, String)>>;
type ReExecFn = Box<dyn Fn(&str, &[String], &[String]) -> Result<()>>;
type ConfirmFn = Box<dyn Fn(&mut dyn Stdin, &mut dyn Write, &str, &str) -> bool>;

/// Go `Updater` (selfupdate.go:76): performs a single best-effort
/// self-update. The zero value is not usable; call [`Updater::new`] for
/// production defaults. The boxed function fields mirror Go's unexported
/// func fields and are overridden directly by the tests module.
pub struct Updater {
    pub current_version: String,
    pub owner: String,
    pub repo: String,
    pub api_base_url: String,
    pub download_base_url: String,
    /// Go `runtime.GOOS` in Go vocabulary ("darwin"/"linux"/"windows").
    pub goos: String,
    /// Go `runtime.GOARCH` in Go vocabulary ("arm64"/"amd64").
    pub goarch: String,
    /// Extra KEY=VALUE entries appended only to the verified re-exec
    /// environment (never exported into the process env or verifyBinary).
    pub re_exec_env: Vec<String>,
    http: reqwest::Client,
    /// Returns the absolute, symlink-resolved path of the binary to replace.
    resolve_executable: ResolveExecutableFn,
    /// Replaces the current executable with the staged binary and returns
    /// the previous-binary backup plus a restore function.
    install: InstallExecutableFn,
    /// Replaces (Unix) or relaunches (Windows) the current process.
    re_exec: ReExecFn,
    /// Asks the user whether to install the available update; non-interactive
    /// sessions auto-confirm.
    confirm: ConfirmFn,
}

impl Updater {
    /// Go `New` (selfupdate.go:117): an Updater configured for the
    /// docker-agent GitHub repository, targeting the current binary and
    /// platform.
    pub fn new(current_version: &str) -> Updater {
        Updater {
            current_version: current_version.to_string(),
            owner: DEFAULT_REPO_OWNER.to_string(),
            repo: DEFAULT_REPO_NAME.to_string(),
            api_base_url: DEFAULT_API_BASE_URL.to_string(),
            download_base_url: DEFAULT_DOWNLOAD_BASE_URL.to_string(),
            goos: host_goos(),
            goarch: host_goarch(),
            re_exec_env: Vec::new(),
            http: production_http_client(),
            resolve_executable: Box::new(resolve_executable),
            install: Box::new(install_executable),
            re_exec: re_exec_boxed(),
            confirm: Box::new(confirm_update),
        }
    }

    /// Go `Updater.run` (selfupdate.go:170) — the sync bridge into the
    /// async core. The is_enabled gate lives in the free [`run`] fn, as in
    /// Go's `Run`.
    ///
    /// DEVIATION (docs/port/cli.md): Go's `Execute` is synchronous, so a
    /// fresh current-thread tokio runtime drives the async client here.
    /// This must NOT be called from within an existing tokio runtime
    /// (`block_on` would panic); the synchronous CLI entry point is the only
    /// caller.
    pub fn run(&self, stdin: &mut dyn Stdin, stderr: &mut dyn Write) {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            eprintln!("ruagent: self-update runtime unavailable; continuing with current version");
            return;
        };
        runtime.block_on(self.run_update(stdin, stderr));
    }

    /// Go `run` (selfupdate.go:170): the testable core. It reports and
    /// swallows every error.
    async fn run_update(&self, stdin: &mut dyn Stdin, stderr: &mut dyn Write) {
        if let Err(e) = self.try_update(stdin, stderr).await {
            // Go: slog.WarnContext + the stderr line below; cli has no slog
            // dependency yet (documented deviation).
            let _ = writeln!(
                stderr,
                "ruagent: self-update failed ({e:#}); continuing with current version"
            );
        }
    }

    /// Go `tryUpdate` (selfupdate.go:181): the full update flow. Every step
    /// is fail-closed; the caller (run_update) swallows any error.
    async fn try_update(&self, stdin: &mut dyn Stdin, stderr: &mut dyn Write) -> Result<()> {
        let current = parse_version(&self.current_version).with_context(|| {
            format!(
                "current version {:?} is not a release version",
                self.current_version
            )
        })?;

        let asset_name = self.asset_name();
        let release = self
            .latest_release(&asset_name)
            .await
            .context("resolving latest release")?;

        let latest = parse_version(&release.tag)
            .with_context(|| format!("parsing latest tag {:?}", release.tag))?;

        if latest <= current {
            // Go: slog.DebugContext "Already on the latest version".
            return Ok(());
        }

        if !(self.confirm)(stdin, stderr, &self.current_version, &release.tag) {
            // Go: slog.DebugContext "User declined self-update".
            return Ok(());
        }

        let exe_path = (self.resolve_executable)().context("locating current executable")?;

        writeln!(
            stderr,
            "ruagent: updating from {} to {}...",
            self.current_version, release.tag
        )?;

        let new_path = self
            .download_and_stage(&release, Path::new(&exe_path))
            .await?;

        if let Err(e) = self.verify_binary(&new_path).await {
            let _ = std::fs::remove_file(&new_path);
            return Err(e).context("verifying downloaded binary");
        }

        let (restore, backup) =
            (self.install)(Path::new(&exe_path), &new_path).context("replacing executable")?;

        writeln!(stderr, "ruagent: updated to {}, restarting...", release.tag)?;

        // Re-execute the freshly installed binary with the original
        // arguments, marking the child so it will not attempt to update
        // again. Strip any inherited self-update markers first so a stale
        // backup path from a prior cycle cannot shadow the one we set
        // (getenv returns the first match).
        let mut env = self_update_env(&current_environ());
        env.push(format!("{ENV_RE_EXEC_MARKER}=1"));
        env.push(format!("{ENV_BACKUP_MARKER}={backup}"));
        env.extend(self.re_exec_env.iter().cloned());

        // Go: os.Args — the full argv including the program name.
        let args: Vec<String> = std::env::args_os()
            .filter_map(|a| a.into_string().ok())
            .collect();
        if let Err(e) = (self.re_exec)(&exe_path, &args, &env) {
            if let Err(restore_err) = restore() {
                // Go joins both errors with errors.Join; anyhow chains one
                // context, so both messages are inlined here.
                return Err(anyhow::anyhow!(
                    "re-executing updated binary and restoring previous binary: {e:#}; \
                     restore also failed: {restore_err:#}"
                ));
            }
            return Err(e).context("re-executing updated binary");
        }
        Ok(())
    }

    /// Go `assetName` (selfupdate.go:241): the release asset filename for
    /// the target platform, e.g. "docker-agent-darwin-arm64" or
    /// "docker-agent-windows-amd64.exe".
    fn asset_name(&self) -> String {
        let mut name = format!("{}-{}-{}", self.repo, self.goos, self.goarch);
        if self.goos == "windows" {
            name.push_str(".exe");
        }
        name
    }

    /// Go `latestRelease` (selfupdate.go:262): fetches the latest GitHub
    /// release metadata and locates the asset matching the current platform,
    /// validating its download URL and SHA-256 digest so a bad release is
    /// rejected before any bytes are downloaded.
    async fn latest_release(&self, asset_name: &str) -> Result<ReleaseInfo> {
        let endpoint = format!(
            "{}/repos/{}/{}/releases/latest",
            self.api_base_url, self.owner, self.repo
        );

        let resp = with_github_auth(
            self.http
                .get(endpoint)
                .header("Accept", "application/vnd.github+json"),
        )
        .timeout(HTTP_TIMEOUT)
        .send()
        .await?;

        if resp.status() != reqwest::StatusCode::OK {
            bail!("GitHub API returned HTTP {}", resp.status().as_u16());
        }

        // Go streams through io.LimitReader(body, 4<<20) + json.Decoder;
        // reqwest loads the bounded body then parses (documented deviation).
        let bytes = resp.bytes().await.context("reading release metadata")?;
        anyhow::ensure!(bytes.len() <= 4 << 20, "release metadata exceeds 4 MiB");
        let release: ReleaseMetadata =
            serde_json::from_slice(&bytes).context("decoding release metadata")?;

        if release.tag_name.is_empty() {
            bail!("latest release has no tag_name");
        }

        for asset in &release.assets {
            if asset.name != asset_name {
                continue;
            }
            if asset.browser_download_url.is_empty() {
                bail!("release asset {asset_name} has no download URL");
            }
            self.validate_download_url(
                &asset.browser_download_url,
                &release.tag_name,
                &asset.name,
            )?;
            // Validate the digest up front: a missing or malformed digest can
            // never verify, so fail closed now instead of after transferring
            // up to maxBinarySize bytes.
            let sha256 = parse_sha256_digest(&asset.digest)
                .with_context(|| format!("release asset {asset_name}"))?;
            return Ok(ReleaseInfo {
                tag: release.tag_name.clone(),
                asset: asset.name.clone(),
                download_url: asset.browser_download_url.clone(),
                sha256,
            });
        }

        bail!(
            "latest release {} does not contain asset {asset_name}",
            release.tag_name
        )
    }

    /// Go `validateDownloadURL` (selfupdate.go:339): rejects asset URLs that
    /// do not point at the canonical release asset location under the
    /// trusted DownloadBaseURL (github.com in production):
    /// /<owner>/<repo>/releases/download/<tag>/<asset>. Pinning the URL stops
    /// a tampered or accidental value from steering the initial request to
    /// another host, repository, tag or asset; the integrity of the final
    /// content rests on the SHA-256 digest from the same metadata API.
    fn validate_download_url(&self, raw_url: &str, tag: &str, asset: &str) -> Result<()> {
        let parsed = reqwest::Url::parse(raw_url).context("parsing asset download URL")?;
        let base =
            reqwest::Url::parse(&self.download_base_url).context("parsing download base URL")?;
        if parsed.scheme() != base.scheme() {
            bail!(
                "asset download URL {raw_url:?} scheme is not {:?}",
                base.scheme()
            );
        }
        // Go: parsed.User != nil. The url crate does not distinguish "no
        // userinfo" from "empty userinfo" (https://@host/...); the tested
        // cases carry real credentials, so this is equivalent there
        // (documented deviation, untested edge).
        if !parsed.username().is_empty() || parsed.password().is_some() {
            bail!("asset download URL {raw_url:?} must not contain user info");
        }
        let host = parsed.host_str().unwrap_or_default();
        let base_host = base.host_str().unwrap_or_default();
        if !host.eq_ignore_ascii_case(base_host) {
            bail!("asset download URL host {host:?} is not the trusted host {base_host:?}");
        }
        if parsed.port_or_known_default() != base.port_or_known_default() {
            bail!("asset download URL {raw_url:?} port does not match the trusted base URL");
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            bail!("asset download URL {raw_url:?} must not contain a query or fragment");
        }

        // Compare raw path segments individually and unescape each one before
        // matching, so an encoded slash (%2F) cannot smuggle extra segments
        // past a whole-string comparison and an oddly-encoded but equivalent
        // URL still matches. Go uses EscapedPath(); the url crate only
        // exposes the decoded path (which would dissolve a smuggled %2F), so
        // the raw tail of as_str() — query/fragment already rejected —
        // carries the original percent-encodings.
        let want = [
            self.owner.as_str(),
            self.repo.as_str(),
            "releases",
            "download",
            tag,
            asset,
        ];
        let raw_path = raw_path_of(&parsed).unwrap_or_default();
        let segments: Vec<&str> = raw_path.trim_start_matches('/').split('/').collect();
        if segments.len() != want.len() {
            bail!("asset download URL {raw_url:?} is not the expected release asset path");
        }
        for (i, segment) in segments.iter().enumerate() {
            match path_unescape(segment) {
                Some(got) if got == want[i] => {}
                _ => bail!("asset download URL {raw_url:?} is not the expected release asset path"),
            }
        }
        Ok(())
    }

    /// Go `downloadAndStage` (selfupdate.go:390): downloads the release
    /// asset into a temp file next to exePath (same filesystem, so the later
    /// rename is atomic) and returns its path.
    async fn download_and_stage(&self, release: &ReleaseInfo, exe_path: &Path) -> Result<PathBuf> {
        let mut resp = with_github_auth(
            self.http
                .get(&release.download_url)
                .timeout(DOWNLOAD_TIMEOUT),
        )
        .send()
        .await
        .with_context(|| format!("downloading {}", release.download_url))?;

        if resp.status() != reqwest::StatusCode::OK {
            bail!(
                "downloading {}: HTTP {}",
                release.download_url,
                resp.status().as_u16()
            );
        }

        let (mut tmp, tmp_path) = match create_temp(exe_path.parent(), TEMP_FILE_PREFIX) {
            Ok(f) => f,
            Err(_) => {
                // Fall back to the system temp dir; swap_binary copies across
                // filesystems when an atomic rename is not possible.
                create_temp(None, TEMP_FILE_PREFIX).context("creating temp file")?
            }
        };

        // Go: io.Copy(MultiWriter(tmp, hasher), LimitReader(body,
        // maxBinarySize+1)). reqwest 0.12 without the "stream" feature:
        // chunk() keeps the read bounded chunk-by-chunk (documented
        // deviation).
        let mut hasher = Sha256::new();
        let mut written: usize = 0;
        let mut copy_err: Option<anyhow::Error> = None;
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    written += chunk.len();
                    if written > MAX_BINARY_SIZE {
                        copy_err = Some(anyhow::anyhow!(
                            "downloaded binary exceeds {MAX_BINARY_SIZE} bytes"
                        ));
                        break;
                    }
                    if let Err(e) = tmp.write_all(&chunk) {
                        copy_err = Some(anyhow::anyhow!("writing downloaded binary: {e}"));
                        break;
                    }
                    hasher.update(&chunk);
                }
                Ok(None) => break,
                Err(e) => {
                    copy_err = Some(anyhow::anyhow!("writing downloaded binary: {e}"));
                    break;
                }
            }
        }
        // Go checks closeErr after copyErr; Rust closes on drop, so
        // sync_all stands in for the durability check (documented
        // deviation).
        let sync_err = tmp.sync_all().err();
        drop(tmp);

        if let Some(e) =
            copy_err.or_else(|| sync_err.map(|e| anyhow::anyhow!("closing downloaded binary: {e}")))
        {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }
        if written == 0 {
            let _ = std::fs::remove_file(&tmp_path);
            bail!("downloaded binary is empty");
        }

        if let Err(e) = set_executable_perm(&tmp_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(anyhow::anyhow!("setting executable permissions: {e}"));
        }

        // Integrity check is mandatory for self-update: do not execute or
        // install a downloaded binary unless its SHA-256 matches the digest
        // latest_release extracted from the GitHub metadata.
        let digest = hex::encode(hasher.finalize());
        if let Err(e) = Self::verify_checksum(release, &digest) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }

        Ok(tmp_path)
    }

    /// Go `verifyChecksum` (selfupdate.go:462): verifies gotHex against
    /// release.SHA256, the digest latest_release extracted and validated
    /// from the GitHub release metadata. The comparison is
    /// case-insensitive; an empty digest fails closed.
    fn verify_checksum(release: &ReleaseInfo, got_hex: &str) -> Result<()> {
        if release.sha256.is_empty() {
            bail!(
                "release asset {} has no digest to verify against",
                release.asset
            );
        }
        if !release.sha256.eq_ignore_ascii_case(got_hex) {
            bail!(
                "checksum mismatch for {}: expected {}, got {}",
                release.asset,
                release.sha256,
                got_hex
            );
        }
        Ok(())
    }

    /// Go `verifyBinary` (selfupdate.go:495): sanity-checks the staged
    /// binary by executing it with the "version" subcommand. A binary that
    /// cannot even print its version (wrong platform, truncated download,
    /// ...) must not replace the working one.
    async fn verify_binary(&self, path: &Path) -> Result<()> {
        // Skip when staged for another platform (tests): we cannot run it here.
        if self.goos != host_goos() || self.goarch != host_goarch() {
            return Ok(());
        }

        let env = verify_env(&host_goos(), &|key| std::env::var(key).unwrap_or_default());
        let mut command = tokio::process::Command::new(path);
        command.arg("version").env_clear();
        for kv in env {
            if let Some((key, value)) = kv.split_once('=') {
                command.env(key, value);
            }
        }

        // Go: exec.CommandContext with httpTimeout.
        let output = match tokio::time::timeout(HTTP_TIMEOUT, command.output()).await {
            Err(_) => bail!("staged binary failed to run (timed out): "),
            Ok(Err(e)) => bail!("staged binary failed to run ({e}): "),
            Ok(Ok(output)) => output,
        };

        if !output.status.success() {
            // Go: CombinedOutput merges stdout+stderr into one message.
            let mut out = String::from_utf8_lossy(&output.stdout).into_owned();
            out.push_str(&String::from_utf8_lossy(&output.stderr));
            bail!(
                "staged binary failed to run ({}): {}",
                output.status,
                out.trim()
            );
        }
        Ok(())
    }
}

/// Go `Run` (selfupdate.go:159): the entry point used by the cmd/root
/// Execute hook. Attempts a self-update. It never returns an error: on
/// success it re-executes the new binary (and does not return on Unix); on
/// any failure or when already up to date it returns so the caller can
/// continue with the current binary. `re_exec_env` are extra KEY=VALUE
/// entries appended only to the verified re-exec environment.
pub fn run(stdin: &mut dyn Stdin, stderr: &mut dyn Write, re_exec_env: &[String]) {
    if !is_enabled() {
        return;
    }
    let mut updater = Updater::new(crate::version::VERSION);
    updater.re_exec_env = re_exec_env.to_vec();
    updater.run(stdin, stderr);
}

/// Go `releaseInfo` (selfupdate.go:250).
#[derive(Debug)]
struct ReleaseInfo {
    tag: String,
    asset: String,
    download_url: String,
    /// Normalized (lowercase hex) SHA-256 digest of the asset, extracted
    /// from the GitHub API metadata by latest_release.
    sha256: String,
}

/// The slice of the GitHub release API response this port consumes.
#[derive(serde::Deserialize)]
struct ReleaseMetadata {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    assets: Vec<AssetMetadata>,
}

#[derive(serde::Deserialize)]
struct AssetMetadata {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    /// Absent → empty string → parse fails closed.
    #[serde(default)]
    digest: String,
}

/// Go `New` wires `httpclient.HTTPSOnlyRedirects(10)` into the client;
/// reqwest expresses that as a custom redirect policy (see
/// [`redirect_action`]).
fn production_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .redirect(reqwest::redirect::Policy::custom(
            |attempt| match redirect_action(attempt.url(), attempt.previous().len()) {
                Ok(()) => attempt.follow(),
                Err(e) => attempt.error(e),
            },
        ))
        .build()
        .expect("reqwest client builds with rustls")
}

/// Go `httpclient.HTTPSOnlyRedirects(10)` (pkg/httpclient/ssrf.go:232) as a
/// pure function, so the policy is testable without constructing a reqwest
/// Attempt (Go's test calls CheckRedirect directly): bound the chain to
/// MAX_REDIRECT_HOPS and reject redirects whose Location is not https://
/// (no TLS downgrade).
fn redirect_action(next: &reqwest::Url, hops: usize) -> Result<()> {
    if hops >= MAX_REDIRECT_HOPS {
        bail!("stopped after {MAX_REDIRECT_HOPS} redirects");
    }
    if next.scheme() != "https" {
        bail!("refusing redirect to non-https URL {next:?}");
    }
    Ok(())
}

/// Go `setGitHubAuth` (selfupdate.go:727): adds a bearer token from the
/// environment when available, raising the GitHub rate limit and enabling
/// access to private assets.
fn with_github_auth(builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    let token = std::env::var("GITHUB_TOKEN")
        .ok()
        .filter(|t| !t.is_empty())
        .or_else(|| std::env::var("GH_TOKEN").ok().filter(|t| !t.is_empty()));
    match token {
        Some(token) => builder.header("Authorization", format!("Bearer {token}")),
        None => builder,
    }
}

/// The path portion of a parsed URL with the original percent-encodings
/// intact (url::Url::path() decodes, which would dissolve a smuggled %2F
/// separator). Query/fragment must already be rejected by the caller.
fn raw_path_of(url: &reqwest::Url) -> Option<&str> {
    let full = url.as_str();
    let rest = full.get(url.scheme().len() + "://".len()..)?;
    let path_start = rest.find('/')?;
    Some(&rest[path_start..])
}

/// Go `url.PathUnescape`: percent-decodes a path segment ('+' stays
/// literal, unlike QueryUnescape). None on a malformed escape or invalid
/// UTF-8.
fn path_unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = *bytes.get(i + 1)? as char;
            let lo = *bytes.get(i + 2)? as char;
            out.push((hi.to_digit(16)? * 16 + lo.to_digit(16)?) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Go `os.CreateTemp(dir, prefix+"*")`: creates a new unique file. The Go
/// stdlib appends a random suffix; this hand-rolled version uses
/// pid+timestamp+attempt with O_EXCL (create_new) and retries — tempfile is
/// a dev-dependency only (documented deviation).
fn create_temp(dir: Option<&Path>, prefix: &str) -> std::io::Result<(std::fs::File, PathBuf)> {
    let base = dir
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0..1000u32 {
        let path = base.join(format!("{prefix}{}-{stamp}-{attempt}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("could not create a unique temp file"))
}

/// Go `resolveExecutable` (selfupdate.go:533): returns the absolute,
/// symlink-resolved path of the running binary. Resolving symlinks ensures
/// we replace the real file (e.g. the Homebrew/cli-plugins target) rather
/// than a link to it.
fn resolve_executable() -> Result<String> {
    let exe = std::env::current_exe()?;
    // Go: EvalSymlinks best-effort (keep the original on error).
    let resolved = std::fs::canonicalize(&exe).unwrap_or(exe);
    Ok(resolved.to_string_lossy().into_owned())
}

/// Go `installExecutable` (selfupdate.go:578): swaps the binary at dst with
/// the staged file at src and returns a restore function that can put the
/// previous binary back if restart fails. The platform-specific details live
/// in swapBinary's platform implementations.
fn install_executable(dst: &Path, src: &Path) -> Result<(RestoreFn, String)> {
    let backup = backup_executable(dst).context("backing up current executable")?;

    if let Err(e) = swap_binary(dst, src) {
        let _ = std::fs::remove_file(&backup);
        return Err(e);
    }

    // Go's closure guards re-entry with a `restored` flag; an FnOnce can
    // only run once, so the flag is implicit.
    let restore_dst = dst.to_path_buf();
    let restore_backup = backup.clone();
    let restore: RestoreFn = Box::new(move || {
        let result = swap_binary(&restore_dst, &restore_backup);
        let _ = std::fs::remove_file(&restore_backup);
        result
    });
    Ok((restore, backup.to_string_lossy().into_owned()))
}

/// Go `backupExecutable` (selfupdate.go:604): copies the current binary
/// into a temp file next to it (same directory, so the later rename is
/// atomic).
fn backup_executable(path: &Path) -> std::io::Result<PathBuf> {
    let mut input = std::fs::File::open(path)?;
    let (mut tmp, backup) = create_temp(path.parent(), BACKUP_FILE_PREFIX)?;

    // Go checks copyErr, then syncErr, then closeErr in that priority;
    // Rust closes on drop (no recoverable error there).
    if let Err(e) = std::io::copy(&mut input, &mut tmp) {
        let _ = std::fs::remove_file(&backup);
        return Err(e);
    }
    if let Err(e) = tmp.sync_all() {
        let _ = std::fs::remove_file(&backup);
        return Err(e);
    }
    drop(tmp);

    if let Err(e) = set_executable_perm(&backup) {
        let _ = std::fs::remove_file(&backup);
        return Err(e);
    }
    Ok(backup)
}

/// Go `Cleanup` (selfupdate.go:561): removes the previous-binary backup
/// after a successful re-exec. It is deliberately best-effort: cleanup
/// failure must never block normal execution.
///
/// The backup path comes from an environment variable, so it is validated to
/// look like a backup file produced by this package before being removed.
/// This prevents an attacker-controlled environment from turning startup
/// into an arbitrary file deletion.
///
/// DEVIATION: Go takes a ctx for slog.DebugContext only; cli has no slog
/// yet, so failures are swallowed silently (documented).
pub fn cleanup() {
    let backup = std::env::var(ENV_BACKUP_MARKER).unwrap_or_default();
    if backup.is_empty() || !is_owned_backup_path(&backup) {
        return;
    }
    let _ = std::fs::remove_file(&backup);
}

/// Go `isOwnedBackupPath` (selfupdate.go:573): reports whether p looks like
/// a backup file created by backupExecutable, i.e. its basename carries the
/// expected prefix.
fn is_owned_backup_path(p: &str) -> bool {
    Path::new(p)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|base| base.starts_with(BACKUP_FILE_PREFIX))
}

/// Go `confirmUpdate` (selfupdate.go:655): asks the user whether to install
/// the available update. On a non-interactive session (stdin is not a
/// terminal, e.g. CI or piped input) it auto-confirms so automation keeps
/// working. On an interactive session it prompts and treats anything other
/// than an explicit "yes" as a decline.
fn confirm_update(
    stdin: &mut dyn Stdin,
    stderr: &mut dyn Write,
    current: &str,
    latest: &str,
) -> bool {
    if !stdin.is_terminal() {
        return true;
    }

    // Go: fmt.Fprintf — the prompt ends in a space, no trailing newline.
    let _ = write!(
        stderr,
        "An update is available ({latest}). Do you want to install it or \
         continue with version {current}? [Y/n] "
    );

    // Go: bufio.NewReader(stdin).ReadString('\n') — read until '\n' or EOF.
    let mut line = String::new();
    let mut byte = [0u8; 1];
    let mut eof = false;
    loop {
        match stdin.read(&mut byte) {
            Ok(0) => {
                eof = true;
                break;
            }
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                line.push(byte[0] as char);
            }
            Err(_) => {
                eof = true;
                break;
            }
        }
    }
    if eof && line.is_empty() {
        // Could not read an answer (EOF on an empty line): be conservative
        // and keep running the current version rather than upgrading
        // unprompted.
        return false;
    }

    answer_is_yes(&line)
}

/// Go `selfUpdateEnv` (selfupdate.go:700): returns environ with every
/// DOCKER_AGENT_SELF_UPDATE_* entry removed so the caller can append fresh
/// markers without leaving duplicates. Duplicates matter because getenv
/// returns the first match, so a stale backup path inherited from a prior
/// update cycle would otherwise shadow the new one and leak the temp backup
/// file.
fn self_update_env(environ: &[String]) -> Vec<String> {
    environ
        .iter()
        .filter(|kv| {
            let key = kv.split_once('=').map_or(kv.as_str(), |(k, _)| k);
            key != ENV_RE_EXEC_MARKER && key != ENV_BACKUP_MARKER
        })
        .cloned()
        .collect()
}

/// Go `os.Environ()` as KEY=VALUE strings. Entries with invalid UTF-8 are
/// dropped (Go keeps raw bytes; documented deviation — the markers this
/// package appends and matches are always valid UTF-8).
fn current_environ() -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(k, v)| match (k.into_string(), v.into_string()) {
            (Ok(k), Ok(v)) => Some(format!("{k}={v}")),
            _ => None,
        })
        .collect()
}

/// Go `runtime.GOOS` in Go vocabulary: asset names and the verifyBinary
/// host-platform comparison use Go's strings, so map std's constants onto
/// them.
fn host_goos() -> String {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
    .to_string()
}

/// Go `runtime.GOARCH` in Go vocabulary ("amd64"/"arm64"): std reports
/// x86_64/aarch64.
fn host_goarch() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
    .to_string()
}

/// The platform re-exec implementation (Go `exec_unix.go` /
/// `exec_windows.go`).
#[cfg(unix)]
fn re_exec_boxed() -> ReExecFn {
    Box::new(exec_unix::re_exec_process)
}

#[cfg(windows)]
fn re_exec_boxed() -> ReExecFn {
    Box::new(exec_windows::re_exec_process)
}

/// Go `os.Chmod(path, 0o755)` on the staged binary / backup.
#[cfg(unix)]
fn set_executable_perm(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// Go `os.Chmod(path, 0o755)` on Windows only manages the read-only
/// attribute (0o755 clears it); std exposes no setter, so this is a
/// best-effort no-op (the file stays writable by default). Not compiled on
/// the Unix CI gates.
#[cfg(windows)]
fn set_executable_perm(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{lock, EnvGuard};
    use sha2::{Digest, Sha256};

    /// Go `TestIsTruthy` (10 rows).
    #[test]
    fn is_truthy_rows() {
        for (input, want) in [
            ("1", true),
            ("true", true),
            ("TRUE", true),
            ("yes", true),
            ("on", true),
            (" true ", true),
            ("0", false),
            ("false", false),
            ("", false),
            ("nope", false),
        ] {
            assert_eq!(want, is_truthy(input), "input {input:?}");
        }
    }

    /// Go `TestEnabled`. Mutates env: serialized on the crate-wide lock.
    #[test]
    fn enabled() {
        let _g = lock();
        let _auto = EnvGuard::set(ENV_AUTO_UPDATE, "");
        let _reexec = EnvGuard::set(ENV_RE_EXEC_MARKER, "");
        assert!(!is_enabled());

        let _auto_on = EnvGuard::set(ENV_AUTO_UPDATE, "true");
        assert!(is_enabled());

        // The re-exec marker disables updates even when explicitly enabled.
        let _reexec_on = EnvGuard::set(ENV_RE_EXEC_MARKER, "1");
        assert!(!is_enabled());
    }

    /// Go `TestAnswerIsYes` (10 rows).
    #[test]
    fn answer_is_yes_rows() {
        for (input, want) in [
            ("", true), // default is yes
            ("\n", true),
            ("y", true),
            ("Y", true),
            ("yes", true),
            (" YES ", true),
            ("n", false),
            ("no", false),
            ("nope", false),
            ("x", false),
        ] {
            assert_eq!(want, answer_is_yes(input), "input {input:?}");
        }
    }

    /// Go `TestParseSHA256Digest`.
    #[test]
    fn parse_sha256_digest_cases() {
        let hex_sum = hex::encode(Sha256::digest(b"payload"));

        assert_eq!(
            parse_sha256_digest(&format!("sha256:{hex_sum}")).unwrap(),
            hex_sum
        );
        assert_eq!(
            parse_sha256_digest(&format!("sha256:{}", hex_sum.to_uppercase())).unwrap(),
            hex_sum,
            "digest hex must be normalized to lowercase"
        );

        for (name, digest) in [
            ("empty", String::new()),
            ("no algorithm", hex_sum.clone()),
            ("wrong algorithm", format!("sha512:{hex_sum}")),
            ("not hex", "sha256:not-hex-at-all".to_string()),
            ("truncated", format!("sha256:{}", &hex_sum[..32])),
            ("trailing junk", format!("sha256:{hex_sum}ff")),
        ] {
            assert!(
                parse_sha256_digest(&digest).is_err(),
                "case {name}: {digest:?}"
            );
        }
    }

    /// Go `TestVerifyEnv`.
    #[test]
    fn verify_env_allowlist() {
        // Go `fakeEnv(vars map)`: unset keys yield the empty string.
        fn fake_env<'a>(vars: &[(&'a str, &'a str)]) -> impl Fn(&str) -> String + 'a {
            let owned: Vec<(&str, &str)> = vars.to_vec();
            move |key: &str| {
                owned
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_default()
            }
        }

        // Secrets and proxy settings must never reach the probe: the env is an
        // allowlist, so asserting the exact result proves nothing else leaks.
        let secrets = [
            ("HOME", "/home/me"),
            ("GITHUB_TOKEN", "gh-secret"),
            ("GH_TOKEN", "gh-secret"),
            ("OPENAI_API_KEY", "sk-secret"),
            ("HTTPS_PROXY", "http://user:pass@proxy:3128"),
            ("PATH", "/usr/bin"),
        ];

        assert_eq!(
            vec![
                format!("{ENV_RE_EXEC_MARKER}=1"),
                "HOME=/home/me".to_string()
            ],
            verify_env("darwin", &fake_env(&secrets))
        );
        assert_eq!(
            vec![
                format!("{ENV_RE_EXEC_MARKER}=1"),
                "HOME=/home/me".to_string()
            ],
            verify_env("linux", &fake_env(&secrets))
        );

        // Unset and empty variables are dropped; the loop-guard marker always stays.
        assert_eq!(
            vec![format!("{ENV_RE_EXEC_MARKER}=1")],
            verify_env("linux", &fake_env(&[]))
        );
        assert_eq!(
            vec![format!("{ENV_RE_EXEC_MARKER}=1")],
            verify_env("darwin", &fake_env(&[("HOME", "")]))
        );

        // Windows additionally passes through the system variables the probe
        // needs to start, still excluding everything else.
        let win = [
            ("HOME", r"C:\home"),
            ("SYSTEMROOT", r"C:\Windows"),
            ("PATH", r"C:\Windows\system32"),
            ("USERPROFILE", r"C:\Users\me"),
            ("ProgramData", r"C:\ProgramData"),
            ("GITHUB_TOKEN", "gh-secret"),
        ];
        assert_eq!(
            vec![
                format!("{ENV_RE_EXEC_MARKER}=1"),
                r"HOME=C:\home".to_string(),
                r"SYSTEMROOT=C:\Windows".to_string(),
                r"PATH=C:\Windows\system32".to_string(),
                r"USERPROFILE=C:\Users\me".to_string(),
                r"ProgramData=C:\ProgramData".to_string(),
            ],
            verify_env("windows", &fake_env(&win))
        );

        assert_eq!(
            vec![
                format!("{ENV_RE_EXEC_MARKER}=1"),
                r"SYSTEMROOT=C:\Windows".to_string()
            ],
            verify_env("windows", &fake_env(&[("SYSTEMROOT", r"C:\Windows")])),
            "unset Windows variables must be dropped, not passed empty"
        );
    }

    /// Rust-only (Go has no standalone test: Masterminds/semver is a library
    /// call there and the behaviour is exercised indirectly by every
    /// tryUpdate test). Pins the dtolnay-semver deviation handling: v-prefix,
    /// partial-version coercion, and the rejections both parsers share.
    #[test]
    fn parse_version_rows() {
        // Full versions parse identically to strict dtolnay semver.
        assert_eq!(
            parse_version("1.2.3").unwrap(),
            semver::Version::parse("1.2.3").unwrap()
        );
        // GitHub tags carry the "v" prefix Masterminds accepts.
        assert_eq!(
            parse_version("v1.2.3").unwrap(),
            semver::Version::parse("1.2.3").unwrap()
        );
        assert_eq!(
            parse_version("v1.2.3-rc.1+m1").unwrap().to_string(),
            "1.2.3-rc.1+m1"
        );
        // Partial versions coerce to x.y.0 exactly as Masterminds does.
        assert_eq!(parse_version("1").unwrap().to_string(), "1.0.0");
        assert_eq!(parse_version("1.2").unwrap().to_string(), "1.2.0");
        assert_eq!(parse_version("v2").unwrap().to_string(), "2.0.0");
        // Rejections Masterminds shares: non-release versions, uppercase V,
        // extra segments, leading zeros.
        assert!(parse_version("dev").is_err());
        assert!(parse_version("").is_err());
        assert!(parse_version("V1.0.0").is_err());
        assert!(parse_version("1.2.3.4").is_err());
        assert!(parse_version("01.2.3").is_err());
    }

    // ---- Slice 2: Updater tests (Go: selfupdate_test.go) ----
    //
    // DEVIATION (docs/port/cli.md): every test that can observe process
    // environment state takes the crate-wide lock (async entry point),
    // because std env mutation/iteration is not thread-safe the way Go's
    // runtime env is. Go marks only the t.Setenv tests non-parallel.

    use std::sync::{Arc, Mutex};
    use wiremock::matchers::{any, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Go `testAssetName` (selfupdate_test.go:113): a deliberately
    /// non-host platform asset so verify_binary is skipped in tests.
    const TEST_ASSET_NAME: &str = "docker-agent-plan9-mips";

    /// Go `sha256Digest` (selfupdate_test.go:115).
    fn sha256_digest(payload: &[u8]) -> String {
        format!("sha256:{}", hex::encode(Sha256::digest(payload)))
    }

    /// Go `countKey` (selfupdate_test.go:623).
    fn count_key(env: &[String], key: &str) -> usize {
        env.iter()
            .filter(|kv| kv.split_once('=').map_or(kv.as_str(), |(k, _)| k) == key)
            .count()
    }

    /// A stub Updater for tests that only exercise pure methods
    /// (asset_name, validate_download_url, latest_release): the boxed
    /// function fields are unreachable placeholders.
    fn stub_updater() -> Updater {
        Updater {
            current_version: String::new(),
            owner: String::new(),
            repo: String::new(),
            api_base_url: String::new(),
            download_base_url: String::new(),
            goos: String::new(),
            goarch: String::new(),
            re_exec_env: Vec::new(),
            http: reqwest::Client::new(),
            resolve_executable: Box::new(|| unreachable!("stub updater")),
            install: Box::new(|_, _| unreachable!("stub updater")),
            re_exec: Box::new(|_, _, _| unreachable!("stub updater")),
            confirm: Box::new(|_, _, _, _| unreachable!("stub updater")),
        }
    }

    /// Go `reExecCapture` (selfupdate_test.go:173): captures the re-exec
    /// call instead of execing.
    #[derive(Default)]
    struct CaptureData {
        called: bool,
        path: String,
        args: Vec<String>,
        env: Vec<String>,
    }

    fn re_exec_capture(capt: Arc<Mutex<CaptureData>>) -> ReExecFn {
        Box::new(move |path: &str, args: &[String], env: &[String]| {
            let mut data = capt.lock().unwrap();
            data.called = true;
            data.path = path.to_string();
            data.args = args.to_vec();
            data.env = env.to_vec();
            Ok(())
        })
    }

    /// Go `newFakeRelease` (selfupdate_test.go:125): a wiremock server
    /// emulating the GitHub release API and download endpoints for the given
    /// tag and asset payload. The digest is reported verbatim in the API
    /// response; pass sha256_digest(payload) for a valid release. Go counts
    /// asset requests with an atomic counter; wiremock has no mutable
    /// responder, so downloads are counted via received_requests instead
    /// (documented deviation).
    async fn new_fake_release(tag: &str, payload: &[u8], digest: &str) -> MockServer {
        let server = MockServer::start().await;
        let download_url = fake_release_download_url(&server, tag);
        let latest_body = format!(
            r#"{{"tag_name":{tag:?},"assets":[{{"name":{TEST_ASSET_NAME:?},"browser_download_url":{download_url:?},"digest":{digest:?}}}]}}"#,
        );

        Mock::given(method("GET"))
            .and(path("/repos/docker/docker-agent/releases/latest"))
            .respond_with(ResponseTemplate::new(200).set_body_string(latest_body))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(fake_release_download_path(tag).as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.to_vec()))
            .mount(&server)
            .await;
        server
    }

    fn fake_release_download_path(tag: &str) -> String {
        format!("/docker/docker-agent/releases/download/{tag}/{TEST_ASSET_NAME}")
    }

    fn fake_release_download_url(server: &MockServer, tag: &str) -> String {
        format!("{}{}", server.uri(), fake_release_download_path(tag))
    }

    /// Count requests that hit the asset download endpoint (Go's
    /// `downloads.Add(1)` counter, selfupdate_test.go:137).
    async fn download_count(server: &MockServer, tag: &str) -> i64 {
        let path = fake_release_download_path(tag);
        server
            .received_requests()
            .await
            .map(|requests| requests.iter().filter(|r| r.url.path() == path).count() as i64)
            .unwrap_or(0)
    }

    /// Go `newTestUpdater` (selfupdate_test.go:149): wires an Updater
    /// against the fake release server, targeting a non-host platform so
    /// verify_binary is skipped, and capturing the re-exec call instead of
    /// execing.
    fn new_test_updater(
        server: &MockServer,
        current_ver: &str,
        exe_path: &str,
    ) -> (Updater, Arc<Mutex<CaptureData>>) {
        let capt = Arc::new(Mutex::new(CaptureData::default()));
        let exe_path = exe_path.to_string();
        let updater = Updater {
            current_version: current_ver.to_string(),
            owner: "docker".to_string(),
            repo: "docker-agent".to_string(),
            api_base_url: server.uri(),
            download_base_url: server.uri(),
            // Deliberately not the host platform: verify_binary returns early
            // so we don't try to exec a fake binary.
            goos: "plan9".to_string(),
            goarch: "mips".to_string(),
            re_exec_env: Vec::new(),
            // Go: srv.Client() — a plain client, no redirect policy.
            http: reqwest::Client::new(),
            resolve_executable: Box::new(move || Ok(exe_path.clone())),
            install: Box::new(install_executable),
            re_exec: re_exec_capture(capt.clone()),
            confirm: Box::new(|_, _, _, _| true),
        };
        (updater, capt)
    }

    /// A temp-dir exe file stand-in: Go's t.TempDir() + WriteFile(exePath,
    /// "old binary"/"old", 0o755). Returns (TempDir guard, path as str).
    fn fake_exe(content: &[u8]) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let exe_path = dir.path().join("docker-agent");
        std::fs::write(&exe_path, content).unwrap();
        let exe_str = exe_path.to_str().unwrap().to_string();
        (dir, exe_str)
    }

    /// Go `TestAssetName`.
    #[test]
    fn asset_name_rows() {
        let u = Updater {
            repo: "docker-agent".to_string(),
            goos: "linux".to_string(),
            goarch: "amd64".to_string(),
            ..stub_updater()
        };
        assert_eq!("docker-agent-linux-amd64", u.asset_name());

        let u = Updater {
            repo: "docker-agent".to_string(),
            goos: "windows".to_string(),
            goarch: "arm64".to_string(),
            ..stub_updater()
        };
        assert_eq!("docker-agent-windows-arm64.exe", u.asset_name());
    }

    /// Go `TestVerifyChecksum`.
    #[test]
    fn verify_checksum_cases() {
        let hex_sum = hex::encode(Sha256::digest(b"payload"));

        let release = |sha: &str| ReleaseInfo {
            tag: String::new(),
            asset: TEST_ASSET_NAME.to_string(),
            download_url: String::new(),
            sha256: sha.to_string(),
        };

        Updater::verify_checksum(&release(&hex_sum), &hex_sum).unwrap();
        Updater::verify_checksum(&release(&hex_sum.to_uppercase()), &hex_sum)
            .expect("digest comparison must be case-insensitive");

        Updater::verify_checksum(&release(""), &hex_sum)
            .expect_err("empty digest must fail closed");

        let err = Updater::verify_checksum(&release(&hex_sum), &"0".repeat(64)).unwrap_err();
        assert!(format!("{err:#}").contains("checksum mismatch"), "{err:#}");
    }

    /// Go `TestTryUpdateSuccess`.
    #[tokio::test]
    async fn try_update_success() {
        let _g = crate::test_lock::lock().await;
        let payload = b"#!/bin/sh\necho new binary\n".to_vec();
        let server = new_fake_release("v2.0.0", &payload, &sha256_digest(&payload)).await;

        let (_dir, exe_str) = fake_exe(b"old binary");
        let exe_path = std::path::Path::new(&exe_str);

        let (u, capt) = new_test_updater(&server, "v1.0.0", &exe_str);

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        u.try_update(&mut stdin, &mut stderr).await.unwrap();

        // The on-disk binary was replaced with the downloaded payload.
        let got = std::fs::read(exe_path).unwrap();
        assert_eq!(payload, got);

        // And the new binary was re-executed with the loop-guard env marker.
        let capt = capt.lock().unwrap();
        assert!(capt.called);
        assert_eq!(exe_str, capt.path);
        assert!(capt.env.contains(&format!("{ENV_RE_EXEC_MARKER}=1")));
    }

    /// Go `TestTryUpdateUppercaseDigest`.
    #[tokio::test]
    async fn try_update_uppercase_digest() {
        let _g = crate::test_lock::lock().await;
        let payload = b"#!/bin/sh\necho new binary\n".to_vec();
        let sum = Sha256::digest(&payload);
        let server = new_fake_release(
            "v2.0.0",
            &payload,
            &format!("sha256:{}", hex::encode(sum).to_uppercase()),
        )
        .await;

        let (_dir, exe_str) = fake_exe(b"old binary");
        let exe_path = std::path::Path::new(&exe_str);

        let (u, capt) = new_test_updater(&server, "v1.0.0", &exe_str);

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        u.try_update(&mut stdin, &mut stderr)
            .await
            .expect("an uppercase hex digest must verify");

        assert_eq!(payload, std::fs::read(exe_path).unwrap());
        assert!(capt.lock().unwrap().called);
    }

    /// Go `TestTryUpdatePassesReExecEnvOnlyToReExec`. The Go comment: the
    /// script fails if OSC7577_TOKEN leaks into verifyBinary's environment
    /// (vestigial there — verify_binary is skipped for the plan9 asset —
    /// the assertion below is the live one).
    #[tokio::test]
    async fn try_update_passes_re_exec_env_only_to_re_exec() {
        let _g = crate::test_lock::lock().await;
        let payload =
            b"#!/bin/sh\nif [ -n \"${OSC7577_TOKEN:-}\" ]; then exit 9; fi\necho verified\n"
                .to_vec();
        let server = new_fake_release("v2.0.0", &payload, &sha256_digest(&payload)).await;

        let (_dir, exe_str) = fake_exe(b"old binary");

        let (mut u, capt) = new_test_updater(&server, "v1.0.0", &exe_str);
        u.re_exec_env = vec!["OSC7577_TOKEN=reexec-handoff-token-value".to_string()];

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        u.try_update(&mut stdin, &mut stderr).await.unwrap();
        assert!(capt
            .lock()
            .unwrap()
            .env
            .contains(&"OSC7577_TOKEN=reexec-handoff-token-value".to_string()));
    }

    /// Go `TestTryUpdateDeclinedDoesNotUpdate`.
    #[tokio::test]
    async fn try_update_declined_does_not_update() {
        let _g = crate::test_lock::lock().await;
        let payload = b"#!/bin/sh\necho new binary\n".to_vec();
        let server = new_fake_release("v2.0.0", &payload, &sha256_digest(&payload)).await;

        let (_dir, exe_str) = fake_exe(b"old binary");
        let exe_path = std::path::Path::new(&exe_str);

        let (mut u, capt) = new_test_updater(&server, "v1.0.0", &exe_str);
        u.confirm = Box::new(|_, _, _, _| false);

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        u.try_update(&mut stdin, &mut stderr).await.unwrap();

        assert!(!capt.lock().unwrap().called, "declining must not re-exec");
        assert_eq!(
            b"old binary".to_vec(),
            std::fs::read(exe_path).unwrap(),
            "binary must be untouched when declined"
        );
    }

    /// Go `TestConfirmUpdateNonInteractiveAutoConfirms`: a non-terminal
    /// stdin (e.g. a pipe in CI) is non-interactive: auto-confirm, no prompt.
    #[test]
    fn confirm_update_non_interactive_auto_confirms() {
        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        assert!(confirm_update(&mut stdin, &mut stderr, "v1.0.0", "v2.0.0"));
        assert!(
            stderr.is_empty(),
            "must not prompt in a non-interactive session"
        );
    }

    /// Go `TestTryUpdateAlreadyLatest`.
    #[tokio::test]
    async fn try_update_already_latest() {
        let _g = crate::test_lock::lock().await;
        let server = new_fake_release("v1.0.0", b"x", &sha256_digest(b"x")).await;

        let (_dir, exe_str) = fake_exe(b"old");
        let exe_path = std::path::Path::new(&exe_str);

        let (u, capt) = new_test_updater(&server, "v1.0.0", &exe_str);

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        u.try_update(&mut stdin, &mut stderr).await.unwrap();

        assert!(
            !capt.lock().unwrap().called,
            "should not re-exec when already up to date"
        );
        assert_eq!(
            b"old".to_vec(),
            std::fs::read(exe_path).unwrap(),
            "binary must be untouched"
        );
    }

    /// Go `TestTryUpdateDevVersionNeverUpdates`.
    #[tokio::test]
    async fn try_update_dev_version_never_updates() {
        let _g = crate::test_lock::lock().await;
        let server = new_fake_release("v1.0.0", b"x", &sha256_digest(b"x")).await;

        let (_dir, exe_str) = fake_exe(b"old");

        let (u, capt) = new_test_updater(&server, DEV_VERSION, &exe_str);

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        u.try_update(&mut stdin, &mut stderr)
            .await
            .expect_err("dev builds must not be replaced");
        assert!(!capt.lock().unwrap().called);
    }

    /// Go `TestTryUpdateChecksumMismatch`.
    #[tokio::test]
    async fn try_update_checksum_mismatch() {
        let _g = crate::test_lock::lock().await;
        let payload = b"real payload".to_vec();

        let (_dir, exe_str) = fake_exe(b"old");
        let exe_path = std::path::Path::new(&exe_str);

        // Server advertises a well-formed digest that does not match the payload.
        let server = new_fake_release("v2.0.0", &payload, &sha256_digest(b"something else")).await;

        let (u, capt) = new_test_updater(&server, "v1.0.0", &exe_str);

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        let err = u.try_update(&mut stdin, &mut stderr).await.unwrap_err();
        let chain = format!("{err:#}");
        assert!(chain.contains("checksum mismatch"), "{chain}");
        assert!(!capt.lock().unwrap().called);

        // The original binary must be intact on failure.
        assert_eq!(b"old".to_vec(), std::fs::read(exe_path).unwrap());
    }

    /// Go `TestTryUpdateBadDigestFailsClosed` (5 subcases): a missing or
    /// malformed digest fails closed BEFORE the asset is requested.
    #[tokio::test]
    async fn try_update_bad_digest_fails_closed() {
        let _g = crate::test_lock::lock().await;
        let payload = b"real payload".to_vec();
        let hex_sum = hex::encode(Sha256::digest(&payload));

        for (name, digest) in [
            ("missing", String::new()),
            ("no algorithm", hex_sum.clone()),
            ("wrong algorithm", format!("sha512:{hex_sum}")),
            ("not hex", "sha256:not-hex-at-all".to_string()),
            ("truncated", format!("sha256:{}", &hex_sum[..32])),
        ] {
            let server = new_fake_release("v2.0.0", &payload, &digest).await;

            let (_dir, exe_str) = fake_exe(b"old");
            let exe_path = std::path::Path::new(&exe_str);

            let (u, capt) = new_test_updater(&server, "v1.0.0", &exe_str);

            let mut stderr = Vec::new();
            let mut stdin = std::io::empty();
            let err = u.try_update(&mut stdin, &mut stderr).await.unwrap_err();
            let chain = format!("{err:#}");
            assert!(
                chain.contains("digest"),
                "{name}: digest {digest:?} must fail closed: {chain}"
            );
            assert!(!capt.lock().unwrap().called);
            assert_eq!(
                0,
                download_count(&server, "v2.0.0").await,
                "a bad digest must be rejected before the asset is requested"
            );

            assert_eq!(
                b"old".to_vec(),
                std::fs::read(exe_path).unwrap(),
                "binary must be untouched"
            );
        }
    }

    /// Go `TestTryUpdateReExecFailureRestoresPreviousBinary`.
    #[tokio::test]
    async fn try_update_re_exec_failure_restores_previous_binary() {
        let _g = crate::test_lock::lock().await;
        let payload = b"new binary".to_vec();
        let server = new_fake_release("v2.0.0", &payload, &sha256_digest(&payload)).await;

        let (_dir, exe_str) = fake_exe(b"old binary");
        let exe_path = std::path::Path::new(&exe_str);

        let (mut u, _capt) = new_test_updater(&server, "v1.0.0", &exe_str);
        u.re_exec = Box::new(|_, _, _| Err(anyhow::anyhow!("boom")));

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        let err = u.try_update(&mut stdin, &mut stderr).await.unwrap_err();
        let chain = format!("{err:#}");
        assert!(chain.contains("re-executing updated binary"), "{chain}");

        // The restore function put the previous binary back.
        assert_eq!(b"old binary".to_vec(), std::fs::read(exe_path).unwrap());
    }

    /// Go `TestTryUpdateDownloadNotFound`: latest resolves but the asset
    /// 404s: must fail and leave the binary intact.
    #[tokio::test]
    async fn try_update_download_not_found() {
        let _g = crate::test_lock::lock().await;
        let server = MockServer::start().await;
        let digest = sha256_digest(b"x");
        let download_url = fake_release_download_url(&server, "v2.0.0");
        let latest_body = format!(
            r#"{{"tag_name":"v2.0.0","assets":[{{"name":{TEST_ASSET_NAME:?},"browser_download_url":{download_url:?},"digest":{digest:?}}}]}}"#,
        );
        Mock::given(method("GET"))
            .and(path("/repos/docker/docker-agent/releases/latest"))
            .respond_with(ResponseTemplate::new(200).set_body_string(latest_body))
            .mount(&server)
            .await;
        // The download path is deliberately left unmounted: wiremock 404s it.

        let (_dir, exe_str) = fake_exe(b"old");
        let exe_path = std::path::Path::new(&exe_str);

        let (u, capt) = new_test_updater(&server, "v1.0.0", &exe_str);

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        u.try_update(&mut stdin, &mut stderr).await.unwrap_err();
        assert!(!capt.lock().unwrap().called);
        assert_eq!(b"old".to_vec(), std::fs::read(exe_path).unwrap());
    }

    /// Go `TestRunSwallowsErrors`: a server that errors on everything must
    /// not panic or propagate: run is best-effort and only reports.
    #[tokio::test]
    async fn run_swallows_errors() {
        let _g = crate::test_lock::lock().await;
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;

        let (_dir, exe_str) = fake_exe(b"old");

        let (u, capt) = new_test_updater(&server, "v1.0.0", &exe_str);

        let mut stderr = Vec::new();
        let mut stdin = std::io::empty();
        u.run_update(&mut stdin, &mut stderr).await; // must not panic
        assert!(!capt.lock().unwrap().called);
        let stderr_str = String::from_utf8_lossy(&stderr).into_owned();
        assert!(stderr_str.contains("self-update failed"), "{stderr_str}");
    }

    /// Go `TestLatestReleaseAuthHeader`: GITHUB_TOKEN becomes a Bearer
    /// header on the release-API request.
    #[tokio::test]
    async fn latest_release_auth_header() {
        let _g = crate::test_lock::lock().await;
        let _token = EnvGuard::set("GITHUB_TOKEN", "secret-token");

        let hex_sum = hex::encode(Sha256::digest(b"payload"));
        let server = MockServer::start().await;
        let download_url = fake_release_download_url(&server, "v9.9.9");
        let latest_body = format!(
            r#"{{"tag_name":"v9.9.9","assets":[{{"name":{TEST_ASSET_NAME:?},"browser_download_url":{download_url:?},"digest":"sha256:{hex_sum}"}}]}}"#,
        );
        Mock::given(method("GET"))
            .and(path("/repos/docker/docker-agent/releases/latest"))
            .respond_with(ResponseTemplate::new(200).set_body_string(latest_body))
            .mount(&server)
            .await;

        let u = Updater {
            owner: "docker".to_string(),
            repo: "docker-agent".to_string(),
            api_base_url: server.uri(),
            download_base_url: server.uri(),
            ..stub_updater()
        };

        let release = u.latest_release(TEST_ASSET_NAME).await.unwrap();
        assert_eq!("v9.9.9", release.tag);
        assert_eq!(
            hex_sum, release.sha256,
            "latest_release must keep the normalized asset digest"
        );

        // Go captures r.Header.Get("Authorization") per request; wiremock
        // records the same.
        let requests = server.received_requests().await.unwrap();
        let latest = requests
            .iter()
            .find(|r| r.url.path() == "/repos/docker/docker-agent/releases/latest")
            .expect("latest request recorded");
        assert_eq!(
            Some("Bearer secret-token".to_string()),
            latest
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(String::from)
        );
    }

    /// Go `TestLatestReleaseRejectsBadDigest`.
    #[tokio::test]
    async fn latest_release_rejects_bad_digest() {
        let _g = crate::test_lock::lock().await;
        let server = MockServer::start().await;
        let download_url = fake_release_download_url(&server, "v9.9.9");
        let latest_body = format!(
            r#"{{"tag_name":"v9.9.9","assets":[{{"name":{TEST_ASSET_NAME:?},"browser_download_url":{download_url:?},"digest":"sha512:abc"}}]}}"#,
        );
        Mock::given(method("GET"))
            .and(path("/repos/docker/docker-agent/releases/latest"))
            .respond_with(ResponseTemplate::new(200).set_body_string(latest_body))
            .mount(&server)
            .await;

        let u = Updater {
            owner: "docker".to_string(),
            repo: "docker-agent".to_string(),
            api_base_url: server.uri(),
            download_base_url: server.uri(),
            ..stub_updater()
        };

        let err = u.latest_release(TEST_ASSET_NAME).await.unwrap_err();
        let chain = format!("{err:#}");
        assert!(chain.contains("unsupported digest"), "{chain}");
    }

    /// Go `TestLatestReleaseRejectsUntrustedDownloadHost`: the asset download
    /// URL points at an attacker-controlled host while the trusted
    /// DownloadBaseURL is the test server: resolution must fail rather than
    /// follow the foreign URL.
    #[tokio::test]
    async fn latest_release_rejects_untrusted_download_host() {
        let _g = crate::test_lock::lock().await;
        let server = MockServer::start().await;
        let latest_body = format!(
            r#"{{"tag_name":"v9.9.9","assets":[{{"name":{TEST_ASSET_NAME:?},"browser_download_url":"http://evil.example.com/{TEST_ASSET_NAME}"}}]}}"#,
        );
        Mock::given(method("GET"))
            .and(path("/repos/docker/docker-agent/releases/latest"))
            .respond_with(ResponseTemplate::new(200).set_body_string(latest_body))
            .mount(&server)
            .await;

        let u = Updater {
            owner: "docker".to_string(),
            repo: "docker-agent".to_string(),
            api_base_url: server.uri(),
            download_base_url: server.uri(),
            ..stub_updater()
        };

        let err = u.latest_release(TEST_ASSET_NAME).await.unwrap_err();
        let chain = format!("{err:#}");
        assert!(chain.contains("not the trusted host"), "{chain}");
    }

    /// Go `TestValidateDownloadURL` (3 valid + 15 invalid rows).
    #[test]
    fn validate_download_url_rows() {
        let u = Updater {
            owner: "docker".to_string(),
            repo: "docker-agent".to_string(),
            download_base_url: "https://github.com".to_string(),
            ..stub_updater()
        };
        const TAG: &str = "v1.119.0";
        const ASSET: &str = "docker-agent-linux-amd64";
        const GOOD: &str =
            "https://github.com/docker/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64";

        u.validate_download_url(GOOD, TAG, ASSET).unwrap();
        u.validate_download_url(
            "https://GitHub.com/docker/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64",
            TAG,
            ASSET,
        )
        .expect("host comparison must be case-insensitive");
        u.validate_download_url(
            "https://github.com/docker/docker-agent/releases/download/v1.119.0/docker%2Dagent-linux-amd64",
            TAG,
            ASSET,
        )
        .expect("escaped-but-equivalent path segments must be accepted");

        for (name, raw) in [
            (
                "foreign host",
                "https://objects.githubusercontent.com/docker/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64",
            ),
            (
                "non-HTTPS",
                "http://github.com/docker/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64",
            ),
            (
                "userinfo",
                "https://user:pass@github.com/docker/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64",
            ),
            (
                "unexpected port",
                "https://github.com:8443/docker/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64",
            ),
            (
                "query",
                "https://github.com/docker/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64?x=1",
            ),
            (
                "fragment",
                "https://github.com/docker/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64#frag",
            ),
            (
                "other owner",
                "https://github.com/evil/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64",
            ),
            (
                "other repo",
                "https://github.com/docker/evil/releases/download/v1.119.0/docker-agent-linux-amd64",
            ),
            (
                "other tag",
                "https://github.com/docker/docker-agent/releases/download/v9.9.9/docker-agent-linux-amd64",
            ),
            (
                "other asset",
                "https://github.com/docker/docker-agent/releases/download/v1.119.0/evil",
            ),
            (
                "extra segment",
                "https://github.com/docker/docker-agent/releases/download/v1.119.0/docker-agent-linux-amd64/extra",
            ),
            (
                "missing segment",
                "https://github.com/docker/docker-agent/releases/download/v1.119.0",
            ),
            (
                "not a release path",
                "https://github.com/docker/docker-agent/archive/v1.119.0/docker-agent-linux-amd64",
            ),
            (
                "encoded slash",
                "https://github.com/docker/docker-agent/releases/download/v1.119.0%2Fdocker-agent-linux-amd64",
            ),
            ("unparseable", "://bad"),
        ] {
            assert!(
                u.validate_download_url(raw, TAG, ASSET).is_err(),
                "case {name}: {raw}"
            );
        }
    }

    /// Go `TestNewHTTPClientRedirectPolicy` — adapted: Go calls
    /// New().HTTPClient.CheckRedirect directly; the Rust policy is the pure
    /// redirect_action fn wired into production_http_client (documented
    /// deviation: no Attempt construction in tests).
    #[test]
    fn redirect_policy_rows() {
        // First hop to an https asset: allowed.
        let next = reqwest::Url::parse("https://objects.githubusercontent.com/asset").unwrap();
        redirect_action(&next, 1).unwrap();

        // HTTP downgrade refused.
        let next = reqwest::Url::parse("http://github.com/asset").unwrap();
        let err = redirect_action(&next, 1).unwrap_err();
        let chain = format!("{err:#}");
        assert!(chain.contains("non-https"), "{chain}");

        // Redirect chain bounded.
        let next = reqwest::Url::parse("https://github.com/asset").unwrap();
        let err = redirect_action(&next, MAX_REDIRECT_HOPS).unwrap_err();
        let chain = format!("{err:#}");
        assert!(chain.contains("10 redirects"), "{chain}");
    }

    /// Go `TestSelfUpdateEnvStripsMarkers`.
    #[test]
    fn self_update_env_strips_markers() {
        let input = vec![
            "PATH=/usr/bin".to_string(),
            format!("{ENV_BACKUP_MARKER}=/tmp/stale"),
            "HOME=/home/me".to_string(),
            format!("{ENV_RE_EXEC_MARKER}=1"),
        ];

        let got = self_update_env(&input);
        assert_eq!(
            vec!["PATH=/usr/bin".to_string(), "HOME=/home/me".to_string()],
            got
        );

        // Appending fresh markers must yield exactly one entry for each key.
        let mut full = self_update_env(&input);
        full.push(format!("{ENV_RE_EXEC_MARKER}=1"));
        full.push(format!("{ENV_BACKUP_MARKER}=/tmp/new"));
        assert_eq!(1, count_key(&full, ENV_RE_EXEC_MARKER));
        assert_eq!(1, count_key(&full, ENV_BACKUP_MARKER));
        assert!(full.contains(&format!("{ENV_BACKUP_MARKER}=/tmp/new")));
    }

    /// Go `TestVerifyBinaryProvidesHome` (skipped on Windows there; the
    /// stand-in is a shell script). Reproduces the live blocker: the
    /// "version" subcommand resolves the user home directory during
    /// telemetry/desktop initialization and dies without HOME on macOS. The
    /// stand-in script fails exactly when one of the probe-environment
    /// guarantees is violated.
    #[cfg(unix)]
    #[tokio::test]
    async fn verify_binary_provides_home() {
        let _g = crate::test_lock::lock().await;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("docker-agent");
        let script_body = format!(
            "#!/bin/sh\n\
             [ \"$1\" = version ] || exit 13\n\
             [ -n \"$HOME\" ] || exit 10\n\
             [ -z \"$GITHUB_TOKEN\" ] || exit 11\n\
             [ \"${marker}\" = 1 ] || exit 12\n\
             echo v9.9.9\n",
            marker = ENV_RE_EXEC_MARKER
        );
        std::fs::write(&script, script_body).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        // Host platform so verify_binary actually runs the probe.
        let u = Updater {
            goos: host_goos(),
            goarch: host_goarch(),
            ..stub_updater()
        };

        let home = tempfile::tempdir().unwrap();
        let _home_guard = EnvGuard::set("HOME", home.path().to_str().unwrap());
        let _token_guard = EnvGuard::set("GITHUB_TOKEN", "gh-secret");
        u.verify_binary(&script).await.unwrap();

        // Without HOME the probe must fail, like the version command on macOS.
        let _no_home = EnvGuard::set("HOME", "");
        let err = u.verify_binary(&script).await.unwrap_err();
        let chain = format!("{err:#}");
        assert!(
            chain.contains("staged binary failed to run"),
            "probe must fail without HOME: {chain}"
        );
    }

    /// Go `TestCleanupRemovesBackup`.
    #[test]
    fn cleanup_removes_backup() {
        let _g = lock();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join(format!("{BACKUP_FILE_PREFIX}123"));
        std::fs::write(&backup, b"old").unwrap();
        let _marker = EnvGuard::set(ENV_BACKUP_MARKER, backup.to_str().unwrap());

        cleanup();

        assert!(!backup.exists(), "backup must be removed");
    }

    /// Go `TestCleanupIgnoresForeignBackupPath`: a path that does not look
    /// like one of our backups must never be removed, even if pointed at by
    /// the environment variable.
    #[test]
    fn cleanup_ignores_foreign_backup_path() {
        let _g = lock();
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("important.txt");
        std::fs::write(&victim, b"keep").unwrap();
        let _marker = EnvGuard::set(ENV_BACKUP_MARKER, victim.to_str().unwrap());

        cleanup();

        let got = std::fs::read(&victim).expect("foreign path must not be deleted");
        assert_eq!(b"keep".to_vec(), got);
    }

    /// Go `TestIsOwnedBackupPath` (5 rows).
    #[test]
    fn is_owned_backup_path_rows() {
        assert!(is_owned_backup_path(&format!(
            "/tmp/{BACKUP_FILE_PREFIX}abc"
        )));
        assert!(is_owned_backup_path(&format!("{BACKUP_FILE_PREFIX}abc")));
        assert!(!is_owned_backup_path("/tmp/important.txt"));
        assert!(!is_owned_backup_path("/etc/passwd"));
        assert!(!is_owned_backup_path(""));
    }

    /// Go `TestSwapBinary`.
    #[test]
    fn swap_binary_replaces_dst() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("docker-agent");
        let src = dir.path().join("staged");
        std::fs::write(&dst, b"old").unwrap();
        std::fs::write(&src, b"new").unwrap();

        swap_binary(&dst, &src).unwrap();

        assert_eq!(b"new".to_vec(), std::fs::read(&dst).unwrap());
    }

    /// Rust-only (Go probes an Fd() accessor + isatty inline in
    /// isInteractive; the Rust port exposes the probe as the Stdin trait):
    /// the default non-terminal answer is what makes CI/piped stdin
    /// auto-confirm; only a real terminal overrides it.
    #[test]
    fn stdin_trait_defaults_to_non_terminal() {
        assert!(!std::io::empty().is_terminal());
    }
}
