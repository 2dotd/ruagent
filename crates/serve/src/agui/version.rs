//! Port of docker-agent `pkg/agui/version.go`: the AG-UI version the server
//! speaks and the check of the client's version declaration.
//!
//! Go source: `docker-agent/pkg/agui/version.go`. The SDK's `RunStartedEvent`
//! cannot carry the producer's declaration, so the server wraps it (the Go
//! `runStartedEvent`): [`run_started_event`]. Here is also
//! [`check_protocol_version`], which `decodeRunInput` (Go `input.go`) calls
//! with the raw request body before anything else is decoded.
//!
//! Go returns `(warning, error)`: an empty warning with an error refuses the
//! run; a warning serves the run and names the input it served without
//! understanding. In Rust: `Ok(None)` — no declaration, served as is;
//! `Ok(Some(warning))` — served with a warning; `Err(message)` — refused
//! before the thread changes (the message becomes the 400 body).
//!
//! Deviations from Go:
//! - The declaration is read from an already-parsed `serde_json::Value`
//!   instead of raw bytes; the caller (`decodeRunInput`) parses the body once
//!   and guarantees an object, so Go's `json.Unmarshal` failure mode (a
//!   non-object body) is kept as an explicit check.
//! - Go's `%.64q` bounds what the server says of a long declaration; the
//!   truncation here backs off to a UTF-8 char boundary where Go truncates by
//!   bytes (identical for ASCII, which the conformance fixtures use).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The AG-UI version the server speaks.
pub const PROTOCOL_VERSION: &str = "1.0";
const PROTOCOL_MAJOR: i64 = 1;
const PROTOCOL_MINOR: i64 = 0;

/// What the server says of a declaration, bounded: a client may hold a
/// declaration of any length (Go `%.64q`).
fn quoted_bounded(s: &str) -> String {
    let mut end = 64.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{:?}", &s[..end])
}

/// Splits a `MAJOR.MINOR` declaration: both sides ASCII digits, exactly one
/// dot (Go's `^(\d+)\.(\d+)$`).
fn split_major_minor(v: &str) -> Option<(&str, &str)> {
    let (major, rest) = v.split_once('.')?;
    if rest.contains('.') || major.is_empty() || rest.is_empty() {
        return None;
    }
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !digits(major) || !digits(rest) {
        return None;
    }
    Some((major, rest))
}

/// Reads the client's version declaration. It returns a warning for a
/// declaration served without being understood: a newer minor, or one that is
/// not MAJOR.MINOR. Only another major line is refused. The declaration is
/// the client's: quoted, bounded.
pub fn check_protocol_version(raw: &Value) -> Result<Option<String>, String> {
    // Go unmarshals the body into a struct with a RawMessage field: a body
    // that is not an object fails here. The caller refuses non-objects
    // before calling, so this mirrors that refusal rather than a decode
    // error's text.
    if !raw.is_object() {
        return Err("protocolVersion: the request body must be a RunAgentInput object".to_string());
    }
    let Some(declared) = raw.get("protocolVersion") else {
        return Ok(None);
    };
    // Go unmarshals into a string, which reads null without an error, so it
    // checks for the literal null; anything that is not a string is refused.
    let Value::String(version) = declared else {
        return Err("protocolVersion must be a string".to_string());
    };
    let Some((major_s, minor_s)) = split_major_minor(version) else {
        return Ok(Some(format!(
            "protocolVersion is not a MAJOR.MINOR version: the run is served as AG-UI {PROTOCOL_VERSION}"
        )));
    };
    // A figure too large to read is not understood, and served as is.
    let (Ok(major), Ok(minor)) = (major_s.parse::<i64>(), minor_s.parse::<i64>()) else {
        return Ok(Some(format!(
            "protocolVersion cannot be interpreted: the run is served as AG-UI {PROTOCOL_VERSION}"
        )));
    };
    if major != PROTOCOL_MAJOR {
        return Err(format!(
            "protocolVersion {} is not supported: this server speaks AG-UI {PROTOCOL_VERSION}",
            quoted_bounded(version)
        ));
    }
    if minor > PROTOCOL_MINOR {
        return Ok(Some(format!(
            "protocolVersion {} is newer than this server's: the run is served as AG-UI {PROTOCOL_VERSION}",
            quoted_bounded(version)
        )));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn body(version: Value) -> Value {
        json!({"protocolVersion": version})
    }

    // Go's TestVersion_InputDeclaration, at the function level: absent or
    // 1.0 is served as is; a newer minor, or one that is not MAJOR.MINOR, is
    // served with a warning; another major line or a declaration that is not
    // a string is refused.
    #[test]
    fn input_declaration() {
        // "absent": no protocolVersion key at all.
        assert_eq!(check_protocol_version(&json!({})).unwrap(), None);
        // "current".
        assert_eq!(check_protocol_version(&body(json!("1.0"))).unwrap(), None);
        // "newer minor".
        assert_eq!(
            check_protocol_version(&body(json!("1.7"))).unwrap(),
            Some(
                r#"protocolVersion "1.7" is newer than this server's: the run is served as AG-UI 1.0"#
                    .to_string()
            )
        );
        // "not MAJOR.MINOR".
        assert_eq!(
            check_protocol_version(&body(json!("next"))).unwrap(),
            Some(
                "protocolVersion is not a MAJOR.MINOR version: the run is served as AG-UI 1.0"
                    .to_string()
            )
        );
        // "patch level".
        let patch = check_protocol_version(&body(json!("1.0.1")))
            .unwrap()
            .unwrap();
        assert!(
            patch.contains("protocolVersion is not a MAJOR.MINOR version"),
            "{patch}"
        );
        // "huge minor": a figure too large to read.
        let huge = check_protocol_version(&body(json!("1.99999999999999999999")))
            .unwrap()
            .unwrap();
        assert!(
            huge.contains("protocolVersion cannot be interpreted"),
            "{huge}"
        );

        // Refused: "next major", an earlier major line.
        for version in ["2.0", "0.9"] {
            let err = check_protocol_version(&body(json!(version))).unwrap_err();
            assert!(
                err.contains("is not supported: this server speaks AG-UI 1.0"),
                "{version}: {err}"
            );
            assert!(err.contains(&format!("\"{version}\"")), "{version}: {err}");
        }
        // Refused: not a string — a number, an object, null.
        for declared in [json!(1), json!({}), json!(null), json!([]), json!(true)] {
            let err = check_protocol_version(&body(declared)).unwrap_err();
            assert_eq!(err, "protocolVersion must be a string");
        }
        // A body that is not an object is refused (Go's Unmarshal failure).
        assert!(check_protocol_version(&json!([1])).is_err());
    }

    // Go's TestVersion_LongDeclarationIsCut: leading zeros make a declaration
    // of any length a valid number; what the server says of it stays bounded.
    #[test]
    fn long_declaration_is_cut() {
        let zeros = "0".repeat(10_000);
        let err = check_protocol_version(&body(json!(format!("{zeros}2.0")))).unwrap_err();
        assert!(err.contains("is not supported"), "{err}");
        assert!(err.len() < 300, "the message stays bounded: {}", err.len());
        assert!(err.contains(&format!("{:?}", "0".repeat(64))), "{err}");

        let warning = check_protocol_version(&body(json!(format!("{zeros}1.7"))))
            .unwrap()
            .unwrap();
        assert_eq!(
            warning,
            format!(
                "protocolVersion {:?} is newer than this server's: the run is served as AG-UI 1.0",
                "0".repeat(64)
            )
        );
    }
}

/// Go `runStartedEvent`: RUN_STARTED with the producer's version
/// declaration, which the SDK event cannot carry. The wire keeps the SDK
/// event's fields first, the declaration after (Go's embedded-then-own
/// field order).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunStartedEvent {
    #[serde(flatten)]
    pub event: crate::agui::events::RunStartedEvent,
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
}

/// Go `newRunStartedEvent`.
pub fn run_started_event(
    thread_id: impl Into<String>,
    run_id: impl Into<String>,
) -> RunStartedEvent {
    RunStartedEvent {
        event: crate::agui::events::RunStartedEvent::new(thread_id, run_id),
        protocol_version: PROTOCOL_VERSION.into(),
    }
}

#[cfg(test)]
mod run_started_tests {
    use super::*;

    #[test]
    fn run_started_carries_the_declaration() {
        let evt = run_started_event("t1", "r1");
        let json = serde_json::to_value(&evt).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "RUN_STARTED",
                "threadId": "t1",
                "runId": "r1",
                "protocolVersion": "1.0",
            })
        );
        // Field order on the wire: the declaration comes last, as Go's
        // embedded-then-own marshaling writes it.
        let text = serde_json::to_string(&evt).unwrap();
        assert!(text.ends_with(r#""protocolVersion":"1.0"}"#), "{text}");
    }
}
