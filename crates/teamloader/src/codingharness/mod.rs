//! Port of docker-agent `pkg/codingharness` (`provider.go`, `register.go`,
//! `claudecli.go` `Complete`) plus the `github.com/rumpl/harness` drivers it
//! wraps ([`base`], [`claudecode`], [`codex`], [`pi`], [`commandcode`],
//! [`opencode`], [`antigravity`]).
//!
//! [`factory`] is the runtime driver for `harness:` agents; register it
//! with `ruagent_runtime::runtime::harness::register_harness` (done by
//! [`crate::defaults::opts`]).
//!
//! Deviations:
//! - The Claude Code CLI probe and `RunClaudeLogin` live in
//!   `ruagent-cli` (`cmd::root::{doctor, setup}`), their only callers.

pub mod antigravity;
pub mod base;
pub mod claudecode;
pub mod claudepermissions;
pub mod claudequestions;
pub mod codex;
pub mod commandcode;
pub mod opencode;
pub mod pi;

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::HarnessConfig;
use ruagent_core::elicitation::ElicitationHandler;
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::harness::{
    EffortCapabilities, HarnessFactory, HarnessHandler, HarnessProvider,
};
use serde::Deserialize;
use serde_json::Value;

use base::CliProvider;

pub const TYPE_CLAUDE_CODE: &str = "claude-code";
pub const TYPE_CODEX: &str = "codex";
pub const TYPE_PI: &str = "pi";
pub const TYPE_OPEN_CODE: &str = "opencode";
pub const TYPE_COMMAND_CODE: &str = "command-code";
pub const TYPE_ANTIGRAVITY: &str = "antigravity";

/// Go `claudeCompleteModel`: the small, fast model Claude Code uses for its
/// own background tasks.
const CLAUDE_COMPLETE_MODEL: &str = "haiku";

fn other(msg: impl Into<String>) -> Error {
    Error::Other(anyhow::anyhow!(msg.into()))
}

/// Go `NewProvider`.
pub fn new_provider(cfg: Option<&HarnessConfig>) -> Result<Arc<dyn CliProvider>> {
    let Some(cfg) = cfg else {
        return Err(other("harness config is nil"));
    };
    Ok(match cfg.r#type.as_str() {
        TYPE_CLAUDE_CODE => Arc::new(claudecode::Provider::new(&cfg.model, &cfg.effort)),
        TYPE_CODEX => Arc::new(codex::Provider::new(&cfg.model, &cfg.effort)),
        TYPE_PI => Arc::new(pi::Provider::new(&cfg.model, &cfg.effort)),
        TYPE_COMMAND_CODE => Arc::new(commandcode::Provider::new(&cfg.model, &cfg.effort)),
        TYPE_OPEN_CODE => Arc::new(opencode::Provider::new(
            &cfg.model,
            &cfg.agent,
            cfg.thinking,
        )),
        TYPE_ANTIGRAVITY => Arc::new(antigravity::Provider::new(&cfg.model, &cfg.effort)),
        other_type => return Err(other(format!("unsupported harness type {other_type:?}"))),
    })
}

/// Go `Factory`: builds the runtime driver for a `harness:` configuration.
pub fn factory() -> HarnessFactory {
    Arc::new(|cfg: &HarnessConfig| {
        let cli = new_provider(Some(cfg))?;
        let base = Provider { cli };
        Ok(if cfg.r#type == TYPE_CLAUDE_CODE {
            Arc::new(ClaudeCodeProvider { base, elicit: None }) as Arc<dyn HarnessProvider>
        } else {
            Arc::new(base) as Arc<dyn HarnessProvider>
        })
    })
}

/// Go `provider`: adapts a CLI driver to the runtime's harness contract.
#[derive(Clone)]
struct Provider {
    cli: Arc<dyn CliProvider>,
}

#[async_trait]
impl HarnessProvider for Provider {
    fn name(&self) -> String {
        self.cli.name().to_string()
    }

    async fn run(&self, ctx: &Context, prompt: &str, handle: HarnessHandler<'_>) -> Result<()> {
        base::run(ctx, self.cli.as_ref(), prompt, handle).await
    }

    async fn resume(
        &self,
        ctx: &Context,
        session_id: &str,
        prompt: &str,
        handle: HarnessHandler<'_>,
    ) -> Result<()> {
        base::resume(ctx, self.cli.as_ref(), session_id, prompt, handle).await
    }

    /// Go `provider.SupportedEffortLevels`; discovering drivers read the
    /// runtime's non-blocking flag from `ctx`.
    async fn supported_effort_levels(&self, ctx: &Context) -> Option<Result<EffortCapabilities>> {
        let caps = match self.cli.effort_discovery() {
            Some(d) => match d.effort_capabilities(ctx).await {
                Ok(caps) => caps,
                Err(e) => return Some(Err(e)),
            },
            None => self.cli.effort_capabilities().unwrap_or_default(),
        };
        Some(Ok(EffortCapabilities {
            levels: caps
                .levels
                .iter()
                .filter_map(|l| ruagent_support::effort::parse(l))
                .collect(),
            current: ruagent_support::effort::parse(&caps.current),
        }))
    }
}

/// Go `claudeCodeProvider`: also answers one-shot prompts (session titles)
/// and, with an elicitation handler, puts Claude Code's questions and plan
/// approvals to the user.
#[derive(Clone)]
struct ClaudeCodeProvider {
    base: Provider,
    elicit: Option<ElicitationHandler>,
}

impl ClaudeCodeProvider {
    /// Go `withPermissionPrompts`: when the server cannot start the turn
    /// still runs, and Claude Code asks in plain text.
    async fn with_permission_prompts(
        &self,
        ctx: &Context,
        session_id: Option<&str>,
        prompt: &str,
        handle: HarnessHandler<'_>,
    ) -> Result<()> {
        let cli = self.base.cli.as_ref();
        let server = match &self.elicit {
            Some(elicit) => match claudepermissions::start(ctx, elicit.clone()).await {
                Ok(s) => Some(s),
                Err(e) => {
                    tracing::warn!(error = %e, "Claude Code questions will be asked in plain text: the permission prompt server did not start");
                    None
                }
            },
            None => None,
        };
        let wrapped;
        let cli: &dyn CliProvider = match &server {
            Some(s) => {
                wrapped = claudepermissions::WithPermissionFlags {
                    inner: cli,
                    flags: &s.flags,
                };
                &wrapped
            }
            None => cli,
        };
        let res = match session_id {
            Some(id) => base::resume(ctx, cli, id, prompt, handle).await,
            None => base::run(ctx, cli, prompt, handle).await,
        };
        drop(server);
        res
    }
}

#[async_trait]
impl HarnessProvider for ClaudeCodeProvider {
    fn name(&self) -> String {
        self.base.name()
    }

    async fn run(&self, ctx: &Context, prompt: &str, handle: HarnessHandler<'_>) -> Result<()> {
        self.with_permission_prompts(ctx, None, prompt, handle)
            .await
    }

    async fn resume(
        &self,
        ctx: &Context,
        session_id: &str,
        prompt: &str,
        handle: HarnessHandler<'_>,
    ) -> Result<()> {
        self.with_permission_prompts(ctx, Some(session_id), prompt, handle)
            .await
    }

    async fn complete(
        &self,
        ctx: &Context,
        system_prompt: &str,
        prompt: &str,
    ) -> Option<Result<String>> {
        Some(claude_complete(ctx, system_prompt, prompt).await)
    }

    async fn supported_effort_levels(&self, ctx: &Context) -> Option<Result<EffortCapabilities>> {
        self.base.supported_effort_levels(ctx).await
    }

    /// Go `WithElicitation`.
    fn with_elicitation(&self, elicit: ElicitationHandler) -> Option<Arc<dyn HarnessProvider>> {
        Some(Arc::new(Self {
            base: self.base.clone(),
            elicit: Some(elicit),
        }))
    }
}

/// Go `claudeCodeProvider.Complete`: answers with the CLI's fast model,
/// without tools, MCP servers or a saved session. Errors never carry output.
pub async fn claude_complete(ctx: &Context, system_prompt: &str, prompt: &str) -> Result<String> {
    use tokio::io::AsyncWriteExt;

    let mut child = tokio::process::Command::new("claude")
        .args(claude_complete_args(system_prompt))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| other(format!("`claude --print` failed: {e}")))?;
    // Through stdin, a long or dash-led prompt is never parsed as arguments.
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = prompt.to_string();
        tokio::spawn(async move {
            let _ = stdin.write_all(prompt.as_bytes()).await;
        });
    }
    let output = tokio::select! {
        out = child.wait_with_output() => out,
        // Dropping the child kills it (Go: `WaitDelay` bounds the wait).
        _ = ctx.cancelled() => return Err(Error::Cancelled),
    }
    .map_err(|e| other(format!("`claude --print` failed: {e}")))?;
    if !output.status.success() {
        return Err(other(format!("`claude --print` failed: {}", output.status)));
    }
    let Some(result) = claude_final_result(&output.stdout) else {
        return Err(other("`claude --print` returned unexpected output"));
    };
    if result.is_error {
        return Err(other("`claude --print` reported an error"));
    }
    Ok(result.result)
}

/// Go `claudeResult`.
#[derive(Debug, Default, Deserialize, PartialEq)]
pub struct ClaudeResult {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub result: String,
}

/// Go `claudeFinalResult`: the run's last result message. With verbose mode
/// on in the user's config the CLI prints every message as an array, and
/// system notices can follow the result.
pub fn claude_final_result(out: &[u8]) -> Option<ClaudeResult> {
    let messages: Vec<Value> = match serde_json::from_slice::<Vec<Value>>(out) {
        Ok(list) => list,
        Err(_) => vec![serde_json::from_slice::<Value>(out).ok()?],
    };
    messages
        .into_iter()
        .rev()
        .filter_map(|m| serde_json::from_value::<ClaudeResult>(m).ok())
        .find(|r| r.kind == "result")
}

/// Go `claudeCompleteArgs`.
pub fn claude_complete_args(system_prompt: &str) -> Vec<String> {
    [
        "--print",
        "--model",
        CLAUDE_COMPLETE_MODEL,
        "--system-prompt",
        system_prompt,
        // An empty list disables every built-in tool.
        "--tools",
        "",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--output-format",
        "json",
    ]
    .map(String::from)
    .to_vec()
}
