//! Port of docker-agent `examples/golibrary/tool`: a custom Go-style tool
//! (`add`) with a typed argument struct.

use std::sync::Arc;

use ruagent_core::tools::{Tool, ToolCallResult};
use ruagent_core::Context;
use ruagent_examples::{default_env, last_content, model_config, notify_context};
use ruagent_model::provider::openai;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::{LocalRuntime, Runtime};
use ruagent_runtime::session::Session;
use ruagent_runtime::team::Team;
use ruagent_tools::handler::new_handler;
use serde::Deserialize;
use serde_json::json;

#[tokio::main]
async fn main() {
    let ctx = notify_context();
    if let Err(err) = run(&ctx).await {
        eprintln!("{err}");
    }
}

#[derive(Debug, Deserialize)]
struct AddNumbersArgs {
    a: i64,
    b: i64,
}

async fn add_numbers(_ctx: Context, p: AddNumbersArgs) -> ruagent_core::Result<ToolCallResult> {
    println!("Adding numbers {} {}", p.a, p.b);
    Ok(ToolCallResult::success((p.a + p.b).to_string()))
}

async fn run(ctx: &Context) -> anyhow::Result<()> {
    let llm = openai::new_client(
        ctx.clone(),
        model_config("openai", "gpt-4o"),
        default_env(ctx),
        Vec::new(),
    )
    .await?;

    // Go `tools.MustSchemaFor[AddNumbersArgs]()`; ruagent has no reflection
    // so the schema is written out.
    let parameters = json!({
        "type": "object",
        "properties": {
            "a": {"type": "integer"},
            "b": {"type": "integer"}
        },
        "required": ["a", "b"],
        "additionalProperties": false
    });
    let tool_add_numbers = Tool {
        name: "add".into(),
        category: "compute".into(),
        description: "Add two numbers".into(),
        handler: Some(new_handler(parameters.clone(), add_numbers)),
        parameters,
        ..Default::default()
    };

    let calculator = Agent::builder("root", "You are a human, with feelings and emotions.")
        .with_model(Arc::new(llm))
        .with_tools([tool_add_numbers])
        .build();

    let rt = LocalRuntime::builder(Team::new(vec![calculator])).build()?;

    let sess = Session::new().with_user_message("What is 1 + 2?").shared();

    let messages = rt.run(ctx, sess).await?;
    println!("{}", last_content(&messages));
    Ok(())
}
