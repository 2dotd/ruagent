//! Port of docker-agent `examples/mcp-skills`: a stdio MCP server exposing
//! one `code-review` skill through the MCP Skills extension. Enable
//! `settings.experimental.mcp_skills` and run `agent-stdio.yaml`.

fn main() {
    let stdin = std::io::stdin();
    if let Err(err) =
        ruagent_examples::mcp_skills::Server::default().serve(stdin.lock(), std::io::stdout())
    {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
