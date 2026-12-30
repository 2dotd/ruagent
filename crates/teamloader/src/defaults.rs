//! Port of `pkg/teamloader/defaults/defaults.go`: the full set of
//! toolsets, model providers, agent sources and optional loader features
//! wired into the team loader. Embedders that want a smaller binary build
//! their own [`LoadOptions`] instead.
//!
//! Deviations:
//! - Go `WithExpander(js.NewJsExpander)` → [`ruagent_platform::js::Expander`]
//!   behind the async [`Expander`] trait (its env reads are synchronous,
//!   as in Go).
//! - Go `toon.Wrap` panics on an invalid pattern (`regexp.MustCompile`);
//!   here the invalid spec is logged and the toolset is left unwrapped.
//! - Go `Opts` also calls `runtime.RegisterHarness(codingharness.Factory)`;
//!   [`opts`] registers [`crate::codingharness::factory`] the same way.

use std::sync::Arc;

use ruagent_configload::config::sources::{self, ResolveOptions};
use ruagent_core::tools::ToolSet;
use ruagent_core::Error;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_platform::environment::Provider;

use std::collections::HashMap;

use async_trait::async_trait;
use ruagent_config::types::Commands;
use ruagent_core::Context;

use crate::expander::Expander;
use crate::loader::{
    default_deferred_factory, CodeModeWrap, ExpanderFactory, LoadOptions, SourceResolver, ToonWrap,
};
use crate::registry::{new_toolset_registry, ToolsetRegistry};
use crate::toolsets::creators::{default_toolset_creators, mcp_creator};

/// Go `Opts`: loader defaults plus the process-wide runtime factories
/// (`jscommands.Register`, `runtime.RegisterHarness(codingharness.Factory)`).
/// Use [`loader_opts`] for independent runtimes.
pub fn opts() -> LoadOptions {
    ruagent_runtime::runtime::jscommands::register();
    ruagent_runtime::runtime::harness::register_harness(crate::codingharness::factory());
    loader_opts()
}

/// Go `LoaderOpts`: loader defaults without registering runtime factories.
pub fn loader_opts() -> LoadOptions {
    apply_loader_opts(LoadOptions::new())
}

/// [`loader_opts`] applied onto existing options (Go appends caller opts
/// after `LoaderOpts()`; Rust builders apply in order, so callers layer
/// their own settings after this).
pub fn apply_loader_opts(opts: LoadOptions) -> LoadOptions {
    opts.with_config_versions(Some(ruagent_config::legacy::register))
        .with_toolset_registry(default_toolset_registry())
        .with_provider_registry(Some(new_default_registry()))
        .with_source_resolver(external_agent_resolver())
        .with_expander(js_expander_factory())
        .with_code_mode(code_mode_wrap())
        .with_toon(toon_wrap())
        .with_deferred_tools(default_deferred_factory())
}

/// Go `toolsets.NewDefaultToolsetRegistry()` as `LoaderOpts` uses it:
/// every built-in creator plus `mcp`.
pub fn default_toolset_registry() -> Arc<dyn ToolsetRegistry> {
    let mut creators = default_toolset_creators();
    creators.insert("mcp".to_string(), mcp_creator());
    new_toolset_registry(creators)
}

/// Go `resolveExternalAgent`: every source type; external agents are never
/// signature-verified, so no OCI options apply.
pub fn external_agent_resolver() -> SourceResolver {
    Arc::new(|reference: &str, env: Arc<dyn Provider>| {
        sources::resolve(reference, Some(env), &ResolveOptions::default())
            .map_err(|e| Error::Other(anyhow::anyhow!(e)))
    })
}

/// Go `js.NewJsExpander`.
fn js_expander_factory() -> ExpanderFactory {
    Arc::new(|env| {
        Box::new(JsExpander(ruagent_platform::js::Expander::new(env))) as Box<dyn Expander>
    })
}

struct JsExpander(ruagent_platform::js::Expander);

#[async_trait]
impl Expander for JsExpander {
    async fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String {
        self.0.expand(ctx, text, values)
    }

    async fn expand_commands(&self, ctx: &Context, cmds: Commands) -> Commands {
        self.0.expand_commands(ctx, cmds)
    }
}

/// Go `codemode.Wrap`.
fn code_mode_wrap() -> CodeModeWrap {
    Arc::new(|toolsets| ruagent_tools::codemode::wrap(toolsets) as Arc<dyn ToolSet>)
}

/// Go `toon.Wrap`.
fn toon_wrap() -> ToonWrap {
    Arc::new(
        |inner, spec| match ruagent_tools::toon::wrap(inner.clone(), spec) {
            Ok(wrapped) => wrapped,
            Err(e) => {
                tracing::warn!(spec, error = %e, "invalid toon tool pattern; leaving toolset unwrapped");
                inner
            }
        },
    )
}
