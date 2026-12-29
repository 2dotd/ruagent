//! Port of docker-agent `examples/golibrary/stream`: consume the runtime
//! event stream instead of waiting for the final messages.

use std::sync::Arc;

use ruagent_core::Context;
use ruagent_examples::{default_env, model_config, notify_context};
use ruagent_model::provider::openai;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::{Event, LocalRuntime, ResumeRequest, Runtime};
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

    let mut events = rt.run_stream(ctx, sess);
    while let Some(event) = events.recv().await {
        match event {
            Event::AgentChoice {
                ctx: a, content, ..
            } => {
                eprintln!("Agent {}: {content}", a.agent_name)
            }
            Event::StreamStarted { .. } => eprintln!("Stream started for session"),
            Event::StreamStopped { .. } => eprintln!("Stream stopped for session"),
            Event::ToolCallConfirmation { .. } => {
                rt.resume(ctx, ResumeRequest::approve_autonomous())
            }
            Event::ToolCall { tool_call, .. } => {
                eprintln!("Tool call: {}", tool_call.function.name)
            }
            Event::ToolCallResponse { response, .. } => {
                eprintln!("Tool call response: {response}")
            }
            // etc...
            _ => {}
        }
    }
    Ok(())
}
