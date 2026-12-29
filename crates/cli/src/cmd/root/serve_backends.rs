//! The execution half of `cmd/root/agui.go`, `ahp.go` and `chat.go`: past
//! flag validation, bind the listener, print the endpoints and run the
//! ruagent-serve server until the root context is cancelled.
//!
//! Deviation: Go accepts `unix://` listeners for these servers; the serve
//! crate's servers take a TCP listener only, so `unix://` is refused.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_configload::config::source::DynSource;
use ruagent_configload::config::RuntimeConfig as LoaderRuntimeConfig;
use ruagent_core::Context;
use ruagent_runtime::session::store::SqliteSessionStore;
use ruagent_runtime::session::SafetyPolicy;
use ruagent_serve::mcp::serveteam::{self, LoadedTeam, TeamLoader};
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::LoadOptions;
use ruagent_teamloader::servesafety::Resolved;

use super::flags::{session_db_path, RuntimeConfig};
use super::run_exec::loader_runtime_config;
use super::serve::{AgUiCmd, AhpCmd, ChatCmd};
use crate::error::{CliError, Result};

/// Go `loaderdefaults.Opts()`.
pub(super) fn default_load_options() -> LoadOptions {
    LoadOptions::new()
        .with_provider_registry(Some(
            ruagent_model::provider::providers::new_default_registry(),
        ))
        .with_config_versions(Some(ruagent_config::legacy::register))
        .with_toolset_registry(ruagent_teamloader::toolsets::new_default_toolset_registry())
        .with_deferred_tools(ruagent_teamloader::loader::default_deferred_factory())
}

/// Go `teamloader.Load(ctx, src, cfg, loaderdefaults.Opts()...)` behind the
/// serve-side seam. The loader future is not `Send`, so it runs on its own
/// thread (same bridge as `mcp::ServeTeamLoader`).
pub(super) struct DefaultsTeamLoader;

#[async_trait]
impl TeamLoader for DefaultsTeamLoader {
    async fn load(
        &self,
        ctx: &Context,
        source: DynSource,
        cfg: &LoaderRuntimeConfig,
    ) -> std::result::Result<LoadedTeam, String> {
        let ctx = ctx.clone();
        let cfg = cfg.clone_config();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = tx.send(Err(format!("building loader runtime: {e}")));
                    return;
                }
            };
            let mut opts = default_load_options();
            if !cfg.working_dir.is_empty() {
                opts = opts.with_working_dir(cfg.working_dir.clone());
            }
            let result = rt
                .block_on(load_with_config(&ctx, &source, &cfg, opts))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
        });
        let result = rx
            .await
            .map_err(|e| format!("loader thread dropped: {e}"))??;
        let team = result
            .team
            .ok_or_else(|| "team loader returned no team".to_string())?;
        let runtime_safety = team.runtime_safety().0.clone();
        let mut agent_safety = BTreeMap::new();
        for name in team.agent_names() {
            if let Ok(agent) = team.agent(&name) {
                agent_safety.insert(name, agent.safety().0);
            }
        }
        Ok(LoadedTeam::new(team, runtime_safety, agent_safety))
    }
}

/// Go `newListener` for the TCP-only serve backends.
async fn listen_tcp(addr: &str) -> Result<tokio::net::TcpListener> {
    if addr.starts_with("unix://") {
        return Err(CliError::usage(format!(
            "{addr}: unix sockets are not supported by this server; use host:port"
        )));
    }
    match ruagent_server::listen::listen(&Context::background(), addr)
        .await
        .map_err(|e| CliError::Runtime(format!("failed to listen on {addr}: {e}")))?
    {
        ruagent_server::listen::Listener::Tcp(ln) => Ok(ln),
        #[cfg(unix)]
        ruagent_server::listen::Listener::Unix(_) => Err(CliError::usage(format!(
            "{addr}: unix sockets are not supported by this server"
        ))),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?)
}

/// Go prints through the command's stdout printer from inside the load;
/// the callbacks must be `Send`, so they write to the process stdout.
fn stdout_line(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}");
}

/// Go `reportAGUISafety`: the resolved policy plus the warnings that apply
/// to it.
pub fn agui_safety_report(
    resolved: Resolved,
    tool_approval: bool,
    shared_state: bool,
) -> Vec<String> {
    let mut lines = vec![format!(
        "Tool safety policy: {} (source: {})",
        resolved.policy.as_str(),
        resolved.source.as_str()
    )];
    if tool_approval {
        match resolved.policy {
            SafetyPolicy::Restricted => lines.push("Warning: --tool-approval has no effect with the restricted safety policy: calls that need approval are denied, not interrupted. Use --safety balanced or strict.".into()),
            SafetyPolicy::Autonomous => lines.push("Warning: --tool-approval has no effect with the autonomous safety policy: every call runs without approval. Use --safety balanced or strict.".into()),
            _ => {}
        }
    }
    if shared_state && !tool_approval && resolved.policy == SafetyPolicy::Strict {
        lines.push("Warning: --shared-state has no effect with the strict safety policy without --tool-approval: every state change asks for approval, and is denied. Add --tool-approval, or use --safety balanced.".into());
    }
    lines
}

/// Go `runAGUICommand` past validation (agui.Run).
pub fn run_agui(ctx: &Context, out: &mut dyn Write, c: &AgUiCmd, rc: &RuntimeConfig) -> Result<()> {
    let cfg = loader_runtime_config(rc)?;
    runtime()?.block_on(async {
        let listener = listen_tcp(&c.listen).await?;
        let addr = listener.local_addr()?;
        writeln!(out, "Listening on {addr}")?;
        writeln!(
            out,
            "AG-UI endpoint: http://{addr}{}",
            ruagent_serve::agui::server::PATH
        )?;
        let (tool_approval, shared_state) = (c.tool_approval, c.shared_state);
        let report = move |r: Resolved| {
            for line in agui_safety_report(r, tool_approval, shared_state) {
                stdout_line(&line);
            }
        };
        let mut loaded = serveteam::load(
            ctx,
            &c.agent_file,
            &c.agent,
            &cfg,
            &c.safety,
            Some(&report),
            &DefaultsTeamLoader,
        )
        .await
        .map_err(CliError::Runtime)?;
        let result = serve_agui(ctx, &loaded, c, &cfg, listener).await;
        loaded.stop(ctx);
        result
    })
}

async fn serve_agui(
    ctx: &Context,
    loaded: &serveteam::Loaded,
    c: &AgUiCmd,
    cfg: &LoaderRuntimeConfig,
    listener: tokio::net::TcpListener,
) -> Result<()> {
    use ruagent_serve::agui::server::{RunOptions, Server, SessionPolicy};
    let db = session_db_path(&c.session_db);
    let db = crate::compat::path::expand_home_dir(&db.to_string_lossy())
        .map_err(|e| CliError::Runtime(format!("failed to expand session db path: {e}")))?;
    let store = Arc::new(
        SqliteSessionStore::open(&db)
            .map_err(|e| CliError::Runtime(format!("failed to open session store: {e}")))?,
    );
    let working_dir =
        ruagent_runtime::session::working_dir::capture_local_working_dir(&cfg.working_dir)
            .map_err(|e| CliError::Runtime(e.to_string()))?;
    let server = Server::new(
        (*loaded.team).clone(),
        &loaded.agent_name,
        store,
        working_dir,
    )
    .map_err(CliError::Runtime)?
    .with_session_policy(SessionPolicy {
        safety: loaded.safety.policy,
        tool_approval: c.tool_approval,
    });
    Arc::new(server)
        .serve(
            ctx,
            listener,
            RunOptions {
                auth_token: c.auth_token.clone(),
                cors_origin: c.cors_origin.clone(),
                tool_approval: c.tool_approval,
                elicitation: c.elicitation,
                max_request_bytes: c.max_request_size,
                shared_state: c.shared_state,
            },
        )
        .await
        .map_err(CliError::Io)
}

/// Go `runAHPCommand` past validation (ahphost.Run).
pub fn run_ahp(ctx: &Context, out: &mut dyn Write, c: &AhpCmd, rc: &RuntimeConfig) -> Result<()> {
    let cfg = loader_runtime_config(rc)?;
    runtime()?.block_on(async {
        let listener = listen_tcp(&c.listen).await?;
        let addr = listener.local_addr()?;
        writeln!(out, "Listening on {addr}")?;
        writeln!(out, "AHP endpoint: ws://{addr}")?;
        let options = ruagent_serve::ahphost::server::Options {
            agent_name: c.agent.clone(),
            run_config: Some(Arc::new(cfg)),
            cli_safety: SafetyPolicy::parse(&c.safety),
            on_safety_policy: Some(Arc::new(|agent: &str, r: Resolved| {
                stdout_line(&format!(
                    "Tool safety policy of {agent}: {} (source: {})",
                    r.policy.as_str(),
                    r.source.as_str()
                ));
            })),
            auth_token: c.auth_token.clone(),
            load_opts: default_load_options(),
        };
        ruagent_serve::ahphost::server::run(ctx, &c.agent_file, options, listener)
            .await
            .map_err(|e| CliError::Runtime(format!("{e:#}")))
    })
}

/// Go `runChatCommand` past validation (chatserver.Run).
pub fn run_chat(ctx: &Context, out: &mut dyn Write, c: &ChatCmd, rc: &RuntimeConfig) -> Result<()> {
    let cfg = loader_runtime_config(rc)?;
    let api_key = if c.api_key_env.is_empty() {
        c.api_key.clone()
    } else {
        std::env::var(&c.api_key_env).unwrap_or_default()
    };
    runtime()?.block_on(async {
        let listener = listen_tcp(&c.listen).await?;
        let addr = listener.local_addr()?;
        writeln!(out, "Listening on {addr}")?;
        writeln!(
            out,
            "OpenAI-compatible chat completions endpoint: http://{addr}/v1/chat/completions"
        )?;
        let opts = ruagent_serve::chatserver::server::Options {
            agent_name: c.agent.clone(),
            cli_safety: c.safety.clone(),
            cors_origin: c.cors_origin.clone(),
            api_key,
            max_request_bytes: 0,
            request_timeout: c.request_timeout,
            conversations_max_sessions: c.conversations_max,
            conversation_ttl: c.conversation_ttl,
            max_idle_runtimes: c.max_idle_runtimes,
        };
        let report = |r: Resolved| {
            stdout_line(&format!(
                "Tool safety policy: {} (source: {})",
                r.policy.as_str(),
                r.source.as_str()
            ));
        };
        ruagent_serve::chatserver::run::run_with_loader(
            ctx,
            &c.agent_file,
            &opts,
            &cfg,
            &DefaultsTeamLoader,
            Some(&report),
            listener,
        )
        .await
        .map_err(|e| CliError::Runtime(e.to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_teamloader::servesafety::Source;

    /// Go agui_test `TestAGUIWarnsWhenToolApprovalHasNoEffect` /
    /// `_SharedStateHasNoEffect`: the warnings follow the resolved policy.
    #[test]
    fn agui_safety_report_rows() {
        let r = |policy| Resolved {
            policy,
            source: Source::Cli,
        };
        let lines = agui_safety_report(r(SafetyPolicy::Restricted), true, false);
        assert_eq!(
            lines[0],
            "Tool safety policy: restricted (source: command line)"
        );
        assert!(lines[1].contains("restricted safety policy"));
        assert!(
            agui_safety_report(r(SafetyPolicy::Autonomous), true, false)[1].contains("autonomous")
        );
        assert_eq!(
            agui_safety_report(r(SafetyPolicy::Balanced), true, true).len(),
            1
        );
        assert!(agui_safety_report(r(SafetyPolicy::Strict), false, true)[1]
            .contains("--shared-state has no effect"));
    }

    #[test]
    fn unix_listeners_are_refused() {
        let rt = runtime().unwrap();
        let err = rt.block_on(listen_tcp("unix:///tmp/x.sock")).unwrap_err();
        assert!(err.to_string().contains("unix sockets are not supported"));
    }

    /// End to end: `serve chat` loads a real agent file, serves `/v1/models`
    /// and stops when the root context is cancelled.
    #[test]
    fn chat_serves_models_until_cancelled() {
        let dir = tempfile::TempDir::new().unwrap();
        let agent = dir.path().join("agent.yaml");
        std::fs::write(
            &agent,
            "agents:\n  root:\n    model: openai/gpt-4o\n    instruction: hi\n",
        )
        .unwrap();
        let rc = RuntimeConfig {
            working_dir: dir.path().to_string_lossy().into_owned(),
            env_provider_for_tests: Some(Arc::new(
                crate::compat::environment::MapEnvProvider::new(
                    [("OPENAI_API_KEY".to_string(), "k".to_string())].into(),
                ),
            )),
            ..Default::default()
        };
        let mut cfg = loader_runtime_config(&rc).unwrap();
        cfg.env_provider_override = Some(Arc::new(super::super::debug_oauth::EnvBridge(
            rc.env_provider().unwrap(),
        )));
        let ctx = Context::background();
        let rt = runtime().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let opts = ruagent_serve::chatserver::server::Options::default();
            let agent_file = agent.to_string_lossy().into_owned();
            let server = ruagent_serve::chatserver::run::run_with_loader(
                &ctx,
                &agent_file,
                &opts,
                &cfg,
                &DefaultsTeamLoader,
                None,
                listener,
            );
            let client = async {
                let mut body = String::new();
                for _ in 0..100 {
                    if let Ok(mut s) = tokio::net::TcpStream::connect(addr).await {
                        use tokio::io::{AsyncReadExt, AsyncWriteExt};
                        s.write_all(
                            b"GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
                        )
                        .await
                        .unwrap();
                        let _ = s.read_to_string(&mut body).await;
                        if body.contains("root") {
                            break;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                ctx.cancel.cancel();
                body
            };
            let (res, body) = tokio::join!(server, client);
            assert!(body.contains("200 OK") && body.contains("root"), "{body}");
            res.unwrap();
        });
    }
}
