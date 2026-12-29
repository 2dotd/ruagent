//! Port of `pkg/tools/builtin/openurl`: one tool that opens a fixed,
//! configured URL in the user's default browser. The model only calls the
//! tool by name; it never supplies the URL. Tool-name constants are frozen
//! API.
//!
//! Deviations (see `docs/port/tools.md`):
//! - Go's `CreateToolSet` builds `js.NewJsExpander(envProvider)`; the JS
//!   engine is not ported, so the caller injects the expander (as the fetch
//!   and webhook ports do), and expansion is async like ruagent's env
//!   lookups.
//! - Go distinguishes a nil and a typed-nil `*js.Expander`; both collapse
//!   into `None` here.
//! - The default opener is `ruagent_platform::chatgpt::open_browser`, the
//!   port of Go `pkg/browser.Open` (same flag/scheme guard).
//! - `main_test.go`'s `RunWithTempHome` has no counterpart (nothing here
//!   touches the home directory).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::json;

use crate::capabilities::Instructable;
use crate::handler::new_handler;

/// Go `ToolNameOpenURL`.
pub const TOOL_NAME_OPEN_URL: &str = "open_url";

/// Go `urlExpander`: resolves `${env.X}` in the configured URL per call.
#[async_trait]
pub trait UrlExpander: Send + Sync {
    async fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String;
}

/// Go `open func(context.Context, string) error`.
pub type Opener = Arc<dyn Fn(&Context, &str) -> std::result::Result<(), String> + Send + Sync>;

/// Go `Option`s for [`OpenUrlToolSet::new`].
#[derive(Default, Clone)]
pub struct Options {
    name: String,
    expander: Option<Arc<dyn UrlExpander>>,
    opener: Option<Opener>,
}

impl Options {
    /// Go `WithName`: an empty name keeps the default.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Go `WithExpander`.
    pub fn with_expander(mut self, expander: Option<Arc<dyn UrlExpander>>) -> Self {
        self.expander = expander;
        self
    }

    /// Go `WithOpener`: tests avoid spawning a real browser.
    pub fn with_opener(
        mut self,
        f: impl Fn(&Context, &str) -> std::result::Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.opener = Some(Arc::new(f));
        self
    }
}

/// Go `ToolSet`.
pub struct OpenUrlToolSet {
    url: String,
    name: String,
    expander: Option<Arc<dyn UrlExpander>>,
    open: Opener,
}

#[derive(Debug, Default, Deserialize)]
struct NoArgs {}

fn default_opener() -> Opener {
    Arc::new(|ctx, url| {
        ruagent_platform::chatgpt::open_browser(ctx, url).map_err(|e| e.to_string())
    })
}

impl OpenUrlToolSet {
    /// Go `New`.
    pub fn new(url: impl Into<String>, opts: Options) -> Arc<Self> {
        Arc::new(Self {
            url: url.into(),
            name: opts.name,
            expander: opts.expander,
            open: opts.opener.unwrap_or_else(default_opener),
        })
    }

    /// Go `CreateToolSet`: the YAML `url` is required.
    pub fn create(
        toolset: &latest::Toolset,
        expander: Option<Arc<dyn UrlExpander>>,
    ) -> std::result::Result<Arc<Self>, String> {
        if toolset.url.is_empty() {
            return Err("open_url toolset requires a url to be set".into());
        }
        Ok(Self::new(
            toolset.url.clone(),
            Options::default()
                .with_name(toolset.name.clone())
                .with_expander(expander),
        ))
    }

    fn tool_name(&self) -> &str {
        if self.name.is_empty() {
            TOOL_NAME_OPEN_URL
        } else {
            &self.name
        }
    }

    #[cfg(test)]
    pub(crate) fn has_expander(&self) -> bool {
        self.expander.is_some()
    }

    /// Go `callTool`. The opener validates the (post-expansion) URL, which
    /// rejects flag-like and schemeless values before any OS launcher runs.
    /// Cancellation is stripped so a finishing turn cannot kill the
    /// fire-and-forget launcher mid-handoff.
    pub(crate) async fn call_tool(&self, ctx: &Context) -> ToolCallResult {
        let mut url = self.url.clone();
        if let Some(e) = &self.expander {
            url = e.expand(ctx, &url, &HashMap::new()).await;
        }
        match (self.open)(&ctx.without_cancel(), &url) {
            Ok(()) => ToolCallResult::success(format!("Opened {url}")),
            Err(e) => ToolCallResult::error(format!("failed to open {url}: {e}")),
        }
    }
}

impl Instructable for OpenUrlToolSet {
    fn instructions(&self) -> String {
        format!(
            "## Open URL Tool\n\nUse the {:?} tool to open {} in the user's default browser.",
            self.tool_name(),
            self.url
        )
    }
}

#[async_trait]
impl ToolSet for OpenUrlToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let me = Arc::new(Self {
            url: self.url.clone(),
            name: self.name.clone(),
            expander: self.expander.clone(),
            open: Arc::clone(&self.open),
        });
        let schema = json!({"additionalProperties": false, "properties": {}, "type": "object"});
        let handler = new_handler(schema.clone(), move |ctx: Context, _a: NoArgs| {
            let me = Arc::clone(&me);
            async move { Ok(me.call_tool(&ctx).await) }
        });
        let title = if self.name.is_empty() {
            "Open URL"
        } else {
            &self.name
        };
        Ok(vec![Tool {
            name: self.tool_name().into(),
            category: "open_url".into(),
            description: format!(
                "Open the URL {:?} in the user's default browser. Takes no arguments — the URL is fixed by the tool's configuration.",
                self.url
            ),
            parameters: schema,
            output_schema: json!({"type": "string"}),
            handler: Some(handler),
            annotations: ToolAnnotations {
                title: title.into(),
                ..Default::default()
            },
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "openurl_tests.rs"]
mod tests;
