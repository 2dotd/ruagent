//! Port of `cmd/root/debug_oauth.go`: `debug oauth list|remove|login`.

use std::io::Write;

use ruagent_config::latest::{self, Remote};
use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_configload::config::{load, LoadOptions};
use ruagent_core::Context;
use ruagent_mcp::tokenstore::OAuthTokenEntry;
use serde::Serialize;

use super::flags::RuntimeConfig;
use crate::error::{CliError, Result};

#[derive(Serialize)]
struct OAuthListEntry {
    resource_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    token_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<String>,
    expired: bool,
    access_token: String,
    has_refresh_token: bool,
}

fn epoch_to_time(secs: f64) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::DateTime::from_timestamp(secs.trunc() as i64, (secs.fract() * 1e9) as u32)
        .map(|t| t.with_timezone(&chrono::Local))
}

/// Go `truncateToken`: first and last 10 bytes of long tokens.
pub fn truncate_token(token: &str) -> String {
    const PREVIEW_LEN: usize = 10;
    if token.len() <= PREVIEW_LEN * 2
        || !token.is_char_boundary(PREVIEW_LEN)
        || !token.is_char_boundary(token.len() - PREVIEW_LEN)
    {
        return token.to_string();
    }
    format!(
        "{}...{}",
        &token[..PREVIEW_LEN],
        &token[token.len() - PREVIEW_LEN..]
    )
}

/// Go `printOAuthListJSON`.
pub fn print_oauth_list_json(w: &mut dyn Write, entries: &[OAuthTokenEntry]) -> Result<()> {
    let out: Vec<OAuthListEntry> = entries
        .iter()
        .map(|e| OAuthListEntry {
            resource_url: e.resource_url.clone(),
            token_type: e.token.token_type.clone(),
            scope: e.token.scope.clone(),
            expires_at: e
                .token
                .expires_at
                .and_then(epoch_to_time)
                .map(|t| t.to_rfc3339()),
            expired: e.token.is_expired(),
            access_token: truncate_token(&e.token.access_token),
            has_refresh_token: !e.token.refresh_token.is_empty(),
        })
        .collect();
    let s = serde_json::to_string_pretty(&out).map_err(|e| CliError::Other(e.into()))?;
    writeln!(w, "{s}")?;
    Ok(())
}

/// Go `printOAuthListText`.
pub fn print_oauth_list_text(w: &mut dyn Write, entries: &[OAuthTokenEntry]) -> Result<()> {
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            writeln!(w)?;
        }
        writeln!(w, "Resource:       {}", e.resource_url)?;
        if !e.token.token_type.is_empty() {
            writeln!(w, "Token Type:     {}", e.token.token_type)?;
        }
        if !e.token.scope.is_empty() {
            writeln!(w, "Scope:          {}", e.token.scope)?;
        }
        writeln!(
            w,
            "Access Token:   {}",
            truncate_token(&e.token.access_token)
        )?;
        writeln!(w, "Refresh Token:  {}", !e.token.refresh_token.is_empty())?;
        if let Some(t) = e.token.expires_at.and_then(epoch_to_time) {
            writeln!(
                w,
                "Expires at:     {}",
                t.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
            )?;
        }
        if e.token.is_expired() {
            writeln!(w, "Status:         ❌ Expired")?;
        } else {
            writeln!(w, "Status:         ✅ Valid")?;
        }
    }
    Ok(())
}

/// Go `debug oauth list`.
pub fn run_list(w: &mut dyn Write, json: bool) -> Result<()> {
    let entries = ruagent_mcp::tokenstore::list_oauth_tokens()
        .map_err(|e| CliError::Runtime(format!("failed to list OAuth tokens: {e}")))?;
    if entries.is_empty() {
        if json {
            writeln!(w, "[]")?;
        } else {
            writeln!(w, "No OAuth tokens stored.")?;
        }
        return Ok(());
    }
    if json {
        return print_oauth_list_json(w, &entries);
    }
    print_oauth_list_text(w, &entries)
}

/// Go `debug oauth remove`.
pub fn run_remove(w: &mut dyn Write, resource_url: &str) -> Result<()> {
    ruagent_mcp::tokenstore::remove_oauth_token(resource_url)
        .map_err(|e| CliError::Runtime(e.to_string()))?;
    writeln!(w, "Removed OAuth token for {resource_url}")?;
    Ok(())
}

/// Go `debug oauth login`.
pub fn run_login(
    ctx: &Context,
    w: &mut dyn Write,
    rc: &RuntimeConfig,
    agent_file: &str,
    mcp_name: &str,
) -> Result<()> {
    let env: ruagent_platform::environment::DynProvider =
        std::sync::Arc::new(EnvBridge(rc.env_provider().map_err(CliError::Runtime)?));
    let source = resolve(agent_file, Some(env), &ResolveOptions::default())
        .map_err(|e| CliError::Runtime(e.to_string()))?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let opts = LoadOptions::new()
            .with_flavors(rc.flavors.iter().cloned())
            .with_versions(Some(ruagent_config::legacy::register));
        let cfg = load(ctx, &*source, opts)
            .await
            .map_err(|e| CliError::Runtime(e.to_string()))?;
        let remote = find_mcp_remote(&cfg, mcp_name).map_err(CliError::Runtime)?;
        writeln!(w, "Starting OAuth login for {mcp_name} ({})...", remote.url)?;
        let url = remote.url.clone();
        ruagent_mcp::oauth_login::perform_oauth_login(ctx, remote)
            .await
            .map_err(|e| CliError::Runtime(format!("OAuth login failed: {e}")))?;
        writeln!(w, "✅ OAuth login successful for {url}")?;
        Ok(())
    })
}

/// Adapts the CLI's sync env chain (`--env-from-file` + OS env) to the
/// platform provider `sources::resolve` takes.
pub(super) struct EnvBridge(pub(super) std::sync::Arc<dyn crate::compat::environment::Provider>);

#[async_trait::async_trait]
impl ruagent_platform::environment::Provider for EnvBridge {
    async fn get(&self, _ctx: &Context, name: &str) -> Option<String> {
        self.0.get(name)
    }
}

/// Go `findMCPRemote`: exact name (top-level `mcps` key or toolset name),
/// then exact URL; a URL prefix never matches. The full [`Remote`] is
/// returned so the login sees the configured OAuth settings.
pub fn find_mcp_remote(cfg: &latest::Config, name: &str) -> std::result::Result<Remote, String> {
    let mut all: Vec<(String, &Remote)> = Vec::new();
    for (k, m) in &cfg.mcps {
        if !m.remote.url.is_empty() {
            all.push((k.clone(), &m.remote));
        }
    }
    for agent in &cfg.agents.0 {
        for ts in &agent.toolsets {
            if ts.r#type == "mcp" && !ts.remote.url.is_empty() {
                let label = if ts.name.is_empty() {
                    ts.remote.url.clone()
                } else {
                    ts.name.clone()
                };
                all.push((label, &ts.remote));
            }
        }
    }
    if let Some((_, r)) = all.iter().find(|(label, _)| label == name) {
        return Ok((*r).clone());
    }
    if let Some((_, r)) = all.iter().find(|(_, r)| r.url == name) {
        return Ok((*r).clone());
    }
    if all.is_empty() {
        return Err(format!(
            "MCP {name:?} not found; no remote MCPs found in config"
        ));
    }
    let labels: Vec<&str> = all.iter().map(|(l, _)| l.as_str()).collect();
    Err(format!(
        "MCP {name:?} not found; available: [{}]",
        labels.join(" ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use latest::{AgentConfig, MCPToolset, RemoteOAuthConfig, Toolset};

    fn mcp(url: &str, oauth: Option<RemoteOAuthConfig>) -> MCPToolset {
        MCPToolset(Toolset {
            r#type: "mcp".into(),
            remote: Remote {
                url: url.into(),
                oauth,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    fn cfg_with(mcps: &[(&str, MCPToolset)]) -> latest::Config {
        let mut cfg = latest::Config::default();
        for (k, m) in mcps {
            cfg.mcps.insert((*k).into(), m.clone());
        }
        cfg
    }

    #[test]
    fn find_mcp_remote_matches_top_level_mcp_by_name() {
        let oauth = RemoteOAuthConfig {
            client_id: "configured-client".into(),
            scopes: vec!["scope-a".into()],
            ..Default::default()
        };
        let cfg = cfg_with(&[(
            "atlassian",
            mcp("https://mcp.atlassian.com/v1/mcp/authv2", Some(oauth)),
        )]);
        let remote = find_mcp_remote(&cfg, "atlassian").unwrap();
        assert_eq!(remote.url, "https://mcp.atlassian.com/v1/mcp/authv2");
        let oauth = remote.oauth.expect("oauth config forwarded");
        assert_eq!(oauth.client_id, "configured-client");
        assert_eq!(oauth.scopes, vec!["scope-a".to_string()]);
    }

    #[test]
    fn find_mcp_remote_forwards_callback_port_and_redirect_url() {
        let oauth = RemoteOAuthConfig {
            callback_port: 8765,
            callback_redirect_url: "https://proxy.example.test/cb?port=${callbackPort}".into(),
            ..Default::default()
        };
        let cfg = cfg_with(&[(
            "atlassian",
            mcp("https://mcp.atlassian.com/v1/mcp/authv2", Some(oauth)),
        )]);
        let oauth = find_mcp_remote(&cfg, "atlassian").unwrap().oauth.unwrap();
        assert_eq!(oauth.callback_port, 8765);
        assert_eq!(
            oauth.callback_redirect_url,
            "https://proxy.example.test/cb?port=${callbackPort}"
        );
    }

    #[test]
    fn find_mcp_remote_matches_agent_embedded_toolset_by_name() {
        let mut cfg = latest::Config::default();
        cfg.agents.0.push(AgentConfig {
            toolsets: vec![Toolset {
                r#type: "mcp".into(),
                name: "inline-mcp".into(),
                remote: Remote {
                    url: "https://example.test/mcp".into(),
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        });
        let remote = find_mcp_remote(&cfg, "inline-mcp").unwrap();
        assert_eq!(remote.url, "https://example.test/mcp");
    }

    #[test]
    fn find_mcp_remote_matches_by_url() {
        let cfg = cfg_with(&[(
            "atlassian",
            mcp("https://mcp.atlassian.com/v1/mcp/authv2", None),
        )]);
        let remote = find_mcp_remote(&cfg, "https://mcp.atlassian.com/v1/mcp/authv2").unwrap();
        assert_eq!(remote.url, "https://mcp.atlassian.com/v1/mcp/authv2");
    }

    #[test]
    fn find_mcp_remote_name_match_wins_over_url_match() {
        let cfg = cfg_with(&[
            ("first", mcp("https://first.example.test/mcp", None)),
            ("second", mcp("first", None)),
        ]);
        let remote = find_mcp_remote(&cfg, "first").unwrap();
        assert_eq!(remote.url, "https://first.example.test/mcp");
    }

    #[test]
    fn find_mcp_remote_url_prefix_does_not_match() {
        let cfg = cfg_with(&[(
            "atlassian",
            mcp("https://mcp.atlassian.com/v1/mcp/authv2", None),
        )]);
        let err = find_mcp_remote(&cfg, "https://mcp.atlassian.com/v1/mcp").unwrap_err();
        assert!(err.contains("https://mcp.atlassian.com/v1/mcp"), "{err}");
        assert!(err.contains("atlassian"), "{err}");
    }

    #[test]
    fn find_mcp_remote_not_found_lists_available_names() {
        let cfg = cfg_with(&[("atlassian", mcp("https://mcp.atlassian.com/mcp", None))]);
        let err = find_mcp_remote(&cfg, "does-not-exist").unwrap_err();
        assert!(err.contains("does-not-exist"));
        assert!(err.contains("atlassian"));
    }

    #[test]
    fn find_mcp_remote_not_found_no_remote_mcps_in_config() {
        let err = find_mcp_remote(&latest::Config::default(), "anything").unwrap_err();
        assert!(err.contains("no remote MCPs found in config"));
    }

    #[test]
    fn find_mcp_remote_ignores_non_mcp_toolsets_and_empty_remotes() {
        let mut stdio = mcp("", None);
        stdio.0.command = "some-binary".into();
        let mut cfg = cfg_with(&[("stdio-mcp", stdio)]);
        cfg.agents.0.push(AgentConfig {
            toolsets: vec![Toolset {
                r#type: "shell".into(),
                name: "shell-tool".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let err = find_mcp_remote(&cfg, "stdio-mcp").unwrap_err();
        assert!(err.contains("no remote MCPs found in config"));
    }

    // Rust-only edge cases.

    #[test]
    fn truncate_token_rows() {
        assert_eq!(truncate_token("short"), "short");
        assert_eq!(truncate_token(&"a".repeat(20)), "a".repeat(20));
        let long = format!("{}{}{}", "0123456789", "MIDDLE", "abcdefghij");
        assert_eq!(truncate_token(&long), "0123456789...abcdefghij");
    }

    #[test]
    fn oauth_list_output() {
        use ruagent_mcp::oauthflow::OAuthToken;
        let entries = vec![
            OAuthTokenEntry {
                resource_url: "https://a.test/mcp".into(),
                token: OAuthToken {
                    access_token: "0123456789xxxxxxxxxxabcdefghij".into(),
                    token_type: "Bearer".into(),
                    refresh_token: "r".into(),
                    ..Default::default()
                },
            },
            OAuthTokenEntry {
                resource_url: "https://b.test/mcp".into(),
                token: OAuthToken {
                    access_token: "tok".into(),
                    expires_at: Some(1.0),
                    ..Default::default()
                },
            },
        ];
        let mut out = Vec::new();
        print_oauth_list_text(&mut out, &entries).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("Resource:       https://a.test/mcp\nToken Type:     Bearer\nAccess Token:   0123456789...abcdefghij\nRefresh Token:  true\nStatus:         ✅ Valid\n\nResource:       https://b.test/mcp\n"), "{text}");
        assert!(text.contains("Expires at:"));
        assert!(text.ends_with("Status:         ❌ Expired\n"));

        let mut out = Vec::new();
        print_oauth_list_json(&mut out, &entries).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v[0]["access_token"], "0123456789...abcdefghij");
        assert_eq!(v[0]["has_refresh_token"], true);
        assert!(v[0].get("expires_at").is_none());
        assert_eq!(v[1]["expired"], true);
        assert!(v[1].get("token_type").is_none());
    }
}
