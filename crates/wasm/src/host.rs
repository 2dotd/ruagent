//! Port of `runtime.go` (`host`, `lifetimeContext`, `newSession`),
//! `session.go` `openSession`, the profile tables of `small.go` /
//! `small_off.go` (`browserFeatures`, `configVersions`, `modelsStore`,
//! `profileLoadOpts`) and `bridge.go` `jsToMessages` (over JSON).
//!
//! This is the runtime-backed half of the browser entry point. It needs the
//! runtime crates, so it builds on the host (`native`) only; wasm32 keeps
//! the portable modules until the runtime builds there (docs/port/wasm.md).
//!
//! Deviations:
//! - The [`Backend`] is synchronous (the browser is single threaded), so
//!   [`EmbeddedBackend`] drives the async embedded chat session through a
//!   tokio runtime handle: call it from outside an async context, with a
//!   multi-thread runtime that runs the event forwarder.
//! - Rust `embeddedchat::new` takes a built team (its `AgentSource` load path
//!   is not ported), so the team is loaded here with the browser registries,
//!   which is what Go's `LoadOpts` hand to `embeddedchat.New`.
//! - Go's `WithManagedOAuth(false)` has no runtime builder counterpart; the
//!   redirect URI travels in `RuntimeConfig.mcp_oauth_redirect_uri`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

use ruagent_config::latest::Config;
use ruagent_config::versions::VersionRegistrar;
use ruagent_configload::config::requirements::Feature;
use ruagent_configload::config::source::new_bytes_source;
use ruagent_configload::config::{load, LoadOptions as ConfigLoadOptions, RuntimeConfig};
use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::Context;
use ruagent_model::provider::factory::Registry;
use ruagent_platform::environment::MapEnvProvider;
use ruagent_platform::modelsdev::types::Database;
use ruagent_platform::modelsdev::Store;
use ruagent_runtime::runtime::{ElicitationAction, LocalRuntimeBuilder, ResumeRequest};
use ruagent_runtime::session::{Item, Message, Session as RuntimeSession};
use ruagent_serve::embeddedchat;
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::{default_deferred_factory, LoadOptions};
use ruagent_teamloader::registry::ToolsetRegistry;
use serde_json::{Map, Value};
use tokio::runtime::Handle;

use crate::audit::{check_browser_config, Profile, BROWSER_WORKING_DIR};
use crate::events::Input;
use crate::options::SessionOptions;
use crate::session::{Backend, ChatSession, Responder, Resume};

/// Go `httpclient.EgressProxyURLParam`.
pub const EGRESS_PROXY_URL_PARAM: &str = "url";

/// The trusted egress proxy a session's SSRF-guarded requests go through
/// (Go `httpclient.WithEgressProxy`'s context value). Only browser
/// transports consult it; native transports keep dial-time enforcement and
/// ignore it, like Go's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressProxy(pub url::Url);

fn redacted(u: &url::Url) -> String {
    let mut r = u.clone();
    if !u.username().is_empty() || u.password().is_some() {
        let _ = r.set_username("xxxxx");
        let _ = r.set_password(None);
    }
    r.to_string()
}

/// Go `parseEgressProxyURL`: https, a host, no userinfo, no fragment, and
/// no `url` query parameter of its own.
pub fn parse_egress_proxy_url(raw: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(raw).map_err(|e| format!("invalid egress proxy URL: {e}"))?;
    let shown = redacted(&u);
    if u.scheme() != "https" {
        return Err(format!("egress proxy URL {shown:?} must use https"));
    }
    if u.host_str().is_none_or(str::is_empty) {
        return Err(format!("egress proxy URL {shown:?} must have a host"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(format!(
            "egress proxy URL {shown:?} must not contain userinfo"
        ));
    }
    if u.fragment().is_some() {
        return Err(format!(
            "egress proxy URL {shown:?} must not contain a fragment"
        ));
    }
    if u.query_pairs().any(|(k, _)| k == EGRESS_PROXY_URL_PARAM) {
        return Err(format!(
            "egress proxy URL {shown:?} must not set the {EGRESS_PROXY_URL_PARAM:?} query parameter"
        ));
    }
    Ok(u)
}

/// Go `lifetimeContext`: the session's context, with its own in-memory
/// OAuth token store (sessions never see each other's tokens) and the
/// egress proxy, so MCP connections started lazily during a turn use both.
pub fn lifetime_context(parent: &Context, tool_proxy: &str) -> Result<Context, String> {
    let mut ctx = ruagent_mcp::tokenstore::with_oauth_token_store(
        parent,
        Some(ruagent_mcp::tokenstore::new_in_memory_token_store()),
    );
    if !tool_proxy.is_empty() {
        ctx = ctx.with_value(EgressProxy(parse_egress_proxy_url(tool_proxy)?));
    }
    Ok(ctx.child())
}

/// Go `browserFeatures`: the optional loader features the browser enables;
/// strict loading rejects configs that need any other. The small profile
/// leaves code mode out.
pub fn browser_features(profile: Profile) -> Vec<Feature> {
    match profile {
        Profile::Small => vec![Feature::Hooks, Feature::Toon, Feature::DeferredTools],
        _ => vec![
            Feature::Hooks,
            Feature::CodeMode,
            Feature::Toon,
            Feature::DeferredTools,
        ],
    }
}

/// Go `configVersions`: every historical YAML version, or only the current
/// schema in the small profile.
pub fn config_versions(profile: Profile) -> Option<VersionRegistrar> {
    match profile {
        Profile::Small => None,
        _ => Some(ruagent_config::legacy::register),
    }
}

/// Go `modelsStore`: the embedded models.dev catalog (the browser has no
/// cache directory), or an empty store in the small profile so the runtime
/// never looks for one on disk or the network.
pub fn models_store(profile: Profile) -> Arc<Store> {
    match profile {
        Profile::Small => Arc::new(Database::default().to_store()),
        _ => Arc::new(ruagent_platform::modelsdev::embedded::snapshot().to_store()),
    }
}

/// Go `profileLoadOpts` plus the loader options every profile sets.
fn profile_load_opts(opts: LoadOptions, profile: Profile) -> LoadOptions {
    let opts = opts
        .with_toon(Arc::new(|inner, spec| {
            ruagent_tools::toon::wrap(inner.clone(), spec).unwrap_or(inner)
        }))
        .with_deferred_tools(default_deferred_factory())
        .with_strict(browser_features(profile));
    match profile {
        Profile::Small => opts,
        _ => opts.with_code_mode(Arc::new(|toolsets| {
            ruagent_tools::codemode::wrap(toolsets) as _
        })),
    }
}

/// Go `jsToMessages`, over the JSON form of the page's `messages` array.
pub fn messages_from_json(v: &Value) -> Result<Vec<ChatMessage>, String> {
    if !v.is_array() {
        return Err("messages must be an array".into());
    }
    serde_json::from_value(v.clone()).map_err(|e| format!("decoding messages: {e}"))
}

/// Builds one session's toolset registry from its documents and env.
pub type ToolsetsFactory = Arc<
    dyn Fn(&BTreeMap<String, Vec<u8>>, &BTreeMap<String, String>) -> Arc<dyn ToolsetRegistry>
        + Send
        + Sync,
>;

/// Go `host`: the registries every session is built from. The browser host
/// uses the demo providers and the browser toolsets; tests inject mocks.
#[derive(Clone)]
pub struct Host {
    pub providers: Arc<Registry>,
    pub new_toolsets: ToolsetsFactory,
    pub profile: Profile,
}

impl Host {
    /// Go `browserHost`; `cloud` is Go's `docker_agent_wasm_cloud` tag.
    pub fn browser(profile: Profile, cloud: bool) -> Self {
        Self {
            providers: crate::providers::demo_providers(profile, cloud),
            new_toolsets: Arc::new(move |docs, env| {
                crate::toolsets::browser_toolsets(docs, env, profile)
            }),
            profile,
        }
    }

    async fn load_config(&self, yaml: &str) -> Result<Config, String> {
        let source = new_bytes_source("config.yaml", yaml.as_bytes().to_vec());
        let opts = ConfigLoadOptions::new().with_versions(config_versions(self.profile));
        load(&Context::background(), source.as_ref(), opts)
            .await
            .map_err(|e| e.to_string())
    }

    /// Go `newSession`: loads the YAML with the browser registries and
    /// starts an embedded chat session for it. The config is audited first,
    /// so anything needing a host process or local files is rejected up
    /// front instead of skipped with a warning at load time.
    pub async fn new_session(
        &self,
        ctx: &Context,
        opts: &SessionOptions,
        history: Vec<ChatMessage>,
    ) -> Result<embeddedchat::Session, String> {
        let cfg = self.load_config(&opts.yaml).await?;
        check_browser_config(
            &cfg,
            &opts.agent_name,
            &opts.env,
            &opts.documents,
            self.profile,
        )?;

        let store = models_store(self.profile);
        let mut run_config = RuntimeConfig::default();
        run_config.env_provider_override = Some(Arc::new(MapEnvProvider::new(opts.env.clone())));
        run_config.models_dev_store_override = Some(store.clone());
        run_config.provider_registry = Some(self.providers.clone());
        run_config.config.working_dir = BROWSER_WORKING_DIR.into();
        // The host owns the browser: it opens the authorize URL and relays
        // the callback through respond_to_elicitation.
        run_config.config.mcp_oauth_redirect_uri = opts.oauth_redirect_uri.clone();

        let source = new_bytes_source("config.yaml", opts.yaml.as_bytes().to_vec());
        let load_opts = profile_load_opts(
            LoadOptions::new()
                .with_provider_registry(Some(self.providers.clone()))
                .with_config_versions(config_versions(self.profile))
                .with_toolset_registry((self.new_toolsets)(&opts.documents, &opts.env)),
            self.profile,
        );
        let loaded = load_with_config(ctx, &source, &run_config, load_opts)
            .await
            .map_err(|e| e.to_string())?;
        let team = loaded
            .team
            .ok_or_else(|| "embeddedchat: load agent: no team".to_string())?;

        let agent = opts.agent_name.clone();
        let runtime_opt: embeddedchat::RuntimeOpt = Arc::new(move |b: &mut LocalRuntimeBuilder| {
            let mut next = std::mem::replace(b, placeholder_builder())
                .with_working_dir(BROWSER_WORKING_DIR)
                .with_models_dev_store(store.clone());
            if !agent.is_empty() {
                next = next.with_current_agent(agent.clone());
            }
            *b = next;
        });

        let auto_approve = opts.auto_approve;
        let mut session_options: Vec<embeddedchat::SessionOpt> = Vec::new();
        if auto_approve {
            session_options.push(Arc::new(|s: &mut RuntimeSession| s.tools_approved = true));
        }
        let initial = (!history.is_empty()).then(|| {
            let items = history
                .into_iter()
                .map(|m| {
                    Item::message(Message {
                        message: m,
                        ..Default::default()
                    })
                })
                .collect();
            let mut s = RuntimeSession::new().with_messages(items);
            for opt in &session_options {
                opt(&mut s);
            }
            Arc::new(RwLock::new(s))
        });

        embeddedchat::new(
            ctx,
            embeddedchat::Config {
                team: Some(team),
                runtime_config: Some(run_config),
                runtime_options: vec![runtime_opt],
                session_options,
                initial_session: initial,
                non_local: true,
                forward_elicitation: true,
                forward_all_events: true,
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())
    }

    /// Go `openSession`: a session living under `parent`. It fails before
    /// any network activity when the config is not usable in the browser.
    pub fn open_session(
        &self,
        rt: &Handle,
        parent: &Context,
        opts: &SessionOptions,
        history: Vec<ChatMessage>,
    ) -> Result<ChatSession<EmbeddedBackend>, String> {
        let ctx = lifetime_context(parent, &opts.tool_proxy)?;
        let chat = match rt.block_on(self.new_session(&ctx, opts, history)) {
            Ok(chat) => chat,
            Err(e) => {
                ctx.cancel.cancel();
                return Err(e);
            }
        };
        Ok(ChatSession::new(EmbeddedBackend::new(
            rt.clone(),
            ctx,
            chat,
        )))
    }
}

/// `LocalRuntimeBuilder` methods take `self`; the runtime option swaps the
/// builder out through an empty team for the duration of the call.
fn placeholder_builder() -> LocalRuntimeBuilder {
    ruagent_runtime::runtime::LocalRuntime::builder(ruagent_runtime::team::Team::default())
}

/// Answers for the running turn, safe to use while it drains.
struct EmbeddedResponder {
    chat: Arc<embeddedchat::Session>,
    ctx: Context,
    /// The running turn's scope; abort cancels it (Go `turn.cancel`).
    turn: Arc<Mutex<Option<Context>>>,
}

fn resume(req: Resume) -> ResumeRequest {
    match req {
        Resume::Approve => ResumeRequest::approve(),
        Resume::ApproveTool(name) => ResumeRequest::approve_tool(name),
        Resume::ApproveBalanced => ResumeRequest::approve_balanced(),
        Resume::ApproveAutonomous => ResumeRequest::approve_autonomous(),
        Resume::Reject(reason) => ResumeRequest::reject(reason),
    }
}

impl Responder for EmbeddedResponder {
    fn confirm(&self, req: Resume) -> Result<(), String> {
        self.chat
            .confirm(&self.ctx, resume(req))
            .map_err(|e| e.to_string())
    }

    fn respond_to_elicitation(
        &self,
        id: &str,
        action: &str,
        content: Option<Map<String, Value>>,
    ) -> Result<(), String> {
        let action = match action {
            "accept" => ElicitationAction::Accept,
            "decline" => ElicitationAction::Decline,
            "cancel" => ElicitationAction::Cancel,
            other => {
                return Err(format!(
                    "unknown elicitation action {other:?} (accept, decline, cancel)"
                ))
            }
        };
        self.chat
            .respond_to_elicitation(&self.ctx, action, content, id)
            .map_err(|e| e.to_string())
    }

    fn abort(&self) {
        if let Some(turn) = self.turn.lock().unwrap().as_ref() {
            turn.cancel.cancel();
        }
    }
}

/// [`Backend`] over the embedded chat session (Go `chatSession.chat`).
pub struct EmbeddedBackend {
    rt: Handle,
    /// Go `chatSession.ctx`: outlives turns, so toolsets started lazily
    /// during a turn (remote MCP) keep using it until close.
    ctx: Context,
    chat: Arc<embeddedchat::Session>,
    turn: Arc<Mutex<Option<Context>>>,
}

impl EmbeddedBackend {
    pub fn new(rt: Handle, ctx: Context, chat: embeddedchat::Session) -> Self {
        Self {
            rt,
            ctx,
            chat: Arc::new(chat),
            turn: Arc::default(),
        }
    }

    /// The embedded session, for embedders that need the runtime.
    pub fn chat(&self) -> &embeddedchat::Session {
        &self.chat
    }
}

/// Go `embeddedchat.Event` → the projector's input. Errors win, like Go's
/// `ev.Err` check; events the wrapper answered itself carry nothing.
fn to_input(ev: embeddedchat::Event) -> Option<Input> {
    if let Some(e) = ev.err {
        return Some(Input::Error(e.to_string()));
    }
    if ev.done {
        return Some(Input::Done);
    }
    let event = ev.runtime_event.or(ev.elicitation)?;
    serde_json::to_value(&event).ok().map(Input::Runtime)
}

impl Backend for EmbeddedBackend {
    fn send(&mut self, prompt: &str) -> Result<Box<dyn Iterator<Item = Input> + '_>, String> {
        let turn = self.ctx.child();
        let mut rx = {
            let _guard = self.rt.enter();
            self.chat.send(&turn, prompt).map_err(|e| e.to_string())?
        };
        *self.turn.lock().unwrap() = Some(turn);
        let slot = self.turn.clone();
        let mut done = false;
        Ok(Box::new(std::iter::from_fn(move || loop {
            if done {
                return None;
            }
            match rx.blocking_recv() {
                Some(ev) => {
                    if let Some(input) = to_input(ev) {
                        return Some(input);
                    }
                }
                None => {
                    done = true;
                    *slot.lock().unwrap() = None;
                    return None;
                }
            }
        })))
    }

    fn responder(&self) -> Arc<dyn Responder> {
        Arc::new(EmbeddedResponder {
            chat: self.chat.clone(),
            ctx: self.ctx.clone(),
            turn: self.turn.clone(),
        })
    }

    fn last_assistant_content(&self) -> String {
        self.chat
            .conversation()
            .map(|s| s.read().unwrap().get_last_assistant_message_content())
            .unwrap_or_default()
    }

    fn restart(&mut self) -> Result<(), String> {
        self.chat.restart().map_err(|e| e.to_string())
    }

    /// Go `close`: releases the runtime, including any toolset connections
    /// it started, then the session's lifetime context.
    fn close(&mut self) -> Result<(), String> {
        let res = self.chat.close().map_err(|e| e.to_string());
        self.ctx.cancel.cancel();
        res
    }
}

/// Go `runCompatChat`: a session for one turn (seeded with `history`),
/// closed afterwards.
pub fn run_compat_chat(
    host: &Host,
    rt: &Handle,
    parent: &Context,
    opts: &SessionOptions,
    history: Vec<ChatMessage>,
    prompt: &str,
    on_event: impl FnMut(&Value) -> Value,
) -> Result<Value, String> {
    let session = host.open_session(rt, parent, opts, history)?;
    crate::session::compat_chat(session, prompt, on_event)
}
