//! Port of `pkg/evaluator/provider/provider.go`: constructs independently
//! configured evaluator clients. Credentials are obtained from the env on
//! each evaluation, not during construction.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Error};
use reqwest::Url;
use ruagent_core::Context;
use ruagent_platform::environment::Provider as EnvProvider;
use ruagent_platform::evaluator::Evaluator;
use serde_json::Value;

use crate::config::environment as mirror_env;
use crate::config::ModelConfig;
use crate::httpclient::HttpClient;
use crate::provider::modelsgateway::gateway;
use crate::provider::options::{self, Opt};

use ruagent_config::latest::EvaluatorConfig;

mod client;
mod google;
mod openai;
#[cfg(test)]
mod tests;
mod typesafe;
mod usage;

pub use typesafe::Assessment;

use client::EvaluatorClient;

pub const DEFAULT_BASE_URL: &str = "https://api.typesafe.ai";
pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const GOOGLE_BASE_URL: &str = "https://generativelanguage.googleapis.com";

/// Go `provider.defaultTimeout` (provider.go:33).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Go `roundingTolerance` (typesafe.go:16): the API may round each
/// probability and the weighted score independently.
pub(crate) const ROUNDING_TOLERANCE: f64 = 1e-3;

/// Go `googleSumTolerance` (typesafe.go:18): documented Gemini examples sum
/// to 0.999 and 1.01, so probabilities are rounded more coarsely.
pub(crate) const GOOGLE_SUM_TOLERANCE: f64 = 0.02;

/// Go `maxResponseBytes` (typesafe.go:14).
pub(crate) const MAX_RESPONSE_BYTES: usize = 1 << 20;

/// Concrete evaluator client, the Go `*typesafe` / `*openAI` / `*google`
/// returned by [`new`]; tests type-assert on the Go concrete types.
pub(crate) enum Backend {
    Typesafe(typesafe::Typesafe),
    OpenAI(openai::OpenAI),
    Google(google::Google),
}

impl Backend {
    /// The Go `evaluator.Evaluator` interface value.
    pub fn into_evaluator(self) -> Arc<dyn Evaluator> {
        match self {
            Backend::Typesafe(b) => Arc::new(b),
            Backend::OpenAI(b) => Arc::new(b),
            Backend::Google(b) => Arc::new(b),
        }
    }
}

/// Go `provider.New` (provider.go:36): builds a reusable client from a
/// resolved evaluator configuration.
pub async fn new(
    ctx: &Context,
    cfg: &EvaluatorConfig,
    env: Option<Arc<dyn EnvProvider>>,
    opts: Vec<Opt>,
) -> Result<Arc<dyn Evaluator>, Error> {
    new_backend(ctx, cfg, env, opts)
        .await
        .map(|b| b.into_evaluator())
}

/// Go `provider.New` returning the concrete backend (Go tests assert the
/// concrete types with `client.(*typesafe)`).
pub(crate) async fn new_backend(
    ctx: &Context,
    cfg: &EvaluatorConfig,
    env: Option<Arc<dyn EnvProvider>>,
    opts: Vec<Opt>,
) -> Result<Backend, Error> {
    if let Err(e) = cfg.validate() {
        tracing::debug!(error = %e, "invalid evaluator configuration");
        return Err(anyhow!("invalid evaluator configuration"));
    }
    let (default_url, path, default_token_key): (&str, &str, &str) = match cfg.provider.as_str() {
        "typesafe" => (DEFAULT_BASE_URL, "/v1/systemone", "TYPESAFE_API_KEY"),
        "openai" => (OPENAI_BASE_URL, "/v1/decisions", "OPENAI_API_KEY"),
        "google" => (GOOGLE_BASE_URL, "/v1beta/decisions", "GOOGLE_API_KEY"),
        _ => return Err(anyhow!("unsupported evaluator provider")),
    };
    let env = match env {
        Some(env) => env,
        None => return Err(anyhow!("evaluator environment provider is required")),
    };

    // cmp.Or(cfg.BaseURL, defaultURL)
    let base_url = if cfg.base_url.is_empty() {
        default_url.to_string()
    } else {
        cfg.base_url.clone()
    };
    let mut endpoint = cfg.endpoint.clone();
    if endpoint.is_empty() {
        endpoint = base_url.trim_end_matches('/').to_string();
        if (cfg.provider == "openai" && endpoint.ends_with("/v1"))
            || (cfg.provider == "google" && endpoint.ends_with("/v1beta"))
        {
            endpoint.push_str("/decisions");
        } else {
            endpoint.push_str(path);
        }
    }
    let mut base_url = base_url;
    if !cfg.endpoint.is_empty() {
        // cfg.validate() already rejected an unparseable endpoint; Go ignores
        // the parse error and reads the zero URL, which cannot happen.
        let u = Url::parse(&endpoint).map_err(|_| anyhow!("invalid evaluator endpoint"))?;
        let host = u.host_str().unwrap_or_default();
        let port_suffix = u.port().map(|p| format!(":{p}")).unwrap_or_default();
        base_url = format!("{}://{host}{port_suffix}", u.scheme());
        if cfg.provider == "openai" && endpoint == format!("{OPENAI_BASE_URL}/decisions") {
            base_url = OPENAI_BASE_URL.to_string();
        }
    }

    let model_opts = options::for_evaluator(cfg, &opts);
    let gateway_url = model_opts.gateway().to_string();
    if !gateway_url.is_empty() {
        // Go: err || scheme || host || userinfo || fragment all collapse into
        // this one error.
        let parse = Url::parse(&gateway_url);
        let valid = match &parse {
            Ok(u) => {
                (u.scheme() == "http" || u.scheme() == "https")
                    && !u.host_str().is_none_or(str::is_empty)
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.fragment().is_none()
            }
            Err(_) => false,
        };
        if !valid {
            return Err(anyhow!(GATEWAY_URL_ERROR));
        }
        let ctx_env = Arc::new(CtxEnv {
            ctx: ctx.clone(),
            inner: env.clone(),
        }) as Arc<dyn mirror_env::Provider>;
        gateway::verify_docker_gateway_auth(Some(&ctx_env), &gateway_url).await?;
    }

    let cost = cfg.cost.clone();
    let mut client = HttpClient::new().no_redirect();
    // Go's evaluator client is a plain http.Client: no SDK retry policy.
    client.retry = crate::httpclient::RetryPolicy::none();
    let client = if model_opts.gateway().is_empty() {
        model_opts.wrap_transport(client)
    } else {
        client
    };
    // OpenAI's base URL carries a version suffix; the others do not.
    let mut official_pricing = endpoint == format!("{OPENAI_BASE_URL}/decisions");
    if cfg.provider != "openai" {
        official_pricing = endpoint == format!("{default_url}{path}");
    }
    let timeout = if cfg.timeout.is_zero() {
        DEFAULT_TIMEOUT
    } else {
        cfg.timeout.duration().to_std()
    };

    let connection = EvaluatorClient {
        client,
        env,
        endpoint,
        token_key: if cfg.token_key.is_empty() {
            default_token_key.to_string()
        } else {
            cfg.token_key.clone()
        },
        model: cfg.model.clone(),
        timeout,
        cost,
        official_pricing,
        provider: cfg.provider.clone(),
        base_url,
        model_opts,
    };

    let mut assessment = Assessment {
        result_type: cfg.r#type.clone(),
        question_type: cfg.r#type.clone(),
        probability_keys: Vec::new(),
        sum_tolerance: ROUNDING_TOLERANCE,
    };
    if cfg.provider == "google" {
        assessment.sum_tolerance = GOOGLE_SUM_TOLERANCE;
    }
    match cfg.r#type.as_str() {
        "boolean" => assessment.question_type = "noul".into(),
        "choice" => assessment.probability_keys = cfg.choices.keys().cloned().collect(),
        "score" => {
            assessment.probability_keys = (0..cfg.levels.len()).map(|i| i.to_string()).collect();
        }
        _ => {}
    }

    if cfg.provider == "openai" {
        return Ok(Backend::OpenAI(openai::new_openai(
            connection, assessment, cfg,
        )?));
    }
    let mut question = serde_json::Map::new();
    question.insert(
        "type".into(),
        Value::String(assessment.question_type.clone()),
    );
    question.insert(
        "instructions".into(),
        Value::String(cfg.instructions.clone()),
    );
    match cfg.r#type.as_str() {
        "choice" => {
            question.insert("criteria".into(), serde_json::to_value(&cfg.choices)?);
        }
        "score" => {
            question.insert("criteria".into(), serde_json::to_value(&cfg.levels)?);
        }
        _ => {}
    }
    let question = serde_json::to_vec(&Value::Object(question))
        .map_err(|_| anyhow!("invalid evaluator question"))?;
    let backend = typesafe::Typesafe {
        client: connection,
        assessment,
        question,
    };
    if cfg.provider == "google" {
        return Ok(Backend::Google(google::Google { typesafe: backend }));
    }
    Ok(Backend::Typesafe(backend))
}

const GATEWAY_URL_ERROR: &str =
    "evaluator gateway must be an HTTP(S) URL without credentials or fragment";

/// Go threads the request `context.Context` through
/// `environment.Provider.Get`; the model crate's mirror trait has no ctx.
/// The evaluator keeps the platform (ctx-aware) provider and re-injects the
/// captured ctx when the gateway layer calls the mirror trait, so per-call
/// gateway tokens (e.g. the Docker Desktop token) still resolve with the
/// request context attached.
pub(crate) struct CtxEnv {
    ctx: Context,
    inner: Arc<dyn EnvProvider>,
}

#[async_trait::async_trait]
impl mirror_env::Provider for CtxEnv {
    async fn get(&self, name: &str) -> Option<String> {
        self.inner.get(&self.ctx, name).await
    }
}

/// ModelConfig for the gateway layer: Go builds
/// `&latest.ModelConfig{Provider, Model, BaseURL}` from the evaluator client.
pub(crate) fn gateway_model_config(provider: &str, model: &str, base_url: &str) -> ModelConfig {
    ModelConfig {
        provider: provider.to_string(),
        model: model.to_string(),
        base_url: base_url.to_string(),
        ..Default::default()
    }
}
