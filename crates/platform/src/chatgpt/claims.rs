//! Port of the JWT claim inspection from Go `pkg/chatgpt/token.go`
//! (`tokenClaims`, `parseClaims`, `AccountIDFromToken`).
//!
//! Go uses `golang-jwt/jwt/v5` `ParseUnverified`; here the subset the port
//! needs (split, base64url payload decode, JSON claim extraction) is
//! hand-rolled so no new dependency is required.

use base64::Engine;
use chrono::{DateTime, Utc};
use serde_json::Value;

/// Port of Go `tokenClaims`: the OpenAI-specific claims docker-agent cares
/// about.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TokenClaims {
    pub account_id: String,
    pub email: String,
    pub plan: String,
    /// Go `ExpiresAt time.Time`; zero means absent.
    pub expires_at: Option<DateTime<Utc>>,
}

/// `openAIAuthClaim`: the namespaced JWT claim OpenAI uses to carry ChatGPT
/// account metadata in both access and id tokens.
const OPENAI_AUTH_CLAIM: &str = "https://api.openai.com/auth";

/// Go `parseClaims`: extracts OpenAI claims from a JWT without verifying its
/// signature: the token was received over TLS from the issuer (or supplied
/// by the user) and is only inspected locally, never trusted for
/// authorization. Malformed input yields zero claims (Go's
/// `ParseUnverified` error path).
pub fn parse_claims(token: &str) -> TokenClaims {
    let mut out = TokenClaims::default();
    if token.is_empty() {
        return out;
    }
    // jwt.ParseUnverified requires the three dot-separated parts and a
    // decodable JSON object payload.
    let mut parts = token.split('.');
    let (Some(_header), Some(payload), Some(_signature)) =
        (parts.next(), parts.next(), parts.next())
    else {
        return out;
    };
    if parts.next().is_some() {
        // More than three segments: not a JWT we accept.
        return out;
    }
    let Ok(decoded) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload) else {
        return out;
    };
    let Ok(claims) = serde_json::from_slice::<Value>(&decoded) else {
        return out;
    };
    let Value::Object(map) = claims else {
        return out;
    };

    if let Some(email) = map.get("email").and_then(Value::as_str) {
        out.email = email.to_string();
    }
    // Go `mapClaims.GetExpirationTime`: NumericDate (integer or fractional
    // seconds since epoch).
    if let Some(exp) = map.get("exp") {
        let secs = match exp {
            Value::Number(n) => n.as_i64().map(|v| v.to_string()),
            _ => None,
        };
        if let Some(secs) = secs {
            if let Ok(secs) = secs.parse::<i64>() {
                if let Some(dt) = DateTime::from_timestamp(secs, 0) {
                    out.expires_at = Some(dt);
                }
            }
        }
    }
    if let Some(Value::Object(auth)) = map.get(OPENAI_AUTH_CLAIM) {
        if let Some(id) = auth.get("chatgpt_account_id").and_then(Value::as_str) {
            out.account_id = id.to_string();
        }
        if let Some(plan) = auth.get("chatgpt_plan_type").and_then(Value::as_str) {
            out.plan = plan.to_string();
        }
    }
    out
}

/// Go `AccountIDFromToken`: returns the ChatGPT account id embedded in an
/// access token, or an empty string when the token does not carry one. The
/// Codex backend requires this id as a request header for workspace
/// accounts.
#[cfg(test)]
pub fn account_id_from_token(token: &str) -> String {
    parse_claims(token).account_id
}

/// Test/helper: builds an unsigned JWT carrying `claims` (Go
/// `makeJWT` in chatgpt_test.go). Signature verification is never
/// performed, so "sig" is enough.
#[cfg(test)]
pub(crate) fn make_jwt(claims: &Value) -> String {
    use base64::Engine;
    let header =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(claims).unwrap());
    format!("{header}.{payload}.sig")
}

/// Go `chatgptClaims` test helper: shared by this module's and the sibling
/// modules' (token.rs, login.rs) test suites, so it lives at package level.
#[cfg(test)]
pub(crate) fn chatgpt_claims(account_id: &str, plan: &str) -> Value {
    serde_json::json!({
        OPENAI_AUTH_CLAIM: {
            "chatgpt_account_id": account_id,
            "chatgpt_plan_type": plan,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_claims_extracts_openai_metadata() {
        // Go TestParseClaims.
        let mut claims = chatgpt_claims("acc_123", "plus");
        claims["email"] = json!("user@example.com");
        let exp = Utc::now().timestamp() + 3600;
        claims["exp"] = json!(exp);
        let token = make_jwt(&claims);

        let parsed = parse_claims(&token);
        assert_eq!(parsed.account_id, "acc_123");
        assert_eq!(parsed.plan, "plus");
        assert_eq!(parsed.email, "user@example.com");
        let expires = parsed.expires_at.expect("exp claim");
        let diff = (expires.timestamp() - exp).abs();
        assert!(diff <= 5, "exp within 5s of input: {diff}");

        assert_eq!(
            parse_claims(""),
            TokenClaims::default(),
            "empty token yields zero claims"
        );
        assert_eq!(
            parse_claims("not-a-jwt"),
            TokenClaims::default(),
            "malformed token yields zero claims"
        );
    }

    #[test]
    fn account_id_extracted_from_access_token() {
        // Go TestAccountIDFromToken.
        let token = make_jwt(&chatgpt_claims("acc_42", "pro"));
        assert_eq!(super::account_id_from_token(&token), "acc_42");
        let no_id = make_jwt(&json!({"email": "x@y.z"}));
        assert_eq!(super::account_id_from_token(&no_id), "");
    }

    #[test]
    fn malformed_inputs_yield_zero_claims() {
        // Edge paths beyond the Go cases: wrong segment count, non-JSON
        // payload, non-object payload, wrong claim types.
        assert_eq!(parse_claims("a.b"), TokenClaims::default());
        assert_eq!(parse_claims("a.b.c.d"), TokenClaims::default());
        let not_json = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("not json");
        assert_eq!(
            parse_claims(&format!("e30.{not_json}.sig")),
            TokenClaims::default()
        );
        let arr = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("[1,2]");
        assert_eq!(
            parse_claims(&format!("e30.{arr}.sig")),
            TokenClaims::default()
        );
        let bad_types = json!({
            "email": 42,
            "exp": "soon",
            OPENAI_AUTH_CLAIM: "nope",
        });
        let token = make_jwt(&bad_types);
        assert_eq!(parse_claims(&token), TokenClaims::default());
    }
}
