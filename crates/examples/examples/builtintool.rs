//! Port of docker-agent `examples/golibrary/builtintool`: an agent wired
//! with the builtin shell toolset.

use std::sync::Arc;

use ruagent_core::Context;
use ruagent_examples::{default_env, last_content, model_config, notify_context};
use ruagent_model::provider::openai;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::{LocalRuntime, Runtime};
use ruagent_runtime::session::Session;
use ruagent_runtime::team::Team;
use ruagent_tools::builtin::shell::ShellToolSet;

#[tokio::main]
async fn main() {
    let ctx = notify_context();
    if let Err(err) = run(&ctx).await {
        eprintln!("{err}");
    }
}

async fn run(ctx: &Context) -> anyhow::Result<()> {
    let llm = openai::new_client(
        ctx.clone(),
        model_config("openai", "gpt-4o"),
        default_env(ctx),
        Vec::new(),
    )
    .await?;

    let env: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    let agents = Team::new(vec![Agent::builder("root", "You are an expert hacker")
        .with_model(Arc::new(llm))
        .with_tool_sets([ShellToolSet::new(env, "/tmp") as Arc<dyn ruagent_core::tools::ToolSet>])
        .build()]);

    let rt = LocalRuntime::builder(agents).build()?;

    let sess = Session::new()
        .with_user_message("Tell me a story about my current directory")
        .shared();

    let messages = rt.run(ctx, sess).await?;
    println!("{}", last_content(&messages));
    Ok(())
}
