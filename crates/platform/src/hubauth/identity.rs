//! Token identity — ports `docker-agent/pkg/hubauth/identity.go`.

/// The Docker account a token was issued for. Both Docker Desktop's tokens and
/// the ones we mint carry it, which makes the account known without asking
/// Docker Desktop.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    pub username: String,
    pub email: String,
}

/// The namespaced claim Docker's tokens carry their account information in.
pub(crate) const HUB_CLAIM: &str = "https://hub.docker.com";

/// Returns the account `token` was issued for, or `None` when the token carries
/// no account information.
pub fn identity_from_token(token: &str) -> Option<Identity> {
    let claims = crate::hubauth::expiry::parse_claims(token)?;
    let fields = claims.get(HUB_CLAIM)?.as_object()?;

    let username = string_field(fields, "username");
    let email = string_field(fields, "email");
    if username.is_empty() && email.is_empty() {
        return None;
    }
    Some(Identity { username, email })
}

/// Go's `stringField`: a non-string value reads as the empty string.
fn string_field(fields: &serde_json::Map<String, serde_json::Value>, name: &str) -> String {
    fields
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hubauth::credentials::{fingerprint, is_access_token};
    use base64::Engine;
    use serde_json::json;
    use std::time::Duration;

    fn b64url(input: &str) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(input.as_bytes())
    }

    // Ports Go makeToken / longLived.
    fn make_token(
        exp: chrono::DateTime<chrono::Utc>,
        edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
    ) -> String {
        let mut claims = serde_json::Map::new();
        claims.insert("exp".to_string(), json!(exp.timestamp()));
        claims.insert("iss".to_string(), json!("https://auth.docker.io"));
        claims.insert("aud".to_string(), json!(["https://hub.docker.com"]));
        claims.insert(
            HUB_CLAIM.to_string(),
            json!({"username": "bob", "email": "bob@example.com"}),
        );
        edit(&mut claims);

        let header = b64url(r#"{"alg":"HS256","typ":"JWT"}"#);
        let payload = b64url(&serde_json::Value::Object(claims).to_string());
        format!("{header}.{payload}.fakesig")
    }

    fn long_lived() -> String {
        make_token(chrono::Utc::now() + Duration::from_secs(600), |_| {})
    }

    // Ports Go TestIdentityFromToken.
    #[test]
    fn identity_from_token_reads_account() {
        // reads the account from the claims
        let identity = identity_from_token(&long_lived()).expect("account should be present");
        assert_eq!(
            identity,
            Identity {
                username: "bob".to_string(),
                email: "bob@example.com".to_string(),
            }
        );

        // accepts a token without an email
        let token = make_token(chrono::Utc::now() + Duration::from_secs(3600), |claims| {
            claims.insert(HUB_CLAIM.to_string(), json!({"username": "bob"}));
        });
        let identity = identity_from_token(&token).expect("username should be present");
        assert_eq!(
            identity,
            Identity {
                username: "bob".to_string(),
                email: String::new(),
            }
        );

        // reports tokens without account information
        let no_hub = make_token(chrono::Utc::now() + Duration::from_secs(3600), |claims| {
            claims.remove(HUB_CLAIM);
        });
        assert!(identity_from_token(&no_hub).is_none(), "no hub claim");

        let empty_claim = make_token(chrono::Utc::now() + Duration::from_secs(3600), |claims| {
            claims.insert(HUB_CLAIM.to_string(), json!({}));
        });
        assert!(identity_from_token(&empty_claim).is_none(), "empty claim");

        let text_claim = make_token(chrono::Utc::now() + Duration::from_secs(3600), |claims| {
            claims.insert(HUB_CLAIM.to_string(), json!("nope"));
        });
        assert!(identity_from_token(&text_claim).is_none(), "claim is text");

        assert!(identity_from_token("not-a-jwt").is_none(), "not a JWT");
    }

    // Ports Go TestIsAccessToken (identity_test.go in Go).
    #[test]
    fn is_access_token_rejects_passwords() {
        assert!(is_access_token("dckr_pat_abc"));
        assert!(
            is_access_token("dckr_oat_abc"),
            "org access tokens are tokens too"
        );
        assert!(!is_access_token("hunter2"));
        assert!(!is_access_token(""));
    }

    // Ports Go TestFingerprintSeparatesFields (identity_test.go in Go).
    #[test]
    fn fingerprint_separates_fields() {
        // Without a separator, ("ab", "c") and ("a", "bc") would collide.
        assert_ne!(fingerprint("ab", "c"), fingerprint("a", "bc"));
    }
}
