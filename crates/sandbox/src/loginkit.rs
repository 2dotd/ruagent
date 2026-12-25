//! Port of `pkg/sandbox/loginkit.go`: the sbx-login mixin kit that lets the
//! sandbox proxy inject the user's Docker login JWT into gateway requests,
//! and detection of whether sbx expects the v2 or v3 kit format.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use ruagent_core::Context;
use ruagent_support::{atomicfile, paths};

use crate::backend::{Backend, SBX};
use crate::error::{io_wrap, Error, Result};
use crate::options::Options;

const LOGIN_KIT_V2_FILE: &str = "spec.yaml";
const LOGIN_KIT_V3_FILE: &str = "gateway.yaml";

/// sbx switched the default "docker-agent" workload from an embedded v2 spec
/// to the published v3 kit in v0.51.0-rc1.
const SBX_V3_DEFAULT_MINOR: u64 = 51;

impl Backend {
    /// Go `Backend.LoginKit`: picks the login mixin format compatible with
    /// the default or explicit workload and materialises the kit on disk.
    pub async fn login_kit(&self, ctx: &Context, gateway: &str, opts: &Options) -> Result<String> {
        if docker_gateway_hostname(gateway).is_empty() {
            return Ok(String::new());
        }
        let v3 = self.use_v3_login_kit(ctx, opts).await?;
        login_kit(gateway, v3)
    }

    async fn use_v3_login_kit(&self, ctx: &Context, opts: &Options) -> Result<bool> {
        if !opts.workload.is_empty() {
            return Ok(true);
        }
        let version_out = self.version_output(ctx).await?;
        let ver = parse_sbx_version(&version_out);
        if ver.ok && !ver.dev_suffix {
            return Ok(ver.major > 0 || ver.minor >= SBX_V3_DEFAULT_MINOR);
        }

        // Dev/dirty (v0.50.0-1408-g….m) and unstamped (v0.0.0+unknown)
        // builds may not reflect whether docker-agent is still an embedded
        // v2 subcommand or an extracted v3 kit: ask the binary offline.
        let (v3, ok, probe_err) = self.probe_default_workload_v3(ctx).await;
        if ok {
            return Ok(v3);
        }
        if ctx.cancel.is_cancelled() {
            return Err(Error::canceled().wrap("probing default sbx workload format"));
        }

        let mut desc = first_non_empty_line(&version_out);
        if desc.is_empty() {
            desc = "empty sbx version output".into();
        }
        Err(Error::msg(match probe_err {
            Some(e) => format!(
                "cannot determine whether the default sbx docker-agent workload uses kit v2 or v3 ({desc}; `sbx help create docker-agent` failed: {e}): install a tagged sbx release or pass --sandbox-kit to specify a v3 workload"
            ),
            None => format!(
                "cannot determine whether the default sbx docker-agent workload uses kit v2 or v3 ({desc}; `sbx help create docker-agent` output was inconclusive): install a tagged sbx release or pass --sandbox-kit to specify a v3 workload"
            ),
        }))
    }

    /// Go `probeDefaultWorkloadV3`: is `docker-agent` still an embedded
    /// `create` subcommand (v2) or a published v3 kit? Runs offline.
    /// Returns `(v3, ok, err)`.
    async fn probe_default_workload_v3(&self, ctx: &Context) -> (bool, bool, Option<Error>) {
        let cmd = self.command(&[], ["help", "create", "docker-agent"]);
        let out = match self.exec(ctx, &cmd).await {
            Ok(out) => out,
            Err(_) if ctx.cancel.is_cancelled() => return (false, false, Some(Error::canceled())),
            Err(e) => return (false, false, Some(e)),
        };
        if ctx.cancel.is_cancelled() || out.canceled {
            return (false, false, Some(Error::canceled()));
        }
        let run_err = out.exit_error();
        let (v3, ok) =
            parse_default_workload_help_v3(&out.stdout_str(), &out.stderr_str(), run_err.is_some());
        if ok {
            return (v3, true, None);
        }
        if let Some(err) = run_err {
            let msg = first_non_empty_line(&out.stderr_str());
            if !msg.is_empty() {
                return (false, false, Some(Error::msg(format!("{err}: {msg}"))));
            }
            return (false, false, Some(Error::msg(err)));
        }
        (false, false, None)
    }
}

/// Go `LoginKit`: materialises a tiny sbx mixin kit declaring the reserved
/// sbx-login credential service. The proxy injects the user's fresh Docker
/// login JWT into HTTPS requests to the gateway host and exports
/// DOCKER_TOKEN inside the sandbox as a proxy-managed sentinel; the real
/// token never enters the sandbox.
///
/// The kit lives in a deterministic per-host directory under the cache dir;
/// callers mount it read-only so its presence doubles as a reuse marker.
/// Returns "" unless gateway is an HTTPS docker.com URL.
pub fn login_kit(gateway: &str, v3: bool) -> Result<String> {
    let host = docker_gateway_hostname(gateway);
    if host.is_empty() {
        return Ok(String::new());
    }

    let mut dir = login_kit_parent().join(&host).into_os_string();
    if v3 {
        dir.push("-v3");
    }
    let dir = PathBuf::from(dir);
    // Only the host-side sbx CLI reads the kit, as the same user.
    create_private_dir_all(&dir).map_err(io_wrap("creating login kit directory"))?;

    let (filename, spec) = if v3 {
        (
            LOGIN_KIT_V3_FILE,
            format!(
                r#"# syntax=docker/sandbox-kit:3
schemaVersion: "3"
kind: mixin
displayName: Docker Agent gateway authentication
capabilities:
  - type: com.docker.sandbox/network-policy@1
    config:
      runtime:
        allow: [{host}]
  - type: com.docker.sandbox/credential@1
    config:
      service: sbx-login
      phase: runtime
      apiKey:
        name: DOCKER_TOKEN
        proxyManaged: true
        inject:
          - domain: {host}
            header: Authorization
            format: "Bearer %s"
"#
            ),
        )
    } else {
        (
            LOGIN_KIT_V2_FILE,
            format!(
                r#"schemaVersion: "2"
kind: mixin
name: docker-agent-gateway-auth
description: Authenticate Docker AI gateway requests with the user's Docker login

credentials:
  - service: sbx-login
    apiKey:
      name: DOCKER_TOKEN
      proxyManaged: true
      inject:
        - domain: {host}
          header: Authorization
          format: "Bearer %s"
"#
            ),
        )
    };

    // Concurrent runs for the same gateway share this path and `create`
    // must never read a partial spec.
    atomicfile::write(dir.join(filename), spec.as_bytes(), 0o600)
        .map_err(io_wrap("writing login kit spec"))?;
    Ok(dir.to_string_lossy().into_owned())
}

#[cfg(unix)]
fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

#[cfg(not(unix))]
fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// Go `loginKitSpecPath`: the kit's single descriptor.
pub(crate) fn login_kit_spec_path(dir: &Path) -> Result<PathBuf> {
    let v3 = dir.join(LOGIN_KIT_V3_FILE);
    let v2 = dir.join(LOGIN_KIT_V2_FILE);
    let exists = |p: &Path| match fs::symlink_metadata(p) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Error::from(e)),
    };
    match (exists(&v3)?, exists(&v2)?) {
        (true, true) => Err(Error::msg(format!(
            "ambiguous login kit {:?}: contains both {LOGIN_KIT_V2_FILE} and {LOGIN_KIT_V3_FILE}",
            dir.display().to_string()
        ))),
        (true, false) => Ok(v3),
        (false, true) => Ok(v2),
        (false, false) => Err(Error::not_found(format!(
            "login kit {:?} missing descriptor: file does not exist",
            dir.display().to_string()
        ))),
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SbxVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub dev_suffix: bool,
    pub ok: bool,
}

/// Untagged dev/nightly suffixes: "-1408-g86a77a6efc", "-1408-g86a77a6efc.m",
/// "-rc1-12-g6b595df4e3".
static GIT_DESCRIBE_POST_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-\d+-g[0-9a-fA-F]+(?:$|[-+.])").unwrap());

pub(crate) fn first_non_empty_line(s: &str) -> String {
    s.split('\n')
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Go `parseSBXVersion`: major.minor.patch from `sbx version` output.
/// Pre-release suffixes keep their numeric core (v0.51.0-rc1 is minor 51);
/// unstamped builds (v0.0.0+unknown) and unparseable output are `ok=false`.
pub(crate) fn parse_sbx_version(output: &str) -> SbxVersion {
    let line = first_non_empty_line(output);
    let mut fields: &[&str] = &line.split_whitespace().collect::<Vec<_>>();
    if fields.first().is_some_and(|f| f.eq_ignore_ascii_case(SBX)) {
        fields = &fields[1..];
    }
    if fields.first().is_some_and(|f| f.eq_ignore_ascii_case("version")) {
        fields = &fields[1..];
    }
    let Some(tok) = fields.first() else {
        return SbxVersion::default();
    };

    let mut tok = tok.strip_prefix(['v', 'V']).unwrap_or(tok);
    // sbx's build script appends ".m" for dirty working trees.
    let dirty = match tok.strip_suffix(".m") {
        Some(t) => {
            tok = t;
            true
        }
        None => false,
    };
    let (core, suffix) = match tok.find(['-', '+']) {
        Some(i) => (&tok[..i], &tok[i..]),
        None => (tok, ""),
    };

    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return SbxVersion::default();
    }
    let mut nums = [0u64; 3];
    for (i, p) in parts.iter().enumerate() {
        match parse_digits(p) {
            Some(n) => nums[i] = n,
            None => return SbxVersion::default(),
        }
    }
    if nums == [0, 0, 0] {
        return SbxVersion::default();
    }
    SbxVersion {
        major: nums[0],
        minor: nums[1],
        patch: nums[2],
        dev_suffix: dirty
            || GIT_DESCRIBE_POST_TAG.is_match(suffix)
            || suffix.to_lowercase().contains("dirty"),
        ok: true,
    }
}

fn parse_digits(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Go `parseDefaultWorkloadHelpV3`; returns `(v3, ok)`.
pub(crate) fn parse_default_workload_help_v3(stdout: &str, stderr: &str, failed: bool) -> (bool, bool) {
    let combined = format!("{stdout}\n{stderr}").to_lowercase();
    if combined
        .split('\n')
        .any(|l| l.contains("unknown help topic") && has_help_topic_token(l, "docker-agent"))
    {
        return (true, true);
    }
    if !failed && has_embedded_create_docker_agent_usage(stdout) {
        return (false, true);
    }
    (false, false)
}

fn has_help_topic_token(line: &str, token: &str) -> bool {
    line.split(|r: char| !(r.is_ascii_lowercase() || r.is_ascii_digit() || r == '-'))
        .any(|p| p == token)
}

fn has_embedded_create_docker_agent_usage(stdout: &str) -> bool {
    const USAGE: &str = "Usage:";
    let mut in_usage = false;
    for raw in stdout.split('\n') {
        let line = raw.trim_end_matches('\r');
        if line.len() >= USAGE.len()
            && line.is_char_boundary(USAGE.len())
            && line[..USAGE.len()].eq_ignore_ascii_case(USAGE)
        {
            in_usage = true;
            if is_create_docker_agent_usage_line(&line[USAGE.len()..]) {
                return true;
            }
            continue;
        }
        if !in_usage {
            continue;
        }
        if line.trim().is_empty() || !(line.starts_with(' ') || line.starts_with('\t')) {
            in_usage = false;
            continue;
        }
        if is_create_docker_agent_usage_line(line) {
            return true;
        }
    }
    false
}

fn is_create_docker_agent_usage_line(line: &str) -> bool {
    let fields: Vec<&str> = line.split_whitespace().collect();
    fields
        .windows(2)
        .any(|w| w[0] == "create" && w[1] == "docker-agent")
}

/// Directory holding all generated login kits, one per gateway host.
fn login_kit_parent() -> PathBuf {
    paths::get_cache_dir().join("sandbox-login-kit")
}

/// A conventional DNS hostname. `url` accepts far more (YAML indicator
/// characters), and the host is interpolated into YAML and used as a
/// directory name.
static HOSTNAME_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*$").unwrap()
});

/// Go `dockerGatewayHostname`: the host of an HTTPS docker.com (or
/// subdomain) gateway URL, "" otherwise.
pub(crate) fn docker_gateway_hostname(gateway: &str) -> String {
    if gateway.is_empty() {
        return String::new();
    }
    let Ok(u) = url::Url::parse(gateway) else {
        return String::new();
    };
    if u.scheme() != "https" {
        return String::new();
    }
    let host = u.host_str().unwrap_or_default().to_lowercase();
    if !HOSTNAME_PATTERN.is_match(&host) {
        return String::new();
    }
    if host == "docker.com" || host.ends_with(".docker.com") {
        host
    } else {
        String::new()
    }
}

#[cfg(test)]
#[path = "loginkit_tests.rs"]
mod tests;
