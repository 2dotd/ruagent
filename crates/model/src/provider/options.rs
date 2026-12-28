//! Port of `pkg/model/provider/options`: functional options for provider construction.

use std::sync::Arc;

use futures::future::BoxFuture;
use ruagent_core::Context;

use crate::config::{Providers, StructuredOutput};
use crate::httpclient::{HttpClient, Middleware};
use crate::modelsdev::Store;

/// Request-time bearer-token resolution (`options.TokenSource`).
pub type TokenSource =
    Arc<dyn Fn(&Context) -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

/// `options.Opt`. `None` entries are skipped by [`apply`], like nil Go opts.
pub type Opt = Option<Arc<dyn Fn(&mut ModelOptions) + Send + Sync>>;

fn opt(f: impl Fn(&mut ModelOptions) + Send + Sync + 'static) -> Opt {
    Some(Arc::new(f))
}

#[derive(Clone, Default)]
pub struct ModelOptions {
    gateway: String,
    gateway_set: bool,
    structured_output_set: bool,
    encrypted_config: String,
    structured_output: Option<StructuredOutput>,
    generating_title: bool,
    compacting: bool,
    text_only: bool,
    no_thinking: bool,
    auxiliary_no_thinking: bool,
    disable_auto_pull: bool,
    max_tokens: i64,
    max_tokens_inheritable: bool,
    providers: Option<Arc<Providers>>,
    models_dev_store: Option<Arc<Store>>,
    /// Go `transportWrapper`; reqwest has no RoundTripper, so it is an outermost middleware.
    transport_wrapper: Option<Arc<dyn Middleware>>,
    token_source: Option<TokenSource>,
    openai_vendor: bool,
    defer_chatgpt_auth: bool,
}

impl std::fmt::Debug for ModelOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelOptions")
            .field("gateway", &self.gateway)
            .field("generating_title", &self.generating_title)
            .field("no_thinking", &self.no_thinking)
            .field("max_tokens", &self.max_tokens)
            .field("openai_vendor", &self.openai_vendor)
            .finish_non_exhaustive()
    }
}

impl ModelOptions {
    pub fn gateway(&self) -> &str {
        &self.gateway
    }
    pub fn encrypted_config(&self) -> &str {
        &self.encrypted_config
    }
    pub fn structured_output(&self) -> Option<&StructuredOutput> {
        self.structured_output.as_ref()
    }
    pub fn generating_title(&self) -> bool {
        self.generating_title
    }
    pub fn text_only(&self) -> bool {
        self.text_only
    }
    pub fn compacting(&self) -> bool {
        self.compacting
    }
    pub fn max_tokens(&self) -> i64 {
        self.max_tokens
    }
    pub fn max_tokens_inheritable(&self) -> bool {
        self.max_tokens_inheritable
    }
    pub fn no_thinking(&self) -> bool {
        self.no_thinking
    }
    pub fn auxiliary_no_thinking(&self) -> bool {
        self.auxiliary_no_thinking
    }
    pub fn disable_auto_pull(&self) -> bool {
        self.disable_auto_pull
    }
    pub fn providers(&self) -> Option<&Providers> {
        self.providers.as_deref()
    }
    pub fn models_dev_store(&self) -> Option<&Store> {
        self.models_dev_store.as_deref()
    }
    pub fn openai_vendor(&self) -> bool {
        self.openai_vendor
    }
    pub fn token_source(&self) -> Option<&TokenSource> {
        self.token_source.as_ref()
    }
    pub fn transport_wrapper(&self) -> Option<&Arc<dyn Middleware>> {
        self.transport_wrapper.as_ref()
    }
    pub fn defer_chatgpt_auth(&self) -> bool {
        self.defer_chatgpt_auth
    }

    /// Port of `WrapTransport`: the wrapper runs before every client middleware.
    pub fn wrap_transport(&self, client: HttpClient) -> HttpClient {
        match &self.transport_wrapper {
            Some(w) => client.with_outer_middleware(w.clone()),
            None => client,
        }
    }

    /// Mutable state is owned values in Rust, so a clone is already deep;
    /// shared services (store, wrapper, token source) stay shared via `Arc`.
    pub fn deep_clone(&self) -> ModelOptions {
        let mut c = self.clone();
        c.providers = self.providers.as_deref().map(|p| Arc::new(p.clone()));
        c
    }
}

/// Go `options.ForEvaluator` (options.go:173): apply the caller opts, then
/// the evaluator's explicit models-gateway bypass.
pub fn for_evaluator(cfg: &ruagent_config::latest::EvaluatorConfig, opts: &[Opt]) -> ModelOptions {
    let mut m = apply(opts);
    if cfg.bypass_models_gateway {
        if let Some(o) = with_gateway("") {
            o(&mut m);
        }
    }
    m
}

pub fn apply(opts: &[Opt]) -> ModelOptions {
    let mut m = ModelOptions::default();
    for o in opts.iter().flatten() {
        o(&mut m);
    }
    m
}

pub fn with_deferred_chatgpt_auth() -> Opt {
    opt(|m| m.defer_chatgpt_auth = true)
}
pub fn with_gateway(gateway: impl Into<String>) -> Opt {
    let g = gateway.into();
    opt(move |m| {
        m.gateway = g.clone();
        m.gateway_set = true;
    })
}
pub fn with_encrypted_config(v: impl Into<String>) -> Opt {
    let v = v.into();
    opt(move |m| m.encrypted_config = v.clone())
}
/// Tool-mode structured output is enforced by the runtime, so it is dropped here.
pub fn with_structured_output(so: Option<StructuredOutput>) -> Opt {
    opt(move |m| {
        m.structured_output_set = true;
        m.structured_output = so.clone().filter(|s| !StructuredOutput::tool_mode(Some(s)));
    })
}
pub fn with_generating_title() -> Opt {
    opt(|m| m.generating_title = true)
}
pub fn with_text_only() -> Opt {
    opt(|m| m.text_only = true)
}
pub fn with_compacting() -> Opt {
    opt(|m| m.compacting = true)
}
pub fn with_max_tokens(n: i64) -> Opt {
    opt(move |m| {
        m.max_tokens = n;
        m.max_tokens_inheritable = false;
    })
}
pub fn with_auxiliary_max_tokens(n: i64) -> Opt {
    opt(move |m| {
        m.max_tokens = n;
        m.max_tokens_inheritable = true;
    })
}
pub fn with_no_thinking() -> Opt {
    opt(|m| m.no_thinking = true)
}
pub fn with_auxiliary_no_thinking() -> Opt {
    opt(|m| {
        m.no_thinking = true;
        m.auxiliary_no_thinking = true;
    })
}
pub fn with_disable_auto_pull() -> Opt {
    opt(|m| m.disable_auto_pull = true)
}
pub fn with_providers(p: Providers) -> Opt {
    let p = Arc::new(p);
    opt(move |m| m.providers = Some(p.clone()))
}
fn with_providers_arc(p: Arc<Providers>) -> Opt {
    opt(move |m| m.providers = Some(p.clone()))
}
pub fn with_models_dev_store(s: Arc<Store>) -> Opt {
    opt(move |m| m.models_dev_store = Some(s.clone()))
}
/// Trusted internal state set once by the registry; never from user config.
pub fn with_openai_vendor(v: bool) -> Opt {
    opt(move |m| m.openai_vendor = v)
}
pub fn with_token_source(s: TokenSource) -> Opt {
    opt(move |m| m.token_source = Some(s.clone()))
}
pub fn with_http_transport_wrapper(w: Arc<dyn Middleware>) -> Opt {
    opt(move |m| m.transport_wrapper = Some(w.clone()))
}

/// Port of `FromModelOptions`; later opts override earlier ones when applied.
pub fn from_model_options(m: &ModelOptions) -> Vec<Opt> {
    let mut out = vec![];
    if m.gateway_set {
        out.push(with_gateway(m.gateway.clone()));
    }
    if !m.encrypted_config.is_empty() {
        out.push(with_encrypted_config(m.encrypted_config.clone()));
    }
    if m.structured_output_set {
        out.push(with_structured_output(m.structured_output.clone()));
    }
    if m.generating_title {
        out.push(with_generating_title());
    }
    if m.text_only {
        out.push(with_text_only());
    }
    if m.compacting {
        out.push(with_compacting());
    }
    if m.no_thinking {
        out.push(if m.auxiliary_no_thinking {
            with_auxiliary_no_thinking()
        } else {
            with_no_thinking()
        });
    }
    if m.disable_auto_pull {
        out.push(with_disable_auto_pull());
    }
    if m.max_tokens != 0 {
        out.push(if m.max_tokens_inheritable {
            with_auxiliary_max_tokens(m.max_tokens)
        } else {
            with_max_tokens(m.max_tokens)
        });
    }
    if let Some(p) = m.providers.as_ref().filter(|p| !p.is_empty()) {
        out.push(with_providers_arc(p.clone()));
    }
    if let Some(s) = &m.models_dev_store {
        out.push(with_models_dev_store(s.clone()));
    }
    if let Some(w) = &m.transport_wrapper {
        out.push(with_http_transport_wrapper(w.clone()));
    }
    if let Some(t) = &m.token_source {
        out.push(with_token_source(t.clone()));
    }
    if m.defer_chatgpt_auth {
        out.push(with_deferred_chatgpt_auth());
    }
    if m.openai_vendor {
        out.push(with_openai_vendor(true));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderConfig;
    use crate::httpclient::{HttpResult, Next};
    use serde_json::json;

    struct Passthrough;
    #[async_trait::async_trait]
    impl Middleware for Passthrough {
        async fn handle(&self, ctx: &Context, req: reqwest::Request, next: Next<'_>) -> HttpResult {
            next.run(ctx, req).await
        }
    }

    fn passthrough() -> Arc<dyn Middleware> {
        Arc::new(Passthrough)
    }

    fn so(mode: &str) -> StructuredOutput {
        StructuredOutput {
            name: "x".into(),
            schema: [("type".to_string(), json!("object"))].into(),
            mode: mode.into(),
            ..Default::default()
        }
    }

    #[test]
    fn apply_empty_in_order_and_skips_nil() {
        let m = apply(&[]);
        assert!(m.gateway().is_empty() && !m.generating_title());
        let m = apply(&[
            with_gateway("first"),
            with_gateway("second"),
            with_max_tokens(42),
        ]);
        assert_eq!((m.gateway(), m.max_tokens()), ("second", 42));
        let m = apply(&[None, with_gateway("gw")]);
        assert_eq!(m.gateway(), "gw");
    }

    #[test]
    fn transport_wrapper_nil_by_default_and_roundtrips() {
        assert!(ModelOptions::default().transport_wrapper().is_none());
        let src = apply(&[with_http_transport_wrapper(passthrough())]);
        let dst = apply(&from_model_options(&src));
        assert!(Arc::ptr_eq(
            src.transport_wrapper().unwrap(),
            dst.transport_wrapper().unwrap()
        ));
        assert!(apply(&from_model_options(&ModelOptions::default()))
            .transport_wrapper()
            .is_none());
    }

    #[test]
    fn disable_auto_pull_roundtrips() {
        let src = apply(&[with_disable_auto_pull()]);
        assert!(apply(&from_model_options(&src)).disable_auto_pull());
    }

    #[test]
    fn structured_output_mode_handling() {
        assert!(apply(&[with_structured_output(None)])
            .structured_output()
            .is_none());
        assert_eq!(
            apply(&[with_structured_output(Some(so("")))]).structured_output(),
            Some(&so(""))
        );
        assert_eq!(
            apply(&[with_structured_output(Some(so("native")))]).structured_output(),
            Some(&so("native"))
        );
        assert!(apply(&[with_structured_output(Some(so("tool")))])
            .structured_output()
            .is_none());
        // Later tool-mode opt clears an earlier native one.
        assert!(apply(&[
            with_structured_output(Some(so(""))),
            with_structured_output(Some(so("tool")))
        ])
        .structured_output()
        .is_none());
    }

    #[tokio::test]
    async fn token_source_roundtrips() {
        let src: TokenSource = Arc::new(|_| Box::pin(async { Ok("token".to_string()) }));
        let dst = apply(&from_model_options(&apply(&[with_token_source(src)])));
        assert_eq!(
            (dst.token_source().unwrap())(&Context::background())
                .await
                .unwrap(),
            "token"
        );
    }

    #[test]
    fn compacting_roundtrips() {
        let dst = apply(&from_model_options(&apply(&[with_compacting()])));
        assert!(dst.compacting() && !dst.generating_title());
    }

    #[test]
    fn clone_preserves_services_and_explicit_clears() {
        let store = Arc::new(Store::new());
        let w = passthrough();
        let m = apply(&[
            with_models_dev_store(store.clone()),
            with_http_transport_wrapper(w.clone()),
            with_gateway("old"),
            with_gateway(""),
            with_structured_output(None),
        ]);
        let probe = apply(&from_model_options(&m.deep_clone()));
        assert!(std::ptr::eq(probe.models_dev_store().unwrap(), &*store));
        assert!(Arc::ptr_eq(probe.transport_wrapper().unwrap(), &w));
        assert!(probe.gateway().is_empty());
        assert!(probe.gateway_set && probe.structured_output_set);
    }

    #[test]
    fn clone_preserves_numeric_types_and_isolation() {
        let values = json!({"minimum": 9007199254740993i64, "maximum": 18446744073709551615u64, "small": -7, "fraction": 0.1, "nested": [{"limit": 9007199254740993i64}]});
        let obj: crate::config::ProviderOpts =
            values.as_object().unwrap().clone().into_iter().collect();
        let mut providers = Providers::new();
        providers.insert(
            "custom".into(),
            ProviderConfig {
                provider_opts: obj.clone(),
                ..Default::default()
            },
        );
        let mut m = apply(&[
            with_structured_output(Some(StructuredOutput {
                schema: obj.clone(),
                ..Default::default()
            })),
            with_providers(providers),
        ]);
        for _ in 0..3 {
            let c = m.deep_clone();
            assert_eq!(c.structured_output().unwrap().schema, obj);
            assert_eq!(c.providers().unwrap()["custom"].provider_opts, obj);
            m = apply(&from_model_options(&c));
        }
        let mut c = m.deep_clone();
        c.structured_output
            .as_mut()
            .unwrap()
            .schema
            .get_mut("nested")
            .unwrap()[0]["limit"] = json!(0);
        assert_eq!(
            m.structured_output().unwrap().schema["nested"][0]["limit"],
            json!(9007199254740993i64)
        );
        assert_eq!(obj["maximum"].as_u64(), Some(u64::MAX));
    }

    #[test]
    fn max_tokens_propagation_and_roundtrip() {
        for (name, opts, want, inh) in [
            ("ordinary", vec![with_max_tokens(64)], 64, false),
            ("auxiliary", vec![with_auxiliary_max_tokens(128)], 128, true),
            (
                "ordinary last",
                vec![with_auxiliary_max_tokens(128), with_max_tokens(64)],
                64,
                false,
            ),
            (
                "auxiliary last",
                vec![with_max_tokens(64), with_auxiliary_max_tokens(128)],
                128,
                true,
            ),
            (
                "ordinary zero unchanged",
                vec![with_max_tokens(64), with_max_tokens(0)],
                0,
                false,
            ),
        ] {
            let original = apply(&opts);
            let cloned = original.deep_clone();
            let replayed = from_model_options(&cloned);
            assert_eq!(replayed.len(), usize::from(want != 0), "{name}");
            for m in [&original, &cloned, &apply(&replayed)] {
                assert_eq!(
                    (m.max_tokens(), m.max_tokens_inheritable()),
                    (want, inh),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn auxiliary_no_thinking_roundtrips() {
        let dst = apply(&from_model_options(&apply(&[with_auxiliary_no_thinking()])));
        assert!(dst.no_thinking() && dst.auxiliary_no_thinking());
        let configured = apply(&from_model_options(&apply(&[with_no_thinking()])));
        assert!(configured.no_thinking() && !configured.auxiliary_no_thinking());
    }
}
