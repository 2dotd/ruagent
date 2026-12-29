//! Port of docker-agent `examples/chat`: a very basic REPL for
//! `docker agent serve chat` (OpenAI-compatible HTTP).
//!
//! ```sh
//! ruagent serve chat ./examples/42.yaml   # listens on 127.0.0.1:8083
//! cargo run -p ruagent-examples --example chat -- [--base URL] [--model NAME] [--stream=false]
//! ```
//!
//! Type a message and press Enter; `exit`/`quit` or EOF ends the session.

use std::io::{BufRead, Write};

use ruagent_examples::chat::{ChatMessage, Client};

struct Flags {
    base: String,
    model: String,
    stream: bool,
}

/// Go `flag` parsing for `-base`, `-model`, `-stream` (single or double dash).
fn parse_flags() -> anyhow::Result<Flags> {
    let mut f = Flags {
        base: "http://127.0.0.1:8083/v1".into(),
        model: String::new(),
        stream: true,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let name = arg.trim_start_matches('-');
        let (name, inline) = match name.split_once('=') {
            Some((n, v)) => (n.to_string(), Some(v.to_string())),
            None => (name.to_string(), None),
        };
        match name.as_str() {
            "stream" => f.stream = inline.map(|v| v != "false").unwrap_or(true),
            "base" | "model" => {
                let v = match inline {
                    Some(v) => v,
                    None => args
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("flag needs an argument: -{name}"))?,
                };
                if name == "base" {
                    f.base = v
                } else {
                    f.model = v
                }
            }
            _ => anyhow::bail!("flag provided but not defined: -{name}"),
        }
    }
    Ok(f)
}

#[tokio::main]
async fn main() {
    let result = async {
        let flags = parse_flags()?;
        tokio::select! {
            r = run(flags) => r,
            _ = tokio::signal::ctrl_c() => Ok(()),
        }
    }
    .await;
    if let Err(err) = result {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

async fn run(flags: Flags) -> anyhow::Result<()> {
    let client = Client::new(&flags.base);
    // Pick a default model when none is pinned; doubles as a connectivity check.
    let model = if flags.model.is_empty() {
        client
            .pick_default_model()
            .await
            .map_err(|e| anyhow::anyhow!("listing models: {e}"))?
    } else {
        flags.model
    };
    println!(
        "Connected to {} — chatting with {model:?}. Type \"exit\" to quit.",
        flags.base
    );

    // The chat server is stateless: the client keeps the history.
    let mut history = Vec::new();
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        print!("\n> ");
        std::io::stdout().flush()?;
        let Some(line) = lines.next() else {
            println!();
            return Ok(()); // EOF
        };
        let input = line?.trim().to_string();
        if input.is_empty() {
            continue;
        }
        if input == "exit" || input == "quit" {
            return Ok(());
        }
        history.push(ChatMessage::user(input));
        let reply = client
            .chat(&model, &history, flags.stream, |s| {
                print!("{s}");
                let _ = std::io::stdout().flush();
            })
            .await?;
        history.push(ChatMessage::assistant(reply));
    }
}
