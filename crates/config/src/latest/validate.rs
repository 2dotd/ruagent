//! Port of `pkg/config/latest/validate.go`.

use std::net::IpAddr;

use super::types::*;
use super::{effective_provider_type, StreamIdleTimeout};
use crate::error::{Error, Result};

impl Config {
    /// Checks Go performs inside field `UnmarshalYAML` hooks (MCP/agent
    /// toolsets validate while decoding there). Run before [`Config::validate`].
    pub(crate) fn validate_decoded(&self) -> Result<()> {
        for a in self.agents.iter() {
            for ts in &a.toolsets {
                ts.validate().map_err(|e| {
                    Error::msg(format!(
                        "failed to unmarshal agent config for {}: {e}",
                        a.name
                    ))
                })?;
            }
        }
        for (name, ts) in &self.toolsets {
            ts.validate()
                .map_err(|e| Error::msg(format!("toolsets.{name}: {e}")))?;
        }
        Ok(())
    }

    /// Go `(*Config).Validate`.
    pub fn validate(&self) -> Result<()> {
        let wrap = |prefix: String| move |e: String| Error::msg(format!("{prefix}: {e}"));
        self.validate_evaluators().map_err(Error::msg)?;
        BudgetConfig::validate(self.budget.as_ref()).map_err(wrap("budget".into()))?;
        if let Some(rt) = &self.runtime {
            StreamIdleTimeout::validate(rt.stream_idle_timeout.as_ref())
                .map_err(wrap("runtime.stream_idle_timeout".into()))?;
            rt.safety
                .validate()
                .map_err(wrap("runtime.safety".into()))?;
        }
        for (name, b) in &self.budgets {
            BudgetConfig::validate(Some(b)).map_err(wrap(format!("budgets.{name}")))?;
        }
        for (name, p) in &self.providers {
            AuthConfig::validate(p.auth.as_ref(), &p.provider)
                .map_err(wrap(format!("providers.{name}")))?;
        }
        for (name, m) in &self.models {
            StreamIdleTimeout::validate(m.stream_idle_timeout.as_ref())
                .map_err(wrap(format!("models.{name}.stream_idle_timeout")))?;
            let w = wrap(format!("models.{name}"));
            m.validate_first_available()
                .and_then(|_| {
                    validate_compaction_thresholds(
                        m.compaction_threshold,
                        m.compaction_threshold_tokens,
                    )
                })
                .and_then(|_| CostConfig::validate(m.cost.as_ref()))
                .and_then(|_| m.validate_context_window())
                .and_then(|_| {
                    AuthConfig::validate(
                        m.auth.as_ref(),
                        &effective_provider_type(m, &self.providers),
                    )
                })
                .map_err(w)?;
        }
        for (name, ts) in &self.toolsets {
            ts.validate().map_err(wrap(format!("toolsets.{name}")))?;
        }
        for (name, def) in &self.rag {
            if let Some(cfg) = &def.rag_config {
                cfg.validate().map_err(wrap(format!("rag.{name}")))?;
            }
        }
        for agent in self.agents.iter() {
            agent.validate_fallback().map_err(Error::msg)?;
            agent.validate_harness().map_err(Error::msg)?;
            agent
                .safety
                .validate()
                .map_err(wrap(format!("agents.{}.safety", agent.name)))?;
            StructuredOutput::validate(agent.structured_output.as_ref())
                .map_err(wrap(format!("agents.{}.structured_output", agent.name)))?;
            validate_compaction_thresholds(
                agent.compaction_threshold,
                agent.compaction_threshold_tokens,
            )
            .map_err(wrap(format!("agents.{}", agent.name)))?;
            if agent.add_prompt_files_depth < 0 {
                return Err(Error::msg(format!(
                    "agents.{}: add_prompt_files_depth must be >= 0, got {}",
                    agent.name, agent.add_prompt_files_depth
                )));
            }
            if let Some(b) = agent
                .budgets
                .iter()
                .find(|b| !self.budgets.contains_key(*b))
            {
                return Err(Error::msg(format!(
                    "agents.{}: budgets: unknown budget {b:?}; define it under the top-level 'budgets'",
                    agent.name
                )));
            }
            for ts in &agent.toolsets {
                ts.validate().map_err(Error::msg)?;
            }
            if let Some(h) = &agent.hooks {
                h.validate().map_err(Error::msg)?;
            }
        }
        Ok(())
    }
}

impl ModelConfig {
    pub(crate) fn validate_first_available(&self) -> std::result::Result<(), String> {
        let Some(cands) = &self.first_available else {
            return Ok(());
        };
        if cands.is_empty() {
            return Err("first_available must contain at least one candidate".into());
        }
        let conflict = |what: &str| Err(format!("first_available cannot be combined with {what}"));
        if self.stream_idle_timeout.is_some() {
            return conflict("stream_idle_timeout (set it on the candidate models instead)");
        }
        if !self.provider.is_empty() || !self.model.is_empty() {
            return conflict("provider/model");
        }
        let checks: [(bool, &str); 22] = [
            (self.temperature.is_some(), "temperature"),
            (self.max_tokens.is_some(), "max_tokens"),
            (self.top_p.is_some(), "top_p"),
            (self.frequency_penalty.is_some(), "frequency_penalty"),
            (self.presence_penalty.is_some(), "presence_penalty"),
            (!self.base_url.is_empty(), "base_url"),
            (!self.token_key.is_empty(), "token_key"),
            (self.bypass_models_gateway, "bypass_models_gateway (set it on the candidate models instead)"),
            (!self.provider_opts.is_empty(), "provider_opts"),
            (self.track_usage.is_some(), "track_usage"),
            (self.thinking_budget.is_some(), "thinking_budget"),
            (self.task_budget.is_some(), "task_budget"),
            (self.auth.is_some(), "auth"),
            (!self.routing.is_empty(), "routing"),
            (!self.title_model.is_empty(), "title_model"),
            (!self.compaction_model.is_empty(), "compaction_model"),
            (self.compaction_threshold.is_some(), "compaction_threshold"),
            (self.compaction_threshold_tokens.is_some(), "compaction_threshold_tokens"),
            (self.cost.is_some(), "cost (set it on the candidate models instead)"),
            (self.context_window.is_some(), "context_window (set it on the candidate models instead)"),
            (
                self.output_capabilities.is_some(),
                "output_capabilities (set output_capabilities.image on the candidate models instead)",
            ),
            (false, ""),
        ];
        if let Some((_, what)) = checks.iter().find(|(set, _)| *set) {
            return conflict(what);
        }
        if let Some(i) = cands.iter().position(|r| r.trim().is_empty()) {
            return Err(format!("first_available[{i}] must not be empty"));
        }
        Ok(())
    }
}

pub(crate) fn validate_compaction_thresholds(
    fraction: Option<f64>,
    tokens: Option<i64>,
) -> std::result::Result<(), String> {
    if fraction.is_some() && tokens.is_some() {
        return Err("cannot set both compaction_threshold and compaction_threshold_tokens".into());
    }
    if let Some(v) = fraction {
        if !(v > 0.0 && v <= 1.0) {
            return Err(format!(
                "compaction_threshold must be greater than 0 and at most 1, got {}",
                go_float(v)
            ));
        }
    }
    if let Some(t) = tokens.filter(|t| *t <= 0) {
        return Err(format!(
            "compaction_threshold_tokens must be greater than 0, got {t}"
        ));
    }
    Ok(())
}

/// Go `%v` for float64 (shortest repr, no trailing ".0").
pub(crate) fn go_float(v: f64) -> String {
    if v.is_finite() && v == v.trunc() && v.abs() < 1e21 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

impl AgentConfig {
    fn validate_fallback(&self) -> std::result::Result<(), String> {
        let Some(f) = &self.fallback else {
            return Ok(());
        };
        if f.retries < -1 {
            return Err(
                "fallback.retries must be >= -1 (use -1 for no retries, 0 for default)".into(),
            );
        }
        if f.cooldown.nanos() < 0 {
            return Err("fallback.cooldown must be non-negative".into());
        }
        Ok(())
    }

    fn validate_harness(&self) -> std::result::Result<(), String> {
        let Some(h) = &self.harness else {
            return Ok(());
        };
        if !self.compaction_model.is_empty() {
            return Err("compaction_model cannot be used with a harness; the harness manages its own context compaction".into());
        }
        if StructuredOutput::tool_mode(self.structured_output.as_ref()) {
            return Err("structured_output.mode 'tool' cannot be used with a harness; the harness does not run the tool loop that enforces it (use mode 'native')".into());
        }
        match h.r#type.as_str() {
            "claude-code" | "codex" | "pi" | "opencode" | "command-code" | "antigravity" => {}
            "" => return Err("harness.type is required".into()),
            t => {
                return Err(format!(
                    "unsupported harness.type {t:?} (must be one of: claude-code, codex, pi, opencode, command-code, antigravity)"
                ))
            }
        }
        if !h.effort.is_empty() {
            let e = h.effort.as_str();
            match h.r#type.as_str() {
                "claude-code" | "command-code" | "antigravity" => {
                    if !matches!(e, "low" | "medium" | "high" | "xhigh" | "max") {
                        return Err("harness.effort must be one of: low, medium, high, xhigh, max".into());
                    }
                }
                "codex" => {
                    if !matches!(e, "low" | "medium" | "high" | "xhigh") {
                        return Err("harness.effort for codex must be one of: low, medium, high, xhigh".into());
                    }
                }
                "pi" => {
                    if !matches!(e, "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max") {
                        return Err("harness.effort for pi must be one of: none, minimal, low, medium, high, xhigh, max".into());
                    }
                }
                _ => {
                    return Err("harness.effort can only be used with harness.type 'claude-code', 'command-code', 'codex', 'pi', or 'antigravity'".into())
                }
            }
        }
        if !h.agent.is_empty() && h.r#type != "opencode" {
            return Err("harness.agent can only be used with harness.type 'opencode'".into());
        }
        if h.thinking && h.r#type != "opencode" {
            return Err("harness.thinking can only be used with harness.type 'opencode'".into());
        }
        Ok(())
    }
}

impl Toolset {
    /// Go `(*Toolset).validate`: field/type compatibility and per-type requirements.
    pub fn validate(&self) -> std::result::Result<(), String> {
        let t = self.r#type.as_str();
        let is = |types: &[&str]| types.contains(&t);
        let fail = |m: &str| Err(m.to_string());

        if !self.shell.is_empty() && t != "script" {
            return fail("shell can only be used with type 'script'");
        }
        if !self.path.is_empty() && !is(&["memory", "tasks"]) {
            return fail("path can only be used with type 'memory' or 'tasks'");
        }
        if !self.post_edit.is_empty() && !is(&["filesystem", "file"]) {
            return fail("post_edit can only be used with type 'filesystem' or 'file'");
        }
        if self.ignore_vcs.is_some() && t != "filesystem" {
            return fail("ignore_vcs can only be used with type 'filesystem'");
        }
        if !self.allow_list.is_empty() && !is(&["filesystem", "file"]) {
            return fail("allow_list can only be used with type 'filesystem' or 'file'");
        }
        if !self.deny_list.is_empty() && !is(&["filesystem", "file"]) {
            return fail("deny_list can only be used with type 'filesystem' or 'file'");
        }
        validate_non_empty_entries("allow_list", &self.allow_list)?;
        validate_non_empty_entries("deny_list", &self.deny_list)?;
        if !self.env.is_empty() && !is(&["shell", "background_jobs", "script", "mcp", "lsp"]) {
            return fail("env can only be used with type 'shell', 'background_jobs', 'script', 'mcp' or 'lsp'");
        }
        if !self.file_types.is_empty() && t != "lsp" {
            return fail("file_types can only be used with type 'lsp'");
        }
        if !self.allowed_servers.is_empty() && t != "mcp_catalog" {
            return fail("allowed_servers can only be used with type 'mcp_catalog'");
        }
        if !self.blocked_servers.is_empty() && t != "mcp_catalog" {
            return fail("blocked_servers can only be used with type 'mcp_catalog'");
        }
        validate_non_empty_entries("allowed_servers", &self.allowed_servers)?;
        validate_non_empty_entries("blocked_servers", &self.blocked_servers)?;
        if self.max_output_bytes.is_some() && t != "openapi" {
            return fail("max_output_bytes can only be used with type 'openapi'");
        }
        if self.escape_html.is_some() && t != "fetch" {
            return fail("escape_html can only be used with type 'fetch'");
        }
        if !self.allowed_domains.is_empty() && t != "fetch" {
            return fail("allowed_domains can only be used with type 'fetch'");
        }
        if !self.blocked_domains.is_empty() && t != "fetch" {
            return fail("blocked_domains can only be used with type 'fetch'");
        }
        const PRIVATE_IPS: &str =
            "allow_private_ips can only be used with type 'fetch', 'api', 'openapi', 'a2a' or remote MCP toolsets";
        if self.allow_private_ips_enabled() && !is(&["fetch", "mcp", "api", "openapi", "a2a"]) {
            return fail(PRIVATE_IPS);
        }
        if self.sudo_askpass.is_some() && t != "shell" {
            return fail("sudo_askpass can only be used with type 'shell'");
        }
        if self.recall.is_some() && t != "background_jobs" {
            return fail("recall can only be used with type 'background_jobs'");
        }
        if !self.allowed_domains.is_empty() && !self.blocked_domains.is_empty() {
            return fail("allowed_domains and blocked_domains are mutually exclusive");
        }
        validate_domain_patterns("allowed_domains", &self.allowed_domains)?;
        validate_domain_patterns("blocked_domains", &self.blocked_domains)?;
        if !self.models.is_empty() && t != "model_picker" {
            return fail("models can only be used with type 'model_picker'");
        }
        if self.shared && t != "todo" {
            return fail("shared can only be used with type 'todo'");
        }
        if !self.version.is_empty() && !is(&["mcp", "lsp"]) {
            return fail("version can only be used with type 'mcp' or 'lsp'");
        }
        if !self.command.is_empty() && !is(&["mcp", "lsp"]) {
            return fail("command can only be used with type 'mcp' or 'lsp'");
        }
        if !self.args.is_empty() && !is(&["mcp", "lsp"]) {
            return fail("args can only be used with type 'mcp' or 'lsp'");
        }
        if !self.r#ref.is_empty() && !is(&["mcp", "rag"]) {
            return fail("ref can only be used with type 'mcp' or 'rag'");
        }
        let r = &self.remote;
        if (!r.url.is_empty()
            || !r.transport_type.is_empty()
            || r.oauth.is_some()
            || r.standalone_sse)
            && t != "mcp"
        {
            return fail("remote can only be used with type 'mcp'");
        }
        if !r.headers.is_empty() && !is(&["mcp", "a2a"]) {
            return fail("remote headers can only be used with type 'mcp' or 'a2a'");
        }
        if !self.headers.is_empty() && !is(&["openapi", "a2a", "fetch"]) {
            return fail("headers can only be used with type 'openapi', 'a2a' or 'fetch'");
        }
        if !self.config.is_null() && t != "mcp" {
            return fail("config can only be used with type 'mcp'");
        }
        if !self.url.is_empty() && !is(&["a2a", "openapi", "open_url"]) {
            return fail("url can only be used with type 'a2a', 'openapi' or 'open_url'");
        }
        if !self.name.is_empty() && !is(&["mcp", "a2a", "rag", "open_url"]) {
            return fail("name can only be used with type 'mcp', 'a2a', 'rag', or 'open_url'");
        }
        if self.rag_config.is_some() && t != "rag" {
            return fail("rag_config can only be used with type 'rag'");
        }
        if !self.working_dir.is_empty() && !is(&["mcp", "lsp"]) {
            return fail("working_dir can only be used with type 'mcp' or 'lsp'");
        }
        if !self.working_dir.is_empty() && t == "mcp" && !r.url.is_empty() {
            return fail("working_dir is not valid for remote MCP toolsets (no local subprocess)");
        }
        if self.lifecycle.is_some() && !is(&["mcp", "lsp"]) {
            return fail("lifecycle can only be used with type 'mcp' or 'lsp'");
        }
        LifecycleConfig::validate(self.lifecycle.as_ref())?;

        match t {
            "mcp" => {
                let count = [
                    !self.command.is_empty(),
                    !r.url.is_empty(),
                    !self.r#ref.is_empty(),
                ]
                .iter()
                .filter(|b| **b)
                .count();
                if count == 0 {
                    return fail("either command, remote or ref must be set");
                }
                if count > 1 {
                    return fail(
                        "either command, remote or ref must be set, but only one of those",
                    );
                }
                if self.allow_private_ips_enabled() && r.url.is_empty() && self.r#ref.is_empty() {
                    return fail(PRIVATE_IPS);
                }
                if r.standalone_sse && r.url.is_empty() {
                    return fail("standalone_sse requires remote url to be set");
                }
                if let Some(o) = &r.oauth {
                    if r.url.is_empty() {
                        return fail("oauth requires remote url to be set");
                    }
                    if o.client_id.is_empty() && !o.client_secret.is_empty() {
                        return fail("oauth clientSecret requires clientId to be set");
                    }
                    if o.callback_port != 0 && !(1..=65535).contains(&o.callback_port) {
                        return fail("oauth callbackPort must be between 1 and 65535");
                    }
                    if !o.callback_redirect_url.is_empty() {
                        validate_callback_redirect_url(&o.callback_redirect_url)?;
                    }
                }
            }
            "a2a" if self.url.is_empty() => return fail("a2a toolset requires a url to be set"),
            "lsp" if self.command.is_empty() => {
                return fail("lsp toolset requires a command to be set")
            }
            "openapi" => {
                if self.url.is_empty() {
                    return fail("openapi toolset requires a url to be set");
                }
                if self.max_output_bytes.is_some_and(|n| n < 0) {
                    return fail("max_output_bytes must not be negative");
                }
            }
            "open_url" if self.url.is_empty() => {
                return fail("open_url toolset requires a url to be set")
            }
            "model_picker" if self.models.is_empty() => {
                return fail(
                    "model_picker toolset requires at least one model in the 'models' list",
                )
            }
            "rag" => {
                if self.r#ref.is_empty() && self.rag_config.is_none() {
                    return fail("rag toolset requires either ref or rag_config");
                }
                if let Some(c) = &self.rag_config {
                    c.validate()?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn validate_non_empty_entries(field: &str, entries: &[String]) -> std::result::Result<(), String> {
    match entries.iter().position(|e| e.trim().is_empty()) {
        Some(i) => Err(format!("{field}[{i}] must not be empty")),
        None => Ok(()),
    }
}

fn validate_domain_patterns(field: &str, patterns: &[String]) -> std::result::Result<(), String> {
    for (i, p) in patterns.iter().enumerate() {
        let trimmed = p.trim();
        if trimmed.is_empty() {
            return Err(format!("{field}[{i}] must not be empty"));
        }
        validate_domain_pattern(trimmed)
            .map_err(|e| format!("{field}[{i}] {p:?} is invalid: {e}"))?;
    }
    Ok(())
}

/// Go `net.ParseCIDR` acceptance.
pub(crate) fn parse_cidr(s: &str) -> std::result::Result<(IpAddr, u8), String> {
    let err = || format!("invalid CIDR address: {s}");
    let (ip, bits) = s.split_once('/').ok_or_else(err)?;
    let ip: IpAddr = ip.parse().map_err(|_| err())?;
    if bits.is_empty()
        || !bits.bytes().all(|b| b.is_ascii_digit())
        || (bits.len() > 1 && bits.starts_with('0'))
    {
        return Err(err());
    }
    let n: u8 = bits.parse().map_err(|_| err())?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    if n > max {
        return Err(err());
    }
    Ok((ip, n))
}

fn validate_domain_pattern(p: &str) -> std::result::Result<(), String> {
    if p.contains('/') {
        return parse_cidr(p)
            .map(|_| ())
            .map_err(|e| format!("not a valid CIDR: {e}"));
    }
    if p.contains('*') {
        match p.strip_prefix("*.") {
            Some(rest) if !rest.is_empty() && !rest.contains('*') => {}
            _ => {
                return Err(
                    "'*' is only allowed as a leading '*.' wildcard, e.g. '*.example.com'".into(),
                )
            }
        }
    }
    Ok(())
}

fn is_loopback_host(host_port: &str) -> bool {
    let host = match host_port.rsplit_once(':') {
        Some((h, port))
            if port.bytes().all(|b| b.is_ascii_digit())
                && (!h.contains(':') || h.starts_with('[')) =>
        {
            h
        }
        _ => host_port,
    };
    let host = host.trim_matches(|c| c == '[' || c == ']');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn validate_callback_redirect_url(raw: &str) -> std::result::Result<(), String> {
    let probe = raw.replace("${callbackPort}", "1");
    let parsed = url::Url::parse(&probe)
        .ok()
        .filter(|u| u.has_host() && u.host_str() != Some(""));
    let Some(u) = parsed else {
        return Err(format!(
            "oauth callbackRedirectURL must be an absolute URL: {raw:?}"
        ));
    };
    let scheme = u.scheme().to_lowercase();
    if scheme != "http" && scheme != "https" {
        // url lowercases the scheme; Go echoes the original spelling.
        let original = probe.split(':').next().unwrap_or(&scheme);
        return Err(format!(
            "oauth callbackRedirectURL scheme must be http or https, got {original:?}"
        ));
    }
    let host_port = match u.port() {
        Some(p) => format!("{}:{p}", u.host_str().unwrap_or_default()),
        None => u.host_str().unwrap_or_default().to_string(),
    };
    if scheme == "http" && !is_loopback_host(&host_port) {
        return Err(format!(
            "oauth callbackRedirectURL must use https for non-loopback hosts: {raw:?}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cidr() {
        assert!(parse_cidr("10.0.0.0/8").is_ok());
        assert!(parse_cidr("::1/128").is_ok());
        assert!(parse_cidr("10.0.0.0/33").is_err());
        assert!(parse_cidr("10.0.0.0/").is_err());
        assert!(parse_cidr("nope/8").is_err());
    }

    #[test]
    fn loopback() {
        assert!(is_loopback_host("localhost:8080"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("[::1]:9"));
        assert!(!is_loopback_host("example.com"));
    }

    #[test]
    fn go_float_formatting() {
        assert_eq!(go_float(1.5), "1.5");
        assert_eq!(go_float(2.0), "2");
        assert_eq!(go_float(-0.0), "0");
    }
}
