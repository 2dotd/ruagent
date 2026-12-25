//! Ports of `thinking_test.go`, `capabilities_test.go`, the predicate rows
//! of `thinking_binding_test.go` and `speed_test.go` validation rows.

use super::*;
use crate::config::ModelConfigExt;
use crate::provider::options::{apply, with_max_tokens, with_no_thinking};
use serde_json::json;

const DEFAULT_TEST_MODEL: &str = "claude-sonnet-4-6";
const NON_ADAPTIVE_TEST_MODEL: &str = "claude-haiku-4-5";

pub(crate) fn opts(v: Value) -> ProviderOpts {
    match v {
        Value::Object(m) => m.into_iter().collect(),
        Value::Null => ProviderOpts::new(),
        other => panic!("opts must be an object: {other}"),
    }
}

pub(crate) fn client_with_model(model: &str, budget: Option<ThinkingBudget>, o: Value) -> Client {
    let mut cfg = ModelConfig::new("anthropic", model);
    cfg.thinking_budget = budget;
    cfg.provider_opts = opts(o);
    Client::bare(cfg, Default::default())
}

fn client_with(budget: Option<ThinkingBudget>, o: Value) -> Client {
    client_with_model(DEFAULT_TEST_MODEL, budget, o)
}

fn tokens(n: i64) -> Option<ThinkingBudget> {
    Some(ThinkingBudget::tokens(n))
}

fn eff(e: &str) -> Option<ThinkingBudget> {
    Some(ThinkingBudget::effort(e))
}

fn budget(effort: &str, tokens: i64) -> ThinkingBudget {
    ThinkingBudget {
        effort: effort.into(),
        tokens,
    }
}

#[test]
fn test_anthropic_thinking_display() {
    for (name, o, want) in [
        ("nil opts", Value::Null, None),
        ("empty opts", json!({}), None),
        ("key missing", json!({"other": "foo"}), None),
        (
            "summarized",
            json!({"thinking_display": "summarized"}),
            Some("summarized"),
        ),
        (
            "omitted",
            json!({"thinking_display": "omitted"}),
            Some("omitted"),
        ),
        (
            "display",
            json!({"thinking_display": "display"}),
            Some("display"),
        ),
        (
            "case insensitive",
            json!({"thinking_display": "SUMMARIZED"}),
            Some("summarized"),
        ),
        (
            "whitespace trimmed",
            json!({"thinking_display": "  omitted  "}),
            Some("omitted"),
        ),
        (
            "invalid string",
            json!({"thinking_display": "not-a-valid-value"}),
            None,
        ),
        ("non-string value", json!({"thinking_display": 42}), None),
        ("bool value", json!({"thinking_display": true}), None),
    ] {
        assert_eq!(anthropic_thinking_display(&opts(o)), want, "{name}");
    }
}

#[test]
fn test_validate_thinking_display() {
    for (name, model, o, want_err) in [
        ("no thinking_display", "claude-sonnet-5", Value::Null, ""),
        (
            "summarized on adaptive model",
            "claude-sonnet-5",
            json!({"thinking_display": "summarized"}),
            "",
        ),
        (
            "omitted on adaptive model",
            "claude-opus-4-7",
            json!({"thinking_display": "omitted"}),
            "",
        ),
        (
            "display on token-thinking model",
            "claude-sonnet-4-5",
            json!({"thinking_display": "display"}),
            "",
        ),
        (
            "display on claude-sonnet-5",
            "claude-sonnet-5",
            json!({"thinking_display": "display"}),
            r#"does not support thinking_display: "display""#,
        ),
        (
            "display on claude-opus-4-7",
            "claude-opus-4-7",
            json!({"thinking_display": "display"}),
            r#"does not support thinking_display: "display""#,
        ),
        (
            "invalid value ignored",
            "claude-sonnet-5",
            json!({"thinking_display": "bogus"}),
            "",
        ),
        (
            "display with supported fallback",
            "claude-sonnet-4-5",
            json!({"thinking_display": "display", "fallbacks": ["claude-haiku-4-5"]}),
            "",
        ),
        (
            "display with unsupported fallback",
            "claude-sonnet-4-5",
            json!({"thinking_display": "display", "fallbacks": ["claude-haiku-4-5", "claude-sonnet-4-6"]}),
            r#"model "claude-sonnet-4-6" does not support thinking_display: "display""#,
        ),
        (
            "display with default fallbacks",
            "claude-sonnet-4-5",
            json!({"thinking_display": "display", "fallbacks": "default"}),
            "",
        ),
    ] {
        let mut cfg = ModelConfig::new("anthropic", model);
        cfg.provider_opts = opts(o);
        let got = validate_thinking_display(&cfg);
        if want_err.is_empty() {
            assert!(got.is_ok(), "{name}: {got:?}");
        } else {
            let err = got.expect_err(name).to_string();
            assert!(err.contains(want_err), "{name}: {err}");
        }
    }
}

struct Row {
    name: &'static str,
    model: &'static str,
    budget: Option<ThinkingBudget>,
    opts: Value,
    max_tokens: i64,
    enabled: bool,
    adaptive: bool,
    tokens: i64,
    effort: &'static str,
    display: &'static str,
}

impl Row {
    fn new(name: &'static str, budget: Option<ThinkingBudget>, max_tokens: i64) -> Self {
        Self {
            name,
            model: DEFAULT_TEST_MODEL,
            budget,
            opts: Value::Null,
            max_tokens,
            enabled: false,
            adaptive: false,
            tokens: 0,
            effort: "",
            display: "",
        }
    }
    fn model(mut self, m: &'static str) -> Self {
        self.model = m;
        self
    }
    fn opts(mut self, o: Value) -> Self {
        self.opts = o;
        self
    }
    fn adaptive(mut self, effort: &'static str, display: &'static str) -> Self {
        self.enabled = true;
        self.adaptive = true;
        self.effort = effort;
        self.display = display;
        self
    }
    fn tokens(mut self, n: i64, display: &'static str) -> Self {
        self.enabled = true;
        self.tokens = n;
        self.display = display;
        self
    }

    fn check(&self, beta: bool) {
        let c = client_with_model(self.model, self.budget.clone(), self.opts.clone());
        let mut body = Map::new();
        let mut betas = vec![];
        let got = c.apply_thinking_config(&mut body, &mut betas, self.max_tokens, beta);
        let name = self.name;
        if !beta {
            assert_eq!(got, self.enabled, "{name}");
        }
        let thinking = body.get("thinking").cloned().unwrap_or(Value::Null);
        if !self.enabled {
            assert!(
                !matches!(thinking["type"].as_str(), Some("adaptive" | "enabled")),
                "{name}: {thinking}"
            );
            return;
        }
        let display = thinking
            .get("display")
            .and_then(Value::as_str)
            .unwrap_or("");
        if self.adaptive {
            assert_eq!(thinking["type"], "adaptive", "{name}");
            assert_eq!(body["output_config"]["effort"], self.effort, "{name}");
        } else {
            assert_eq!(thinking["type"], "enabled", "{name}");
            assert_eq!(thinking["budget_tokens"], self.tokens, "{name}");
        }
        assert_eq!(display, self.display, "{name}");
        if self.display.is_empty() {
            assert!(
                thinking.get("display").is_none(),
                "{name}: display must be omitted"
            );
        }
    }
}

#[test]
fn test_apply_thinking_config() {
    let rows = [
        Row::new("nil budget disables thinking", None, 8192),
        Row::new("token budget below minimum is ignored", tokens(500), 8192),
        Row::new(
            "token budget above max_tokens is ignored",
            tokens(9000),
            8192,
        ),
        Row::new(
            "adaptive high effort without display defaults to summarized",
            eff("adaptive"),
            8192,
        )
        .adaptive("high", "summarized"),
        Row::new("adaptive with display=summarized", eff("adaptive"), 8192)
            .opts(json!({"thinking_display": "summarized"}))
            .adaptive("high", "summarized"),
        Row::new("adaptive with display=omitted", eff("adaptive/low"), 8192)
            .opts(json!({"thinking_display": "omitted"}))
            .adaptive("low", "omitted"),
        Row::new("token budget without display", tokens(2048), 8192).tokens(2048, ""),
        Row::new("token budget with display=display", tokens(2048), 8192)
            .opts(json!({"thinking_display": "display"}))
            .tokens(2048, "display"),
        Row::new("invalid display value is ignored", tokens(2048), 8192)
            .opts(json!({"thinking_display": "bogus"}))
            .tokens(2048, ""),
        Row::new(
            "opus-4-6 token budget auto-switches to adaptive",
            tokens(4096),
            8192,
        )
        .model("claude-opus-4-6")
        .adaptive("high", "summarized"),
        Row::new(
            "opus-4-7 token budget auto-switches to adaptive",
            tokens(4096),
            8192,
        )
        .model("claude-opus-4-7")
        .adaptive("high", "summarized"),
        Row::new(
            "opus-4-6 dated variant token budget auto-switches to adaptive",
            tokens(8000),
            16384,
        )
        .model("claude-opus-4-6-20251101")
        .opts(json!({"thinking_display": "summarized"}))
        .adaptive("high", "summarized"),
        Row::new(
            "opus-4-6 explicit adaptive budget is preserved",
            eff("adaptive/low"),
            8192,
        )
        .model("claude-opus-4-6")
        .adaptive("low", "summarized"),
        Row::new(
            "plain effort level on adaptive model uses adaptive",
            eff("high"),
            8192,
        )
        .adaptive("high", "summarized"),
        Row::new(
            "fable-5 effort level defaults display to summarized",
            eff("max"),
            8192,
        )
        .model("claude-fable-5")
        .adaptive("max", "summarized"),
        Row::new(
            "fable-5 explicit omitted display is preserved",
            eff("high"),
            8192,
        )
        .model("claude-fable-5")
        .opts(json!({"thinking_display": "omitted"}))
        .adaptive("high", "omitted"),
        Row::new(
            "effort level on non-adaptive model falls back to token budget",
            eff("medium"),
            16384,
        )
        .model("claude-haiku-4-5")
        .tokens(8192, ""),
        Row::new(
            "effort high on non-adaptive model maps to 16384 tokens",
            eff("high"),
            32768,
        )
        .model("claude-haiku-4-5")
        .tokens(16384, ""),
        Row::new(
            "adaptive budget on non-adaptive model falls back to token budget",
            eff("adaptive"),
            32768,
        )
        .model("claude-haiku-4-5")
        .tokens(16384, ""),
        Row::new(
            "non-adaptive token fallback keeps display",
            eff("low"),
            8192,
        )
        .model("claude-haiku-4-5")
        .opts(json!({"thinking_display": "omitted"}))
        .tokens(2048, "omitted"),
        Row::new(
            "non-adaptive token fallback dropped when exceeding max_tokens",
            eff("high"),
            8192,
        )
        .model("claude-haiku-4-5"),
        Row::new(
            "sonnet-4-5 effort falls back to token budget",
            eff("high"),
            32768,
        )
        .model("claude-sonnet-4-5")
        .tokens(16384, ""),
    ];
    for r in &rows {
        r.check(false);
    }
}

#[test]
fn test_apply_beta_thinking_config() {
    let rows = [
        Row::new("nil budget leaves params untouched", None, 8192),
        Row::new("adaptive with display", eff("adaptive/medium"), 8192)
            .opts(json!({"thinking_display": "display"}))
            .adaptive("medium", "display"),
        Row::new("token budget with display=omitted", tokens(4096), 8192)
            .opts(json!({"thinking_display": "omitted"}))
            .tokens(4096, "omitted"),
        Row::new(
            "invalid token budget leaves params untouched",
            tokens(100),
            8192,
        ),
        Row::new(
            "opus-4-6 token budget auto-switches to adaptive",
            tokens(4096),
            8192,
        )
        .model("claude-opus-4-6")
        .adaptive("high", "summarized"),
        Row::new(
            "opus-4-7 token budget auto-switches to adaptive with display",
            tokens(4096),
            8192,
        )
        .model("claude-opus-4-7")
        .opts(json!({"thinking_display": "omitted"}))
        .adaptive("high", "omitted"),
        Row::new(
            "plain effort on adaptive model uses adaptive",
            eff("high"),
            8192,
        )
        .adaptive("high", "summarized"),
        Row::new(
            "fable-5 effort level defaults display to summarized",
            eff("xhigh"),
            8192,
        )
        .model("claude-fable-5")
        .adaptive("xhigh", "summarized"),
        Row::new(
            "effort on non-adaptive model falls back to token budget",
            eff("medium"),
            16384,
        )
        .model("claude-haiku-4-5")
        .tokens(8192, ""),
        Row::new(
            "adaptive on non-adaptive model falls back to token budget with display",
            eff("adaptive"),
            32768,
        )
        .model("claude-haiku-4-5")
        .opts(json!({"thinking_display": "omitted"}))
        .tokens(16384, "omitted"),
    ];
    for r in &rows {
        r.check(true);
    }
    // Beta with nil budget never writes thinking.
    let c = client_with(None, Value::Null);
    let mut body = Map::new();
    c.apply_thinking_config(&mut body, &mut vec![], 8192, true);
    assert!(body.is_empty());
}

#[test]
fn progress_updates_add_the_beta_header() {
    let c = client_with_model(
        "claude-opus-5-5",
        eff("high"),
        json!({"thinking_display": "updates"}),
    );
    let mut betas = vec![];
    c.apply_thinking_config(&mut Map::new(), &mut betas, 8192, true);
    assert_eq!(betas, vec![BETA_THINKING_DISPLAY_UPDATES]);
}

#[test]
fn test_adjust_max_tokens_for_thinking() {
    assert_eq!(
        client_with(None, Value::Null)
            .adjust_max_tokens_for_thinking(8192)
            .unwrap(),
        8192
    );
    assert_eq!(
        client_with(eff("adaptive"), Value::Null)
            .adjust_max_tokens_for_thinking(8192)
            .unwrap(),
        8192
    );
    assert_eq!(
        client_with(tokens(2048), Value::Null)
            .adjust_max_tokens_for_thinking(8192)
            .unwrap(),
        8192
    );
    assert_eq!(
        client_with(tokens(16384), Value::Null)
            .adjust_max_tokens_for_thinking(8192)
            .unwrap(),
        16384 + 8192
    );

    let mut c = client_with(tokens(16384), Value::Null);
    c.cfg.model_config.max_tokens = Some(8192);
    let err = c
        .adjust_max_tokens_for_thinking(8192)
        .unwrap_err()
        .to_string();
    assert!(err.contains("max_tokens"), "{err}");

    let c = client_with_model("claude-opus-4-6", tokens(16384), Value::Null);
    assert_eq!(c.adjust_max_tokens_for_thinking(8192).unwrap(), 8192);
    let mut c = client_with_model("claude-opus-4-7-20251101", tokens(16384), Value::Null);
    c.cfg.model_config.max_tokens = Some(8192);
    assert_eq!(c.adjust_max_tokens_for_thinking(8192).unwrap(), 8192);
}

#[test]
fn test_resolve_thinking_budget() {
    assert_eq!(
        client_with_model("claude-opus-4-7", None, Value::Null).resolve_thinking_budget(),
        None
    );
    let c = client_with_model(DEFAULT_TEST_MODEL, tokens(4096), Value::Null);
    assert_eq!(c.resolve_thinking_budget(), tokens(4096));
    let c = client_with_model(DEFAULT_TEST_MODEL, eff("high"), Value::Null);
    assert_eq!(c.resolve_thinking_budget(), eff("high"));

    let c = client_with_model("claude-opus-4-6", tokens(4096), Value::Null);
    assert_eq!(c.resolve_thinking_budget(), eff("adaptive"));
    assert_eq!(
        c.cfg.model_config.thinking_budget,
        tokens(4096),
        "original is not mutated"
    );

    let c = client_with_model("claude-opus-4-7", eff("adaptive/low"), Value::Null);
    assert_eq!(c.resolve_thinking_budget(), eff("adaptive/low"));

    for (name, b, want) in [
        ("effort high -> 16384", "high", 16384),
        ("effort medium -> 8192", "medium", 8192),
        ("effort low -> 2048", "low", 2048),
        ("adaptive -> 16384 (high)", "adaptive", 16384),
        ("adaptive/low -> 2048", "adaptive/low", 2048),
    ] {
        let c = client_with_model(NON_ADAPTIVE_TEST_MODEL, eff(b), Value::Null);
        assert_eq!(
            c.resolve_thinking_budget(),
            tokens(want),
            "haiku-4-5 {name}"
        );
    }

    for (name, b) in [
        ("thinking_budget: 0", budget("", 0)),
        ("thinking_budget: none", budget("none", 0)),
        ("effort=none with stray tokens", budget("none", 99)),
        ("negative tokens", budget("", -5)),
    ] {
        let c = client_with_model("claude-opus-4-7", Some(b.clone()), Value::Null);
        assert_eq!(
            c.resolve_thinking_budget(),
            Some(b),
            "opus-4-7 {name} passes through"
        );
    }
}

#[test]
fn claude5_defaults_and_requires_thinking() {
    // Prefix-checking models think by default; a disabled budget on a
    // model that requires thinking becomes adaptive/low.
    let c = client_with_model("claude-opus-5-5", None, Value::Null);
    assert_eq!(c.resolve_thinking_budget(), eff("adaptive"));
    let c = client_with_model("claude-opus-5-5", eff("none"), Value::Null);
    assert_eq!(c.resolve_thinking_budget(), eff("adaptive/low"));
    let c = client_with_model("claude-opus-5", eff("none"), Value::Null);
    assert_eq!(c.resolve_thinking_budget(), eff("none"));
    // Defaults turn none into WithNoThinking; Claude 5.x gets it back.
    let mut cfg = ModelConfig::new("anthropic", "claude-sonnet-5");
    cfg.thinking_budget = None;
    let c = Client::bare(cfg, apply(&[with_no_thinking()]));
    assert_eq!(c.thinking_budget(), eff("none"));
    assert!(!c.request_thinks());
    // A token budget coerced to adaptive on Claude 5.x sends no effort.
    let c = client_with_model("claude-sonnet-5", tokens(4096), Value::Null);
    assert!(!c.sends_effort());
    let mut body = Map::new();
    assert!(c.apply_thinking_config(&mut body, &mut vec![], 8192, false));
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert!(body.get("output_config").is_none());
}

#[test]
fn test_floor_max_tokens_for_no_thinking() {
    let client = |o: Vec<crate::provider::options::Opt>| {
        Client::bare(ModelConfig::new("anthropic", DEFAULT_TEST_MODEL), apply(&o))
    };
    assert_eq!(
        client(vec![with_no_thinking(), with_max_tokens(20)]).floor_max_tokens_for_no_thinking(20),
        NO_THINKING_MIN_OUTPUT_TOKENS
    );
    assert_eq!(
        client(vec![with_no_thinking()]).floor_max_tokens_for_no_thinking(8192),
        8192
    );
    assert_eq!(
        client(vec![with_no_thinking()])
            .floor_max_tokens_for_no_thinking(NO_THINKING_MIN_OUTPUT_TOKENS),
        NO_THINKING_MIN_OUTPUT_TOKENS
    );
    assert_eq!(
        client(vec![with_max_tokens(20)]).floor_max_tokens_for_no_thinking(20),
        20
    );
}

#[test]
fn test_interleaved_thinking_enabled() {
    for (name, o, want) in [
        ("nil opts", Value::Null, false),
        ("missing key", json!({"other": true}), false),
        ("bool true", json!({"interleaved_thinking": true}), true),
        ("bool false", json!({"interleaved_thinking": false}), false),
        ("string true", json!({"interleaved_thinking": "true"}), true),
        (
            "string false",
            json!({"interleaved_thinking": "false"}),
            false,
        ),
        ("string no", json!({"interleaved_thinking": "no"}), false),
        ("int 0", json!({"interleaved_thinking": 0}), false),
        ("int 1", json!({"interleaved_thinking": 1}), true),
        (
            "unsupported type",
            json!({"interleaved_thinking": []}),
            false,
        ),
    ] {
        assert_eq!(
            client_with(None, o).interleaved_thinking_enabled(),
            want,
            "{name}"
        );
    }
}

#[test]
fn test_claude5_predicates() {
    for (model, default_thinking, requires, checks_prefix, no_sampling) in [
        ("claude-haiku-5-5", true, false, true, true),
        ("claude-opus-5", true, false, false, true),
        ("claude-opus-5-5", true, true, true, true),
        ("claude-sonnet-5", true, false, false, true),
        ("claude-sonnet-5-5", true, true, true, true),
        ("claude-fable-5", true, true, false, true),
        ("claude-fable-5-1", true, true, true, true),
        ("claude-mythos-5", true, true, false, true),
        ("claude-mythos-5-1", true, true, false, true),
        ("claude-opus-5-5@20261001", true, true, true, true),
    ] {
        assert_eq!(uses_default_thinking(model), default_thinking, "{model}");
        assert_eq!(requires_thinking(model), requires, "{model}");
        assert_eq!(checks_thinking_prefix(model), checks_prefix, "{model}");
        assert_eq!(rejects_sampling(model), no_sampling, "{model}");
    }
    assert!(requires_thinking("claude-mythos-5-preview"));
}

#[test]
fn validate_thinking_prefix_mismatch_and_speed() {
    let cfg = |o: Value| {
        let mut c = ModelConfig::new("anthropic", DEFAULT_TEST_MODEL);
        c.provider_opts = opts(o);
        c
    };
    assert!(validate_thinking_options(&cfg(json!({"thinking_prefix_mismatch": "error"}))).is_ok());
    assert!(
        validate_thinking_options(&cfg(json!({"thinking_prefix_mismatch": "drop_block"}))).is_ok()
    );
    let err =
        validate_thinking_options(&cfg(json!({"thinking_prefix_mismatch": "keep"}))).unwrap_err();
    assert!(err
        .to_string()
        .contains("thinking_prefix_mismatch must be error or drop_block"));

    for ok in [
        Value::Null,
        json!({"speed": ""}),
        json!({"speed": "fast"}),
        json!({"speed": "standard"}),
    ] {
        assert!(validate_speed(&cfg(ok.clone())).is_ok(), "{ok}");
    }
    for bad in [json!({"speed": "turbo"}), json!({"speed": true})] {
        let err = validate_speed(&cfg(bad)).unwrap_err().to_string();
        assert!(err.contains("speed must be fast or standard"), "{err}");
    }
}

#[test]
fn thinking_binding_rows() {
    // Explicit option wins; prefix-checking models (or fallbacks) default to drop_block.
    let c = client_with_model(
        "claude-sonnet-4-6",
        eff("high"),
        json!({"thinking_prefix_mismatch": "error"}),
    );
    assert_eq!(c.thinking_binding_behavior().as_deref(), Some("error"));
    assert_eq!(
        client_with_model("claude-opus-5-5", None, Value::Null)
            .thinking_binding_behavior()
            .as_deref(),
        Some("drop_block")
    );
    assert_eq!(
        client_with_model(
            "claude-opus-5",
            None,
            json!({"fallbacks": ["claude-opus-5-5"]})
        )
        .thinking_binding_behavior()
        .as_deref(),
        Some("drop_block")
    );
    assert_eq!(
        client_with_model("claude-sonnet-4-6", None, Value::Null).thinking_binding_behavior(),
        None
    );

    let mut body = Map::new();
    body.insert(
        "thinking".into(),
        json!({"type": "adaptive", "display": "summarized"}),
    );
    let mut betas = vec![];
    client_with_model("claude-opus-5-5", None, Value::Null)
        .apply_thinking_binding(&mut body, &mut betas);
    assert_eq!(
        body["thinking"]["block_binding"],
        json!({"prefix_mismatch_behavior": "drop_block"})
    );
    assert_eq!(betas, vec![BETA_THINKING_BINDING_CONTROLS]);

    // Thinking omitted: only the beta header, thinking is not turned on.
    let mut body = Map::new();
    let mut betas = vec![];
    client_with_model(
        "claude-sonnet-4-5",
        None,
        json!({"thinking_prefix_mismatch": "error"}),
    )
    .apply_thinking_binding(&mut body, &mut betas);
    assert!(body.get("thinking").is_none());
    assert_eq!(betas.len(), 1);
}

#[test]
fn apply_speed_rows() {
    let mut body = Map::new();
    let mut betas = vec![];
    apply_speed(&mut body, &mut betas, &opts(json!({"speed": "standard"})));
    assert!(body.is_empty() && betas.is_empty());
    apply_speed(&mut body, &mut betas, &opts(json!({"speed": "fast"})));
    assert_eq!(body["speed"], "fast");
    assert_eq!(betas, vec![BETA_FAST_MODE]);
}
