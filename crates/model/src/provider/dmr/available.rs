//! Port of `dmr/available.go`: DMR HTTP API model-availability checks.

use ruagent_core::Context;

use crate::httpclient::HttpClient;
use crate::provider::dmr::dmrmodels::list_models_at;

/// Go `ModelNotAvailableError`: returned at client-creation time when the
/// requested model is not pulled in Docker Model Runner and the `docker model`
/// CLI could not be used to offer a pull. Failing here replaces the raw HTTP
/// 404 the chat endpoint would otherwise return at message time.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("model {model} is not pulled in Docker Model Runner\n\nTo resolve this, you can:\n  - Pull it first: docker model pull {model}\n  - Or choose a model that is already available (see `docker model ls`).")]
pub struct ModelNotAvailableError {
    pub model: String,
}

impl ModelNotAvailableError {
    /// Go `ModelPullErrorSummary`: the concise one-liner used when this error
    /// is nested as the cause of another error (e.g. config.AutoModelFallback),
    /// so the full multi-line guidance is not duplicated.
    pub fn model_pull_error_summary(&self) -> String {
        format!("model {} is not pulled in Docker Model Runner", self.model)
    }
}

/// Go `checkModelAvailable`: verifies through the DMR HTTP API that a model
/// is pulled locally. It is the fallback used when `docker model status`
/// fails (missing or broken CLI plugin) and the CLI-based inspect/pull flow
/// is therefore unusable.
// Go keeps this package-private; the consumer (`client.rs`) lands in the
// next slice, so the dead-code allow is temporary.
#[allow(dead_code)]
pub(crate) async fn check_model_available(
    ctx: &Context,
    http: &HttpClient,
    base_url: &str,
    model: &str,
) -> ruagent_core::Result<()> {
    let available = match list_models_at(ctx, http, base_url).await {
        Ok(ids) => ids,
        Err(e) => {
            return Err(anyhow::anyhow!(
                "cannot query Docker Model Runner at {base_url} (is it installed and running? \
                 https://docs.docker.com/ai/model-runner/get-started/): {e}"
            )
            .into());
        }
    };
    if !model_available(&available, model) {
        return Err(anyhow::Error::new(ModelNotAvailableError {
            model: model.to_string(),
        })
        .into());
    }
    Ok(())
}

/// Go `modelAvailable`: reports whether model matches one of the locally-
/// available IDs. An untagged model (e.g. "ai/qwen3") matches any tag of the
/// same repository, mirroring how `docker model` resolves references; a model
/// with an explicit tag requires an exact match.
#[allow(dead_code)] // see check_model_available
pub(crate) fn model_available(available: &[String], model: &str) -> bool {
    if available.iter().any(|id| id == model) {
        return true;
    }
    if model_repo(model) != model {
        return false;
    }
    available.iter().any(|id| model_repo(id) == model)
}

/// Go `modelRepo`: returns the repository portion of a DMR model ID, dropping
/// a trailing ":<tag>" suffix. A trailing colon is only treated as a tag
/// separator when the suffix has no slash, so a registry host:port like
/// "registry:5000/ai/x" is preserved.
#[allow(dead_code)] // see check_model_available
fn model_repo(id: &str) -> &str {
    match id.rfind(':') {
        Some(i) if !id[i + 1..].contains('/') => &id[..i],
        _ => id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::dmr::dmrmodels::is_not_installed_error;
    use ruagent_core::Error;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Port of `TestErrIndicatesNotInstalled` (available_test.go). Go also
    /// asserts the nil-error case; RU's [`is_not_installed_error`] takes a
    /// `&str`, so the empty string stands in for nil (ledger deviation).
    #[test]
    fn err_indicates_not_installed() {
        assert!(!is_not_installed_error(""));
        assert!(!is_not_installed_error("dial tcp: connection refused"));

        // The exact message the docker CLI printed when the test suite was
        // written, and a variant with different usage text around it: detection
        // must not depend on the full message staying byte-identical.
        assert!(is_not_installed_error(
            "unknown flag: --json\n\nUsage:  docker [OPTIONS] COMMAND [ARG...]\n\nRun 'docker --help' for more information"
        ));
        assert!(is_not_installed_error(
            "some prefix\nunknown flag: --json\nsome other usage text"
        ));
    }

    /// Port of `TestModelAvailable` (available_test.go): table-driven Go, so
    /// one Rust fn asserting all 6 rows plus the nil-list case inline.
    #[test]
    fn model_available_matching() {
        let available: Vec<String> = [
            "ai/embeddinggemma:latest",
            "ai/qwen3:latest",
            "registry:5000/ai/foo:latest",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();

        assert!(model_available(&available, "ai/qwen3:latest"));
        // untagged matches any tag of the repository
        assert!(model_available(&available, "ai/qwen3"));
        assert!(!model_available(&available, "ai/qwen3:Q4_K_M"));
        assert!(!model_available(&available, "ai/other"));
        // host:port colon is not a tag separator
        assert!(model_available(&available, "registry:5000/ai/foo"));
        assert!(!model_available(&available, ""));

        assert!(!model_available(&[], "ai/qwen3"));
    }

    /// Port of `TestCheckModelAvailable` (available_test.go): 3 Go subcases
    /// inline. The Go "endpoint unreachable" case injects a sentinel dial
    /// error via a custom RoundTripper and asserts `errors.Is`; RU points at
    /// a closed loopback port instead (instant connection-refused, no DNS)
    /// and asserts the wrapped message carries the cause text.
    #[tokio::test]
    async fn check_model_available_via_api() {
        let ctx = Context::background();
        let http = HttpClient::new();

        // "model pulled"
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"data":[{"id":"ai/qwen3:latest"}]}"#),
            )
            .mount(&server)
            .await;
        let err = check_model_available(&ctx, &http, &format!("{}/", server.uri()), "ai/qwen3")
            .await
            .err();
        assert!(err.is_none(), "unexpected error: {err:?}");

        // "model not pulled"
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"data":[{"id":"ai/gemma3:latest"}]}"#),
            )
            .mount(&server)
            .await;
        let err = check_model_available(&ctx, &http, &format!("{}/", server.uri()), "ai/qwen3")
            .await
            .expect_err("expected an error");
        // Go: var notAvailable *ModelNotAvailableError; require.ErrorAs
        let Error::Other(cause) = &err else {
            panic!("expected Error::Other, got {err:?}");
        };
        let not_available = cause
            .downcast_ref::<ModelNotAvailableError>()
            .expect("ModelNotAvailableError cause");
        assert_eq!(not_available.model, "ai/qwen3");
        assert!(err.to_string().contains("not pulled in Docker Model Runner"));
        assert!(err.to_string().contains("docker model pull ai/qwen3"));

        // "endpoint unreachable": a bound-then-dropped loopback port gives an
        // instant connection-refused without touching DNS.
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let err = check_model_available(
            &ctx,
            &http,
            &format!("http://127.0.0.1:{port}/"),
            "ai/qwen3",
        )
        .await
        .expect_err("expected an error");
        assert!(
            err.to_string().contains("cannot query Docker Model Runner"),
            "{err}"
        );
        assert!(
            err.to_string()
                .contains("https://docs.docker.com/ai/model-runner/get-started/"),
            "{err}"
        );
        assert!(err.to_string().contains("querying DMR models endpoint"), "{err}");
    }
}
