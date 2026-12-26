//! Tests for [`super::discovery_available_providers`] — 1:1 port of
//! `pkg/config/discovery_test.go` `TestDiscoveryAvailableProviders`. Go's
//! subtests become loop iterations with name-tagged asserts; the fixed-map
//! env stands in for Go's `environment.NewMapEnvProvider`.

use std::sync::Arc;

use ruagent_core::Context;
use ruagent_platform::environment::{DynProvider, MapEnvProvider, DOCKER_DESKTOP_TOKEN_ENV};

use super::discovery_available_providers;

struct Case {
    name: &'static str,
    env_vars: Vec<(&'static str, &'static str)>,
    want_present: &'static [&'static str],
    want_absent: &'static [&'static str],
}

#[tokio::test]
async fn test_discovery_available_providers() {
    let cases = [
        Case {
            name: "no credentials",
            env_vars: vec![],
            want_present: &[],
            want_absent: &["openai", "anthropic", "xai", "dmr", "ollama"],
        },
        Case {
            name: "core provider keys",
            env_vars: vec![("OPENAI_API_KEY", "sk-test"), ("ANTHROPIC_API_KEY", "sk-ant")],
            want_present: &["openai", "anthropic"],
            want_absent: &["google", "xai"],
        },
        Case {
            name: "google via GEMINI_API_KEY",
            env_vars: vec![("GEMINI_API_KEY", "gm-test")],
            want_present: &["google"],
            want_absent: &[],
        },
        Case {
            name: "vertex mode enabled",
            env_vars: vec![("GOOGLE_GENAI_USE_VERTEXAI", "true")],
            want_present: &["google"],
            want_absent: &[],
        },
        Case {
            name: "vertex mode disabled",
            env_vars: vec![("GOOGLE_GENAI_USE_VERTEXAI", "false")],
            want_present: &[],
            want_absent: &["google"],
        },
        Case {
            name: "copilot alternative token",
            env_vars: vec![("GH_TOKEN", "test-token")],
            want_present: &["github-copilot"],
            want_absent: &[],
        },
        Case {
            name: "bedrock profile",
            env_vars: vec![("AWS_PROFILE", "development")],
            want_present: &["amazon-bedrock"],
            want_absent: &[],
        },
        Case {
            name: "alias token surfaces the alias",
            env_vars: vec![("XAI_API_KEY", "xai-test")],
            want_present: &["xai"],
            want_absent: &["openai"],
        },
        // A Docker token alone must not surface any provider: gateway
        // availability is decided by live discovery, not by this helper.
        Case {
            name: "docker token alone surfaces nothing",
            env_vars: vec![(DOCKER_DESKTOP_TOKEN_ENV, "test-token")],
            want_present: &[],
            want_absent: &["openai", "anthropic", "google", "mistral", "xai"],
        },
        Case {
            name: "templated alias needs its URL vars",
            env_vars: vec![("CLOUDFLARE_API_TOKEN", "cf-test")],
            want_present: &[],
            want_absent: &["cloudflare-workers-ai", "cloudflare-ai-gateway"],
        },
        Case {
            name: "templated alias with resolvable URL",
            env_vars: vec![
                ("CLOUDFLARE_API_TOKEN", "cf-test"),
                ("CLOUDFLARE_ACCOUNT_ID", "acc-123"),
            ],
            want_present: &["cloudflare-workers-ai"],
            want_absent: &["cloudflare-ai-gateway"],
        },
        Case {
            name: "bedrock via AWS indicator",
            env_vars: vec![("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/secrets/token")],
            want_present: &["amazon-bedrock"],
            want_absent: &[],
        },
    ];

    for tt in cases {
        let env: DynProvider = Arc::new(MapEnvProvider::new(tt.env_vars.iter().copied()));
        let got = discovery_available_providers(&Context::background(), &env).await;
        for &want in tt.want_present {
            assert!(
                got.contains(want),
                "[{}] expected provider {want} to be available",
                tt.name
            );
        }
        for &absent in tt.want_absent {
            assert!(
                !got.contains(absent),
                "[{}] expected provider {absent} to NOT be available",
                tt.name
            );
        }
    }
}
