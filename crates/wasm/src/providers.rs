//! Port of `providers.go` (`demoFactories`, `openaiFactory`), `vertex.go`
//! (`wantsVertexAI`), `cloud.go` / `cloud_off.go` (`cloudFactories`,
//! `googleFactory`, `cloudDMR`) and the provider half of `small.go` /
//! `small_off.go` (`registerProviders`).
//!
//! Go picks the cloud and small variants with build tags; here they are the
//! `cloud` flag and [`Profile`] so one host binary can serve every profile.
//! Credentials come from the session env only: no credential chain, ADC or
//! host discovery.

use std::collections::HashMap;
use std::sync::Arc;

use futures::FutureExt;
use ruagent_core::{Error, Result};
use ruagent_model::config::{environment, ModelConfig};
use ruagent_model::provider::contracts::ModelProvider;
use ruagent_model::provider::factory::{adapt, Factory, Registry};
use ruagent_model::provider::options::{self, TokenSource};
use ruagent_model::provider::vertexai::modelgarden;
use ruagent_model::provider::{anthropic, bedrock, dmr, gemini, openai};

use crate::audit::Profile;

/// Go `vertexTokenEnv`: the session env key holding the Google OAuth access
/// token for Vertex AI when the model sets no `token_key`.
pub const VERTEX_TOKEN_ENV: &str = "GOOGLE_OAUTH_ACCESS_TOKEN";

fn boxed<P: ModelProvider + 'static>(r: Result<P>) -> Result<Box<dyn ModelProvider>> {
    r.map(|p| Box::new(p) as Box<dyn ModelProvider>)
}

/// Go `strconv.ParseBool`; anything else is false (Go ignores the error).
fn parse_bool(v: &str) -> bool {
    matches!(v, "1" | "t" | "T" | "TRUE" | "true" | "True")
}

/// Go `wantsVertexAI`: the Vertex detection of `gemini.NewClient` plus the
/// Model Garden publisher, without building a Vertex client.
pub async fn wants_vertex_ai(cfg: &ModelConfig, env: &dyn environment::Provider) -> bool {
    let use_vertex_env = parse_bool(
        &env.get("GOOGLE_GENAI_USE_VERTEXAI")
            .await
            .unwrap_or_default(),
    );
    let set = |k: &str| cfg.provider_opts.get(k).is_some_and(|v| !v.is_null());
    let publisher = cfg
        .provider_opts
        .get("publisher")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    set("project")
        || set("location")
        || use_vertex_env
        || (!publisher.is_empty() && !publisher.eq_ignore_ascii_case("google"))
}

/// The Vertex token source: the model's `token_key` (or
/// [`VERTEX_TOKEN_ENV`]) read from the session env on every request.
fn vertex_token_source(cfg: &ModelConfig, env: Arc<dyn environment::Provider>) -> TokenSource {
    let key = if cfg.token_key.is_empty() {
        VERTEX_TOKEN_ENV.to_string()
    } else {
        cfg.token_key.clone()
    };
    Arc::new(move |_ctx| {
        let (env, key) = (env.clone(), key.clone());
        async move {
            match env.get(&key).await {
                Some(token) if !token.is_empty() => Ok(token),
                _ => Err(format!(
                    "vertex AI in the browser requires an OAuth access token in the session env ({key})"
                )),
            }
        }
        .boxed()
    })
}

/// Go `googleFactory`. With `cloud` (Go `cloud.go`): Gemini through the
/// Gemini API with an API key, and Vertex AI (Gemini, or Model Garden when a
/// publisher is set) with an OAuth token from the session env. Without it
/// (Go `cloud_off.go`): Vertex-shaped models are rejected before the Vertex
/// backend would look for default credentials.
pub fn google_factory(cloud: bool) -> Factory {
    Arc::new(move |ctx, cfg, env, opts| {
        async move {
            if !wants_vertex_ai(&cfg, env.as_ref()).await {
                return boxed(gemini::new_client(ctx, cfg, env, opts).await);
            }
            if !cloud {
                return Err(Error::Provider(format!(
                    "vertex AI in the browser requires a cloud build and an OAuth access token in the session env ({VERTEX_TOKEN_ENV} or token_key)"
                )));
            }
            let source = vertex_token_source(&cfg, env.clone());
            if modelgarden::is_model_garden_config(Some(&cfg)) {
                return boxed(
                    modelgarden::new_client_with_token_source(ctx, cfg, env, Some(source), opts)
                        .await,
                );
            }
            let mut opts = opts;
            opts.push(options::with_token_source(source));
            boxed(gemini::new_client(ctx, cfg, env, opts).await)
        }
        .boxed()
    })
}

/// Go `cloudDMR`: Docker Model Runner through an explicit http(s)
/// `base_url` only; there is no host CLI, socket or `MODEL_RUNNER_HOST`.
pub fn check_cloud_dmr(cfg: &ModelConfig) -> Result<()> {
    let ok = url::Url::parse(&cfg.base_url).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty())
    }) && !ruagent_platform::catalog::is_default_endpoint("dmr", &cfg.base_url);
    if ok {
        Ok(())
    } else {
        Err(Error::Provider(
            "dmr in the browser requires an explicit http(s) base_url".into(),
        ))
    }
}

fn cloud_dmr() -> Factory {
    Arc::new(|ctx, cfg, env, opts| {
        async move {
            check_cloud_dmr(&cfg)?;
            boxed(dmr::new_client(ctx, cfg, env, opts).await)
        }
        .boxed()
    })
}

/// Go `cloudFactories`: empty unless `cloud`. Deviation: Go's js build of
/// bedrock only accepts a bearer token; the native client keeps its own
/// credential resolution, so hosts should pass `token_key` /
/// `AWS_BEARER_TOKEN_BEDROCK` in the session env.
pub fn cloud_factories(cloud: bool) -> HashMap<String, Factory> {
    if !cloud {
        return HashMap::new();
    }
    HashMap::from([
        ("amazon-bedrock".to_string(), adapt(bedrock::new_client)),
        ("dmr".to_string(), cloud_dmr()),
    ])
}

/// Go `registerProviders`: Google plus the cloud providers, except in the
/// small profile, which adds nothing.
fn register_providers(factories: &mut HashMap<String, Factory>, profile: Profile, cloud: bool) {
    if profile == Profile::Small {
        return;
    }
    factories.insert("google".into(), google_factory(cloud));
    factories.extend(cloud_factories(cloud));
}

/// Go `demoFactories`: OpenAI-compatible providers and Anthropic in every
/// profile, plus the profile-specific ones.
pub fn demo_factories(profile: Profile, cloud: bool) -> HashMap<String, Factory> {
    // Go `openaiFactory`.
    let openai_factory = adapt(openai::new_client);
    let mut factories: HashMap<String, Factory> = HashMap::from([
        ("anthropic".to_string(), adapt(anthropic::new_client)),
        ("openai".to_string(), openai_factory.clone()),
        ("openai_chatcompletions".to_string(), openai_factory.clone()),
        ("openai_responses".to_string(), openai_factory),
    ]);
    register_providers(&mut factories, profile, cloud);
    factories
}

/// Go `demoProviders`.
pub fn demo_providers(profile: Profile, cloud: bool) -> Arc<Registry> {
    Registry::new(demo_factories(profile, cloud))
}
