//! Port of `pkg/config/max_tokens_warning.go`: flags `max_tokens` (the output
//! cap) set so high it cannot coexist with a prompt (#3387). Advisory only;
//! each provider/model entry is checked on its own values.

use ruagent_config::latest;

use super::warning::Warning;

/// Go `suspiciousMaxTokens`.
const SUSPICIOUS_MAX_TOKENS: i64 = 100_000;

pub(crate) fn warn_max_tokens_vs_context_window(cfg: &latest::Config) {
    max_tokens_vs_context_window(cfg).iter().for_each(Warning::log);
}

/// Go `warnMaxTokensVsContextWindow`.
pub fn max_tokens_vs_context_window(cfg: &latest::Config) -> Vec<Warning> {
    let mut out = Vec::new();
    for (name, p) in &cfg.providers {
        let window = if p.provider == "dmr" {
            latest::context_size_from_provider_opts(&p.provider_opts)
        } else {
            0
        };
        max_tokens_entry(&mut out, &format!("provider {name}"), p.max_tokens, window);
    }
    for (name, m) in &cfg.models {
        max_tokens_entry(&mut out, &format!("model {name}"), m.max_tokens, m.effective_context_window());
    }
    out
}

fn max_tokens_entry(out: &mut Vec<Warning>, loc: &str, max_tokens: Option<i64>, window: i64) {
    let Some(max) = max_tokens.filter(|m| *m > 0) else {
        return;
    };
    let see = ("see", "https://github.com/docker/docker-agent/issues/3387".to_string());
    if window > 0 && max >= window {
        out.push(Warning {
            message: "max_tokens is the maximum output tokens per response, not the context window; it is >= the context window and will be clamped to leave room for the prompt. Set a smaller max_tokens to silence this",
            attrs: vec![
                ("location", loc.to_string()),
                ("max_tokens", max.to_string()),
                ("context_window", window.to_string()),
                see,
            ],
        });
    } else if window == 0 && max >= SUSPICIOUS_MAX_TOKENS {
        out.push(Warning {
            message: "max_tokens is the maximum output tokens per response, not the context window; this value is unusually large. If requests fail with 'maximum context length', lower max_tokens or set context_window to the model's real window",
            attrs: vec![("location", loc.to_string()), ("max_tokens", max.to_string()), see],
        });
    }
}
