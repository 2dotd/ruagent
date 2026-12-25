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

use std::sync::OnceLock;

use anyhow::{Context, Result};
use regex::Regex;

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
    if !std::env::var(ENV_RE_EXEC_MARKER).unwrap_or_default().is_empty() {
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
}