//! Port of docker-agent `examples/golibrary/multi`: a root agent that
//! delegates to a sub-agent through the `transfer_task` toolset.

use std::sync::Arc;

use ruagent_core::Context;
use ruagent_examples::{default_env, last_content, model_config, notify_context};
use ruagent_model::provider::openai;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::{LocalRuntime, Runtime};
use ruagent_runtime::session::Session;
use ruagent_runtime::team::Team;
use ruagent_tools::builtin::transfertask;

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
    let llm: Arc<dyn ruagent_core::provider::Provider> = Arc::new(llm);

    let child = Agent::builder("child", "You are a child, with a lot of energy.")
        .with_model(llm.clone())
        .with_description("A child.")
        .build();

    let root = Agent::builder("root", "You are a human, with feelings and emotions.")
        .with_model(llm)
        .with_sub_agents([child.clone()])
        .with_tool_sets([transfertask::new()])
        .build();

    let rt = LocalRuntime::builder(Team::new(vec![root, child])).build()?;

    let sess = Session::new()
        .with_user_message("Ask your child how they are doing and tell me what they said")
        .shared();

    let messages = rt.run(ctx, sess).await?;
    println!("{}", last_content(&messages));
    Ok(())
}
