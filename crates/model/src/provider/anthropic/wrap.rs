//! Port of `anthropic/wrap.go` plus the SDK error text (`anthropic.Error.Error`)
//! and `isContextLengthError` from `adapter.go`.

use ruagent_support::modelerrors::{self, StatusError};
use serde_json::Value;

/// Go `*anthropic.Error`: SDK text is `METHOD "url": 400 Bad Request (Request-ID: …) <body>`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ApiError {
    pub status_code: u16,
    pub message: String,
    /// Raw response body (Go `RawJSON()`).
    pub body: String,
}

impl ApiError {
    pub fn new(method: &str, url: &str, status: u16, request_id: &str, body: &str) -> Self {
        let reason = http::StatusCode::from_u16(status)
            .ok()
            .and_then(|s| s.canonical_reason())
            .unwrap_or("");
        let mut message = format!("{method} {url:?}: {status} {reason}");
        if !request_id.is_empty() {
            message.push_str(&format!(" (Request-ID: {request_id})"));
        }
        message.push(' ');
        message.push_str(body);
        Self {
            status_code: status,
            message,
            body: body.to_owned(),
        }
    }

    /// Go `apiErr.Type()`: the body's `error.type`.
    pub fn error_type(&self) -> String {
        serde_json::from_str::<Value>(&self.body)
            .ok()
            .and_then(|v| {
                v.pointer("/error/type")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default()
    }

    fn error_message(&self) -> String {
        serde_json::from_str::<Value>(&self.body)
            .ok()
            .and_then(|v| {
                v.pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default()
    }
}

/// Go `wrapAnthropicError`: in-band (status < 400) errors take the status
/// their `error.type` maps to.
pub fn wrap_anthropic_error(err: ApiError, retry_after: Option<&str>) -> ruagent_core::Error {
    let status = if err.status_code < 400 {
        status_code_for_anthropic_error_type(&err.error_type())
    } else {
        err.status_code
    };
    match modelerrors::wrap_http_error(status, retry_after, err).downcast::<StatusError>() {
        Ok(se) => (*se).into(),
        Err(other) => ruagent_core::Error::Provider(other.to_string()),
    }
}

/// Go `statusCodeForAnthropicErrorType`: unknown types are transient 500s.
pub fn status_code_for_anthropic_error_type(t: &str) -> u16 {
    match t {
        "overloaded_error" => 529,
        "rate_limit_error" => 429,
        "timeout_error" => 504,
        "authentication_error" => 401,
        "permission_error" => 403,
        "not_found_error" => 404,
        "billing_error" => 402,
        "invalid_request_error" => 400,
        _ => 500,
    }
}

/// Go `isContextLengthError`: a 400 `invalid_request_error` whose message
/// names the context window (Anthropic has no dedicated code).
pub fn is_context_length_error(err: &ApiError) -> bool {
    if err.status_code != 400 || err.error_type() != "invalid_request_error" {
        return false;
    }
    let msg = err.error_message();
    [
        "prompt is too long",
        "too many tokens",
        "context length",
        "maximum context",
    ]
    .iter()
    .any(|s| msg.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const URL: &str = "https://api.anthropic.com/v1/messages";

    fn http_err(status: u16) -> ApiError {
        ApiError::new("POST", URL, status, "", "")
    }

    fn in_band(kind: &str, message: &str) -> ApiError {
        let body = format!(
            r#"{{"type":"error","error":{{"type":{kind:?},"message":{message:?}}},"request_id":"req_test"}}"#
        );
        ApiError::new("POST", URL, 200, "req_test", &body)
    }

    fn status(e: &ruagent_core::Error) -> (u16, Option<Duration>) {
        match e {
            ruagent_core::Error::Status {
                status,
                retry_after,
                ..
            } => (*status, *retry_after),
            other => panic!("not a status error: {other:?}"),
        }
    }

    fn classify(e: ruagent_core::Error) -> (bool, bool, Duration) {
        let (s, ra) = status(&e);
        let se = StatusError::new(s, e.to_string()).with_retry_after(ra.unwrap_or_default());
        modelerrors::classify_model_error(&se)
    }

    #[test]
    fn test_wrap_anthropic_error() {
        let e = wrap_anthropic_error(http_err(429), None);
        assert_eq!(status(&e), (429, None));

        let e = wrap_anthropic_error(http_err(429), Some("20"));
        assert_eq!(status(&e), (429, Some(Duration::from_secs(20))));

        assert_eq!(
            status(&wrap_anthropic_error(http_err(500), None)),
            (500, None)
        );

        let (retryable, rate_limited, after) =
            classify(wrap_anthropic_error(http_err(429), Some("15")));
        assert!(!retryable && rate_limited);
        assert_eq!(after, Duration::from_secs(15));
    }

    #[test]
    fn in_band_errors_map_to_http_equivalents() {
        let e = wrap_anthropic_error(in_band("api_error", "Internal server error"), None);
        assert_eq!(status(&e).0, 500);
        let text = e.to_string();
        assert!(text.contains("api_error: Internal server error"), "{text}");
        assert!(!text.contains(": 200"), "{text}");
        assert!(classify(e).0, "api_error must be retryable");

        let e = wrap_anthropic_error(in_band("overloaded_error", "Anthropic is overloaded"), None);
        assert_eq!(status(&e).0, 529);
        assert!(classify(e).0);

        let e = wrap_anthropic_error(in_band("rate_limit_error", "Slow down"), None);
        assert_eq!(status(&e).0, 429);
        let (retryable, rate_limited, _) = classify(e);
        assert!(!retryable && rate_limited);

        let e = wrap_anthropic_error(in_band("authentication_error", "Invalid API key"), None);
        assert_eq!(status(&e).0, 401);
        let (retryable, rate_limited, _) = classify(e);
        assert!(!retryable && !rate_limited);

        let e = wrap_anthropic_error(in_band("some_new_error_type", "unknown"), None);
        assert_eq!(status(&e).0, 500);
        assert!(classify(e).0);
    }

    #[test]
    fn status_code_rows() {
        for (t, want) in [
            ("overloaded_error", 529),
            ("rate_limit_error", 429),
            ("timeout_error", 504),
            ("authentication_error", 401),
            ("permission_error", 403),
            ("not_found_error", 404),
            ("billing_error", 402),
            ("invalid_request_error", 400),
            ("api_error", 500),
            ("", 500),
        ] {
            assert_eq!(status_code_for_anthropic_error_type(t), want, "{t}");
        }
    }

    #[test]
    fn context_length_detection() {
        let body = |m: &str| {
            format!(
                r#"{{"type":"error","error":{{"type":"invalid_request_error","message":"{m}"}}}}"#
            )
        };
        for m in [
            "prompt is too long: 210000 tokens",
            "too many tokens",
            "exceeds context length",
            "maximum context",
        ] {
            assert!(
                is_context_length_error(&ApiError::new("POST", URL, 400, "", &body(m))),
                "{m}"
            );
        }
        assert!(!is_context_length_error(&ApiError::new(
            "POST",
            URL,
            400,
            "",
            &body("bad tool")
        )));
        assert!(!is_context_length_error(&ApiError::new(
            "POST",
            URL,
            500,
            "",
            &body("prompt is too long")
        )));
        let other =
            r#"{"type":"error","error":{"type":"api_error","message":"prompt is too long"}}"#;
        assert!(!is_context_length_error(&ApiError::new(
            "POST", URL, 400, "", other
        )));
    }

    #[test]
    fn sdk_error_text() {
        let e = ApiError::new("POST", URL, 400, "req_1", r#"{"type":"error"}"#);
        assert_eq!(
            e.to_string(),
            r#"POST "https://api.anthropic.com/v1/messages": 400 Bad Request (Request-ID: req_1) {"type":"error"}"#
        );
    }
}
