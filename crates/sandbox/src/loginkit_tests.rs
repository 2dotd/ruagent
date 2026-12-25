use std::sync::Arc;

use serde::Deserialize;

use super::*;
use crate::runner::fake::{FakeRunner, Reply};
use crate::runner::Cmd;
use crate::testutil::{lock_paths, CacheDirGuard};

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Inject {
    domain: String,
    header: String,
    format: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ApiKey {
    name: String,
    proxy_managed: bool,
    inject: Vec<Inject>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Credential {
    service: String,
    api_key: ApiKey,
}

/// The subset of the sbx kit schema the generated spec must produce; parsing
/// (rather than substring-matching) catches values that alter the structure.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct LoginKitSpec {
    schema_version: String,
    kind: String,
    name: String,
    credentials: Vec<Credential>,
}

#[tokio::test]
async fn login_kit_docker_gateway() {
    let _lock = lock_paths().await;
    let cache = CacheDirGuard::new();
    let dir = login_kit("https://api.docker.com/v1/gateway?x=1", false).unwrap();
    assert_eq!(
        PathBuf::from(&dir),
        cache.path().join("sandbox-login-kit").join("api.docker.com")
    );
    let data = fs::read(Path::new(&dir).join("spec.yaml")).unwrap();
    let spec: LoginKitSpec = serde_yaml::from_slice(&data).unwrap();
    assert_eq!(spec.schema_version, "2");
    assert_eq!(spec.kind, "mixin");
    assert_eq!(spec.name, "docker-agent-gateway-auth");
    assert_eq!(spec.credentials.len(), 1);
    let cred = &spec.credentials[0];
    assert_eq!(cred.service, "sbx-login");
    assert_eq!(cred.api_key.name, "DOCKER_TOKEN");
    assert!(cred.api_key.proxy_managed);
    assert_eq!(cred.api_key.inject.len(), 1);
    assert_eq!(cred.api_key.inject[0].domain, "api.docker.com");
    assert_eq!(cred.api_key.inject[0].header, "Authorization");
    assert_eq!(cred.api_key.inject[0].format, "Bearer %s");
}

#[tokio::test]
async fn login_kit_host_is_lowercased_and_port_stripped() {
    let _lock = lock_paths().await;
    let cache = CacheDirGuard::new();
    let dir = login_kit("https://Gateway.Docker.com:443/proxy", false).unwrap();
    assert_eq!(
        PathBuf::from(dir),
        cache.path().join("sandbox-login-kit").join("gateway.docker.com")
    );
}

#[test]
fn login_kit_rejected_gateways() {
    for gateway in [
        "",
        "https://models.example.com",
        "http://api.docker.com",
        "https://notdocker.com",
        "https://docker.com.evil.example",
        "http://localhost:8080",
        "::bogus::",
        "https://!x.docker.com",
        "https://&x.docker.com",
        "https://*x.docker.com",
        "https://-x.docker.com",
    ] {
        assert_eq!(login_kit(gateway, false).unwrap(), "", "gateway {gateway:?}");
    }
}

#[tokio::test]
async fn login_kit_v3() {
    #[derive(Deserialize)]
    struct Capability {
        r#type: String,
        config: serde_yaml::Mapping,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Spec {
        schema_version: String,
        kind: String,
        capabilities: Vec<Capability>,
    }
    let _lock = lock_paths().await;
    let _cache = CacheDirGuard::new();
    let dir = login_kit("https://api.docker.com", true).unwrap();
    let spec: Spec =
        serde_yaml::from_slice(&fs::read(Path::new(&dir).join("gateway.yaml")).unwrap()).unwrap();
    assert_eq!(spec.schema_version, "3");
    assert_eq!(spec.kind, "mixin");
    assert_eq!(spec.capabilities.len(), 2);
    assert_eq!(spec.capabilities[0].r#type, "com.docker.sandbox/network-policy@1");
    assert_eq!(spec.capabilities[1].r#type, "com.docker.sandbox/credential@1");
    let cfg = &spec.capabilities[1].config;
    assert_eq!(cfg.get("phase").and_then(|v| v.as_str()), Some("runtime"));
    assert_eq!(cfg.get("service").and_then(|v| v.as_str()), Some("sbx-login"));
    assert!(
        !Path::new(&dir).join("spec.yaml").exists(),
        "a legacy descriptor would mask v3 source detection"
    );
}

#[derive(Clone, Copy)]
enum Help {
    None,
    EmbeddedV2,
    ExtractedV3,
    CobraExitZero,
    ParentExamples,
    Fail(&'static str),
}

impl Help {
    fn reply(self) -> Reply {
        match self {
            Help::None => Reply::exit(99),
            Help::EmbeddedV2 => Reply::ok("Usage:\n  sbx create docker-agent [PATH...] [flags]\n"),
            Help::ExtractedV3 => Reply::fail(1, "error: sbx: unknown help topic: create docker-agent\n"),
            Help::CobraExitZero => {
                Reply::ok("Unknown help topic [`create` `docker-agent`]\nUsage:\n  sbx create [flags]\n")
            }
            Help::ParentExamples => Reply::ok(
                "Usage:\n  sbx create AGENT [PATH...] [flags]\n\nExamples:\n  sbx create docker-agent .\n",
            ),
            Help::Fail(msg) => Reply::fail(1, format!("{msg}\n")),
        }
    }
}

struct FormatCase {
    name: &'static str,
    version_out: &'static str,
    version_stderr: &'static str,
    version_fail: bool,
    help: Help,
    workload: &'static str,
    skip_check_avail: bool,
    want_v3: bool,
    want_err: &'static [&'static str],
    want_no_version_call: bool,
    want_help_call: bool,
}

const BASE: FormatCase = FormatCase {
    name: "",
    version_out: "",
    version_stderr: "",
    version_fail: false,
    help: Help::None,
    workload: "",
    skip_check_avail: false,
    want_v3: false,
    want_err: &[],
    want_no_version_call: false,
    want_help_call: false,
};

fn format_cases() -> Vec<FormatCase> {
    vec![
        FormatCase { name: "v0.56 dev build probes help and selects v3", version_out: "sbx version v0.56.0-3201-g1dc0d70747 1dc0d70747 (build 49453180645.1)", help: Help::ExtractedV3, want_v3: true, want_help_call: true, ..BASE },
        FormatCase { name: "v0.56 dev build with inconclusive help returns actionable error", version_out: "sbx version v0.56.0-3201-g1dc0d70747 1dc0d70747", help: Help::ParentExamples, want_err: &["cannot determine", "v0.56.0-3201-g1dc0d70747", "inconclusive", "--sandbox-kit"], want_help_call: true, ..BASE },
        FormatCase { name: "v0.56.0 clean release uses v3 directly from cached version", version_out: "sbx version v0.56.0 abcdef", help: Help::EmbeddedV2, want_v3: true, ..BASE },
        FormatCase { name: "pre-extraction dev build stamped from newer stable tag v0.55.1 uses v2 via help probe", version_out: "sbx version v0.55.1-0-g6449339abc 6449339abc", help: Help::EmbeddedV2, want_help_call: true, ..BASE },
        FormatCase { name: "dirty nightly with extracted v3 default uses v3 via help probe", version_out: "sbx version v0.50.0-1408-g86a77a6efc.m 86a77a6efc", help: Help::ExtractedV3, want_v3: true, want_help_call: true, ..BASE },
        FormatCase { name: "dirty v0.50.0.m build with extracted v3 default uses v3 via help probe", version_out: "sbx version v0.50.0.m", help: Help::ExtractedV3, want_v3: true, want_help_call: true, ..BASE },
        FormatCase { name: "v0.51.0-rc1 prerelease uses v3 directly from version", version_out: "sbx version v0.51.0-rc1 abcdef", want_v3: true, ..BASE },
        FormatCase { name: "v0.51.0 release uses v3 directly from version", version_out: "sbx version v0.51.0 abcdef", want_v3: true, ..BASE },
        FormatCase { name: "v1.0.0 major release uses v3 directly from version", version_out: "sbx version v1.0.0 abcdef", want_v3: true, ..BASE },
        FormatCase { name: "v0.50.1 legacy release uses v2 directly from version", version_out: "sbx version v0.50.1 abcdef", ..BASE },
        FormatCase { name: "v0.50.0-rc2 legacy prerelease uses v2 directly from version", version_out: "sbx version v0.50.0-rc2 abcdef", ..BASE },
        FormatCase { name: "v0.49.2 legacy release uses v2 even if help lacks create docker-agent", version_out: "sbx version v0.49.2 abcdef", help: Help::ExtractedV3, ..BASE },
        FormatCase { name: "nightly with extracted v3 default uses v3 via help probe", version_out: "sbx version v0.50.0-1408-g86a77a6efc 86a77a6efc", help: Help::ExtractedV3, want_v3: true, want_help_call: true, ..BASE },
        FormatCase { name: "nightly with embedded v2 default uses v2 via help probe", version_out: "sbx version v0.50.0-10-gabcdef abcdef", help: Help::EmbeddedV2, want_help_call: true, ..BASE },
        FormatCase { name: "nightly with cobra exit-0 unknown help topic uses v3", version_out: "sbx version v0.50.0-1408-g86a77a6efc 86a77a6efc", help: Help::CobraExitZero, want_v3: true, want_help_call: true, ..BASE },
        FormatCase { name: "nightly with inconclusive help returns actionable error", version_out: "sbx version v0.50.0-1408-g86a77a6efc 86a77a6efc", help: Help::ParentExamples, want_err: &["cannot determine", "v0.50.0-1408-g86a77a6efc", "inconclusive", "--sandbox-kit"], want_help_call: true, ..BASE },
        FormatCase { name: "nightly with failing help probe returns actionable error", version_out: "sbx version v0.50.0-1408-g86a77a6efc 86a77a6efc", help: Help::Fail("error: unexpected help failure"), want_err: &["cannot determine", "v0.50.0-1408-g86a77a6efc", "unexpected help failure", "--sandbox-kit"], want_help_call: true, ..BASE },
        FormatCase { name: "unstamped built from v0.50.1 embedded v2 uses v2 via help probe", version_out: "sbx version v0.0.0+unknown", help: Help::EmbeddedV2, want_help_call: true, ..BASE },
        FormatCase { name: "unstamped built from extracted v3 main uses v3 via help probe", version_out: "sbx version v0.0.0+unknown", help: Help::ExtractedV3, want_v3: true, want_help_call: true, ..BASE },
        FormatCase { name: "unstamped with inconclusive help returns actionable error", version_out: "sbx version v0.0.0+unknown", help: Help::ParentExamples, want_err: &["cannot determine", "v0.0.0+unknown", "inconclusive", "--sandbox-kit"], want_help_call: true, ..BASE },
        FormatCase { name: "unparseable version with failing help returns actionable error", version_out: "sbx version dev", help: Help::Fail("error: daemon unavailable"), want_err: &["cannot determine", "sbx version dev", "daemon unavailable", "--sandbox-kit"], want_help_call: true, ..BASE },
        FormatCase { name: "empty version output with inconclusive help returns actionable error", help: Help::ParentExamples, want_err: &["cannot determine", "empty sbx version output", "inconclusive", "--sandbox-kit"], want_help_call: true, ..BASE },
        FormatCase { name: "stderr noise on sbx version does not corrupt parsing", version_out: "sbx version v0.50.1 abcdef", version_stderr: "warning: update available v0.56.0", ..BASE },
        FormatCase { name: "lazy version query works when CheckAvailable was not called first", version_out: "sbx version v0.56.0 abcdef", skip_check_avail: true, want_v3: true, ..BASE },
        FormatCase { name: "lazy version query failure returns error without probing help", version_stderr: "sbx broken", version_fail: true, skip_check_avail: true, want_err: &["querying sbx version", "sbx broken"], ..BASE },
        FormatCase { name: "explicit workload always uses v3 without querying sbx", version_out: "sbx version v0.49.2 abcdef", workload: "docker/workload:v3", skip_check_avail: true, want_v3: true, want_no_version_call: true, ..BASE },
    ]
}

#[tokio::test]
async fn backend_login_kit_selects_format_by_version_and_help_probe() {
    const GATEWAY: &str = "https://ai-backend-service-stage.docker.com/proxy";
    let _lock = lock_paths().await;
    for tt in format_cases() {
        let cache = CacheDirGuard::new();
        let (out, err, fail, help) = (tt.version_out, tt.version_stderr, tt.version_fail, tt.help);
        let runner = FakeRunner::new(move |c: &Cmd| match c.args[0].as_str() {
            "version" => Reply {
                stdout: if out.is_empty() { String::new() } else { format!("{out}\n") },
                stderr: if err.is_empty() { String::new() } else { format!("{err}\n") },
                code: if fail { 1 } else { 0 },
            },
            "help" => help.reply(),
            _ => Reply::exit(99),
        });
        let backend = Backend::with_runner(false, Arc::new(runner.clone()));
        let ctx = Context::background();
        if !tt.skip_check_avail {
            backend.check_available(&ctx).await.unwrap();
        }
        let opts = Options {
            workload: tt.workload.into(),
            ..Default::default()
        };
        let got = backend.login_kit(&ctx, GATEWAY, &opts).await;
        if !tt.want_err.is_empty() {
            let e = got.expect_err(tt.name);
            for s in tt.want_err {
                assert!(e.to_string().contains(s), "{}: {e} lacks {s:?}", tt.name);
            }
            assert!(
                !cache.path().join("sandbox-login-kit").exists(),
                "{}: failed detection must not materialize login kit",
                tt.name
            );
        } else {
            let dir = got.unwrap_or_else(|e| panic!("{}: {e}", tt.name));
            let mut want_dir = cache
                .path()
                .join("sandbox-login-kit")
                .join("ai-backend-service-stage.docker.com")
                .into_os_string();
            let mut want_file = "spec.yaml";
            if tt.want_v3 {
                want_dir.push("-v3");
                want_file = "gateway.yaml";
            }
            assert_eq!(PathBuf::from(&dir), PathBuf::from(want_dir), "{}", tt.name);
            assert!(Path::new(&dir).join(want_file).exists(), "{}", tt.name);
        }

        let calls = runner.log();
        if tt.want_no_version_call {
            assert!(!calls.contains("version"), "{}", tt.name);
        } else {
            assert_eq!(calls.matches("version").count(), 1, "{}: {calls}", tt.name);
        }
        if tt.want_help_call {
            assert!(calls.contains("help create docker-agent"), "{}", tt.name);
        } else {
            assert!(!calls.contains("help "), "{}", tt.name);
        }
        assert!(!calls.contains("settings"));
        assert!(!calls.contains("kit "));
    }
}

#[tokio::test]
async fn backend_login_kit_canceled_context_propagates_on_probe() {
    let _lock = lock_paths().await;
    let _cache = CacheDirGuard::new();
    let runner = FakeRunner::new(|c: &Cmd| match c.args[0].as_str() {
        "version" => Reply::ok("sbx version v0.50.0-1408-g86a77a6efc\n"),
        "help" => Reply::fail(1, "error: sbx: unknown help topic: create docker-agent\n"),
        _ => Reply::exit(99),
    });
    let backend = Backend::with_runner(false, Arc::new(runner));
    backend.check_available(&Context::background()).await.unwrap();
    let ctx = Context::background();
    ctx.cancel.cancel();
    let err = backend
        .login_kit(&ctx, "https://api.docker.com/proxy", &Options::default())
        .await
        .unwrap_err();
    assert!(err.is_canceled(), "{err}");
}

#[tokio::test]
async fn backend_login_kit_non_docker_gateway_skips_probes() {
    let runner = FakeRunner::new(|_| Reply::exit(99));
    let backend = Backend::with_runner(false, Arc::new(runner.clone()));
    for gw in ["", "http://localhost:8080", "https://models.example.com/proxy"] {
        let dir = backend
            .login_kit(&Context::background(), gw, &Options::default())
            .await
            .unwrap();
        assert_eq!(dir, "");
    }
    assert!(runner.calls().is_empty());
}

#[test]
fn parse_sbx_version_table() {
    // (name, output, major, minor, patch, dev, ok)
    let cases: &[(&str, &str, u64, u64, u64, bool, bool)] = &[
        ("user dev build after v0.56", "sbx version v0.56.0-3201-g1dc0d70747 1dc0d707472f1dba7aaf6aec0e3503de973c0026 (build 49453180645.1)\n", 0, 56, 0, true, true),
        ("nightly build anchored on v0.50.0", "sbx version v0.50.0-1408-g86a77a6efc 86a77a6efc\n", 0, 50, 0, true, true),
        ("sbx dirty nightly build with .m suffix", "sbx version v0.50.0-1408-g86a77a6efc.m 86a77a6efc\n", 0, 50, 0, true, true),
        ("dev build stamped from newer stable tag", "sbx version v0.55.1-0-g6449339abc 6449339abc\n", 0, 55, 1, true, true),
        ("dirty tagged release with .m suffix", "sbx version v0.50.0.m\n", 0, 50, 0, true, true),
        ("dirty prerelease with .m suffix", "sbx version v0.51.0-rc1.m\n", 0, 51, 0, true, true),
        ("nightly build with dirty suffix", "sbx version v0.50.0-1408-g86a77a6efc-dirty\n", 0, 50, 0, true, true),
        ("dirty local build on v0.50.0", "sbx version v0.50.0+dirty\n", 0, 50, 0, true, true),
        ("post-tag build after rc1", "sbx version v0.50.0-rc1-12-g6b595df4e3\n", 0, 50, 0, true, true),
        ("non-hex git-like suffix is not a post-tag dev build", "sbx version v0.50.0-1-g123xyz\n", 0, 50, 0, false, true),
        ("v0.51.0 release", "sbx version v0.51.0 abcdef123456\n", 0, 51, 0, false, true),
        ("v0.51.0-rc1 first v3 default", "sbx version v0.51.0-rc1 abcdef123456\n", 0, 51, 0, false, true),
        ("v0.51.0-rc6 with homebrew suffix", "sbx version v0.51.0-rc6 abcdef (Homebrew docker/tap/sbx 0.51.0-rc6)\n", 0, 51, 0, false, true),
        ("v0.50.1 legacy release", "sbx version v0.50.1 abcdef\n", 0, 50, 1, false, true),
        ("v0.50.0-rc2 legacy prerelease", "sbx version v0.50.0-rc2 abcdef\n", 0, 50, 0, false, true),
        ("v0.49.2 pre-v3 release", "sbx version v0.49.2 abcdef\n", 0, 49, 2, false, true),
        ("v1.0.0-alpha.1 major release", "sbx version v1.0.0-alpha.1\n", 1, 0, 0, false, true),
        ("bare version without v prefix", "0.52.3\n", 0, 52, 3, false, true),
        ("leading blank lines", "\n  \nsbx version v0.53.0\n", 0, 53, 0, false, true),
        ("unstamped dev build v0.0.0+unknown", "sbx version v0.0.0+unknown\n", 0, 0, 0, false, false),
        ("unstamped dirty build v0.0.0.m", "sbx version v0.0.0.m\n", 0, 0, 0, false, false),
        ("unstamped dev build ignores homebrew version suffix", "sbx version v0.0.0+unknown (Homebrew docker/tap/sbx 0.50.0)\n", 0, 0, 0, false, false),
        ("warning banner on stdout does not false-positive", "Warning: update available v0.56.0\n", 0, 0, 0, false, false),
        ("unparseable dev string", "sbx version dev\n", 0, 0, 0, false, false),
        ("empty output", "", 0, 0, 0, false, false),
        ("two-part version rejected", "sbx version v0.51\n", 0, 0, 0, false, false),
        ("missing delimiter before suffix rejected", "sbx version v0.51.0beta1\n", 0, 0, 0, false, false),
        ("signed digit rejected", "sbx version v0.+51.0\n", 0, 0, 0, false, false),
    ];
    for &(name, output, major, minor, patch, dev, ok) in cases {
        let got = parse_sbx_version(output);
        assert_eq!(
            (got.ok, got.major, got.minor, got.patch, got.dev_suffix),
            (ok, major, minor, patch, dev),
            "{name}"
        );
    }
}

#[test]
fn parse_default_workload_help_v3_table() {
    // (name, stdout, stderr, failed, v3, ok)
    let cases: &[(&str, &str, &str, bool, bool, bool)] = &[
        ("sbx v0.56 unknown help topic on stderr with exit 1", "", "error: sbx: unknown help topic: create docker-agent\n  try: sbx create --help\n", true, true, true),
        ("cobra unknown help topic with exit 0 is v3 not v2", "Unknown help topic [`create` `docker-agent`]\nUsage:\n  sbx create [flags]\n", "", false, true, true),
        ("cobra unknown help topic on stderr with exit 0", "Usage:\n  sbx create AGENT|SANDBOX_KIT [PATH...] [flags]\n", "Unknown help topic [`docker-agent`]\n", false, true, true),
        ("embedded v2 create docker-agent usage block", "Description:\n  Create a sandbox for docker-agent.\n\nUsage:\n  sbx create docker-agent [PATH...] [flags]\n\nExamples:\n  sbx create docker-agent .\n", "", false, false, true),
        ("embedded v2 inline usage line", "Usage: sbx create docker-agent [PATH...] [flags]\n", "", false, false, true),
        ("parent create help mentioning create docker-agent only in examples is inconclusive", "Description:\n  Create a sandbox with sbx create docker-agent.\n\nUsage:\n  sbx create AGENT|SANDBOX_KIT [PATH...] [flags]\n  sbx create COMMAND\n\nExamples:\n  sbx create docker-agent .\n", "", false, false, false),
        ("prefix collision in usage line is inconclusive", "Usage:\n  sbx create docker-agent-extra [PATH...] [flags]\n", "", false, false, false),
        ("unknown help topic for parent create without docker-agent is inconclusive", "", "error: sbx: unknown help topic: create\n", true, false, false),
        ("unknown help topic for different token prefix is inconclusive", "", "error: sbx: unknown help topic: create docker-agent-extra\n", true, false, false),
        ("non-zero exit with usage output is inconclusive", "Usage:\n  sbx create docker-agent [PATH...] [flags]\n", "", true, false, false),
        ("generic command failure is inconclusive", "", "error: daemon unavailable\n", true, false, false),
    ];
    for &(name, stdout, stderr, failed, v3, ok) in cases {
        assert_eq!(
            parse_default_workload_help_v3(stdout, stderr, failed),
            (v3, ok),
            "{name}"
        );
    }
}

#[test]
fn login_kit_spec_path_cases() {
    let dir = tempfile::tempdir().unwrap();
    let want = dir.path().join("spec.yaml");
    fs::write(&want, "v2").unwrap();
    assert_eq!(login_kit_spec_path(dir.path()).unwrap(), want);

    let dir = tempfile::tempdir().unwrap();
    let want = dir.path().join("gateway.yaml");
    fs::write(&want, "v3").unwrap();
    assert_eq!(login_kit_spec_path(dir.path()).unwrap(), want);

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("spec.yaml"), "v2").unwrap();
    fs::write(dir.path().join("gateway.yaml"), "v3").unwrap();
    let err = login_kit_spec_path(dir.path()).unwrap_err();
    assert!(err.to_string().contains("ambiguous login kit"));

    let dir = tempfile::tempdir().unwrap();
    assert!(login_kit_spec_path(dir.path()).unwrap_err().is_not_found());
}

#[test]
fn first_non_empty_line_cases() {
    assert_eq!(first_non_empty_line("\n \n  a b \nc"), "a b");
    assert_eq!(first_non_empty_line(""), "");
}
