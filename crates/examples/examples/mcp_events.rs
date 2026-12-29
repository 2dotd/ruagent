//! Port of docker-agent `examples/mcp-events`: an experimental MCP Events
//! push demo server. Stdio by default (stdin/stdout carry JSON-RPC), or
//! Streamable HTTP with `--listen 127.0.0.1:8080` (loopback only: the server
//! is unauthenticated). See the agent YAMLs next to this file.

use ruagent_examples::mcp_events;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let mut listen = String::new();
    while let Some(a) = args.next() {
        match a.trim_start_matches('-').split_once('=') {
            Some(("listen", v)) => listen = v.to_string(),
            None if a.trim_start_matches('-') == "listen" => {
                listen = args.next().unwrap_or_default()
            }
            _ => {
                eprintln!("flag provided but not defined: {a}");
                std::process::exit(2);
            }
        }
    }
    let ctx = CancellationToken::new();
    let result = if listen.is_empty() {
        let stdin = tokio::io::BufReader::new(tokio::io::stdin());
        mcp_events::run(&ctx, stdin, mcp_events::stdout_sink()).await
    } else {
        let stop = ctx.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            stop.cancel();
        });
        mcp_events::http::run(ctx, &listen).await
    };
    if let Err(err) = result {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
