//! `sdk-gen --dir sdk/typescript`: regenerates the TypeScript SDK sources
//! (`src/generated/*.ts`) and JSON Schemas (`schemas/*.json`) from the
//! package's JSON Schemas (Go: `go run ./sdk/typescript/gen`).
//!
//! Toolset tool lists come from `--from-registry` (build ruagent's builtin
//! toolsets, Go `collectToolsets`), `--toolsets FILE` (JSON: camelCase
//! toolset name → tool names), or default to the package's
//! `src/generated/toolsets.ts`. `--rust-rules` re-derives the override
//! schemas and the Toolset union from the Rust config sources.

use std::path::PathBuf;
use std::process::ExitCode;

use ruagent_sdk_gen::{generate, write_dir};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut dir = PathBuf::from("sdk/typescript");
    let mut toolsets_file: Option<PathBuf> = None;
    let mut from_registry = false;
    let mut rust_rules = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a.trim_start_matches('-') == "from-registry" {
            from_registry = true;
            continue;
        }
        if a.trim_start_matches('-') == "rust-rules" {
            rust_rules = true;
            continue;
        }
        let flag = a.trim_start_matches('-');
        let (name, inline) = match flag.split_once('=') {
            Some((n, v)) => (n.to_string(), Some(v.to_string())),
            None => (flag.to_string(), None),
        };
        let value = match inline {
            Some(v) => v,
            None => args
                .next()
                .ok_or_else(|| format!("flag needs an argument: -{name}"))?,
        };
        match name.as_str() {
            "dir" => dir = value.into(),
            "toolsets" => toolsets_file = Some(value.into()),
            _ => return Err(format!("flag provided but not defined: -{name}").into()),
        }
    }
    let mut input = ruagent_sdk_gen::schema::Input::read(&dir, toolsets_file.as_deref())?;
    if from_registry {
        let work = std::env::temp_dir().join(format!("ruagent-ts-sdk-{}", std::process::id()));
        std::fs::create_dir_all(&work)?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let ctx = ruagent_core::Context::background();
        let collected = rt.block_on(ruagent_sdk_gen::toolsets::collect_toolsets(
            &ctx,
            &ruagent_sdk_gen::toolsets::default_specs(),
            &work,
        ));
        let _ = std::fs::remove_dir_all(&work);
        input.toolsets = collected?;
    }
    if rust_rules {
        ruagent_sdk_gen::builder::rebuild_with_rust_rules(&mut input.defs)?;
    }
    let out = generate(&input.defs, &input.toolsets)?;
    write_dir(&dir.join("src").join("generated"), ".ts", &out.sources)?;
    write_dir(&dir.join("schemas"), ".json", &out.schemas)?;
    Ok(())
}
