//! Port of docker-agent `examples/golibrary/leanapi`: an embedded chat over
//! a pinned agent YAML, linking only the Anthropic provider and the `api`
//! toolset.
//!
//! Deviation: `ruagent_serve::embeddedchat` does not load `agent_source`
//! yet (its teamloader seam is pending), so the team is loaded here with
//! the same strict registries and handed over through `Config::team`.

use std::collections::HashMap;

use anyhow::anyhow;
use ruagent_configload::config::source::new_bytes_source;
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::Context;
use ruagent_examples::notify_context;
use ruagent_model::provider::anthropic;
use ruagent_model::provider::factory::{adapt, Registry};
use ruagent_runtime::runtime::ResumeRequest;
use ruagent_serve::embeddedchat::{self, Config};
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::LoadOptions;
use ruagent_teamloader::registry::new_toolset_registry;
use ruagent_teamloader::toolsets::creators::api_creator;

const AGENT_YAML: &[u8] = include_bytes!("agent.yaml");

#[tokio::main]
async fn main() {
    let ctx = notify_context();
    if let Err(err) = run(&ctx).await {
        eprintln!("{err}");
    }
}

async fn run(ctx: &Context) -> anyhow::Result<()> {
    let providers = Registry::new(HashMap::from([(
        "anthropic".to_string(),
        adapt(anthropic::new_client),
    )]));
    let opts = LoadOptions::new()
        .with_provider_registry(Some(providers))
        .with_toolset_registry(new_toolset_registry(HashMap::from([(
            "api".to_string(),
            api_creator(),
        )])))
        .with_strict([]);
    let source = new_bytes_source("lean.yaml", AGENT_YAML.to_vec());
    let loaded = load_with_config(ctx, &source, &RuntimeConfig::default(), opts).await?;
    let team = loaded
        .team
        .ok_or_else(|| anyhow!("loader returned no team"))?;

    let chat = embeddedchat::new(
        ctx,
        Config {
            team: Some(team),
            ..Default::default()
        },
    )?;

    let result = converse(ctx, &chat).await;
    let _ = chat.close();
    result
}

async fn converse(ctx: &Context, chat: &embeddedchat::Session) -> anyhow::Result<()> {
    let mut events = chat.send(ctx, "What is docker/docker-agent?")?;
    while let Some(event) = events.recv().await {
        if let Some(err) = event.err {
            return Err(anyhow!(err));
        }
        if event.tool.as_ref().is_some_and(|t| t.needs_confirmation) {
            // This example never grants unreviewed tool calls.
            chat.confirm(
                ctx,
                ResumeRequest::reject("Approval is not configured in this example."),
            )?;
        }
        print!("{}", event.text);
    }
    Ok(())
}
