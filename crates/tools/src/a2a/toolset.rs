//! Port of `pkg/tools/a2a/a2a.go`: a toolset that calls remote A2A agents.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_config::latest::Toolset as ToolsetConfig;
use ruagent_core::context::Context;
use ruagent_core::tools::{
    Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet,
};
use ruagent_core::{Error, Result};
use ruagent_platform::httpclient::ssrf;
use serde::Deserialize;
use serde_json::{json, Value};

use super::card::parse_agent_card;
use super::carderror::enrich_card_error;
use super::client::{
    self, AgentCard, AgentSkill, Event, Message, MessageRole, Part, SendMessageRequest,
    StreamingSender, WELL_KNOWN_AGENT_CARD_PATH,
};
use crate::capabilities::{Instructable, Startable};
use crate::handler::unmarshal_tool_arguments;

/// Go `headerExpander`: resolves header templates at start.
///
/// Deviation: async (ruagent environment lookups are), and Go's nil map is
/// `None` so a nil expander can tell it from an empty one.
#[async_trait]
pub trait HeaderExpander: Send + Sync {
    async fn expand_map(
        &self,
        ctx: &Context,
        values: Option<&BTreeMap<String, String>>,
    ) -> Option<BTreeMap<String, String>>;
}

/// Go `(*js.Expander)(nil)`: `ExpandMap(nil)` is nil, any other map
/// dereferences the nil receiver.
struct NilExpander;

#[async_trait]
impl HeaderExpander for NilExpander {
    async fn expand_map(
        &self,
        _ctx: &Context,
        values: Option<&BTreeMap<String, String>>,
    ) -> Option<BTreeMap<String, String>> {
        assert!(
            values.is_none(),
            "invalid memory address or nil pointer dereference"
        );
        None
    }
}

/// Go `Toolset`: tools.ToolSet for A2A remote agents. Shared with the
/// handlers of the tools it lists.
pub struct A2aToolset {
    pub(super) inner: Arc<Inner>,
}

pub(super) struct Inner {
    name: String,
    url: String,
    headers: Option<BTreeMap<String, String>>,
    timeout: Duration,
    allow_private_ips: bool,
    pub(super) expander: Arc<dyn HeaderExpander>,
    state: RwLock<State>,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) client: Option<Arc<dyn StreamingSender>>,
    card: Option<AgentCard>,
}

/// Go's `With*` options.
#[derive(Default)]
pub struct Options {
    /// Go `WithTimeout`: overrides `httpclient.DefaultToolHTTPTimeout`, for
    /// fetching the card and for streaming messages.
    pub timeout: Option<Duration>,
    /// Go `WithAllowPrivateIPs`: disables SSRF protection so the tool can
    /// reach internal services.
    pub allow_private_ips: bool,
    /// Go `WithExpander`; None is the nil expander.
    pub expander: Option<Arc<dyn HeaderExpander>>,
}

impl A2aToolset {
    /// Go `NewToolset`.
    pub fn new(
        name: &str,
        url: &str,
        headers: Option<BTreeMap<String, String>>,
        opts: Options,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                name: name.to_string(),
                url: url.to_string(),
                headers,
                timeout: opts.timeout.unwrap_or(ssrf::DEFAULT_TOOL_HTTP_TIMEOUT),
                allow_private_ips: opts.allow_private_ips,
                expander: opts.expander.unwrap_or_else(|| Arc::new(NilExpander)),
                state: RwLock::new(State::default()),
            }),
        }
    }

    /// Go `CreateToolSet`. Go builds a `js.NewJsExpander(envProvider)`
    /// here; the JavaScript engine is not ported, so the caller passes the
    /// expander (as for openapi).
    pub fn create_tool_set(
        toolset: &ToolsetConfig,
        expander: Arc<dyn HeaderExpander>,
    ) -> Arc<Self> {
        let opts = Options {
            timeout: (toolset.timeout > 0).then(|| Duration::from_secs(toolset.timeout as u64)),
            allow_private_ips: toolset.allow_private_ips_enabled(),
            expander: Some(expander),
        };
        // A YAML declaration without headers is Go's nil map.
        let headers = (!toolset.headers.is_empty()).then(|| toolset.headers.clone());
        Arc::new(Self::new(&toolset.name, &toolset.url, headers, opts))
    }

    pub(super) fn state(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.inner.state()
    }

    #[cfg(test)]
    pub(super) fn expander(&self) -> &Arc<dyn HeaderExpander> {
        &self.inner.expander
    }

    fn card(&self) -> Option<AgentCard> {
        self.inner.card()
    }

    /// Go `Toolset.Instructions`.
    pub fn instructions_text(&self) -> String {
        let Some(card) = self.card() else {
            return String::new();
        };
        let mut sb = format!("## {}\n\n{}\n", card.name, card.description);
        for skill in &card.skills {
            sb.push_str(&format!("- **{}**: {}\n", skill.name, skill.description));
        }
        sb
    }

    /// Go `Toolset.Start`: fetches the agent card and connects.
    pub async fn start_toolset(&self, ctx: &Context) -> Result<()> {
        self.inner.start(ctx).await
    }

    /// Go `Toolset.Stop`.
    pub fn stop_toolset(&self) {
        let mut st = self.state();
        st.client = None;
        st.card = None;
    }

    /// Go `createHandler`.
    pub(super) fn create_handler(&self) -> Arc<dyn ToolHandler> {
        Arc::new(A2aHandler {
            toolset: self.inner.clone(),
        })
    }
}

impl Inner {
    fn state(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    fn card(&self) -> Option<AgentCard> {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .card
            .clone()
    }

    async fn start(&self, ctx: &Context) -> Result<()> {
        tracing::debug!(
            server = %sanitize_url_for_log(&self.url),
            timeout = ?self.timeout,
            allow_private_ips = self.allow_private_ips,
            "Starting A2A toolset"
        );

        // The SSRF-safe client keeps a malicious or misconfigured `url:`
        // away from loopback / RFC1918 / link-local addresses (cloud
        // metadata in particular); `allow_private_ips: true` opts out.
        let http = client::http_client(self.timeout, self.allow_private_ips)?;
        let mut rec = client::RetryAfterRecorder::default();
        // reqwest dials IP literals without the resolver: guard them here,
        // as Go's dial-time control would.
        if !self.allow_private_ips {
            if let Ok(parsed) = url::Url::parse(&self.url) {
                if let Err(e) = ssrf::guard_url(&parsed) {
                    return Err(enrich_card_error(
                        client::ResolveError::Other(format!("card request failed: {e}")),
                        Some(&rec),
                    ));
                }
            }
        }
        // url is a base URL; the well-known path is joined onto it.
        let card = client::resolve_card(
            &http,
            &self.url,
            WELL_KNOWN_AGENT_CARD_PATH,
            parse_agent_card,
            &mut rec,
        )
        .await
        .map_err(|e| enrich_card_error(e, Some(&rec)))?;

        let headers = self
            .expander
            .expand_map(ctx, self.headers.as_ref())
            .await
            .unwrap_or_default();
        // Headers go only to the interface the factory selects, which need
        // not be the first one listed.
        let a2a_client = client::new_from_card(&card, http, headers)
            .map_err(|e| Error::Other(anyhow::anyhow!("failed to create A2A client: {e}")))?;

        let skills = card.skills.len();
        let name = card.name.clone();
        {
            let mut st = self.state();
            st.client = Some(Arc::new(a2a_client));
            st.card = Some(card);
        }
        tracing::debug!(agent = %name, skills, "A2A toolset started");
        Ok(())
    }
}

/// Go `sanitizeURLForLog`: the URL without userinfo, query and fragment.
fn sanitize_url_for_log(raw: &str) -> String {
    let Ok(mut u) = url::Url::parse(raw) else {
        return String::new();
    };
    if u.host_str().is_none_or(str::is_empty) {
        return String::new();
    }
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_query(None);
    u.set_fragment(None);
    u.to_string()
}

#[async_trait]
impl ToolSet for A2aToolset {
    /// Go `Toolset.Tools`: one tool per skill, or one for the agent.
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        self.tool_list()
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, dyn Startable)
    }
}

impl A2aToolset {
    /// Go `Toolset.Tools`.
    fn tool_list(&self) -> Result<Vec<Tool>> {
        let Some(card) = self.card() else {
            return Err(Error::Other(anyhow::anyhow!("A2A toolset not started")));
        };

        // One tool per skill; without skills, one tool for the agent.
        let skills = if card.skills.is_empty() {
            vec![AgentSkill {
                id: card.name.clone(),
                name: card.name.clone(),
                description: card.description.clone(),
            }]
        } else {
            card.skills.clone()
        };

        let mut result = Vec::with_capacity(skills.len());
        for skill in skills {
            let mut name = if skill.id.is_empty() {
                skill.name.clone()
            } else {
                skill.id.clone()
            };
            if !self.inner.name.is_empty() {
                name = format!("{}_{name}", self.inner.name);
            }
            let name = sanitize_tool_name(&name);
            result.push(Tool {
                name: name.clone(),
                category: "a2a".into(),
                description: format!(
                    "Calls the '{}' skill of the {} agent. {}",
                    skill.name, card.name, skill.description
                ),
                parameters: parameters_schema(),
                handler: Some(self.create_handler()),
                annotations: ToolAnnotations {
                    title: name,
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        Ok(result)
    }
}

fn parameters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "message": {
                "type": "string",
                "description": "The message or request to send to the agent",
            },
        },
        "required": ["message"],
    })
}

impl Instructable for A2aToolset {
    fn instructions(&self) -> String {
        self.instructions_text()
    }
}

#[async_trait]
impl Startable for A2aToolset {
    async fn start(&self, ctx: &Context) -> Result<()> {
        self.start_toolset(ctx).await
    }

    async fn stop(&self, _ctx: &Context) -> Result<()> {
        self.stop_toolset();
        Ok(())
    }
}

struct A2aHandler {
    toolset: Arc<Inner>,
}

#[async_trait]
impl ToolHandler for A2aHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default)]
            message: String,
        }
        let args: Args = unmarshal_tool_arguments(call, &parameters_schema())
            .map_err(|e| Error::Other(anyhow::anyhow!("failed to parse arguments: {e}")))?;

        let client = self
            .toolset
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .client
            .clone();
        let Some(client) = client else {
            return Err(Error::Other(anyhow::anyhow!("A2A client not initialized")));
        };

        let req = SendMessageRequest {
            message: Message::new(MessageRole::User, vec![Part::new_text(args.message)]),
        };

        let mut response = String::new();
        let mut events = client.send_streaming_message(ctx, req);
        while let Some(event) = events.next().await {
            let event = event
                .map_err(|e| Error::Other(anyhow::Error::new(e).context("A2A call failed")))?;
            response.push_str(&extract_text(&event));
        }

        if response.is_empty() {
            return Ok(ToolCallResult::error("No response from agent"));
        }
        Ok(ToolCallResult::success(response))
    }
}

/// Go `extractText`.
pub(super) fn extract_text(event: &Event) -> String {
    let parts = match event {
        Event::StatusUpdate { status } | Event::Task { status } => status
            .message
            .as_ref()
            .map(|m| m.parts.as_slice())
            .unwrap_or_default(),
        Event::ArtifactUpdate { artifact } => artifact
            .as_ref()
            .map(|a| a.parts.as_slice())
            .unwrap_or_default(),
        Event::Message(m) => m.parts.as_slice(),
    };
    parts.iter().flatten().map(Part::text).collect()
}

/// Go `sanitizeToolName`.
pub(super) fn sanitize_tool_name(name: &str) -> String {
    let mapped: String = name
        .chars()
        .map(|r| {
            if r.is_ascii_alphanumeric() || r == '_' {
                r
            } else {
                '_'
            }
        })
        .collect();
    let mut result = mapped.trim_matches('_').to_string();
    while result.contains("__") {
        result = result.replace("__", "_");
    }
    result.to_lowercase()
}
