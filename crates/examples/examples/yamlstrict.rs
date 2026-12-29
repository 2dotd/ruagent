//! Port of docker-agent `examples/golibrary/yamlstrict`: load third-party
//! YAML with explicit provider/toolset registries in strict mode, so the
//! config gets exactly the capabilities listed here.
//!
//! Usage: `cargo run -p ruagent-examples --example yamlstrict -- <agent.yaml | oci-reference>`

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::anyhow;
use ruagent_configload::config::ocisource;
use ruagent_configload::config::references::is_oci_reference;
use ruagent_configload::config::requirements::UnsupportedError;
use ruagent_configload::config::source::{new_file_source, DynSource};
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::tools::ToolSet;
use ruagent_core::Context;
use ruagent_examples::{last_content, notify_context};
use ruagent_model::provider::factory::{adapt, Registry};
use ruagent_model::provider::{anthropic, openai};
use ruagent_runtime::runtime::{LocalRuntime, Runtime};
use ruagent_runtime::session::Session;
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::LoadOptions;
use ruagent_teamloader::registry::{creator, new_toolset_registry};
use ruagent_teamloader::toolsets::creators::{api_creator, fetch_creator};
use ruagent_tools::builtin::think::ThinkToolSet;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 {
        eprintln!("usage: yamlstrict <agent.yaml | oci-reference>");
        std::process::exit(1);
    }
    let ctx = notify_context();
    if let Err(err) = run(&ctx, &args[1]).await {
        eprintln!("{err}");
    }
}

async fn run(ctx: &Context, reference: &str) -> anyhow::Result<()> {
    // Pick the source type explicitly. `config::sources` resolves any kind
    // of reference (files, directories, URLs, OCI, aliases).
    let source: DynSource = if is_oci_reference(reference) {
        Arc::new(ocisource::new(reference))
    } else {
        new_file_source(reference)
    };

    let providers = Registry::new(HashMap::from([
        ("anthropic".to_string(), adapt(anthropic::new_client)),
        ("openai".to_string(), adapt(openai::new_client)),
    ]));

    let toolsets = new_toolset_registry(HashMap::from([
        ("api".to_string(), api_creator()),
        ("fetch".to_string(), fetch_creator()),
        (
            "think".to_string(),
            creator(|| async { ThinkToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) }),
        ),
    ]));

    let run_config = RuntimeConfig::default();
    // Strict: reject anything else the YAML relies on (other provider types,
    // other toolset types, every optional feature). Allow a feature
    // explicitly, e.g. `with_strict([Feature::Skills])`, only after weighing
    // what it lets the config reach on the host.
    let opts = LoadOptions::new()
        .with_provider_registry(Some(providers))
        .with_toolset_registry(toolsets)
        .with_strict([]);

    let loaded = match load_with_config(ctx, &source, &run_config, opts).await {
        Ok(loaded) => loaded,
        Err(err) => {
            if err.downcast_ref::<UnsupportedError>().is_some() {
                return Err(anyhow!("this binary cannot run {reference}:\n{err}"));
            }
            return Err(err);
        }
    };
    let team = loaded
        .team
        .ok_or_else(|| anyhow!("loader returned no team"))?;

    let rt = LocalRuntime::builder((*team).clone()).build()?;
    let sess = Session::new()
        .with_user_message("Introduce yourself in one sentence.")
        .shared();
    let messages = rt.run(ctx, sess).await?;
    println!("{}", last_content(&messages));
    Ok(())
}
