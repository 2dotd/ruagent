//! Port of docker-agent `examples/golibrary/renderer`: an in-process MCP
//! server attached as the remote toolset `github`, a Gemini agent that calls
//! `github_search_repositories`, and a custom renderer for that tool.
//! Needs `GOOGLE_API_KEY`.
//!
//! Deviation: printed from the event stream instead of a TUI program — see
//! `ruagent_examples::renderer`.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ruagent_core::tools::ToolSet;
use ruagent_core::Context;
use ruagent_examples::renderer::{render_repo_search, start_mcp_server};
use ruagent_examples::{default_env, model_config, notify_context};
use ruagent_mcp::toolset::Toolset;
use ruagent_model::provider::gemini;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::{Event, LocalRuntime, Runtime};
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
    let mcp_http = start_mcp_server(Duration::from_secs(3)).await?;

    // Its `search_repositories` tool is exposed as `github_search_repositories`.
    let github_tools = Toolset::new_remote(
        "github",
        &mcp_http.url,
        "streamable",
        BTreeMap::new(),
        true,
        None,
        None,
        None,
    );

    let llm = gemini::new_client(
        ctx.clone(),
        model_config("google", "gemini-4-hydrogen"),
        default_env(ctx),
        Vec::new(),
    )
    .await?;

    let assistant = Agent::builder(
        "root",
        "You help users find GitHub repositories. Whenever the user asks to find, \
         search, or list repositories, call the github_search_repositories tool \
         with a short keyword query. Always use the tool rather than answering \
         from memory, then summarize the top result in one sentence.",
    )
    .with_model(Arc::new(llm))
    .with_tool_sets([github_tools as Arc<dyn ToolSet>])
    .build();

    let team = Team::new(vec![assistant]);
    let rt = LocalRuntime::builder(team.clone()).build()?;

    // Auto-approve tools; a fixed title avoids the auto-titler.
    let sess = Session::new()
        .with_title("Repository search demo")
        .with_tools_approved(true)
        .with_user_message("Find docker repositories")
        .shared();

    let mut pending: HashMap<String, String> = HashMap::new();
    let mut events = rt.run_stream(ctx, sess);
    while let Some(event) = events.recv().await {
        match event {
            Event::ToolCall { tool_call, .. }
                if tool_call.function.name == "github_search_repositories" =>
            {
                println!(
                    "{}",
                    render_repo_search(&tool_call.function.arguments, "", 80)
                );
                pending.insert(tool_call.id, tool_call.function.arguments);
            }
            Event::ToolCallResponse {
                tool_call_id,
                response,
                ..
            } => {
                if let Some(args) = pending.remove(&tool_call_id) {
                    println!("{}", render_repo_search(&args, &response, 80));
                }
            }
            Event::AgentChoice { content, .. } => print!("{content}"),
            Event::Error { error, .. } => eprintln!("error: {error}"),
            _ => {}
        }
    }
    println!();
    team.stop_tool_sets(ctx).await?;
    Ok(())
}
