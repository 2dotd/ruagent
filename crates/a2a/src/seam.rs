//! Seams for upstream APIs that are not ported yet (or not yet exposed).
//! Each trait mirrors the Go signature exactly; when the upstream crate
//! lands, the seam is dropped and callers wire the real implementation.
//!
//! Tracked in docs/port/a2a.md:
//! - [`TeamSource`] — Go `serveteam.Load` → `teamloader.Load` (qw-a1 owns
//!   the teamloader port; `crates/teamloader` currently has only
//!   servesafety/toolsets).
//! - [`SessionStoreExt`] — Go `session.Store.GetSessionByOrigin` (qw-d1
//!   owns the runtime Store trait; will add the method there).
//! - [`HttpSec`] — Go `pkg/httpsec` (qw-c3 owns the port into
//!   `ruagent-support::httpsec`).

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_core::Result as CoreResult;
use ruagent_runtime::session::{SafetyPolicy, Session};
use ruagent_runtime::team::Team;
use ruagent_teamloader::servesafety::{self, Resolved};

/// Go `serveteam.Loaded`.
pub struct LoadedTeam {
    pub team: Arc<Team>,
    /// Name of the selected agent (after `AgentOrDefault`).
    pub agent_name: String,
    pub safety: Resolved,
}

impl LoadedTeam {
    /// Go `Loaded.Stop`: stops the team's toolsets. `Team::stop_toolsets`
    /// is not ported yet, so this is a no-op placeholder.
    pub fn stop(&self) {
        // TODO(qw-a1): wire team toolset shutdown when Team grows it.
    }
}

/// Go `serveteam.Load(ctx, filename, agentName, cfg, cliSafety, onSafety)`.
#[async_trait]
pub trait TeamSource: Send + Sync {
    /// Load the agent team from `filename`, selecting `agent_name` (empty =
    /// team default). `cli_safety` is the CLI flag policy; `on_safety` is
    /// invoked once with the resolved serve safety policy.
    async fn load(
        &self,
        filename: &str,
        agent_name: &str,
        run_config: &RuntimeConfig,
        cli_safety: SafetyPolicy,
        on_safety: Option<Arc<dyn Fn(Resolved) + Send + Sync>>,
    ) -> CoreResult<LoadedTeam>;

    /// Go `Loaded.Stop`.
    fn stop(&self);
}

/// Go `session.Store.GetSessionByOrigin(ctx, id, origin)`.
#[async_trait]
pub trait SessionStoreExt: Send + Sync {
    async fn get_session_by_origin(&self, id: &str, origin: &str) -> CoreResult<Session>;
}

/// Go `errors.Is(err, session.ErrNotFound)`. The runtime store surfaces
/// not-found as `CoreError::Other` with the `err_not_found` message, so the
/// chain is matched by text (same convention as the rest of the workspace).
pub fn is_session_not_found(err: &anyhow::Error) -> bool {
    err.to_string().contains("session not found")
}

/// Go `httpsec.OriginMatcher`: validated literal origins plus compiled
/// regex patterns.
#[derive(Debug, Clone)]
pub struct OriginMatcher {
    literals: Vec<String>,
    patterns: Vec<regex::Regex>,
}

impl OriginMatcher {
    /// Go `OriginMatcher.Literals` (Go clones; Rust returns a clone too).
    pub fn literals(&self) -> Vec<String> {
        self.literals.clone()
    }

    /// Go `OriginMatcher.HasPatterns`.
    pub fn has_patterns(&self) -> bool {
        !self.patterns.is_empty()
    }

    /// Go `OriginMatcher.MatchPattern`.
    pub fn match_pattern(&self, origin: &str) -> bool {
        self.patterns.iter().any(|re| re.is_match(origin))
    }

    /// Go `OriginMatcher.Match`: any literal (including `*`), the `*`
    /// wildcard, or a regex pattern. `match` is a Rust keyword, so the raw
    /// identifier keeps the Go name (`support::httpsec` will expose the same).
    pub fn r#match(&self, origin: &str) -> bool {
        self.literals
            .iter()
            .any(|l| l == "*" || l == origin)
            || self.match_pattern(origin)
    }
}

/// Go `pkg/httpsec` surface used by the A2A server.
pub trait HttpSec: Send + Sync {
    /// Go `httpsec.ParseOrigins(spec)`.
    fn parse_origins(&self, spec: &str) -> Result<OriginMatcher, String>;

    /// Go `httpsec.BearerAuth` inner check: constant-time compare of the
    /// `Authorization: Bearer <token>` header value against `token`.
    fn bearer_matches(&self, authorization: &str, token: &str) -> bool;
}

/// Temporary minimal implementation until `ruagent-support::httpsec` lands
/// (qw-c3). Not a copy of the package: only the two primitives the A2A
/// server needs, with Go's exact semantics. Server wiring swaps this for
/// the support crate implementation once available.
#[derive(Debug, Default, Clone, Copy)]
pub struct FallbackHttpSec;

impl HttpSec for FallbackHttpSec {
    fn parse_origins(&self, spec: &str) -> Result<OriginMatcher, String> {
        let mut literals = Vec::new();
        let mut patterns = Vec::new();
        for raw in spec.split(',') {
            let entry = raw.trim();
            if entry.is_empty() {
                continue;
            }
            if let Some(pattern) = entry.strip_prefix('~') {
                let re = regex::Regex::new(pattern)
                    .map_err(|e| format!("invalid CORS regex {pattern:?}: {e}"))?;
                patterns.push(re);
                continue;
            }
            validate_origin(entry)?;
            literals.push(entry.to_string());
        }
        if literals.is_empty() && patterns.is_empty() {
            return Err("no usable CORS origins".into());
        }
        Ok(OriginMatcher { literals, patterns })
    }

    fn bearer_matches(&self, authorization: &str, token: &str) -> bool {
        use subtle::ConstantTimeEq;
        let Some(got) = authorization.strip_prefix("Bearer ") else {
            return false;
        };
        got.as_bytes().ct_eq(token.as_bytes()).into()
    }
}

/// Go `httpsec.validateOrigin`. Uses the Go-faithful parser in [`crate::gourl`]
/// because the `url` crate normalizes `https://a.example.com` to path `"/"`,
/// which would wrongly reject bare origins (and accept `https:///cb`).
fn validate_origin(origin: &str) -> Result<(), String> {
    if origin == "*" {
        return Ok(());
    }
    let u = crate::gourl::parse(origin)
        .map_err(|e| format!("invalid CORS origin {origin:?}: {e}"))?;
    if u.scheme != "http" && u.scheme != "https" {
        return Err(format!("invalid CORS origin {origin:?}: scheme must be http or https"));
    }
    if u.host.is_empty() {
        return Err(format!("invalid CORS origin {origin:?}: missing host"));
    }
    if !u.path.is_empty() || !u.raw_query.is_empty() || !u.fragment.is_empty() {
        return Err(format!(
            "invalid CORS origin {origin:?}: must not include path, query, or fragment"
        ));
    }
    Ok(())
}

/// Constant-time comparison helper (Go `crypto/subtle.ConstantTimeCompare`).
mod subtle {
    pub trait ConstantTimeEq {
        fn ct_eq(&self, other: &[u8]) -> CtResult;
    }
    impl ConstantTimeEq for [u8] {
        fn ct_eq(&self, other: &[u8]) -> CtResult {
            // Length differs: not equal, but still run the loop to keep the
            // timing shape constant for equal-length prefixes.
            let mut diff: u8 = if self.len() == other.len() { 0 } else { 1 };
            for (a, b) in self.iter().zip(other.iter()) {
                diff |= a ^ b;
            }
            CtResult { diff }
        }
    }
    pub struct CtResult {
        diff: u8,
    }
    impl CtResult {
        pub fn into(self) -> bool {
            self.diff == 0
        }
    }
}

/// Resolve a serve safety policy (Go `servesafety.Resolve` re-export so
/// seams and server wiring share one import path).
pub fn resolve_safety(
    cli: &str,
    agent_yaml: &str,
    runtime_yaml: &str,
) -> Result<Resolved, String> {
    servesafety::resolve(cli, agent_yaml, runtime_yaml)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_parse_origins_literals_and_patterns() {
        let m = FallbackHttpSec
            .parse_origins("https://a.example.com, ~^https://[a-z]+\\.preview\\.example\\.com$")
            .unwrap();
        assert_eq!(
            m.literals(),
            vec!["https://a.example.com".to_string()]
        );
        assert!(m.has_patterns());
        assert!(m.r#match("https://a.example.com"));
        assert!(m.r#match("https://staging.preview.example.com"));
        assert!(!m.r#match("https://evil.example.com"));
        assert!(m.match_pattern("https://x.preview.example.com"));
    }

    #[test]
    fn fallback_parse_origins_rejects_bad_specs() {
        assert!(FallbackHttpSec.parse_origins("not an origin").is_err());
        assert!(FallbackHttpSec.parse_origins("").is_err());
        assert!(FallbackHttpSec.parse_origins("ftp://x").is_err());
        assert!(FallbackHttpSec.parse_origins("https://a.example.com/path").is_err());
        assert!(FallbackHttpSec.parse_origins("~(unclosed").is_err());
    }

    #[test]
    fn fallback_bearer_matches() {
        assert!(FallbackHttpSec.bearer_matches("Bearer secret", "secret"));
        assert!(!FallbackHttpSec.bearer_matches("bearer secret", "secret"));
        assert!(!FallbackHttpSec.bearer_matches("Bearer other", "secret"));
        assert!(!FallbackHttpSec.bearer_matches("", "secret"));
    }
}
