//! Port of `docker-agent/pkg/ahphost/agents` (`backend.go`, `teamchat.go`):
//! serves the agents of a team as the backend of an AHP host. Each agent is
//! an agent provider, each chat a conversation with it.
//!
//! Deviations:
//! - `loaderdefaults.Opts()` is a caller-supplied [`Options::load_opts`]:
//!   production callers must supply the provider registry and config-version
//!   registrar that their embedding supports.
//! - Model switching is deferred with `runtime::modelcatalog::Config` and the
//!   runtime provider registry. The loaded team still uses its concrete model
//!   providers, but [`TeamChat::set_model`] returns the runtime's unsupported
//!   error and no models.dev fallback store is installed.
//! - `WithForegroundElicitationOnly` is deferred with the runtime elicitation
//!   bridge and background agents. The Rust runtime currently has neither
//!   background-agent elicitation routing nor a working `resume_elicitation`.
//! - `WithTracer` is deferred because `ruagent-runtime` has no OpenTelemetry
//!   tracer dependency or runtime span plumbing.

mod teamchat;

pub use teamchat::TeamChat;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context as _, Result};
use async_trait::async_trait;
use ruagent_config::latest::ModelConfig;
use ruagent_configload::config::source::DynSource;
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::Context;
use ruagent_runtime::runtime::toolexec::ClientExecutedApproval;
use ruagent_runtime::runtime::{LocalRuntime, Runtime};
use ruagent_runtime::session::{SafetyPolicy, Session, SharedSession};
use ruagent_runtime::team::Team;
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::{LoadOptions, LoadResult};
use ruagent_teamloader::servesafety::{self, Resolved};

use super::chats;
use super::types::{AgentInfo, SessionModelInfo};

/// Learns the safety policy each agent's sessions get at most.
pub type OnSafety = Arc<dyn Fn(&str, Resolved) + Send + Sync>;

/// What [`Backend::new`] serves (`Options`).
#[derive(Clone, Default)]
pub struct Options {
    pub source: Option<DynSource>,
    pub run_config: Option<Arc<RuntimeConfig>>,
    /// Limits the backend to one agent of the team.
    pub agent_name: String,
    pub cli_safety: SafetyPolicy,
    /// If set, learns the safety policy each agent's sessions get at most.
    pub on_safety: Option<OnSafety>,
    /// Go `loaderdefaults.Opts()`; the working directory is added per load.
    pub load_opts: LoadOptions,
}

/// Serves the agents of a team (`Backend`). Each conversation loads a team
/// of its own, in its working directory, so its agents' models and toolsets
/// are its alone.
#[derive(Clone)]
pub struct Backend {
    source: DynSource,
    run_config: Arc<RuntimeConfig>,
    load_opts: LoadOptions,
    agents: Vec<AgentInfo>,
    safety: HashMap<String, Resolved>,
    // Serializes loads: a source's content and its encrypted config must
    // come from the same read.
    loading: Arc<tokio::sync::Mutex<()>>,
}

impl Backend {
    /// Describes the team's agents from a load in `working_dir` (`New`).
    pub async fn new(ctx: &Context, working_dir: &str, opts: Options) -> Result<Arc<Self>> {
        let source = opts
            .source
            .ok_or_else(|| anyhow!("failed to load agents: no agent source"))?;
        let mut b = Backend {
            source,
            run_config: opts.run_config.unwrap_or_default(),
            load_opts: opts.load_opts,
            agents: Vec::new(),
            safety: HashMap::new(),
            loading: Arc::new(tokio::sync::Mutex::new(())),
        };
        let loaded = b
            .load(ctx, working_dir)
            .await
            .map_err(|e| anyhow!("failed to load agents: {e:#}"))?;
        let t = team_of(&loaded)?;
        let result = b.describe(
            &t,
            &loaded,
            &opts.agent_name,
            &opts.cli_safety,
            opts.on_safety.as_ref(),
        );
        dispose_team(ctx, &t).await;
        result?;
        Ok(Arc::new(b))
    }

    fn describe(
        &mut self,
        t: &Team,
        loaded: &LoadResult,
        agent_name: &str,
        cli_safety: &SafetyPolicy,
        on_safety: Option<&OnSafety>,
    ) -> Result<()> {
        let mut names = t.agent_names();
        if !agent_name.is_empty() {
            let a = t.agent(agent_name)?;
            names = vec![a.name().to_string()];
        } else if let Ok(a) = t.default_agent() {
            // The default agent is the default provider: list it first.
            let first = a.name().to_string();
            names.retain(|n| *n != first);
            names.insert(0, first);
        }
        for name in names {
            let a = t.agent(&name)?;
            let resolved = servesafety::resolve(
                cli_safety.as_str(),
                a.safety().as_str(),
                t.runtime_safety().as_str(),
            )
            .map_err(|e| anyhow!("resolve serve safety policy of agent {name}: {e}"))?;
            if let Some(on_safety) = on_safety {
                on_safety(&name, resolved);
            }
            self.safety.insert(name.clone(), resolved);
            let mut info = agent_info(&name, a.description());
            info.models = configured_models(&name, &loaded.models);
            self.agents.push(info);
        }
        if self.agents.is_empty() {
            bail!("the team has no agents");
        }
        Ok(())
    }

    async fn load(&self, ctx: &Context, working_dir: &str) -> Result<LoadResult> {
        let _loading = self.loading.lock().await;
        let opts = self.load_opts.clone().with_working_dir(working_dir);
        let ctx = ctx.clone();
        let source = self.source.clone();
        let run_config = Arc::clone(&self.run_config);
        // `chats::Backend` futures are Send, while team loading currently
        // holds model-selector callbacks that are not Sync across an await.
        // Build and poll that future entirely on one blocking-pool thread.
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(load_with_config(&ctx, &source, &run_config, opts))
        })
        .await
        .map_err(|e| anyhow!("join agent loader: {e}"))?
    }

    /// Go `Agents`.
    pub fn agents(&self) -> Vec<AgentInfo> {
        self.agents.clone()
    }

    /// Go `DefaultProvider`.
    pub fn default_provider(&self) -> String {
        self.agents[0].provider.clone()
    }

    /// Go `Safety`: the policy the server allows at most for an agent's
    /// sessions (the zero policy for an unknown provider).
    pub fn safety(&self, provider: &str) -> SafetyPolicy {
        self.safety
            .get(provider)
            .map(|r| r.policy)
            .unwrap_or_default()
    }

    /// Go `NewChat`.
    pub async fn new_chat(
        &self,
        ctx: &Context,
        provider: &str,
        working_dir: &str,
    ) -> Result<TeamChat> {
        let loaded = self
            .load(ctx, working_dir)
            .await
            .map_err(|e| anyhow!("load agents: {e:#}"))?;
        let t = team_of(&loaded)?;
        let a = match t.agent(provider) {
            Ok(a) => a,
            Err(e) => {
                dispose_team(ctx, &t).await;
                return Err(e.into());
            }
        };
        let sess = Session::new()
            .with_max_iterations(a.max_iterations())
            .with_max_consecutive_tool_calls(a.max_consecutive_tool_calls())
            .with_max_old_tool_call_tokens(a.max_old_tool_call_tokens())
            .with_max_tool_result_tokens(a.max_tool_result_tokens())
            .with_safety_policy(self.safety(provider))
            .with_working_dir(working_dir);
        self.chat_on(ctx, loaded, t, provider, working_dir, sess)
    }

    /// Starts a conversation, on a team of its own, with a copy of a
    /// history (`branch`).
    async fn branch(
        &self,
        ctx: &Context,
        provider: &str,
        working_dir: &str,
        sess: Session,
    ) -> Result<TeamChat> {
        let loaded = self
            .load(ctx, working_dir)
            .await
            .map_err(|e| anyhow!("load agents: {e:#}"))?;
        let t = team_of(&loaded)?;
        self.chat_on(ctx, loaded, t, provider, working_dir, sess)
    }

    /// Starts an agent runtime on a conversation history (`chatOn`). The
    /// conversation owns the loaded team, and stops it when it closes.
    fn chat_on(
        &self,
        ctx: &Context,
        loaded: LoadResult,
        t: Arc<Team>,
        provider: &str,
        working_dir: &str,
        mut sess: Session,
    ) -> Result<TeamChat> {
        let mut builder = LocalRuntime::builder((*t).clone())
            .with_current_agent(provider)
            .with_working_dir(working_dir)
            // The AHP client runs these tools and asks its own user.
            .with_tool_approval(Arc::new(ClientExecutedApproval))
            .with_named_budgets(loaded.budgets, loaded.agent_budgets);
        if let Some(budget) = loaded.budget {
            builder = builder.with_budget(budget);
        }
        let rt: Arc<dyn Runtime> = match builder.build() {
            Ok(rt) => Arc::new(rt),
            Err(e) => {
                spawn_dispose(ctx, t);
                return Err(anyhow!("create runtime: {e}"));
            }
        };
        // Not carried over by a branch: set on every history.
        sess.non_interactive = true;
        // Calls the policy asks about wait for chat/toolCallConfirmed.
        sess.tool_approval = true;
        let sess: SharedSession = Arc::new(std::sync::RwLock::new(sess));
        Ok(TeamChat::new(
            self.clone(),
            t,
            provider.to_string(),
            working_dir.to_string(),
            rt,
            sess,
        ))
    }
}

#[async_trait]
impl chats::Backend for Backend {
    fn agents(&self) -> Vec<AgentInfo> {
        Backend::agents(self)
    }

    fn default_provider(&self) -> String {
        Backend::default_provider(self)
    }

    fn safety(&self, provider: &str) -> SafetyPolicy {
        Backend::safety(self, provider)
    }

    async fn new_chat(
        &self,
        ctx: &Context,
        provider: &str,
        working_dir: &str,
    ) -> Result<Arc<dyn chats::Conversation>> {
        Ok(Arc::new(
            Backend::new_chat(self, ctx, provider, working_dir).await?,
        ))
    }
}

fn team_of(loaded: &LoadResult) -> Result<Arc<Team>> {
    loaded
        .team
        .clone()
        .context("agent source produced no team")
}

/// Releases a team's tool sets for good (`disposeTeam`), even once the
/// caller is cancelled: each conversation loads a team of its own.
async fn dispose_team(ctx: &Context, t: &Team) {
    if let Err(e) = t.dispose(&ctx.without_cancel()).await {
        tracing::warn!(error = %e, "Failed to dispose of an AHP conversation's tool sets");
    }
}

/// `dispose_team` from a sync path.
fn spawn_dispose(ctx: &Context, t: Arc<Team>) {
    let ctx = ctx.without_cancel();
    tokio::spawn(async move { dispose_team(&ctx, &t).await });
}

/// Lists the models of the configuration, which agents may switch to
/// (`configuredModels`). IDs are the configuration's model names.
fn configured_models(
    provider: &str,
    models: &BTreeMap<String, ModelConfig>,
) -> Vec<SessionModelInfo> {
    models
        .iter()
        .map(|(name, cfg)| {
            let display = cfg.display_or_model();
            SessionModelInfo {
                id: name.clone(),
                provider: provider.to_string(),
                name: if display.is_empty() {
                    name.clone()
                } else {
                    display.to_string()
                },
                vendor: (!cfg.provider.is_empty()).then(|| cfg.provider.clone()),
                ..Default::default()
            }
        })
        .collect()
}

fn agent_info(name: &str, description: &str) -> AgentInfo {
    AgentInfo {
        provider: name.to_string(),
        display_name: name.to_string(),
        description: description.to_string(),
        models: Vec::new(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests;
