//! CORS configuration for the chat completions router.
//!
//! Port of the CORS wiring in `pkg/chatserver/server.go`
//! (`corsMiddlewareConfig`) against `pkg/httpsec`'s origin parsing.
//!
//! De-dup (coordinator): origin parsing delegates to
//! `ruagent_support::httpsec::parse_origins` (qw-c3's port of
//! `pkg/httpsec`, now on main); this module keeps only Go's
//! `corsMiddlewareConfig` fixed echo-CORS settings around it. A parse
//! error leaves the CORS middleware unregistered, which is exactly Go's
//! behavior for a bad `--cors-origin` (log + skip; safest default).

use std::sync::Arc;

use ruagent_support::httpsec::OriginMatcher;

/// Go `chatserver.corsMiddlewareConfig` output: the parsed origin matcher
/// plus the fixed method/header/max-age settings echo's CORS middleware
/// gets.
#[derive(Debug, Clone)]
pub struct CorsConfig {
    pub matcher: Arc<OriginMatcher>,
    pub allow_methods: Vec<String>,
    pub allow_headers: Vec<String>,
    pub max_age: u32,
}

/// Go `chatserver.corsMiddlewareConfig`: parses a comma-separated
/// `--cors-origin` value. Each entry is one of:
///
/// - the literal `"*"` wildcard;
/// - a regex when prefixed with `~` (compiled and matched against the
///   request's Origin header);
/// - a literal origin matched verbatim.
///
/// Returns an error when no entry parses successfully, in which case the
/// caller leaves the middleware unregistered.
pub fn cors_middleware_config(spec: &str) -> Result<CorsConfig, String> {
    ruagent_support::httpsec::parse_origins(spec).map(|matcher| CorsConfig {
        matcher: Arc::new(matcher),
        allow_methods: vec![
            "GET".to_string(),
            "POST".to_string(),
            "OPTIONS".to_string(),
        ],
        allow_headers: vec![
            "Authorization".to_string(),
            "Content-Type".to_string(),
            "Accept".to_string(),
        ],
        max_age: 86400,
    })
}

/// Effective match used by the CORS middleware. Go sets echo's
/// `AllowOriginFunc` whenever patterns exist, and echo ignores
/// `AllowOrigins` once the func is set — so with patterns configured only
/// patterns match, exactly mirrored here.
pub fn effective_match(cfg: &CorsConfig, origin: &str) -> bool {
    if cfg.matcher.has_patterns() {
        return cfg.matcher.match_pattern(origin);
    }
    cfg.matcher
        .literals()
        .iter()
        .any(|l| l == "*" || l == origin)
}

/// The `Access-Control-Allow-Origin` value echo emits for a matched origin:
/// the wildcard literal emits `*`, anything else echoes the request origin.
pub fn allow_origin_value(cfg: &CorsConfig, origin: &str) -> String {
    if !cfg.matcher.has_patterns() && cfg.matcher.literals().iter().any(|l| l == "*") {
        return "*".to_string();
    }
    origin.to_string()
}
