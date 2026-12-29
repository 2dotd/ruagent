//! Port of docker-agent `examples/golibrary/simple`: one agent, one
//! question, print the final answer. Needs `OPENAI_API_KEY`.

use std::sync::Arc;

use ruagent_core::Context;
use ruagent_examples::{default_env, last_content, model_config, notify_context};
use ruagent_model::provider::openai;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::{LocalRuntime, Runtime};
use ruagent_runtime::session::Session;
use ruagent_runtime::team::Team;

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

    let human = Agent::builder("root", "You are a human, with feelings and emotions.")
        .with_model(Arc::new(llm))
        .with_description("A human.")
        .build();

    let rt = LocalRuntime::builder(Team::new(vec![human])).build()?;

    let sess = Session::new()
        .with_user_message("How are you doing?")
        .shared();

    let messages = rt.run(ctx, sess).await?;
    println!("{}", last_content(&messages));
    Ok(())
}
