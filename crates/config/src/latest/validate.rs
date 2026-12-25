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
        Some(p) => {
            let h = u.host_str().unwrap_or_default();
            // Go passes url.URL.Host verbatim, which keeps IPv6 brackets
            // ("[::1]:1"); host_str() strips them and is_loopback_host then
            // cannot split the unbracketed "::1:1". Re-wrap to match Go.
            if h.contains(':') {
                format!("[{h}]:{p}")
            } else {
                format!("{h}:{p}")
            }
        }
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
    use crate::godur::GoDuration;
    use crate::latest::{
        AgentConfig, Agents, AuthConfig, Config, CostConfig, FallbackConfig,
        FederationAuthConfig, HookDefinition, HookDefinitions, HooksConfig,
        IdentityTokenSourceConfig, LIFECYCLE_PROFILE_RESILIENT, LIFECYCLE_PROFILE_STRICT,
        LifecycleConfig, PostEditConfig, ProviderConfig, RAGConfig, RAGToolset, Remote,
        RemoteOAuthConfig, RuntimeDefaults, SafetyMode, ScriptShellToolConfig, Toolset, VERSION,
        AUTH_TYPE_WORKLOAD_IDENTITY_FEDERATION, Duration, HarnessConfig, ModelConfig,
        OutputCapabilitiesConfig, RoutingRule, StructuredOutput, STRUCTURED_OUTPUT_MODE_NATIVE,
        STRUCTURED_OUTPUT_MODE_TOOL, TaskBudget, ThinkingBudget,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    /// Go `validateCompactionThreshold` (fraction-only; the Rust port folds it
    /// into `validate_compaction_thresholds`, so pass `tokens: None`).
    #[test]
    fn validate_compaction_threshold() {
        // Port of Go TestValidateCompactionThreshold (pkg/config/latest/validate_test.go).
        let cases: &[(Option<f64>, &str)] = &[
            (None, ""),
            (Some(0.0001), ""),
            (Some(0.5), ""),
            (Some(1.0), ""),
            (
                Some(0.0),
                "compaction_threshold must be greater than 0 and at most 1, got 0",
            ),
            (
                Some(-0.5),
                "compaction_threshold must be greater than 0 and at most 1, got -0.5",
            ),
            (Some(1.000001), "compaction_threshold must be greater than 0 and at most 1"),
            (
                Some(1.5),
                "compaction_threshold must be greater than 0 and at most 1, got 1.5",
            ),
            (Some(f64::NAN), "compaction_threshold must be greater than 0 and at most 1"),
        ];
        for (i, (value, want)) in cases.iter().enumerate() {
            let err = validate_compaction_thresholds(*value, None).err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i} {value:?}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i} {value:?}: expected error"));
                assert!(e.contains(want), "case {i} {value:?}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestValidateCompactionThresholdTokens.
    #[test]
    fn validate_compaction_threshold_tokens() {
        let cases: &[(Option<f64>, Option<i64>, &str)] = &[
            (None, None, ""),
            (None, Some(50_000), ""),
            (None, Some(1), ""),
            (
                None,
                Some(0),
                "compaction_threshold_tokens must be greater than 0, got 0",
            ),
            (
                None,
                Some(-100),
                "compaction_threshold_tokens must be greater than 0, got -100",
            ),
            (
                Some(0.8),
                Some(50_000),
                "cannot set both compaction_threshold and compaction_threshold_tokens",
            ),
        ];
        for (i, (fraction, tokens, want)) in cases.iter().enumerate() {
            let err = validate_compaction_thresholds(*fraction, *tokens).err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestModelConfigValidateFirstAvailable (all 28 rows).
    #[test]
    fn model_config_validate_first_available() {
        let candidates = || Some(vec!["openai/gpt-4o".to_string()]);
        let cases: Vec<(ModelConfig, &str)> = vec![
            (
                ModelConfig { provider: "openai".into(), model: "gpt-4o".into(), ..Default::default() },
                "",
            ),
            (ModelConfig { first_available: candidates(), ..Default::default() }, ""),
            (
                ModelConfig {
                    first_available: Some(vec!["anthropic/claude-sonnet-5-5".into(), "dmr/local".into()]),
                    ..Default::default()
                },
                "",
            ),
            (
                ModelConfig { first_available: Some(vec![]), ..Default::default() },
                "first_available must contain at least one candidate",
            ),
            (
                ModelConfig { first_available: Some(vec!["openai/gpt-4o".into(), "  ".into()]), ..Default::default() },
                "first_available[1] must not be empty",
            ),
            (
                ModelConfig { first_available: candidates(), provider: "openai".into(), ..Default::default() },
                "first_available cannot be combined with provider/model",
            ),
            (
                ModelConfig { first_available: candidates(), model: "gpt-4o".into(), ..Default::default() },
                "first_available cannot be combined with provider/model",
            ),
            (
                ModelConfig { first_available: candidates(), temperature: Some(0.5), ..Default::default() },
                "first_available cannot be combined with temperature",
            ),
            (
                ModelConfig { first_available: candidates(), max_tokens: Some(100), ..Default::default() },
                "first_available cannot be combined with max_tokens",
            ),
            (
                ModelConfig { first_available: candidates(), top_p: Some(0.9), ..Default::default() },
                "first_available cannot be combined with top_p",
            ),
            (
                ModelConfig { first_available: candidates(), frequency_penalty: Some(0.1), ..Default::default() },
                "first_available cannot be combined with frequency_penalty",
            ),
            (
                ModelConfig { first_available: candidates(), presence_penalty: Some(0.1), ..Default::default() },
                "first_available cannot be combined with presence_penalty",
            ),
            (
                ModelConfig { first_available: candidates(), base_url: "https://example.invalid/v1".into(), ..Default::default() },
                "first_available cannot be combined with base_url",
            ),
            (
                ModelConfig { first_available: candidates(), token_key: "MY_KEY".into(), ..Default::default() },
                "first_available cannot be combined with token_key",
            ),
            (
                ModelConfig { first_available: candidates(), bypass_models_gateway: true, ..Default::default() },
                "first_available cannot be combined with bypass_models_gateway",
            ),
            (
                ModelConfig {
                    first_available: candidates(),
                    provider_opts: BTreeMap::from([("context_size".to_string(), json!(4096))]),
                    ..Default::default()
                },
                "first_available cannot be combined with provider_opts",
            ),
            (
                ModelConfig { first_available: candidates(), track_usage: Some(true), ..Default::default() },
                "first_available cannot be combined with track_usage",
            ),
            (
                ModelConfig { first_available: candidates(), thinking_budget: Some(ThinkingBudget::effort("high")), ..Default::default() },
                "first_available cannot be combined with thinking_budget",
            ),
            (
                ModelConfig { first_available: candidates(), task_budget: Some(TaskBudget { r#type: "tokens".into(), total: 1000 }), ..Default::default() },
                "first_available cannot be combined with task_budget",
            ),
            (
                ModelConfig {
                    first_available: candidates(),
                    auth: Some(AuthConfig { r#type: AUTH_TYPE_WORKLOAD_IDENTITY_FEDERATION.into(), ..Default::default() }),
                    ..Default::default()
                },
                "first_available cannot be combined with auth",
            ),
            (
                ModelConfig {
                    first_available: candidates(),
                    routing: vec![RoutingRule { model: "openai/gpt-4o-mini".into(), examples: vec!["hi".into()] }],
                    ..Default::default()
                },
                "first_available cannot be combined with routing",
            ),
            (
                ModelConfig { first_available: candidates(), title_model: "small".into(), ..Default::default() },
                "first_available cannot be combined with title_model",
            ),
            (
                ModelConfig { first_available: candidates(), compaction_model: "small".into(), ..Default::default() },
                "first_available cannot be combined with compaction_model",
            ),
            (
                ModelConfig { first_available: candidates(), compaction_threshold: Some(0.5), ..Default::default() },
                "first_available cannot be combined with compaction_threshold",
            ),
            (
                ModelConfig { first_available: candidates(), compaction_threshold_tokens: Some(50_000), ..Default::default() },
                "first_available cannot be combined with compaction_threshold_tokens",
            ),
            (
                ModelConfig { first_available: candidates(), cost: Some(CostConfig { input: 1.0, ..Default::default() }), ..Default::default() },
                "first_available cannot be combined with cost",
            ),
            (
                ModelConfig { first_available: candidates(), output_capabilities: Some(OutputCapabilitiesConfig { image: Some(true) }), ..Default::default() },
                "first_available cannot be combined with output_capabilities",
            ),
            (
                ModelConfig { first_available: candidates(), output_capabilities: Some(OutputCapabilitiesConfig { image: Some(false) }), ..Default::default() },
                "first_available cannot be combined with output_capabilities",
            ),
        ];
        for (i, (model, want)) in cases.iter().enumerate() {
            let err = model.validate_first_available().err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestAgentConfigValidateFallback.
    #[test]
    fn agent_config_validate_fallback() {
        let cases: Vec<(Option<FallbackConfig>, &str)> = vec![
            (None, ""),
            (Some(FallbackConfig { models: vec!["backup".into()], ..Default::default() }), ""),
            (Some(FallbackConfig { retries: -1, ..Default::default() }), ""),
            (
                Some(FallbackConfig { retries: 3, cooldown: Duration(GoDuration::from_secs(60)), ..Default::default() }),
                "",
            ),
            (
                Some(FallbackConfig { retries: -2, ..Default::default() }),
                "fallback.retries must be >= -1",
            ),
            (
                Some(FallbackConfig { cooldown: Duration(GoDuration::from_secs(-1)), ..Default::default() }),
                "fallback.cooldown must be non-negative",
            ),
        ];
        for (i, (fallback, want)) in cases.iter().enumerate() {
            let agent = AgentConfig { name: "root".into(), fallback: fallback.clone(), ..Default::default() };
            let err = agent.validate_fallback().err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestAgentConfigValidateHarness (all 33 rows).
    #[test]
    fn agent_config_validate_harness() {
        let cases: Vec<(Option<HarnessConfig>, &str, Option<StructuredOutput>, &str)> = vec![
            (None, "", None, ""),
            (None, "fast", None, ""),
            (Some(HarnessConfig { r#type: "claude-code".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "codex".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "pi".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "opencode".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "command-code".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "antigravity".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig::default()), "", None, "harness.type is required"),
            (Some(HarnessConfig { r#type: "cursor".into(), ..Default::default() }), "", None, "unsupported harness.type \"cursor\""),
            (Some(HarnessConfig { r#type: "claude-code".into(), effort: "low".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "claude-code".into(), effort: "medium".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "claude-code".into(), effort: "high".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "claude-code".into(), effort: "xhigh".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "claude-code".into(), effort: "max".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "command-code".into(), effort: "low".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "antigravity".into(), effort: "xhigh".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "codex".into(), effort: "xhigh".into(), ..Default::default() }), "", None, ""),
            (
                Some(HarnessConfig { r#type: "codex".into(), effort: "max".into(), ..Default::default() }),
                "",
                None,
                "harness.effort for codex must be one of: low, medium, high, xhigh",
            ),
            (Some(HarnessConfig { r#type: "pi".into(), effort: "none".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "pi".into(), effort: "minimal".into(), ..Default::default() }), "", None, ""),
            (Some(HarnessConfig { r#type: "pi".into(), effort: "max".into(), ..Default::default() }), "", None, ""),
            (
                Some(HarnessConfig { r#type: "pi".into(), effort: "extreme".into(), ..Default::default() }),
                "",
                None,
                "harness.effort for pi must be one of: none, minimal, low, medium, high, xhigh, max",
            ),
            (
                Some(HarnessConfig { r#type: "opencode".into(), effort: "high".into(), ..Default::default() }),
                "",
                None,
                "harness.effort can only be used with harness.type 'claude-code', 'command-code', 'codex', 'pi', or 'antigravity'",
            ),
            (
                Some(HarnessConfig { r#type: "claude-code".into(), effort: "extreme".into(), ..Default::default() }),
                "",
                None,
                "harness.effort must be one of: low, medium, high, xhigh, max",
            ),
            (Some(HarnessConfig { r#type: "opencode".into(), agent: "build".into(), ..Default::default() }), "", None, ""),
            (
                Some(HarnessConfig { r#type: "claude-code".into(), agent: "build".into(), ..Default::default() }),
                "",
                None,
                "harness.agent can only be used with harness.type 'opencode'",
            ),
            (Some(HarnessConfig { r#type: "opencode".into(), thinking: true, ..Default::default() }), "", None, ""),
            (
                Some(HarnessConfig { r#type: "codex".into(), thinking: true, ..Default::default() }),
                "",
                None,
                "harness.thinking can only be used with harness.type 'opencode'",
            ),
            (
                Some(HarnessConfig { r#type: "claude-code".into(), ..Default::default() }),
                "fast",
                None,
                "compaction_model cannot be used with a harness",
            ),
            (
                None,
                "",
                Some(StructuredOutput { mode: STRUCTURED_OUTPUT_MODE_TOOL.into(), ..Default::default() }),
                "",
            ),
            (
                Some(HarnessConfig { r#type: "claude-code".into(), ..Default::default() }),
                "",
                Some(StructuredOutput { mode: STRUCTURED_OUTPUT_MODE_NATIVE.into(), ..Default::default() }),
                "",
            ),
            (
                Some(HarnessConfig { r#type: "claude-code".into(), ..Default::default() }),
                "",
                Some(StructuredOutput { name: "out".into(), ..Default::default() }),
                "",
            ),
            (
                Some(HarnessConfig { r#type: "claude-code".into(), ..Default::default() }),
                "",
                Some(StructuredOutput { mode: STRUCTURED_OUTPUT_MODE_TOOL.into(), ..Default::default() }),
                "structured_output.mode 'tool' cannot be used with a harness",
            ),
        ];
        for (i, (harness, compaction_model, structured_output, want)) in cases.iter().enumerate() {
            let agent = AgentConfig {
                name: "root".into(),
                harness: harness.clone(),
                compaction_model: compaction_model.to_string(),
                structured_output: structured_output.clone(),
                ..Default::default()
            };
            let err = agent.validate_harness().err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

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
        assert!(super::is_loopback_host("localhost:8080"));
        assert!(super::is_loopback_host("127.0.0.1"));
        assert!(super::is_loopback_host("[::1]:9"));
        assert!(!super::is_loopback_host("example.com"));
    }

    #[test]
    fn go_float_formatting() {
        assert_eq!(go_float(1.5), "1.5");
        assert_eq!(go_float(2.0), "2");
        assert_eq!(go_float(-0.0), "0");
    }

    // ------------------------------------------------------------------
    // Toolset validation (Go pkg/config/latest/validate_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestToolsetValidateAttributeTypeMismatch (all 44 rows).
    #[test]
    fn toolset_validate_attribute_type_mismatch() {
        let cases: Vec<(Toolset, &str)> = vec![
            (
                Toolset {
                    r#type: "shell".into(),
                    shell: BTreeMap::from([("greet".to_string(), ScriptShellToolConfig::default())]),
                    ..Default::default()
                },
                "shell can only be used with type 'script'",
            ),
            (
                Toolset { r#type: "shell".into(), path: "/tmp/db".into(), ..Default::default() },
                "path can only be used with type 'memory' or 'tasks'",
            ),
            (
                Toolset { r#type: "shell".into(), post_edit: vec![PostEditConfig::default()], ..Default::default() },
                "post_edit can only be used with type 'filesystem' or 'file'",
            ),
            (
                Toolset { r#type: "shell".into(), ignore_vcs: Some(true), ..Default::default() },
                "ignore_vcs can only be used with type 'filesystem'",
            ),
            (
                Toolset { r#type: "shell".into(), allow_list: vec![".".into()], ..Default::default() },
                "allow_list can only be used with type 'filesystem' or 'file'",
            ),
            (
                Toolset { r#type: "shell".into(), deny_list: vec!["/etc".into()], ..Default::default() },
                "deny_list can only be used with type 'filesystem' or 'file'",
            ),
            (
                Toolset { r#type: "filesystem".into(), allow_list: vec!["  ".into()], ..Default::default() },
                "allow_list[0] must not be empty",
            ),
            (
                Toolset { r#type: "filesystem".into(), deny_list: vec!["/etc".into(), String::new()], ..Default::default() },
                "deny_list[1] must not be empty",
            ),
            (
                Toolset {
                    r#type: "filesystem".into(),
                    env: BTreeMap::from([("A".to_string(), "b".to_string())]),
                    ..Default::default()
                },
                "env can only be used with type 'shell', 'background_jobs', 'script', 'mcp' or 'lsp'",
            ),
            (
                Toolset { r#type: "shell".into(), file_types: vec!["go".into()], ..Default::default() },
                "file_types can only be used with type 'lsp'",
            ),
            (
                Toolset { r#type: "shell".into(), allowed_servers: vec!["github".into()], ..Default::default() },
                "allowed_servers can only be used with type 'mcp_catalog'",
            ),
            (
                Toolset { r#type: "shell".into(), blocked_servers: vec!["github".into()], ..Default::default() },
                "blocked_servers can only be used with type 'mcp_catalog'",
            ),
            (
                Toolset { r#type: "mcp_catalog".into(), allowed_servers: vec![String::new()], ..Default::default() },
                "allowed_servers[0] must not be empty",
            ),
            (
                Toolset { r#type: "mcp_catalog".into(), blocked_servers: vec!["github".into(), " ".into()], ..Default::default() },
                "blocked_servers[1] must not be empty",
            ),
            (
                Toolset { r#type: "shell".into(), escape_html: Some(true), ..Default::default() },
                "escape_html can only be used with type 'fetch'",
            ),
            (
                Toolset { r#type: "shell".into(), escape_html: Some(false), ..Default::default() },
                "escape_html can only be used with type 'fetch'",
            ),
            (
                Toolset { r#type: "shell".into(), allowed_domains: vec!["example.com".into()], ..Default::default() },
                "allowed_domains can only be used with type 'fetch'",
            ),
            (
                Toolset { r#type: "shell".into(), blocked_domains: vec!["example.com".into()], ..Default::default() },
                "blocked_domains can only be used with type 'fetch'",
            ),
            (
                Toolset { r#type: "shell".into(), allow_private_ips: Some(true), ..Default::default() },
                "allow_private_ips can only be used with type 'fetch', 'api', 'openapi', 'a2a' or remote MCP toolsets",
            ),
            (
                Toolset { r#type: "fetch".into(), sudo_askpass: Some(true), ..Default::default() },
                "sudo_askpass can only be used with type 'shell'",
            ),
            (
                Toolset { r#type: "shell".into(), recall: Some(true), ..Default::default() },
                "recall can only be used with type 'background_jobs'",
            ),
            (
                Toolset {
                    r#type: "fetch".into(),
                    allowed_domains: vec!["a.example.com".into()],
                    blocked_domains: vec!["b.example.com".into()],
                    ..Default::default()
                },
                "allowed_domains and blocked_domains are mutually exclusive",
            ),
            (
                Toolset { r#type: "fetch".into(), allowed_domains: vec!["foo.*".into()], ..Default::default() },
                "allowed_domains[0] \"foo.*\" is invalid",
            ),
            (
                Toolset {
                    r#type: "fetch".into(),
                    blocked_domains: vec!["10.0.0.0/33".into()],
                    ..Default::default()
                },
                "blocked_domains[0] \"10.0.0.0/33\" is invalid: not a valid CIDR",
            ),
            (
                Toolset { r#type: "shell".into(), models: vec!["openai/gpt-4o".into()], ..Default::default() },
                "models can only be used with type 'model_picker'",
            ),
            (
                Toolset { r#type: "shell".into(), shared: true, ..Default::default() },
                "shared can only be used with type 'todo'",
            ),
            (
                Toolset { r#type: "shell".into(), version: "owner/repo".into(), ..Default::default() },
                "version can only be used with type 'mcp' or 'lsp'",
            ),
            (
                Toolset { r#type: "shell".into(), command: "run".into(), ..Default::default() },
                "command can only be used with type 'mcp' or 'lsp'",
            ),
            (
                Toolset { r#type: "shell".into(), args: vec!["-v".into()], ..Default::default() },
                "args can only be used with type 'mcp' or 'lsp'",
            ),
            (
                Toolset { r#type: "shell".into(), r#ref: "docker/duckduckgo".into(), ..Default::default() },
                "ref can only be used with type 'mcp' or 'rag'",
            ),
            (
                Toolset {
                    r#type: "shell".into(),
                    remote: Remote { url: "https://mcp.example.com".into(), ..Default::default() },
                    ..Default::default()
                },
                "remote can only be used with type 'mcp'",
            ),
            (
                Toolset {
                    r#type: "a2a".into(),
                    url: "https://agent.example.com".into(),
                    remote: Remote { transport_type: "sse".into(), ..Default::default() },
                    ..Default::default()
                },
                "remote can only be used with type 'mcp'",
            ),
            (
                Toolset {
                    r#type: "shell".into(),
                    remote: Remote {
                        oauth: Some(RemoteOAuthConfig { client_id: "c".into(), ..Default::default() }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "remote can only be used with type 'mcp'",
            ),
            (
                Toolset {
                    r#type: "shell".into(),
                    remote: Remote { standalone_sse: true, ..Default::default() },
                    ..Default::default()
                },
                "remote can only be used with type 'mcp'",
            ),
            (
                Toolset {
                    r#type: "shell".into(),
                    remote: Remote {
                        headers: BTreeMap::from([("A".to_string(), "b".to_string())]),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "remote headers can only be used with type 'mcp' or 'a2a'",
            ),
            (
                Toolset {
                    r#type: "shell".into(),
                    headers: BTreeMap::from([("A".to_string(), "b".to_string())]),
                    ..Default::default()
                },
                "headers can only be used with type 'openapi', 'a2a' or 'fetch'",
            ),
            (
                Toolset { r#type: "shell".into(), config: json!({"k": "v"}), ..Default::default() },
                "config can only be used with type 'mcp'",
            ),
            (
                Toolset { r#type: "shell".into(), url: "https://example.com".into(), ..Default::default() },
                "url can only be used with type 'a2a', 'openapi' or 'open_url'",
            ),
            (
                Toolset { r#type: "shell".into(), name: "custom".into(), ..Default::default() },
                "name can only be used with type 'mcp', 'a2a', 'rag', or 'open_url'",
            ),
            (
                Toolset { r#type: "shell".into(), rag_config: Some(RAGConfig::default()), ..Default::default() },
                "rag_config can only be used with type 'rag'",
            ),
            (
                Toolset { r#type: "shell".into(), working_dir: "/tmp".into(), ..Default::default() },
                "working_dir can only be used with type 'mcp' or 'lsp'",
            ),
            (
                Toolset {
                    r#type: "mcp".into(),
                    working_dir: "/tmp".into(),
                    remote: Remote { url: "https://mcp.example.com".into(), ..Default::default() },
                    ..Default::default()
                },
                "working_dir is not valid for remote MCP toolsets",
            ),
            (
                Toolset { r#type: "shell".into(), lifecycle: Some(LifecycleConfig::default()), ..Default::default() },
                "lifecycle can only be used with type 'mcp' or 'lsp'",
            ),
            (
                Toolset {
                    r#type: "mcp".into(),
                    command: "server".into(),
                    lifecycle: Some(LifecycleConfig { profile: "bogus".into(), ..Default::default() }),
                    ..Default::default()
                },
                "lifecycle.profile \"bogus\" is not supported",
            ),
        ];
        for (i, (toolset, want)) in cases.iter().enumerate() {
            let err = toolset.validate().expect_err(&format!("case {i}: expected error"));
            assert!(err.contains(want), "case {i}: {err:?} lacks {want:?}");
        }
    }

    /// Port of Go TestToolsetValidateTypeRequirements (all 12 rows).
    #[test]
    fn toolset_validate_type_requirements() {
        let cases: Vec<(Toolset, &str)> = vec![
            (
                Toolset { r#type: "mcp".into(), ..Default::default() },
                "either command, remote or ref must be set",
            ),
            (
                Toolset {
                    r#type: "mcp".into(),
                    command: "server".into(),
                    remote: Remote { url: "https://mcp.example.com".into(), ..Default::default() },
                    ..Default::default()
                },
                "but only one of those",
            ),
            (
                Toolset {
                    r#type: "mcp".into(),
                    command: "server".into(),
                    r#ref: "docker/duckduckgo".into(),
                    ..Default::default()
                },
                "but only one of those",
            ),
            (
                Toolset {
                    r#type: "mcp".into(),
                    remote: Remote { url: "https://mcp.example.com".into(), ..Default::default() },
                    r#ref: "docker/duckduckgo".into(),
                    ..Default::default()
                },
                "but only one of those",
            ),
            (
                Toolset { r#type: "mcp".into(), command: "server".into(), allow_private_ips: Some(true), ..Default::default() },
                "allow_private_ips can only be used with type 'fetch', 'api', 'openapi', 'a2a' or remote MCP toolsets",
            ),
            (
                Toolset { r#type: "a2a".into(), ..Default::default() },
                "a2a toolset requires a url to be set",
            ),
            (
                Toolset { r#type: "lsp".into(), ..Default::default() },
                "lsp toolset requires a command to be set",
            ),
            (
                Toolset { r#type: "openapi".into(), ..Default::default() },
                "openapi toolset requires a url to be set",
            ),
            (
                Toolset { r#type: "open_url".into(), ..Default::default() },
                "open_url toolset requires a url to be set",
            ),
            (
                Toolset { r#type: "model_picker".into(), ..Default::default() },
                "model_picker toolset requires at least one model in the 'models' list",
            ),
            (
                Toolset { r#type: "rag".into(), ..Default::default() },
                "rag toolset requires either ref or rag_config",
            ),
            (
                Toolset {
                    r#type: "rag".into(),
                    rag_config: Some(RAGConfig {
                        indexing_timeout: Some(Duration(GoDuration::from_secs(-1))),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                "indexing_timeout must not be negative",
            ),
        ];
        for (i, (toolset, want)) in cases.iter().enumerate() {
            let err = toolset.validate().expect_err(&format!("case {i}: expected error"));
            assert!(err.contains(want), "case {i}: {err:?} lacks {want:?}");
        }
    }

    /// Port of Go TestToolsetValidateOAuth (all 16 rows).
    #[test]
    fn toolset_validate_oauth() {
        let remote = |oauth: Option<RemoteOAuthConfig>| Toolset {
            r#type: "mcp".into(),
            remote: Remote {
                url: "https://mcp.example.com".into(),
                oauth,
                ..Default::default()
            },
            ..Default::default()
        };
        let cases: Vec<(Toolset, &str)> = vec![
            (
                remote(Some(RemoteOAuthConfig { client_id: "client".into(), ..Default::default() })),
                "",
            ),
            (
                Toolset {
                    r#type: "mcp".into(),
                    remote: Remote { url: "https://mcp.example.com".into(), standalone_sse: true, ..Default::default() },
                    ..Default::default()
                },
                "",
            ),
            (
                Toolset {
                    r#type: "mcp".into(),
                    command: "server".into(),
                    remote: Remote { standalone_sse: true, ..Default::default() },
                    ..Default::default()
                },
                "standalone_sse requires remote url to be set",
            ),
            (
                Toolset {
                    r#type: "mcp".into(),
                    command: "server".into(),
                    remote: Remote {
                        oauth: Some(RemoteOAuthConfig { client_id: "client".into(), ..Default::default() }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "oauth requires remote url to be set",
            ),
            // Missing clientId falls back to dynamic registration.
            (remote(Some(RemoteOAuthConfig::default())), ""),
            (
                remote(Some(RemoteOAuthConfig { client_secret: "secret".into(), ..Default::default() })),
                "oauth clientSecret requires clientId to be set",
            ),
            (
                remote(Some(RemoteOAuthConfig {
                    callback_port: 8765,
                    callback_redirect_url: "https://redirect.example.com/cb".into(),
                    ..Default::default()
                })),
                "",
            ),
            (
                remote(Some(RemoteOAuthConfig { client_id: "client".into(), ..Default::default() })),
                "",
            ),
            (
                remote(Some(RemoteOAuthConfig { client_id: "client".into(), callback_port: 1, ..Default::default() })),
                "",
            ),
            (
                remote(Some(RemoteOAuthConfig { client_id: "client".into(), callback_port: 65535, ..Default::default() })),
                "",
            ),
            (
                remote(Some(RemoteOAuthConfig { client_id: "client".into(), callback_port: -1, ..Default::default() })),
                "oauth callbackPort must be between 1 and 65535",
            ),
            (
                remote(Some(RemoteOAuthConfig { client_id: "client".into(), callback_port: 65536, ..Default::default() })),
                "oauth callbackPort must be between 1 and 65535",
            ),
            (
                remote(Some(RemoteOAuthConfig {
                    client_id: "client".into(),
                    callback_redirect_url: "https://redirect.example.com/cb".into(),
                    ..Default::default()
                })),
                "",
            ),
            (
                remote(Some(RemoteOAuthConfig {
                    client_id: "client".into(),
                    callback_redirect_url: "http://127.0.0.1:${callbackPort}/callback".into(),
                    ..Default::default()
                })),
                "",
            ),
            (
                remote(Some(RemoteOAuthConfig {
                    client_id: "client".into(),
                    callback_redirect_url: "http://redirect.example.com/cb".into(),
                    ..Default::default()
                })),
                "oauth callbackRedirectURL must use https for non-loopback hosts",
            ),
            (
                remote(Some(RemoteOAuthConfig {
                    client_id: "client".into(),
                    callback_redirect_url: "/callback".into(),
                    ..Default::default()
                })),
                "oauth callbackRedirectURL must be an absolute URL",
            ),
        ];
        for (i, (toolset, want)) in cases.iter().enumerate() {
            let err = toolset.validate().err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestToolsetValidateValidToolsets (all 27 rows).
    #[test]
    fn toolset_validate_valid_toolsets() {
        let cases: Vec<Toolset> = vec![
            Toolset {
                r#type: "shell".into(),
                env: BTreeMap::from([("A".to_string(), "b".to_string())]),
                sudo_askpass: Some(true),
                ..Default::default()
            },
            Toolset {
                r#type: "background_jobs".into(),
                env: BTreeMap::from([("A".to_string(), "b".to_string())]),
                recall: Some(true),
                ..Default::default()
            },
            Toolset { r#type: "memory".into(), path: "/tmp/memory.db".into(), ..Default::default() },
            Toolset { r#type: "memory".into(), ..Default::default() },
            Toolset { r#type: "calculator".into(), ..Default::default() },
            Toolset { r#type: "tasks".into(), path: "./tasks.json".into(), ..Default::default() },
            Toolset { r#type: "todo".into(), shared: true, ..Default::default() },
            Toolset {
                r#type: "script".into(),
                shell: BTreeMap::from([("greet".to_string(), ScriptShellToolConfig::default())]),
                env: BTreeMap::from([("A".to_string(), "b".to_string())]),
                ..Default::default()
            },
            Toolset {
                r#type: "filesystem".into(),
                post_edit: vec![PostEditConfig::default()],
                ignore_vcs: Some(false),
                allow_list: vec![".".into(), "~/src".into()],
                deny_list: vec!["/etc".into()],
                ..Default::default()
            },
            Toolset {
                r#type: "file".into(),
                post_edit: vec![PostEditConfig::default()],
                allow_list: vec![".".into(), "~/src".into()],
                deny_list: vec!["/etc".into()],
                ..Default::default()
            },
            Toolset {
                r#type: "fetch".into(),
                allowed_domains: vec![
                    "example.com".into(),
                    "*.example.org".into(),
                    ".sub.example.net".into(),
                    "10.0.0.0/8".into(),
                ],
                headers: BTreeMap::from([("Accept".to_string(), "text/html".to_string())]),
                allow_private_ips: Some(true),
                ..Default::default()
            },
            Toolset { r#type: "fetch".into(), escape_html: Some(true), ..Default::default() },
            Toolset { r#type: "fetch".into(), escape_html: Some(false), ..Default::default() },
            Toolset {
                r#type: "fetch".into(),
                blocked_domains: vec!["internal.example.com".into()],
                ..Default::default()
            },
            Toolset { r#type: "api".into(), allow_private_ips: Some(true), ..Default::default() },
            Toolset {
                r#type: "mcp_catalog".into(),
                allowed_servers: vec!["github".into()],
                blocked_servers: vec!["slack".into()],
                ..Default::default()
            },
            Toolset {
                r#type: "mcp".into(),
                command: "server".into(),
                args: vec!["--stdio".into()],
                env: BTreeMap::from([("A".to_string(), "b".to_string())]),
                version: "owner/repo@v1".into(),
                working_dir: ".".into(),
                config: json!({"k": "v"}),
                lifecycle: Some(LifecycleConfig {
                    profile: LIFECYCLE_PROFILE_RESILIENT.into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            Toolset {
                r#type: "mcp".into(),
                command: "server".into(),
                allow_private_ips: Some(false),
                ..Default::default()
            },
            Toolset {
                r#type: "mcp".into(),
                remote: Remote {
                    url: "https://mcp.example.com".into(),
                    transport_type: "sse".into(),
                    headers: BTreeMap::from([("Authorization".to_string(), "Bearer x".to_string())]),
                    ..Default::default()
                },
                allow_private_ips: Some(true),
                ..Default::default()
            },
            Toolset {
                r#type: "mcp".into(),
                r#ref: "docker/duckduckgo".into(),
                name: "search".into(),
                allow_private_ips: Some(true),
                ..Default::default()
            },
            Toolset {
                r#type: "a2a".into(),
                url: "https://agent.example.com".into(),
                name: "helper".into(),
                headers: BTreeMap::from([("A".to_string(), "b".to_string())]),
                remote: Remote {
                    headers: BTreeMap::from([("C".to_string(), "d".to_string())]),
                    ..Default::default()
                },
                ..Default::default()
            },
            Toolset {
                r#type: "lsp".into(),
                command: "gopls".into(),
                args: vec!["serve".into()],
                file_types: vec!["go".into()],
                version: "golang/tools".into(),
                working_dir: ".".into(),
                env: BTreeMap::from([("A".to_string(), "b".to_string())]),
                lifecycle: Some(LifecycleConfig {
                    profile: LIFECYCLE_PROFILE_STRICT.into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            Toolset {
                r#type: "openapi".into(),
                url: "https://api.example.com/spec.yaml".into(),
                headers: BTreeMap::from([("A".to_string(), "b".to_string())]),
                ..Default::default()
            },
            Toolset {
                r#type: "open_url".into(),
                url: "https://example.com".into(),
                name: "docs".into(),
                ..Default::default()
            },
            Toolset {
                r#type: "model_picker".into(),
                models: vec!["openai/gpt-4o".into(), "anthropic/claude-sonnet-5-5".into()],
                ..Default::default()
            },
            Toolset { r#type: "rag".into(), r#ref: "docs".into(), name: "kb".into(), ..Default::default() },
            Toolset { r#type: "rag".into(), rag_config: Some(RAGConfig::default()), ..Default::default() },
            Toolset { r#type: "background_agents".into(), ..Default::default() },
        ];
        for (i, toolset) in cases.iter().enumerate() {
            let r = toolset.validate();
            assert!(r.is_ok(), "case {i}: unexpected {r:?}");
        }
    }

    /// Port of Go TestToolsetValidateUnknownType: validate only checks
    /// field/type pairings and per-type requirements, so an unknown type with
    /// no extra fields passes (the trailing type switch has no default case).
    /// Unknown types are rejected elsewhere (agent-schema.json enum,
    /// teamloader registry).
    #[test]
    fn toolset_validate_unknown_type() {
        let toolset = Toolset { r#type: "no-such-toolset".into(), ..Default::default() };
        assert!(toolset.validate().is_ok());
    }

    // ------------------------------------------------------------------
    // Small validators (Go pkg/config/latest/validate_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestValidateNonEmptyEntries.
    #[test]
    fn validate_non_empty_entries() {
        let cases: Vec<(Vec<String>, &str)> = vec![
            (vec![], ""),
            (vec!["github".into(), "slack".into()], ""),
            (vec![String::new()], "field[0] must not be empty"),
            (vec!["github".into(), " \t".into()], "field[1] must not be empty"),
        ];
        for (i, (entries, want)) in cases.iter().enumerate() {
            let err = super::validate_non_empty_entries("field", entries).err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                assert_eq!(err.as_deref(), Some(*want), "case {i}");
            }
        }
    }

    /// Port of Go TestValidatePathRootEntries. Go keeps a separate
    /// `validatePathRootEntries`; the Rust port folds it into
    /// `validate_non_empty_entries` (identical message shape), so the cases
    /// run through that helper.
    #[test]
    fn validate_path_root_entries() {
        let cases: Vec<(Vec<String>, &str)> = vec![
            (vec![], ""),
            (vec![".".into(), "~".into(), "/srv/data".into(), "relative/dir".into()], ""),
            (vec![String::new()], "allow_list[0] must not be empty"),
            (vec![".".into(), "   ".into()], "allow_list[1] must not be empty"),
        ];
        for (i, (entries, want)) in cases.iter().enumerate() {
            let err = super::validate_non_empty_entries("allow_list", entries).err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                assert_eq!(err.as_deref(), Some(*want), "case {i}");
            }
        }
    }

    /// Port of Go TestValidateDomainPatterns (all 14 rows).
    #[test]
    fn validate_domain_patterns() {
        let cases: Vec<(Vec<String>, &str)> = vec![
            (vec![], ""),
            (vec!["example.com".into()], ""),
            (vec![".example.com".into()], ""),
            (vec!["*.example.com".into()], ""),
            (vec!["10.0.0.0/8".into()], ""),
            (vec!["fd00::/8".into()], ""),
            (vec!["  example.com  ".into()], ""),
            (vec!["example.com".into(), " ".into()], "allowed_domains[1] must not be empty"),
            (
                vec!["10.0.0.0/33".into()],
                "allowed_domains[0] \"10.0.0.0/33\" is invalid: not a valid CIDR",
            ),
            (vec!["foo.*".into()], "'*' is only allowed as a leading '*.' wildcard"),
            (vec!["*foo*".into()], "'*' is only allowed as a leading '*.' wildcard"),
            (vec!["**.example.com".into()], "'*' is only allowed as a leading '*.' wildcard"),
            (vec!["*.".into()], "'*' is only allowed as a leading '*.' wildcard"),
            (vec!["sub.*.example.com".into()], "'*' is only allowed as a leading '*.' wildcard"),
        ];
        for (i, (patterns, want)) in cases.iter().enumerate() {
            let err = super::validate_domain_patterns("allowed_domains", patterns).err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestIsLoopbackHost (all 14 rows; the shorter pre-existing
    /// `loopback` test above is subsumed but kept).
    #[test]
    fn is_loopback_host() {
        let cases: &[(&str, bool)] = &[
            ("localhost", true),
            ("LocalHost", true),
            ("localhost:8080", true),
            ("127.0.0.1", true),
            ("127.0.0.1:9090", true),
            ("127.1.2.3", true),
            ("::1", true),
            ("[::1]", true),
            ("[::1]:8080", true),
            ("example.com", false),
            ("example.com:443", false),
            ("192.168.1.10", false),
            ("0.0.0.0", false),
            ("", false),
        ];
        for (host, want) in cases {
            assert_eq!(super::is_loopback_host(host), *want, "host {host:?}");
        }
    }

    /// Port of Go TestValidateCallbackRedirectURL (all 11 rows).
    #[test]
    fn validate_callback_redirect_url() {
        let cases: &[(&str, &str)] = &[
            ("https://redirect.example.com/oauth?state=x", ""),
            ("https://redirect.example.com/cb/${callbackPort}", ""),
            ("http://127.0.0.1:8080/callback", ""),
            ("http://localhost:${callbackPort}/callback", ""),
            ("http://[::1]:${callbackPort}/callback", ""),
            (
                "http://redirect.example.com/callback",
                "oauth callbackRedirectURL must use https for non-loopback hosts",
            ),
            (
                "ftp://example.com/cb",
                "oauth callbackRedirectURL scheme must be http or https, got \"ftp\"",
            ),
            ("javascript:alert(1)", "oauth callbackRedirectURL must be an absolute URL"),
            ("/callback", "oauth callbackRedirectURL must be an absolute URL"),
            ("", "oauth callbackRedirectURL must be an absolute URL"),
            ("://bad", "oauth callbackRedirectURL must be an absolute URL"),
        ];
        for (raw, want) in cases {
            let err = super::validate_callback_redirect_url(raw).err();
            if want.is_empty() {
                assert!(err.is_none(), "raw {raw:?}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("raw {raw:?}: expected error"));
                assert!(e.contains(want), "raw {raw:?}: {e:?} lacks {want:?}");
            }
        }
    }

    // ------------------------------------------------------------------
    // Config-level validation (Go pkg/config/latest/validate_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestConfigValidateErrorWrapping (all 13 rows).
    #[test]
    fn config_validate_error_wrapping() {
        let cases: Vec<(Config, &str)> = vec![
            (
                Config {
                    providers: BTreeMap::from([(
                        "corp".to_string(),
                        ProviderConfig {
                            provider: "openai".into(),
                            auth: Some(AuthConfig::default()),
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                },
                "providers.corp: auth.type is required",
            ),
            (
                Config {
                    models: BTreeMap::from([("pick".to_string(), ModelConfig {
                        first_available: Some(vec![]),
                        ..Default::default()
                    })]),
                    ..Default::default()
                },
                "models.pick: first_available must contain at least one candidate",
            ),
            (
                Config {
                    models: BTreeMap::from([("main".to_string(), ModelConfig {
                        provider: "openai".into(),
                        model: "gpt-4o".into(),
                        compaction_threshold: Some(1.5),
                        ..Default::default()
                    })]),
                    ..Default::default()
                },
                "models.main: compaction_threshold must be greater than 0 and at most 1",
            ),
            (
                Config {
                    models: BTreeMap::from([("main".to_string(), ModelConfig {
                        provider: "openai".into(),
                        model: "gpt-4o".into(),
                        auth: Some(AuthConfig {
                            r#type: AUTH_TYPE_WORKLOAD_IDENTITY_FEDERATION.into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    })]),
                    ..Default::default()
                },
                "models.main: auth.type \"workload_identity_federation\" is only supported with the anthropic provider",
            ),
            (
                Config {
                    toolsets: BTreeMap::from([(
                        "web".to_string(),
                        Toolset {
                            r#type: "fetch".into(),
                            allowed_domains: vec![String::new()],
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                },
                "toolsets.web: allowed_domains[0] must not be empty",
            ),
            (
                Config {
                    agents: Agents(vec![AgentConfig {
                        name: "root".into(),
                        fallback: Some(FallbackConfig { retries: -2, ..Default::default() }),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                "fallback.retries must be >= -1",
            ),
            (
                Config {
                    agents: Agents(vec![AgentConfig {
                        name: "root".into(),
                        harness: Some(HarnessConfig::default()),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                "harness.type is required",
            ),
            (
                Config {
                    agents: Agents(vec![AgentConfig {
                        name: "root".into(),
                        compaction_threshold: Some(0.0),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                "agents.root: compaction_threshold must be greater than 0 and at most 1",
            ),
            (
                Config {
                    agents: Agents(vec![AgentConfig {
                        name: "root".into(),
                        toolsets: vec![Toolset { r#type: "a2a".into(), ..Default::default() }],
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                "a2a toolset requires a url to be set",
            ),
            (
                Config {
                    agents: Agents(vec![AgentConfig {
                        name: "root".into(),
                        hooks: Some(HooksConfig {
                            stop: HookDefinitions(vec![HookDefinition::default()]),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                "hooks.stop[0]: type is required",
            ),
            (
                Config {
                    runtime: Some(RuntimeDefaults {
                        safety: SafetyMode::new("yolo"),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                "runtime.safety: invalid safety mode \"yolo\" (valid: strict, balanced, restricted, autonomous)",
            ),
            (
                Config {
                    runtime: Some(RuntimeDefaults {
                        safety: SafetyMode::new("unsafe"),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                "runtime.safety: invalid safety mode \"unsafe\"",
            ),
            (
                Config {
                    agents: Agents(vec![AgentConfig {
                        name: "root".into(),
                        safety: SafetyMode::new("Strict"),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                "agents.root.safety: invalid safety mode \"Strict\" (valid: strict, balanced, restricted, autonomous)",
            ),
        ];
        for (i, (config, want)) in cases.iter().enumerate() {
            let err = config.validate().expect_err(&format!("case {i}: expected error")).to_string();
            assert!(err.contains(want), "case {i}: {err:?} lacks {want:?}");
        }
    }

    /// Port of Go TestConfigValidateValidConfig.
    #[test]
    fn config_validate_valid_config() {
        let cfg = Config {
            version: VERSION.into(),
            providers: BTreeMap::from([(
                "corp".to_string(),
                ProviderConfig {
                    provider: "anthropic".into(),
                    base_url: "https://llm.example.com/v1".into(),
                    ..Default::default()
                },
            )]),
            models: BTreeMap::from([
                (
                    "main".to_string(),
                    ModelConfig {
                        provider: "openai".into(),
                        model: "gpt-4o".into(),
                        compaction_threshold: Some(0.8),
                        ..Default::default()
                    },
                ),
                (
                    "pick".to_string(),
                    ModelConfig {
                        first_available: Some(vec![
                            "anthropic/claude-sonnet-5-5".into(),
                            "dmr/local".into(),
                        ]),
                        ..Default::default()
                    },
                ),
                // Auth on a model routed through a custom provider exercises
                // the effective_provider_type indirection in Config::validate.
                (
                    "wif".to_string(),
                    ModelConfig {
                        provider: "corp".into(),
                        model: "claude-sonnet-5-5".into(),
                        auth: Some(AuthConfig {
                            r#type: AUTH_TYPE_WORKLOAD_IDENTITY_FEDERATION.into(),
                            federation: Some(FederationAuthConfig {
                                federation_rule_id: "fdrl_123".into(),
                                organization_id: "org-id-for-tests".into(),
                                identity_token: Some(IdentityTokenSourceConfig {
                                    env: "ANTHROPIC_OIDC_TOKEN".into(),
                                    ..Default::default()
                                }),
                                ..Default::default()
                            }),
                        }),
                        ..Default::default()
                    },
                ),
            ]),
            toolsets: BTreeMap::from([(
                "web".to_string(),
                Toolset {
                    r#type: "fetch".into(),
                    allowed_domains: vec!["example.com".into(), "*.example.org".into()],
                    ..Default::default()
                },
            )]),
            // All four canonical modes are explicitly permitted at runtime and
            // agent scope, autonomous included.
            runtime: Some(RuntimeDefaults {
                safety: SafetyMode::new(SafetyMode::AUTONOMOUS),
                ..Default::default()
            }),
            agents: Agents(vec![
                AgentConfig {
                    name: "root".into(),
                    model: "main".into(),
                    safety: SafetyMode::new(SafetyMode::BALANCED),
                    fallback: Some(FallbackConfig {
                        models: vec!["pick".into()],
                        retries: -1,
                        cooldown: Duration(GoDuration::from_secs(60)),
                    }),
                    harness: Some(HarnessConfig {
                        r#type: "claude-code".into(),
                        effort: "high".into(),
                        ..Default::default()
                    }),
                    compaction_threshold: Some(1.0),
                    toolsets: vec![
                        Toolset { r#type: "shell".into(), ..Default::default() },
                        Toolset { r#type: "mcp".into(), command: "server".into(), ..Default::default() },
                    ],
                    hooks: Some(HooksConfig {
                        stop: HookDefinitions(vec![HookDefinition {
                            r#type: "command".into(),
                            command: "echo done".into(),
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                AgentConfig {
                    name: "careful".into(),
                    model: "main".into(),
                    safety: SafetyMode::new(SafetyMode::STRICT),
                    ..Default::default()
                },
                AgentConfig {
                    name: "headless".into(),
                    model: "main".into(),
                    safety: SafetyMode::new(SafetyMode::RESTRICTED),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        };
        let r = cfg.validate();
        assert!(r.is_ok(), "unexpected error: {r:?}");
    }

    /// Port of Go TestSafetyModeValidate.
    #[test]
    fn safety_mode_validate() {
        let cases: &[(&str, bool)] = &[
            ("", true),
            (SafetyMode::STRICT, true),
            (SafetyMode::BALANCED, true),
            (SafetyMode::RESTRICTED, true),
            (SafetyMode::AUTONOMOUS, true),
            // Legacy session aliases and near-misses are rejected: only the
            // four canonical modes may appear in YAML safety fields.
            ("unsafe", false),
            ("safer", false),
            ("safe-auto", false),
            ("yolo", false),
            ("Balanced", false),  // case-sensitive on purpose
            ("Restricted", false),
        ];
        for (mode, want_ok) in cases {
            let sm = SafetyMode::new(*mode);
            let err = sm.validate().err();
            if *want_ok {
                assert!(err.is_none(), "SafetyMode({mode:?}).validate(): unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("SafetyMode({mode:?}).validate(): expected error"));
                assert!(e.contains("invalid safety mode"), "{e:?}");
                assert!(e.contains("strict, balanced, restricted, autonomous"), "{e:?}");
            }
        }
    }

    /// Port of Go TestStructuredOutputValidateMode.
    #[test]
    fn structured_output_validate_mode() {
        let cases: Vec<(Option<StructuredOutput>, &str)> = vec![
            (None, ""),
            (
                Some(StructuredOutput { name: "x".into(), ..Default::default() }),
                "",
            ),
            (
                Some(StructuredOutput { name: "x".into(), mode: STRUCTURED_OUTPUT_MODE_NATIVE.into(), ..Default::default() }),
                "",
            ),
            (
                Some(StructuredOutput { name: "x".into(), mode: STRUCTURED_OUTPUT_MODE_TOOL.into(), ..Default::default() }),
                "",
            ),
            (
                Some(StructuredOutput { name: "x".into(), mode: "json".into(), ..Default::default() }),
                "unsupported mode \"json\" (must be one of: native, tool)",
            ),
            (
                Some(StructuredOutput { name: "x".into(), mode: "Tool".into(), ..Default::default() }),
                "unsupported mode",
            ),
        ];
        for (i, (so, want)) in cases.iter().enumerate() {
            let err = StructuredOutput::validate(so.as_ref()).err();
            if want.is_empty() {
                assert!(err.is_none(), "case {i}: unexpected {err:?}");
            } else {
                let e = err.unwrap_or_else(|| panic!("case {i}: expected error"));
                assert!(e.contains(want), "case {i}: {e:?} lacks {want:?}");
            }
        }
    }

    /// Port of Go TestConfigValidateStructuredOutputMode: an unknown
    /// structured_output.mode is rejected at config level with the agent's
    /// name in the error; the two documented modes (plus absent) pass.
    #[test]
    fn config_validate_structured_output_mode() {
        let build = |mode: &str| Config {
            agents: Agents(vec![AgentConfig {
                name: "root".into(),
                structured_output: Some(StructuredOutput {
                    name: "result".into(),
                    mode: mode.into(),
                    ..Default::default()
                }),
                ..Default::default()
            }]),
            ..Default::default()
        };
        assert!(build("").validate().is_ok());
        assert!(build(STRUCTURED_OUTPUT_MODE_NATIVE).validate().is_ok());
        assert!(build(STRUCTURED_OUTPUT_MODE_TOOL).validate().is_ok());
        let err = build("strict").validate().expect_err("expected error").to_string();
        assert!(err.contains("agents.root.structured_output"), "{err:?}");
        assert!(err.contains("unsupported mode \"strict\""), "{err:?}");
    }

    /// Port of Go TestStructuredOutputToolMode.
    #[test]
    fn structured_output_tool_mode() {
        assert!(!StructuredOutput::tool_mode(None));
        assert!(!StructuredOutput::tool_mode(Some(&StructuredOutput::default())));
        assert!(!StructuredOutput::tool_mode(Some(&StructuredOutput {
            mode: STRUCTURED_OUTPUT_MODE_NATIVE.into(),
            ..Default::default()
        })));
        assert!(StructuredOutput::tool_mode(Some(&StructuredOutput {
            mode: STRUCTURED_OUTPUT_MODE_TOOL.into(),
            ..Default::default()
        })));
    }

    /// Port of Go TestConfigValidate_RAGTopLevelIndexingTimeout: pins that a
    /// top-level "rag:" definition is validated even though it skips
    /// Toolset.validate() during YAML unmarshaling (see RAGToolset's
    /// Deserialize) — Config::validate must check it directly.
    #[test]
    fn config_validate_rag_top_level_indexing_timeout() {
        let cfg = Config {
            rag: BTreeMap::from([(
                "docs".to_string(),
                RAGToolset(Toolset {
                    r#type: "rag".into(),
                    rag_config: Some(RAGConfig {
                        indexing_timeout: Some(Duration(GoDuration::from_secs(-1))),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
            )]),
            ..Default::default()
        };
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("rag.docs"), "{err:?}");
        assert!(err.contains("indexing_timeout must not be negative"), "{err:?}");
    }

    // ------------------------------------------------------------------
    // Stream idle timeout in config (Go pkg/config/latest/
    // stream_idle_timeout_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestStreamIdleTimeoutInConfig: runtime and model-level
    /// timeouts accept -1/positive durations and reject everything else, and
    /// Validate surfaces the same rules with field-scoped messages.
    #[test]
    fn stream_idle_timeout_in_config() {
        let fields = [
            "runtime:\n  stream_idle_timeout: %s\n",
            "models:\n  x:\n    provider: openai\n    model: gpt\n    stream_idle_timeout: %s\n",
        ];
        for field in fields {
            for value in ["-1", "1m", "0", "-2", "0s", "-2s"] {
                let src = field.replace("%s", value);
                let res = crate::latest::parse(src.as_bytes());
                if value == "-1" || value == "1m" {
                    res.unwrap_or_else(|e| panic!("{src:?}: unexpected error: {e}"));
                } else {
                    assert!(res.is_err(), "{src:?}: expected error");
                }
            }
        }
        let cfg = Config {
            runtime: Some(RuntimeDefaults {
                stream_idle_timeout: Some(StreamIdleTimeout::default()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("runtime.stream_idle_timeout"), "{err:?}");

        let cfg = Config {
            models: BTreeMap::from([(
                "x".to_string(),
                ModelConfig {
                    stream_idle_timeout: Some(StreamIdleTimeout(GoDuration::from_secs(-2))),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(err.contains("models.x.stream_idle_timeout"), "{err:?}");

        let cfg = Config {
            models: BTreeMap::from([(
                "x".to_string(),
                ModelConfig {
                    first_available: Some(vec!["openai/gpt".into()]),
                    stream_idle_timeout: Some(StreamIdleTimeout(GoDuration::from_secs(1))),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let err = cfg.validate().expect_err("expected error").to_string();
        assert!(
            err.contains("first_available cannot be combined with stream_idle_timeout"),
            "{err:?}"
        );
    }

    /// Port of Go TestContextWindowDecodeDefersProviderValidation: a
    /// provider_opts context_size decodes fine for any provider (provider
    /// validation is deferred), but a non-positive model-level context_window
    /// is rejected at decode-validation time.
    #[test]
    fn context_window_decode_defers_provider_validation() {
        for provider in ["local", "openai"] {
            let src = format!(
                "models:\n  m:\n    provider: {provider}\n    model: custom\n    provider_opts:\n      context_size: 8192\n"
            );
            crate::latest::parse(src.as_bytes())
                .unwrap_or_else(|e| panic!("provider {provider}: unexpected error: {e}"));
        }
        for value in ["0", "-1"] {
            let src = format!("models:\n  m:\n    provider: local\n    context_window: {value}\n");
            let err = crate::latest::parse(src.as_bytes())
                .expect_err("expected error")
                .to_string();
            assert!(err.contains("context_window must be greater than 0"), "{err:?}");
        }
    }

    // ------------------------------------------------------------------
    // Toolset max_output_bytes validation
    // (Go pkg/config/latest/openapi_output_test.go)
    // ------------------------------------------------------------------

    /// Port of Go TestToolsetMaxOutputBytesValidation (all 7 rows). Go
    /// surfaces these from `Toolset.validate()`, `Config.Validate()` and the
    /// YAML parse; the Rust port surfaces them from `Toolset::validate` and
    /// `Config::validate`/`validate_decoded` (the derived Toolset decoder
    /// does not validate — deviation documented in the ledger).
    #[test]
    fn toolset_max_output_bytes_validation() {
        let url = "https://api.example.com/spec.yaml".to_string();
        let cases: &[(&str, Toolset, &str)] = &[
            ("omitted", Toolset { r#type: "openapi".into(), url: url.clone(), ..Default::default() }, ""),
            ("disabled", Toolset { r#type: "openapi".into(), url: url.clone(), max_output_bytes: Some(0), ..Default::default() }, ""),
            ("positive", Toolset { r#type: "openapi".into(), url: url.clone(), max_output_bytes: Some(1024), ..Default::default() }, ""),
            (
                "negative",
                Toolset { r#type: "openapi".into(), url: url.clone(), max_output_bytes: Some(-1), ..Default::default() },
                "max_output_bytes must not be negative",
            ),
            (
                "shell zero",
                Toolset { r#type: "shell".into(), max_output_bytes: Some(0), ..Default::default() },
                "max_output_bytes can only be used with type 'openapi'",
            ),
            (
                "fetch positive",
                Toolset { r#type: "fetch".into(), max_output_bytes: Some(1024), ..Default::default() },
                "max_output_bytes can only be used with type 'openapi'",
            ),
            (
                "missing type",
                Toolset { max_output_bytes: Some(0), ..Default::default() },
                "max_output_bytes can only be used with type 'openapi'",
            ),
        ];
        for (name, toolset, want) in cases {
            let inline = Config {
                agents: Agents(vec![AgentConfig {
                    name: "root".into(),
                    toolsets: vec![toolset.clone()],
                    ..Default::default()
                }]),
                ..Default::default()
            };
            let named = Config {
                toolsets: BTreeMap::from([("api".to_string(), toolset.clone())]),
                ..Default::default()
            };
            // YAML round-trip keeps the value intact.
            let data = serde_yaml::to_string(toolset).expect("marshal");
            let parsed: Toolset =
                crate::strict::from_slice(data.as_bytes()).unwrap_or_else(|e| panic!("case {name}: {e}"));
            assert_eq!(parsed.max_output_bytes, toolset.max_output_bytes, "case {name}");

            if want.is_empty() {
                toolset.validate().unwrap_or_else(|e| panic!("case {name}: {e}"));
                inline.validate_decoded().unwrap_or_else(|e| panic!("case {name}: {e}"));
                named.validate().unwrap_or_else(|e| panic!("case {name}: {e}"));
            } else {
                let e = toolset.validate().expect_err(&format!("case {name}: expected error")).to_string();
                assert!(e.contains(*want), "case {name}: {e:?} lacks {want:?}");
                let e = inline.validate_decoded().expect_err(&format!("case {name}: inline")).to_string();
                assert!(e.contains(*want), "case {name}: inline {e:?} lacks {want:?}");
                let e = named.validate().expect_err(&format!("case {name}: named")).to_string();
                assert!(e.contains(&format!("toolsets.api: {want}")), "case {name}: named {e:?}");
            }
        }
    }
}
