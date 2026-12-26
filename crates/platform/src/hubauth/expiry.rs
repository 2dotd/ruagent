//! Unverified JWT expiry inspection — ports `docker-agent/pkg/hubauth/expiry.go`.
//!
//! `renewAt` is intentionally not ported in this slice: it depends on
//! constants in `token.go` and belongs to the deferred token slice.

use base64::Engine;
use chrono::{DateTime, Utc};
use std::time::Duration;

use crate::hubauth::clock::now;

/// How long before its expiry a token stops being handed out: it covers the
/// flight time of the request the token authenticates, plus the residual clock
/// difference with the issuer.
pub const EXPIRY_LEEWAY: Duration = Duration::from_secs(30);

/// Go's zero `time.Time` (0001-01-01T00:00:00Z) as unix seconds.
const GO_ZERO_EPOCH: i64 = -62_135_596_800;

/// Returns the token's `exp` claim, or `None` when the token doesn't parse or
/// carries no usable `exp` claim.
pub fn expiry(token: &str) -> Option<DateTime<Utc>> {
    let claims = parse_claims(token)?;
    let value = claims.get("exp")?;
    let secs = match value {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64))?,
        _ => return None,
    };
    DateTime::from_timestamp(secs, 0)
}

/// Reports whether the JWT's `exp` claim has passed or is less than
/// [`EXPIRY_LEEWAY`] away, i.e. whether a fresh token should be obtained.
/// Tokens that don't parse or carry no `exp` claim are left for the server to
/// judge, so they report `false`.
pub fn expiring(token: &str) -> bool {
    match expiry(token) {
        Some(exp) => expiring_at(exp),
        None => false,
    }
}

/// Reports whether `expires_at` is zero, has passed, or is less than
/// [`EXPIRY_LEEWAY`] away, using the issuer's clock.
pub fn expiring_at(expires_at: DateTime<Utc>) -> bool {
    if expires_at.timestamp() == GO_ZERO_EPOCH {
        return true;
    }
    let leeway = chrono::Duration::seconds(
        i64::try_from(EXPIRY_LEEWAY.as_secs()).expect("leeway fits in i64 seconds"),
    );
    expires_at < now() + leeway
}

/// How long before its expiry a minted token is replaced, so callers never
/// receive one that dies mid-request (Go `token.go` `renewBefore`).
pub(crate) const RENEW_BEFORE: Duration = Duration::from_secs(60);

/// Bounds the reuse of a minted token whose `exp` claim we can't read, instead
/// of exchanging the PAT on every call (Go `token.go` `unknownExpiryTTL`).
pub(crate) const UNKNOWN_EXPIRY_TTL: Duration = Duration::from_secs(5 * 60);

/// Returns the time from which `token` must be replaced (Go `expiry.go`
/// `renewAt`): an unknown `exp` gets `now() + UNKNOWN_EXPIRY_TTL`, otherwise
/// `exp - RENEW_BEFORE`.
pub(crate) fn renew_at(token: &str) -> DateTime<Utc> {
    let renew_before =
        chrono::Duration::seconds(i64::try_from(RENEW_BEFORE.as_secs()).expect("fits in i64"));
    let unknown_ttl = chrono::Duration::seconds(
        i64::try_from(UNKNOWN_EXPIRY_TTL.as_secs()).expect("fits in i64"),
    );
    match expiry(token) {
        Some(exp) => exp - renew_before,
        None => now() + unknown_ttl,
    }
}

/// Reads a JWT's claims without verifying its signature: the token is a bearer
/// credential we received over TLS from its issuer, and only the issuer can act
/// on it. Requires exactly three dot-separated parts and a base64url payload
/// (padding tolerated) that parses as a JSON object.
pub(crate) fn parse_claims(token: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let _signature = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hubauth::clock::CLOCK_SKEW_NANOS;
    use crate::hubauth::identity::HUB_CLAIM;
    use crate::hubauth::test_lock::lock;
    use serde_json::json;
    use std::sync::atomic::Ordering;
    use std::time::Duration as StdDuration;

    fn b64url(input: &str) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(input.as_bytes())
    }

    // Ports Go makeToken: a fake-signed JWT shaped like the ones Docker issues
    // for Hub, with an editable claims map.
    fn make_token(
        exp: DateTime<Utc>,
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

    // Ports Go TestExpiringAt (5 cases).
    #[test]
    fn expiring_at_uses_leeway() {
        let _guard = lock();
        let previous = CLOCK_SKEW_NANOS.swap(0, Ordering::Relaxed);

        let zero = DateTime::from_timestamp(GO_ZERO_EPOCH, 0).expect("year 1 is in range");
        let cases = [
            ("zero", zero, true),
            ("expired", Utc::now() - StdDuration::from_secs(60), true),
            ("near expiry", Utc::now() + StdDuration::from_secs(15), true),
            (
                "beyond leeway",
                Utc::now() + StdDuration::from_secs(60),
                false,
            ),
            ("future", Utc::now() + StdDuration::from_secs(3600), false),
        ];
        for (name, expires_at, want) in cases {
            assert_eq!(expiring_at(expires_at), want, "expiring_at: {name}");
            assert_eq!(
                expiring(&make_token(expires_at, |_| {})),
                want,
                "expiring: {name}"
            );
        }

        CLOCK_SKEW_NANOS.store(previous, Ordering::Relaxed);
    }

    // Ports Go TestExpiringAtClockSkew (3 cases).
    #[test]
    fn expiring_at_clock_skew() {
        let _guard = lock();
        let previous = CLOCK_SKEW_NANOS.load(Ordering::Relaxed);

        struct Case {
            expires_in_secs: i64,
            initial_skew_secs: i64,
            corrected_skew_secs: i64,
            want_initial: bool,
            want_corrected: bool,
        }
        const HOUR: i64 = 3600;
        let cases = [
            // local clock ahead: a token 50m "dead" looks dead until we learn
            // the issuer is an hour behind us.
            Case {
                expires_in_secs: -50 * 60,
                initial_skew_secs: 0,
                corrected_skew_secs: -HOUR,
                want_initial: true,
                want_corrected: false,
            },
            // local clock behind: a fresh token looks expired until corrected.
            Case {
                expires_in_secs: 10 * 60,
                initial_skew_secs: 0,
                corrected_skew_secs: HOUR,
                want_initial: false,
                want_corrected: true,
            },
            // previously accepted expiry after correction changes.
            Case {
                expires_in_secs: -50 * 60,
                initial_skew_secs: -HOUR,
                corrected_skew_secs: 0,
                want_initial: false,
                want_corrected: true,
            },
        ];
        for case in cases {
            let expires_at = Utc::now() + chrono::Duration::seconds(case.expires_in_secs);
            let token = make_token(expires_at, |_| {});

            CLOCK_SKEW_NANOS.store(case.initial_skew_secs * 1_000_000_000, Ordering::Relaxed);
            assert_eq!(expiring_at(expires_at), case.want_initial);
            assert_eq!(expiring(&token), case.want_initial);

            CLOCK_SKEW_NANOS.store(case.corrected_skew_secs * 1_000_000_000, Ordering::Relaxed);
            assert_eq!(expiring_at(expires_at), case.want_corrected);
            assert_eq!(expiring(&token), case.want_corrected);
        }

        CLOCK_SKEW_NANOS.store(previous, Ordering::Relaxed);
    }

    // Ports Go TestExpiringUnknownExpiry (4 cases). These return false
    // regardless of clock skew, so no lock is needed.
    #[test]
    fn expiring_unknown_expiry() {
        let tokens = [
            String::new(),
            "not-a-jwt".to_string(),
            make_token(Utc::now(), |claims| {
                claims.remove("exp");
            }),
            make_token(Utc::now(), |claims| {
                claims.insert("exp".to_string(), json!("invalid"));
            }),
        ];
        for token in tokens {
            assert!(!expiring(&token), "unknown expiry should not be expiring");
        }
    }
}
