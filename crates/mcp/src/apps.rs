//! Port of `pkg/tools/mcp/apps.go`: MCP apps (`io.modelcontextprotocol/ui`).
//! Tools whose `_meta.ui.visibility` excludes `"model"` are hidden from the
//! model but kept for the app view; [`AppSource`] pins a view to the
//! connection and `ui://` page it came from.
//!
//! Blocked: Go attaches the source to `ToolCallResult.MCPApp`
//! (`pkg/tools/mcpapp.go`) so the runtime can serve the view; ruagent-core's
//! `ToolCallResult` has no such field (coordinator-owned), so callers reach
//! the source through [`Toolset::app_source`] instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rmcp::model::{
    CallToolRequestParams, ReadResourceRequestParams, ReadResourceResult, ResourceContents,
};
use rmcp::service::RoleClient;
use rmcp::Peer;
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::handler::unmarshal_tool_arguments;
use serde_json::{Map, Value};

use crate::content::process_mcp_content;
use crate::session_client::{service_error, SessionClient};
use crate::toolset::{go_duration, Toolset};

pub(crate) const APPS_EXTENSION: &str = "io.modelcontextprotocol/ui";
pub(crate) const APP_MIME_TYPE: &str = "text/html;profile=mcp-app";
const APP_READ_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_APP_HTML_BYTES: usize = 8 << 20;

/// Go `tools.ErrMCPAppUnavailable`.
#[derive(Debug, thiserror::Error)]
#[error("MCP app unavailable")]
pub struct McpAppUnavailable;

fn unavailable() -> Error {
    Error::Other(McpAppUnavailable.into())
}

/// Go `appPolicy`.
#[derive(Default)]
pub(crate) struct AppPolicy {
    pub(crate) enabled: AtomicBool,
    allowed: Mutex<Vec<String>>,
    read_only: AtomicBool,
}

fn ui_meta(t: &rmcp::model::Tool) -> Option<&Value> {
    t.meta.as_ref().and_then(|m| m.get("ui"))
}

/// Go `visibleTo`: no `ui` meta, or a `ui.visibility` listing `audience`.
pub(crate) fn visible_to(t: &rmcp::model::Tool, audience: &str) -> bool {
    match ui_meta(t) {
        None | Some(Value::Null) => true,
        Some(Value::Object(ui)) => match ui.get("visibility") {
            None => true,
            Some(Value::Array(list)) => list.iter().any(|v| v.as_str() == Some(audience)),
            Some(_) => false,
        },
        Some(_) => false,
    }
}

/// Go `appURI`: the tool's `ui://` page (`ui.resourceUri`, or the flat
/// `ui/resourceUri` key), or empty when absent or malformed.
pub(crate) fn app_uri(t: &rmcp::model::Tool) -> String {
    let meta = t.meta.as_ref();
    let raw = ui_meta(t)
        .and_then(|ui| ui.get("resourceUri"))
        .and_then(Value::as_str)
        .or_else(|| {
            meta.and_then(|m| m.get("ui/resourceUri"))
                .and_then(Value::as_str)
        })
        .unwrap_or_default();
    if !raw.starts_with("ui://") {
        return String::new();
    }
    let Ok(u) = url::Url::parse(raw) else {
        return String::new();
    };
    let no_host = u.host_str().is_none_or(str::is_empty);
    if (no_host && u.path().is_empty()) || !u.username().is_empty() || u.password().is_some() {
        return String::new();
    }
    raw.to_string()
}

impl Toolset {
    /// Go `SetAppFilters`: the loader's restrictions for tools hidden from the model.
    pub fn set_app_filters(&self, names: &[String], read_only: bool) {
        *self.apps().allowed.lock().unwrap() = names.to_vec();
        self.apps().read_only.store(read_only, Ordering::SeqCst);
    }

    /// Go `EnableMCPApps`: must be called before the initial connection.
    pub fn enable_mcp_apps(&self) {
        self.apps().enabled.store(true, Ordering::SeqCst);
        if let Some(c) = self.client().session_client() {
            c.set_apps_enabled(true);
        }
    }

    /// Go `appSource`: the app view behind a model-visible tool with a valid
    /// `ui://` page on the current connection.
    pub fn app_source(&self, name: &str) -> Option<AppSource> {
        if !self.apps().enabled.load(Ordering::SeqCst) {
            return None;
        }
        let client = self.client().session_client()?.clone();
        let t = self.app_tool(name)?;
        if !visible_to(&t, "model") {
            return None;
        }
        let uri = app_uri(&t);
        if uri.is_empty() {
            return None;
        }
        let (generation, peer) = client.session_handle()?;
        Some(AppSource {
            ts: self.me().upgrade()?,
            client,
            generation,
            peer,
            tool: t,
            uri,
        })
    }
}

/// Go `appSource` (implements `tools.MCPAppSource`).
#[derive(Clone)]
pub struct AppSource {
    ts: Arc<Toolset>,
    client: SessionClient,
    generation: u64,
    peer: Peer<RoleClient>,
    tool: rmcp::model::Tool,
    uri: String,
}

impl AppSource {
    pub fn uri(&self) -> &str {
        &self.uri
    }

    pub fn tool(&self) -> &rmcp::model::Tool {
        &self.tool
    }

    /// Go `live`: same connection, still started, and the tool still
    /// declares the same model-visible page.
    pub fn live(&self) -> bool {
        if !self.ts.is_started()
            || self.client.session_handle().map(|(g, _)| g) != Some(self.generation)
        {
            return false;
        }
        self.ts
            .app_tool(&self.tool.name)
            .is_some_and(|t| visible_to(&t, "model") && app_uri(&t) == self.uri)
    }

    /// Go `ReadResource`: the app page (UTF-8 HTML up to 8 MiB) as one
    /// `text/html;profile=mcp-app` content.
    pub async fn read_resource(&self, ctx: &Context) -> Result<ReadResourceResult> {
        if !self.live() {
            return Err(unavailable());
        }
        let read = self
            .peer
            .read_resource(ReadResourceRequestParams::new(self.uri.clone()));
        let res = tokio::select! {
            r = tokio::time::timeout(APP_READ_TIMEOUT, read) => match r {
                Ok(r) => r.map_err(|e| Error::from(service_error(e)))?,
                Err(_) => return Err(Error::Other(anyhow::anyhow!("context deadline exceeded"))),
            },
            _ = ctx.cancelled() => return Err(Error::Cancelled),
        };
        for content in &res.contents {
            let (uri, mime, html, meta) = match content {
                ResourceContents::TextResourceContents {
                    uri,
                    mime_type,
                    text,
                    meta,
                } => (uri, mime_type, text.clone(), meta),
                ResourceContents::BlobResourceContents {
                    uri,
                    mime_type,
                    blob,
                    meta,
                } => {
                    use base64::Engine as _;
                    let raw = base64::engine::general_purpose::STANDARD
                        .decode(blob)
                        .unwrap_or_default();
                    (
                        uri,
                        mime_type,
                        String::from_utf8(raw).unwrap_or_default(),
                        meta,
                    )
                }
                _ => continue,
            };
            if *uri != self.uri || mime.as_deref() != Some(APP_MIME_TYPE) {
                continue;
            }
            if html.len() > MAX_APP_HTML_BYTES || html.trim().is_empty() {
                continue;
            }
            let meta = self
                .resource_meta(ctx, meta.as_ref().map(|m| m.0.clone()).unwrap_or_default())
                .await;
            let page = ResourceContents::TextResourceContents {
                uri: self.uri.clone(),
                mime_type: Some(APP_MIME_TYPE.into()),
                text: html,
                meta: (!meta.is_empty()).then(|| rmcp::model::MetaObject(meta)),
            };
            if !self.live() {
                return Err(unavailable());
            }
            return Ok(ReadResourceResult::new(vec![page]));
        }
        Err(Error::Other(anyhow::anyhow!("invalid MCP app resource")))
    }

    /// Go `resourceMeta`: the read response's `ui` meta wins; otherwise the
    /// resource listing's `ui` entry is merged under it.
    async fn resource_meta(&self, ctx: &Context, meta: Map<String, Value>) -> Map<String, Value> {
        if meta.contains_key("ui") {
            return meta;
        }
        let list = tokio::select! {
            r = self.peer.list_all_resources() => r,
            _ = ctx.cancelled() => return meta,
        };
        let Ok(resources) = list else {
            return meta;
        };
        for r in resources {
            let Ok(v) = serde_json::to_value(&r) else {
                continue;
            };
            if v.get("uri").and_then(Value::as_str) != Some(self.uri.as_str()) {
                continue;
            }
            if let Some(ui) = v.get("_meta").and_then(|m| m.get("ui")) {
                let mut merged = Map::new();
                merged.insert("ui".into(), ui.clone());
                merged.extend(meta);
                return merged;
            }
            break;
        }
        meta
    }

    /// Go `Tool`: an app-visible tool the view may call, subject to the
    /// loader's allow-list and read-only filters.
    pub fn app_tool(&self, name: &str) -> Result<Tool> {
        if !self.live() {
            return Err(unavailable());
        }
        let Some(t) = self.ts.app_tool(name) else {
            return Err(Error::ConfirmationDenied);
        };
        if !visible_to(&t, "app") {
            return Err(Error::ConfirmationDenied);
        }
        let mut tool = self.ts.definition_of(&t);
        let apps = self.ts.apps();
        let allowed = apps.allowed.lock().unwrap().clone();
        if (!allowed.is_empty() && !allowed.contains(&tool.name))
            || (apps.read_only.load(Ordering::SeqCst)
                && !tool.annotations.read_only_hint.unwrap_or(false))
        {
            return Err(Error::ConfirmationDenied);
        }
        tool.handler = Some(Arc::new(AppToolHandler {
            source: self.clone(),
            name: name.to_string(),
            tool: t,
            schema: tool.parameters.clone(),
        }));
        Ok(tool)
    }
}

struct AppToolHandler {
    source: AppSource,
    name: String,
    tool: rmcp::model::Tool,
    schema: Value,
}

#[async_trait]
impl ToolHandler for AppToolHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let a = &self.source;
        // Approval may have waited across a server restart or a list change.
        if a.ts.app_tool(&self.name).as_ref() != Some(&self.tool) || !a.live() {
            return Err(unavailable());
        }
        let args: Map<String, Value> =
            unmarshal_tool_arguments(call, &self.schema).map_err(|e| Error::Other(e.into()))?;
        let params = CallToolRequestParams::new(self.name.clone()).with_arguments(args);
        let timeout = a.ts.call_timeout();
        let run = a.client.call_on_session(ctx, Some(a.generation), params);
        let resp = if timeout.is_zero() {
            run.await
        } else {
            match tokio::time::timeout(timeout, run).await {
                Ok(r) => r,
                Err(_) => return Err(Error::CallTimeout(go_duration(timeout))),
            }
        };
        match resp {
            Ok(r) => Ok(process_mcp_content(&r)),
            Err(e) if e.find::<McpAppUnavailable>().is_some() => Err(unavailable()),
            Err(e) => Err(e.into()),
        }
    }
}
