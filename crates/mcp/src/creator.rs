//! Port of `CreateToolSet` / `createToolSet` / `remoteToolsetFromConfig`
//! from `pkg/tools/mcp/mcp.go` (registered as `creator.go`).
//!
//! Deviations: `ensureCommand` / `prependBinDirToEnv` (toolinstall
//! auto-install) are not wired, so the command runs as configured.

use std::sync::Arc;

use ruagent_config::latest;
use ruagent_core::tools::ToolSet;
use ruagent_core::Context;
use ruagent_platform::environment::{self, EnvListProvider, MultiProvider, Provider};
use ruagent_platform::userconfig;
use ruagent_tools::lifecycle::policy_from_config;
use ruagent_tools::workingdir;

use crate::gateway::{parse_server_ref, GatewayToolset, ServerSpecResolver};
use crate::remote::{expand_env_placeholders, RemoteMcpClient};
use crate::tokenstore::oauth_token_store_from_context;
use crate::toolset::{merge_child_env, Toolset};

/// What `CreateToolSet` reads from Go's `config.RuntimeConfig`.
pub struct CreateOpts {
    pub working_dir: String,
    pub env: Arc<dyn Provider>,
    /// `docker:` ref lookup; `None` makes `ref` toolsets an error.
    pub gateway: Option<Arc<dyn ServerSpecResolver>>,
}

/// Go `CreateToolSet`: the created toolset picks up the user's
/// experimental MCP events/skills/tasks settings.
pub async fn create_tool_set(
    ctx: &Context,
    toolset: &latest::Toolset,
    opts: &CreateOpts,
) -> Result<Arc<dyn ToolSet>, String> {
    let ts = create_unconfigured(ctx, toolset, opts).await?;
    if let Some(t) = ruagent_tools::graph::as_::<Toolset>(&ts) {
        apply_experimental_settings(&t, &userconfig::get());
    }
    Ok(ts)
}

/// The `SetExperimental*` calls of Go `CreateToolSet` /
/// `NewRemoteToolsetFromConfig`.
pub(crate) fn apply_experimental_settings(ts: &Toolset, s: &userconfig::Settings) {
    ts.set_experimental_events(s.mcp_events_enabled());
    ts.set_experimental_skills(s.mcp_skills_enabled());
    ts.set_experimental_tasks(s.mcp_tasks_enabled());
}

/// Go `createToolSet`.
async fn create_unconfigured(
    ctx: &Context,
    toolset: &latest::Toolset,
    opts: &CreateOpts,
) -> Result<Arc<dyn ToolSet>, String> {
    let cwd = workingdir::resolve(&toolset.working_dir, &opts.working_dir);
    if !toolset.working_dir.is_empty() && toolset.r#ref.is_empty() {
        workingdir::check_dir_exists(&cwd, "mcp")?;
    }
    let policy = Some(policy_from_config(
        &toolset.name,
        toolset.lifecycle.as_ref(),
    ));
    let allow_private_ips = toolset.allow_private_ips == Some(true);

    if !toolset.r#ref.is_empty() {
        let server = parse_server_ref(&toolset.r#ref);
        let resolver = opts.gateway.as_ref().ok_or_else(|| {
            format!("fetching MCP server spec for {server:?}: MCP catalog is not available")
        })?;
        let spec = resolver
            .server_spec(ctx, server)
            .await
            .map_err(|e| format!("fetching MCP server spec for {server:?}: {e}"))?;
        if spec.kind == "remote" {
            if !toolset.working_dir.is_empty() {
                return Err(format!(
                    "working_dir is not supported for MCP toolset {:?}: ref {:?} resolves to a remote server (no local subprocess)",
                    toolset.name, toolset.r#ref
                ));
            }
            let ts: Arc<dyn ToolSet> = Toolset::new_remote(
                &toolset.name,
                &spec.remote.url,
                &spec.remote.transport_type,
                Default::default(),
                allow_private_ips,
                None,
                // Go mcp.go:89 — the ref-remote path reads the context store.
                oauth_token_store_from_context(ctx),
                policy,
            );
            return Ok(ts);
        }
        if allow_private_ips {
            return Err(format!(
                "allow_private_ips is only supported for remote MCP toolsets: ref {:?} resolves to a local server",
                toolset.r#ref
            ));
        }
        let env = expand_env(ctx, toolset, opts.env.as_ref()).await?;
        let provider: Arc<dyn Provider> = Arc::new(MultiProvider::new(vec![
            Arc::new(EnvListProvider::new(env)),
            opts.env.clone(),
        ]));
        let gt = GatewayToolset::new(
            &toolset.name,
            server,
            spec.secrets,
            &toolset.config,
            provider,
            &cwd,
            policy,
        )?;
        return Ok(gt);
    }

    if !toolset.command.is_empty() {
        let env = merge_child_env(expand_env(ctx, toolset, opts.env.as_ref()).await?);
        let ts: Arc<dyn ToolSet> = Toolset::new_command(
            &toolset.name,
            &toolset.command,
            toolset.args.clone(),
            env,
            &cwd,
            policy,
        );
        return Ok(ts);
    }

    if !toolset.remote.url.is_empty() {
        return Ok(remote_tool_set_from_config(ctx, toolset, opts.env.clone()).await);
    }

    Err("mcp toolset requires either ref, command, or remote configuration".into())
}

async fn expand_env(
    ctx: &Context,
    toolset: &latest::Toolset,
    env: &dyn Provider,
) -> Result<Vec<String>, String> {
    environment::expand_all(ctx, &environment::to_values(&toolset.env), env)
        .await
        .map_err(|e| format!("failed to expand the tool's environment variables: {e}"))
}

/// Go `NewRemoteToolsetFromConfig`: the URL is expanded once (it identifies
/// the connection); header placeholders are expanded per connect.
/// Returns the concrete `Arc<Toolset>` like Go's `*Toolset` (callers upcast
/// to `Arc<dyn ToolSet>` where needed).
pub async fn remote_tool_set_from_config(
    ctx: &Context,
    toolset: &latest::Toolset,
    env: Arc<dyn Provider>,
) -> Arc<Toolset> {
    let url = expand_env_placeholders(ctx, &toolset.remote.url, env.as_ref()).await;
    let ts = Toolset::new_remote(
        &toolset.name,
        &url,
        &toolset.remote.transport_type,
        toolset.remote.headers.clone(),
        toolset.allow_private_ips == Some(true),
        Some(env),
        // Go mcp.go:166 — the config-remote path reads the context store.
        oauth_token_store_from_context(ctx),
        Some(policy_from_config(
            &toolset.name,
            toolset.lifecycle.as_ref(),
        )),
    );
    ts.set_standalone_sse(toolset.remote.standalone_sse);
    if let Some(client) = ts.client().as_any().downcast_ref::<RemoteMcpClient>() {
        client.set_oauth_config(toolset.remote.oauth.clone());
    }
    apply_experimental_settings(&ts, &userconfig::get());
    ts
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ruagent_platform::environment::MapEnvProvider;
    use ruagent_tools::capabilities::{Describer, Kinder};
    use std::collections::BTreeMap;
    use std::sync::RwLock;
    use std::time::Duration;

    use crate::gateway::{RemoteSpec, ServerSpec};
    use crate::remote::RemoteMcpClient;
    use crate::tokenstore::{new_in_memory_token_store, with_oauth_token_store, OAuthTokenStore};

    fn opts(wd: &str, gateway: Option<Arc<dyn ServerSpecResolver>>) -> CreateOpts {
        CreateOpts {
            working_dir: wd.into(),
            env: Arc::new(MapEnvProvider::new([
                ("HOST", "example.com"),
                ("TOKEN", "t"),
            ])),
            gateway,
        }
    }

    fn describe(ts: &Arc<dyn ToolSet>) -> String {
        ruagent_tools::named::describe_toolset(ts)
    }

    /// `unwrap_err` needs `Debug` on the Ok type, which `dyn ToolSet` lacks.
    fn err(r: Result<Arc<dyn ToolSet>, String>) -> String {
        match r {
            Ok(ts) => panic!("expected an error, got {}", describe(&ts)),
            Err(e) => e,
        }
    }

    struct Catalog(ServerSpec);
    #[async_trait]
    impl ServerSpecResolver for Catalog {
        async fn server_spec(&self, _: &Context, name: &str) -> ruagent_core::Result<ServerSpec> {
            if name == "missing" {
                return Err(ruagent_core::Error::Other(anyhow::anyhow!(
                    "not in catalog"
                )));
            }
            Ok(self.0.clone())
        }
    }

    #[tokio::test]
    async fn command_toolset() {
        let ctx = Context::background();
        let t = latest::Toolset {
            command: "python".into(),
            args: vec!["-m".into(), "srv".into()],
            ..Default::default()
        };
        let ts = create_tool_set(&ctx, &t, &opts("", None)).await.unwrap();
        assert_eq!(describe(&ts), "mcp(stdio cmd=python args_len=2)");
        let k = ruagent_tools::graph::as_::<dyn Kinder>(&ts).unwrap();
        assert_eq!(k.kind(), "MCP");
    }

    #[tokio::test]
    async fn remote_toolset_expands_url_and_sets_kind() {
        let ctx = Context::background();
        let mut t = latest::Toolset {
            name: "r".into(),
            ..Default::default()
        };
        t.remote.url = "https://${env.HOST}/mcp".into();
        t.remote.transport_type = "streamable".into();
        let ts = create_tool_set(&ctx, &t, &opts("", None)).await.unwrap();
        assert_eq!(
            describe(&ts),
            "mcp(remote host=example.com transport=streamable)"
        );
        assert_eq!(
            ruagent_tools::graph::as_::<dyn Kinder>(&ts).unwrap().kind(),
            "Remote MCP"
        );
    }

    #[tokio::test]
    async fn missing_configuration_and_working_dir_errors() {
        let ctx = Context::background();
        let e = err(create_tool_set(&ctx, &latest::Toolset::default(), &opts("", None)).await);
        assert_eq!(
            e,
            "mcp toolset requires either ref, command, or remote configuration"
        );
        let t = latest::Toolset {
            command: "x".into(),
            working_dir: "/definitely/not/here".into(),
            ..Default::default()
        };
        assert!(err(create_tool_set(&ctx, &t, &opts("", None)).await).contains("does not exist"));
        let mut t = latest::Toolset {
            command: "x".into(),
            ..Default::default()
        };
        t.env.insert("A".into(), "${UNSET_RUAGENT_X}".into());
        assert!(err(create_tool_set(&ctx, &t, &opts("", None)).await)
            .starts_with("failed to expand the tool's environment variables"));
    }

    #[tokio::test]
    async fn ref_toolsets_through_the_catalog_seam() {
        let ctx = Context::background();
        let t = latest::Toolset {
            r#ref: "docker:github-official".into(),
            ..Default::default()
        };
        assert!(err(create_tool_set(&ctx, &t, &opts("", None)).await)
            .contains("catalog is not available"));

        let local: Arc<dyn ServerSpecResolver> = Arc::new(Catalog(ServerSpec::default()));
        let ts = create_tool_set(&ctx, &t, &opts("", Some(local.clone())))
            .await
            .unwrap();
        assert_eq!(
            ruagent_tools::graph::as_::<dyn Describer>(&ts)
                .unwrap()
                .describe(),
            "mcp(ref=github-official)"
        );
        let bad = latest::Toolset {
            r#ref: "docker:missing".into(),
            ..Default::default()
        };
        assert!(
            err(create_tool_set(&ctx, &bad, &opts("", Some(local.clone()))).await)
                .contains("not in catalog")
        );
        let private = latest::Toolset {
            r#ref: "docker:x".into(),
            allow_private_ips: Some(true),
            ..Default::default()
        };
        assert!(
            err(create_tool_set(&ctx, &private, &opts("", Some(local))).await)
                .contains("allow_private_ips is only supported")
        );

        let remote: Arc<dyn ServerSpecResolver> = Arc::new(Catalog(ServerSpec {
            kind: "remote".into(),
            remote: RemoteSpec {
                url: "https://api.example.com/mcp".into(),
                transport_type: "streamable".into(),
            },
            secrets: vec![],
        }));
        let ts = create_tool_set(&ctx, &t, &opts("", Some(remote.clone())))
            .await
            .unwrap();
        assert_eq!(
            describe(&ts),
            "mcp(remote host=api.example.com transport=streamable)"
        );
        let with_wd = latest::Toolset {
            r#ref: "docker:x".into(),
            working_dir: "sub".into(),
            ..Default::default()
        };
        assert!(
            err(create_tool_set(&ctx, &with_wd, &opts("", Some(remote))).await)
                .contains("working_dir is not supported")
        );
    }

    // ---- Port of TestNewRemoteToolsetFromConfig ----
    /// Env provider whose values rotate mid-test (Go `mutableEnvProvider`).
    #[derive(Default)]
    struct MutableEnv {
        vals: RwLock<BTreeMap<String, String>>,
    }

    impl MutableEnv {
        fn new(pairs: &[(&str, &str)]) -> Self {
            Self {
                vals: RwLock::new(
                    pairs
                        .iter()
                        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                        .collect(),
                ),
            }
        }
        fn set(&self, k: &str, v: &str) {
            self.vals
                .write()
                .unwrap()
                .insert(k.to_string(), v.to_string());
        }
    }

    #[async_trait]
    impl Provider for MutableEnv {
        async fn get(&self, _: &Context, name: &str) -> Option<String> {
            self.vals.read().unwrap().get(name).cloned()
        }
    }

    #[tokio::test]
    async fn remote_toolset_from_config() {
        let ctx = Context::background();
        let env_concrete = Arc::new(MutableEnv::new(&[
            ("URL", "https://example.com/mcp"),
            ("TOKEN", "initial"),
        ]));
        let env: Arc<dyn Provider> = env_concrete.clone();
        let cfg = latest::Toolset {
            name: "demo".into(),
            remote: latest::Remote {
                url: "${env.URL}".into(),
                transport_type: "streamable".into(),
                headers: BTreeMap::from([("X-Token".to_string(), "${env.TOKEN}".to_string())]),
                oauth: Some(latest::RemoteOAuthConfig {
                    client_id: "demo".into(),
                    ..Default::default()
                }),
                standalone_sse: true,
            },
            allow_private_ips: Some(true),
            lifecycle: Some(latest::LifecycleConfig {
                call_timeout: latest::Duration::from_secs(60),
                ..Default::default()
            }),
            ..Default::default()
        };

        // Go injects the token store through the context (remote_test.go:848).
        let store: Arc<dyn OAuthTokenStore> = new_in_memory_token_store();
        let ctx = with_oauth_token_store(&ctx, Some(store.clone()));

        let ts = remote_tool_set_from_config(&ctx, &cfg, env).await;
        assert!(!ts.is_started());
        assert_eq!(
            ts.call_timeout(),
            Duration::from_secs(60),
            "call_timeout must come from the lifecycle config"
        );

        let client = ts
            .client()
            .as_any()
            .downcast_ref::<RemoteMcpClient>()
            .unwrap();
        // Go asserts tokenStore + oauthConfig identity here; the ctx-store
        // seam closes the tokenStore half now, oauthConfig lands with the
        // RemoteMcpClient ↔ OAuthTransport wiring (wave-1b-4).
        assert!(
            Arc::ptr_eq(&client.token_store(), &store),
            "the context token store must be the client's store"
        );
        assert!(
            client.standalone_sse(),
            "standalone_sse must be forwarded to the client"
        );
        assert!(
            client.allow_private_ips(),
            "allow_private_ips must be forwarded to the client"
        );

        // The URL expanded once at construction and identifies the connection.
        env_concrete.set("TOKEN", "rotated");
        assert_eq!(client.session().server_address(), "example.com");
        // Header placeholders re-expand against the rotated env value.
        let headers = client.expand_headers(&ctx).await;
        assert_eq!(headers["X-Token"], "rotated");
    }
}
