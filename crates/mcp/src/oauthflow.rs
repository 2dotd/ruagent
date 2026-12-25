//! Partial port of `pkg/tools/mcp/oauthflow/types.go`: `OAuthToken` only.
//! The rest of the oauthflow subpackage (server, flows, traces) lands in
//! wave-1b-4; `AuthorizationServerMetadata` lands with wave-1b-2 (discovery).
//!
//! Deviations from Go (docs/port/mcp.md):
//! - `ExpiresAt time.Time` becomes `expires_at: Option<f64>` (epoch seconds,
//!   `None` = Go zero time). No Go test asserts the on-disk/wire format of
//!   the token struct; the skills-cache epoch-f64 precedent applies.
//! - Go `IsZero()` maps to `expires_at.is_none()`.

use std::time::{SystemTime, UNIX_EPOCH};

/// Go `oauthflow.OAuthToken`, aliased into package mcp by
/// `oauth_helpers.go:21`. An OAuth 2.0 access token together with the
/// refresh token, client credentials and scope bookkeeping needed to
/// refresh it later.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OAuthToken {
    pub access_token: String,
    pub token_type: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expires_in: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    /// Go `ExpiresAt time.Time`; epoch seconds, `None` = zero time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_server: String,
    /// TokenEndpointAuthMethod is the RFC 7591 method agreed at
    /// registration. Empty means client_secret_post, which is what tokens
    /// stored before this field used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_endpoint_auth_method: String,
    /// RequestedScopes records the scope list actually requested when this
    /// token was obtained: the configured scopes, or — on a successful
    /// dynamic client registration with no configured override — the
    /// challenge- or protected-resource-metadata-derived scopes selected by
    /// selectDCRScopes. Unlike Scope (which is whatever the authorization
    /// server chose to return), RequestedScopes reflects our intent and is
    /// used to detect when the config has changed and a new OAuth flow is
    /// required (Go doc comment, types.go:23-31).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requested_scopes: Vec<String>,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl OAuthToken {
    /// Go `IsExpired`: a zero expiry never expires; otherwise the token is
    /// considered expired 30 seconds before actual expiry for safety.
    pub fn is_expired(&self) -> bool {
        let Some(expires_at) = self.expires_at else {
            return false;
        };
        now_epoch_secs() + 30.0 > expires_at
    }
}

/// Wall clock in epoch seconds (Go `time.Now().Add(...)` comparisons).
pub(crate) fn now_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go oauth tests set `ExpiresAt: time.Now().Add(±1h)` and check
    /// `IsZero()` (oauth_test.go:166,247,361,496); the flow-level ports
    /// land in wave-1b-3. This pins the `IsExpired` mapping itself.
    #[test]
    fn is_expired_matches_go_semantics() {
        // Zero/None expiry never expires.
        assert!(!OAuthToken::default().is_expired());
        assert!(!OAuthToken { expires_at: None, ..Default::default() }.is_expired());

        let now = now_epoch_secs();
        // Expired an hour ago.
        assert!(OAuthToken { expires_at: Some(now - 3600.0), ..Default::default() }.is_expired());
        // One hour out.
        assert!(!OAuthToken { expires_at: Some(now + 3600.0), ..Default::default() }.is_expired());
        // Inside the 30s safety margin counts as expired.
        assert!(OAuthToken { expires_at: Some(now + 10.0), ..Default::default() }.is_expired());
        // Outside the margin does not.
        assert!(!OAuthToken { expires_at: Some(now + 60.0), ..Default::default() }.is_expired());
    }
}
