//! Port of `CreateToolSet` / `createToolSet` / `remoteToolsetFromConfig`
//! from `pkg/tools/mcp/mcp.go` (registered as `creator.go`).
//!
//! Deviations: `ensureCommand` / `prependBinDirToEnv` (toolinstall
//! auto-install) are not wired, so the command runs as configured; the
//! experimental events/skills/tasks toggles are not ported.

use std::sync::Arc;

use ruagent_config::latest;
use ruagent_core::tools::ToolSet;
use ruagent_core::Context;
use ruagent_platform::environment::{self, EnvListProvider, MultiProvider, Provider};
use ruagent_tools::lifecycle::policy_from_config;
use ruagent_tools::workingdir;

use crate::gateway::{parse_server_ref, GatewayToolset, ServerSpecResolver};
use crate::remote::expand_env_placeholders;
use crate::toolset::{merge_child_env, Toolset};

/// What `CreateToolSet` reads from Go's `config.RuntimeConfig`.
pub struct CreateOpts {
    pub working_dir: String,
    pub env: Arc<dyn Provider>,
    /// `docker:` ref lookup; `None` makes `ref` toolsets an error.
    pub gateway: Option<Arc<dyn ServerSpecResolver>>,
}

/// Go `CreateToolSet`.
pub async fn create_tool_set(
    ctx: &Context,
    toolset: &latest::Toolset,
    opts: &CreateOpts,
) -> Result<Arc<dyn ToolSet>, String> {
    let cwd = workingdir::resolve(&toolset.working_dir, &opts.working_dir);
    if !toolset.working_dir.is_empty() && toolset.r#ref.is_empty() {
        workingdir::check_dir_exists(&cwd, "mcp")?;
    }
    let policy = Some(policy_from_config(&toolset.name, toolset.lifecycle.as_ref()));
    let allow_private_ips = toolset.allow_private_ips == Some(true);

    if !toolset.r#ref.is_empty() {
        let server = parse_server_ref(&toolset.r#ref);
        let resolver = opts
            .gateway
            .as_ref()
            .ok_or_else(|| format!("fetching MCP server spec for {server:?}: MCP catalog is not available"))?;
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
        let provider: Arc<dyn Provider> = Arc::new(MultiProvider::new(vec![Arc::new(EnvListProvider::new(env)), opts.env.clone()]));
        let gt = GatewayToolset::new(&toolset.name, server, spec.secrets, &toolset.config, provider, &cwd, policy)?;
        return Ok(gt);
    }

    if !toolset.command.is_empty() {
        let env = merge_child_env(expand_env(ctx, toolset, opts.env.as_ref()).await?);
        let ts: Arc<dyn ToolSet> = Toolset::new_command(&toolset.name, &toolset.command, toolset.args.clone(), env, &cwd, policy);
        return Ok(ts);
    }

    if !toolset.remote.url.is_empty() {
        return Ok(remote_tool_set_from_config(ctx, toolset, opts.env.clone()).await);
    }

    Err("mcp toolset requires either ref, command, or remote configuration".into())
}

async fn expand_env(ctx: &Context, toolset: &latest::Toolset, env: &dyn Provider) -> Result<Vec<String>, String> {
    environment::expand_all(ctx, &environment::to_values(&toolset.env), env)
        .await
        .map_err(|e| format!("failed to expand the tool's environment variables: {e}"))
}

/// Go `NewRemoteToolsetFromConfig`: the URL is expanded once (it identifies
/// the connection); header placeholders are expanded per connect.
pub async fn remote_tool_set_from_config(ctx: &Context, toolset: &latest::Toolset, env: Arc<dyn Provider>) -> Arc<dyn ToolSet> {
    let url = expand_env_placeholders(ctx, &toolset.remote.url, env.as_ref()).await;
    let ts = Toolset::new_remote(
        &toolset.name,
        &url,
        &toolset.remote.transport_type,
        toolset.remote.headers.clone(),
        toolset.allow_private_ips == Some(true),
        Some(env),
        Some(policy_from_config(&toolset.name, toolset.lifecycle.as_ref())),
    );
    ts.set_standalone_sse(toolset.remote.standalone_sse);
    ts
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ruagent_platform::environment::MapEnvProvider;
    use ruagent_tools::capabilities::{Describer, Kinder};

    use crate::gateway::{RemoteSpec, ServerSpec};

    fn opts(wd: &str, gateway: Option<Arc<dyn ServerSpecResolver>>) -> CreateOpts {
        CreateOpts {
            working_dir: wd.into(),
            env: Arc::new(MapEnvProvider::new([("HOST", "example.com"), ("TOKEN", "t")])),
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
                return Err(ruagent_core::Error::Other(anyhow::anyhow!("not in catalog")));
            }
            Ok(self.0.clone())
        }
    }

    #[tokio::test]
    async fn command_toolset() {
        let ctx = Context::background();
        let t = latest::Toolset { command: "python".into(), args: vec!["-m".into(), "srv".into()], ..Default::default() };
        let ts = create_tool_set(&ctx, &t, &opts("", None)).await.unwrap();
        assert_eq!(describe(&ts), "mcp(stdio cmd=python args_len=2)");
        let k = ruagent_tools::graph::as_::<dyn Kinder>(&ts).unwrap();
        assert_eq!(k.kind(), "MCP");
    }

    #[tokio::test]
    async fn remote_toolset_expands_url_and_sets_kind() {
        let ctx = Context::background();
        let mut t = latest::Toolset { name: "r".into(), ..Default::default() };
        t.remote.url = "https://${env.HOST}/mcp".into();
        t.remote.transport_type = "streamable".into();
        let ts = create_tool_set(&ctx, &t, &opts("", None)).await.unwrap();
        assert_eq!(describe(&ts), "mcp(remote host=example.com transport=streamable)");
        assert_eq!(ruagent_tools::graph::as_::<dyn Kinder>(&ts).unwrap().kind(), "Remote MCP");
    }

    #[tokio::test]
    async fn missing_configuration_and_working_dir_errors() {
        let ctx = Context::background();
        let e = err(create_tool_set(&ctx, &latest::Toolset::default(), &opts("", None)).await);
        assert_eq!(e, "mcp toolset requires either ref, command, or remote configuration");
        let t = latest::Toolset { command: "x".into(), working_dir: "/definitely/not/here".into(), ..Default::default() };
        assert!(err(create_tool_set(&ctx, &t, &opts("", None)).await).contains("does not exist"));
        let mut t = latest::Toolset { command: "x".into(), ..Default::default() };
        t.env.insert("A".into(), "${UNSET_RUAGENT_X}".into());
        assert!(err(create_tool_set(&ctx, &t, &opts("", None)).await).starts_with("failed to expand the tool's environment variables"));
    }

    #[tokio::test]
    async fn ref_toolsets_through_the_catalog_seam() {
        let ctx = Context::background();
        let t = latest::Toolset { r#ref: "docker:github-official".into(), ..Default::default() };
        assert!(err(create_tool_set(&ctx, &t, &opts("", None)).await).contains("catalog is not available"));

        let local: Arc<dyn ServerSpecResolver> = Arc::new(Catalog(ServerSpec::default()));
        let ts = create_tool_set(&ctx, &t, &opts("", Some(local.clone()))).await.unwrap();
        assert_eq!(ruagent_tools::graph::as_::<dyn Describer>(&ts).unwrap().describe(), "mcp(ref=github-official)");
        let bad = latest::Toolset { r#ref: "docker:missing".into(), ..Default::default() };
        assert!(err(create_tool_set(&ctx, &bad, &opts("", Some(local.clone()))).await).contains("not in catalog"));
        let private = latest::Toolset { r#ref: "docker:x".into(), allow_private_ips: Some(true), ..Default::default() };
        assert!(err(create_tool_set(&ctx, &private, &opts("", Some(local))).await).contains("allow_private_ips is only supported"));

        let remote: Arc<dyn ServerSpecResolver> = Arc::new(Catalog(ServerSpec {
            kind: "remote".into(),
            remote: RemoteSpec { url: "https://api.example.com/mcp".into(), transport_type: "streamable".into() },
            secrets: vec![],
        }));
        let ts = create_tool_set(&ctx, &t, &opts("", Some(remote.clone()))).await.unwrap();
        assert_eq!(describe(&ts), "mcp(remote host=api.example.com transport=streamable)");
        let with_wd = latest::Toolset { r#ref: "docker:x".into(), working_dir: "sub".into(), ..Default::default() };
        assert!(err(create_tool_set(&ctx, &with_wd, &opts("", Some(remote))).await).contains("working_dir is not supported"));
    }
}
