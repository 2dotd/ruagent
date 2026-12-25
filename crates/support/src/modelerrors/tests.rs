//! Port of `pkg/modelerrors/modelerrors_test.go`. Go's `nil` error rows have
//! no Rust equivalent (functions take `&DynError`); `format_error_opt(None)`
//! covers `FormatError(nil)`.

use super::*;

/// Go `errors.New`.
#[derive(Debug)]
struct Plain(String);
impl fmt::Display for Plain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl StdError for Plain {}

/// Go `fmt.Errorf("<prefix>: %w", src)` — message includes the source.
#[derive(Debug)]
struct Wrapped {
    msg: String,
    src: BoxError,
}
impl fmt::Display for Wrapped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}
impl StdError for Wrapped {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(self.src.as_ref())
    }
}

fn e(s: &str) -> BoxError {
    Box::new(Plain(s.to_string()))
}

fn wrapf(prefix: &str, src: impl Into<BoxError>) -> BoxError {
    let src = src.into();
    Box::new(Wrapped {
        msg: format!("{prefix}: {src}"),
        src,
    })
}

fn se(code: u16, msg: &str) -> BoxError {
    Box::new(StatusError::new(code, e(msg)))
}

fn coe_legacy(msg: &str) -> BoxError {
    Box::new(ContextOverflowError {
        underlying: Some(e(msg)),
        kind: None,
    })
}

fn mock_timeout() -> BoxError {
    Box::new(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "mock timeout",
    ))
}

fn d(err: &BoxError) -> &DynError {
    err.as_ref()
}

#[test]
fn test_is_retryable_model_error() {
    let cases: Vec<(&str, BoxError, bool)> = vec![
        ("context canceled", Box::new(ContextError::Canceled), false),
        (
            "context deadline exceeded",
            Box::new(ContextError::DeadlineExceeded),
            false,
        ),
        ("network timeout", mock_timeout(), true),
        (
            "rate limit 429",
            e("API error: status 429 too many requests"),
            false,
        ),
        ("rate limit message", e("rate limit exceeded"), false),
        ("too many requests", e("too many requests"), false),
        ("throttling", e("request throttled"), false),
        ("quota exceeded", e("quota exceeded"), false),
        ("server error 500", e("internal server error 500"), true),
        ("bad gateway 502", e("502 bad gateway"), true),
        ("service unavailable 503", e("503 service unavailable"), true),
        ("gateway timeout 504", e("504 gateway timeout"), true),
        ("timeout message", e("request timeout"), true),
        ("connection refused", e("connection refused"), true),
        ("unauthorized 401", e("401 unauthorized"), false),
        ("forbidden 403", e("403 forbidden"), false),
        ("not found 404", e("404 not found"), false),
        ("bad request 400", e("400 bad request"), false),
        ("api key error", e("invalid api key"), false),
        ("authentication error", e("authentication failed"), false),
        ("anthropic overloaded 529", e("529 overloaded"), true),
        ("other side closed", e("other side closed the connection"), true),
        ("fetch failed", e("fetch failed"), true),
        ("reset before headers", e("reset before headers"), true),
        ("upstream connect error", e("upstream connect error"), true),
        (
            "HTTP/2 INTERNAL_ERROR",
            wrapf(
                "error receiving from stream",
                e("stream error: stream ID 1; INTERNAL_ERROR; received from peer"),
            ),
            true,
        ),
        (
            "stream truncated - unexpected end of JSON input",
            wrapf(
                "error receiving from stream",
                e("unexpected end of JSON input"),
            ),
            true,
        ),
        (
            "stream truncated - unexpected EOF",
            wrapf("error receiving from stream", e("unexpected EOF")),
            true,
        ),
        (
            "malformed stream - invalid character not retried",
            wrapf(
                "error receiving from stream",
                e("invalid character 'x' looking for beginning of value"),
            ),
            false,
        ),
        (
            "context overflow - prompt too long",
            e("prompt is too long: 226360 tokens > 200000 maximum"),
            false,
        ),
        (
            "context overflow - thinking budget",
            e("max_tokens must be greater than thinking.budget_tokens"),
            false,
        ),
        ("context overflow - wrapped", coe_legacy("test"), false),
        ("unknown error", e("something weird happened"), false),
        (
            "vertex function response parts 400",
            e("400 Bad Request: please ensure that the number of function response parts is equal to the number of function call parts"),
            true,
        ),
        // extra: tokio timeout is a deadline, never retried
        (
            "tokio elapsed",
            Box::new(
                tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .unwrap()
                    .block_on(async {
                        tokio::time::timeout(Duration::ZERO, std::future::pending::<()>()).await
                    })
                    .unwrap_err(),
            ),
            false,
        ),
        ("empty message", e(""), false),
    ];
    for (name, err, want) in cases {
        assert_eq!(is_retryable_model_error(d(&err)), want, "{name}");
    }
}

#[test]
fn test_extract_http_status_code() {
    let cases: Vec<(&str, BoxError, u16)> = vec![
        (
            "429 in message",
            e("POST /v1/chat/completions: 429 Too Many Requests"),
            429,
        ),
        ("500 in message", e("internal server error 500"), 500),
        ("502 in message", e("502 bad gateway"), 502),
        ("401 in message", e("401 unauthorized"), 401),
        ("no status code", e("connection refused"), 0),
        ("StatusError 429", se(429, "rate limited"), 429),
        ("StatusError 500", se(500, "server error"), 500),
        (
            "wrapped StatusError",
            wrapf("outer", se(503, "unavailable")),
            503,
        ),
        // extra: word boundaries and non-ASCII digits
        ("embedded digits", e("id 14290 failed"), 0),
        ("non-ascii digits ignored", e("٤٢٩ error"), 0),
        ("unicode neighbours", e("lỗi 503 máy chủ"), 503),
    ];
    for (name, err, want) in cases {
        assert_eq!(extract_http_status_code(d(&err)), want, "{name}");
    }
}

#[test]
fn test_is_retryable_status_code() {
    for (code, want) in [
        (500, true),
        (502, true),
        (503, true),
        (504, true),
        (408, true),
        (529, true),
        (429, false),
        (400, false),
        (401, false),
        (403, false),
        (404, false),
        (200, false),
        (0, false),
    ] {
        assert_eq!(is_retryable_status_code(code), want, "status_{code}");
    }
}

#[test]
fn test_is_context_overflow_error() {
    let cases: Vec<(&str, BoxError, bool)> = vec![
        ("generic error", e("something went wrong"), false),
        ("anthropic prompt too long", e("prompt is too long: 226360 tokens > 200000 maximum"), true),
        ("openai context length exceeded", e("maximum context length is 128000 tokens"), true),
        ("context_length_exceeded code", e("error code: context_length_exceeded"), true),
        ("thinking budget error", e("max_tokens must be greater than thinking.budget_tokens"), true),
        ("request too large", e("request too large for model"), true),
        ("input is too long", e("input is too long"), true),
        ("reduce your prompt", e("please reduce your prompt"), true),
        ("reduce the length", e("please reduce the length of the messages"), true),
        ("token limit", e("token limit exceeded"), true),
        ("llama.cpp exceeds context size", e("error receiving from stream: HTTP 400: request (12009 tokens) exceeds the available context size (2048 tokens), try increasing it"), true),
        ("llama.cpp exceeds context size (older wording, #577)", e("error, status code: 400, status: 400 Bad Request, message: the request exceeds the available context size, try increasing it"), true),
        ("wrapped ContextOverflowError", coe_legacy("test"), true),
        ("errors.As wrapped", wrapf("all models failed", coe_legacy("test")), true),
        ("500 internal server error", e("500 Internal Server Error"), false),
        ("429 rate limit", e("429 too many requests"), false),
        ("network timeout", e("connection timeout"), false),
        // extra
        ("uppercase prose", e("PROMPT IS TOO LONG"), true),
    ];
    for (name, err, want) in cases {
        assert_eq!(is_context_overflow_error(d(&err)), want, "{name}");
    }
}

#[test]
fn test_classify_overflow() {
    use OverflowKind::*;
    let coe_kind = |k| -> BoxError {
        Box::new(ContextOverflowError {
            underlying: Some(e("anything")),
            kind: Some(k),
        })
    };
    let cases: Vec<(&str, BoxError, Option<OverflowKind>)> = vec![
        (
            "anthropic 413 with request_too_large body",
            se(
                413,
                r#"POST "https://api.anthropic.com/v1/messages": 413 Payload Too Large {"type":"error","error":{"type":"request_too_large","message":"Request exceeds 32MB limit"}}"#,
            ),
            Some(Wire),
        ),
        (
            "openai context_length_exceeded structured code",
            e(
                r#"POST "https://api.openai.com/v1/chat/completions": 400 Bad Request {"error":{"message":"maximum context length is 128000 tokens","type":"invalid_request_error","code":"context_length_exceeded"}}"#,
            ),
            Some(Tokens),
        ),
        (
            "llama.cpp exceed_context_size_error structured type",
            e(
                r#"POST "http://localhost:12434/engines/llama.cpp/v1/chat/completions": 400 Bad Request {"error":{"code":400,"message":"request (12009 tokens) exceeds the available context size (2048 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":12009,"n_ctx":2048}}"#,
            ),
            Some(Tokens),
        ),
        (
            "bare 413 with empty body still classifies as wire",
            se(413, "413 Payload Too Large"),
            Some(Wire),
        ),
        (
            "vertex 413 with prompt-too-long body — wire wins via 413",
            se(
                413,
                r#"413 Payload Too Large {"error":{"message":"Prompt is too long"}}"#,
            ),
            Some(Wire),
        ),
        (
            "anthropic 400 prompt too long",
            e(
                r#"POST "https://api.anthropic.com/v1/messages": 400 Bad Request {"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 137500 tokens > 135000 maximum"}}"#,
            ),
            Some(Tokens),
        ),
        (
            "gemini input token count exceeds maximum",
            e("googleapi: Error 400: input token count 200000 exceeds the maximum of 128000"),
            Some(Tokens),
        ),
        (
            "bedrock input is too long",
            e("ValidationException: input is too long for requested model"),
            Some(Tokens),
        ),
        (
            "groq reduce the length",
            e("please reduce the length of the messages or completion"),
            Some(Tokens),
        ),
        (
            "mistral via prose",
            e("prompt is too long for model with 32768 maximum context length"),
            Some(Tokens),
        ),
        (
            "openai responses API",
            e("This conversation exceeds the context window for this model"),
            Some(Tokens),
        ),
        (
            "ollama prose",
            e("prompt too long; exceeded max context length"),
            Some(Tokens),
        ),
        (
            "z.ai non-standard finish reason as error text",
            e("finish_reason: model_context_window_exceeded"),
            Some(Tokens),
        ),
        (
            "anthropic thinking-budget cascade (proxy for overflow)",
            e("max_tokens must be greater than thinking.budget_tokens"),
            Some(Tokens),
        ),
        (
            "anthropic prose request too large",
            e("request too large"),
            Some(Wire),
        ),
        (
            "anthropic image exceeds size",
            e(
                r#"400 Bad Request {"error":{"message":"image exceeds 5 MB maximum: 5316852 bytes > 5242880 bytes"}}"#,
            ),
            Some(Media),
        ),
        (
            "anthropic many-image dimensions",
            e("image dimensions exceed many-image request limit (2000px)"),
            Some(Media),
        ),
        (
            "anthropic PDF pages limit",
            e("request must have a maximum of 100 PDF pages"),
            Some(Media),
        ),
        (
            "rate limit is not overflow",
            se(429, "rate_limit_error"),
            None,
        ),
        (
            "500 server error is not overflow",
            se(500, "internal server error"),
            None,
        ),
        (
            "auth error is not overflow",
            e("401 unauthorized: invalid api key"),
            None,
        ),
        (
            "already wrapped with Kind preserves Kind",
            coe_kind(Wire),
            Some(Wire),
        ),
        (
            "errors.As reaches wrapped Kind",
            wrapf("all models failed", coe_kind(Media)),
            Some(Media),
        ),
        // extra
        (
            "malformed body falls through to prose",
            e(r#"400 {"error": prompt is too long"#),
            Some(Tokens),
        ),
        ("empty message", e(""), None),
    ];
    for (name, err, want) in cases {
        assert_eq!(classify_overflow(d(&err)), want, "{name}");
    }
}

#[test]
fn test_overflow_kind_of() {
    let err: BoxError = Box::new(ContextOverflowError {
        underlying: Some(e("anything")),
        kind: Some(OverflowKind::Wire),
    });
    assert_eq!(
        overflow_kind_of(d(&err)),
        Some(OverflowKind::Wire),
        "returns stored Kind"
    );

    let err = coe_legacy("prompt is too long");
    assert_eq!(
        overflow_kind_of(d(&err)),
        Some(OverflowKind::Tokens),
        "classifies underlying"
    );

    let err = coe_legacy("opaque");
    assert_eq!(
        overflow_kind_of(d(&err)),
        Some(OverflowKind::Tokens),
        "legacy fallback"
    );

    let none: BoxError = Box::new(ContextOverflowError {
        underlying: None,
        kind: None,
    });
    assert_eq!(overflow_kind_of(d(&none)), Some(OverflowKind::Tokens));

    assert_eq!(overflow_kind_of(d(&e("rate limited"))), None);

    let under = StatusError::new(
        413,
        e(
            r#"413 Payload Too Large {"type":"error","error":{"type":"request_too_large","message":"too big"}}"#,
        ),
    );
    assert_eq!(
        ContextOverflowError::wrap(under).kind,
        Some(OverflowKind::Wire)
    );
    assert_eq!(
        ContextOverflowError::wrap(e("prompt is too long")).kind,
        Some(OverflowKind::Tokens)
    );
    assert_eq!(
        ContextOverflowError::wrap(e("image exceeds 5 MB maximum")).kind,
        Some(OverflowKind::Media)
    );
    assert_eq!(
        ContextOverflowError::wrap(e("opaque")).kind,
        Some(OverflowKind::Tokens)
    );
}

#[test]
fn test_format_error_overflow_kinds() {
    let msg = format_error(d(&se(413, "Payload Too Large")));
    assert!(msg.contains("too large"));
    assert!(!msg.contains("/compact"));
    assert!(!msg.contains("context window"));

    let msg = format_error(d(&e(
        "image exceeds 5 MB maximum: 5316852 bytes > 5242880 bytes",
    )));
    assert!(msg.contains("image or file"));
    assert!(!msg.contains("/compact"));

    let msg = format_error(d(&e("prompt is too long: 200000 tokens > 128000 maximum")));
    assert!(msg.contains("context window"));
    assert!(msg.contains("Compact the conversation"));
    assert!(!msg.contains("/compact"));
}

#[test]
fn test_context_overflow_error() {
    let c = ContextOverflowError::wrap(e("prompt is too long: 226360 tokens > 200000 maximum"));
    assert!(c.to_string().contains("context window overflow"));
    assert!(c.to_string().contains("prompt is too long"));
    assert!(c
        .source()
        .unwrap()
        .downcast_ref::<Plain>()
        .is_some_and(|p| p.0.starts_with("prompt is too long")));

    let c = ContextOverflowError::new(None);
    assert_eq!(c.to_string(), "context window overflow");
    assert!(c.source().is_none());

    let wrapped = wrapf(
        "all models failed",
        ContextOverflowError::wrap(e("test error")),
    );
    let found = find_in_chain::<ContextOverflowError>(d(&wrapped)).expect("errors.As");
    assert_eq!(found.underlying.as_ref().unwrap().to_string(), "test error");
}

#[test]
fn test_is_retryable_model_error_context_overflow() {
    for err in [
        e("prompt is too long: 226360 tokens > 200000 maximum"),
        e("max_tokens must be greater than thinking.budget_tokens"),
        e("maximum context length is 128000 tokens"),
        coe_legacy("test"),
    ] {
        assert!(!is_retryable_model_error(d(&err)), "{err}");
    }
}

#[test]
fn test_matches_transient_pattern() {
    let cases: Vec<(&str, BoxError, bool)> = vec![
        ("unrelated error", e("connection refused"), false),
        (
            "exact lowercase match",
            e("number of function response parts"),
            true,
        ),
        (
            "mixed-case message",
            e("Please ensure that the Number Of Function Response Parts is equal"),
            true,
        ),
        (
            "wrapped error",
            wrapf(
                "error receiving from stream",
                e("NUMBER OF FUNCTION RESPONSE PARTS"),
            ),
            true,
        ),
    ];
    for (name, err, want) in cases {
        assert_eq!(matches_transient_pattern(d(&err)), want, "{name}");
    }
}

#[test]
fn test_is_stream_truncation_error() {
    let cases: Vec<(&str, BoxError, bool)> = vec![
        (
            "unexpected end of JSON input",
            e("unexpected end of JSON input"),
            true,
        ),
        ("unexpected EOF", e("unexpected EOF"), true),
        ("mixed case", e("Unexpected EOF"), true),
        (
            "wrapped by stream layer",
            wrapf(
                "error receiving from stream",
                e("unexpected end of JSON input"),
            ),
            true,
        ),
        ("context canceled", Box::new(ContextError::Canceled), false),
        (
            "context deadline",
            Box::new(ContextError::DeadlineExceeded),
            false,
        ),
        ("clean EOF is not a truncation signature", e("EOF"), false),
        ("unrelated error", e("connection refused"), false),
        // extra: cancellation wins even when the text says EOF
        (
            "canceled wrapping EOF text",
            wrapf("unexpected EOF", ContextError::Canceled),
            false,
        ),
    ];
    for (name, err, want) in cases {
        assert_eq!(is_stream_truncation_error(d(&err)), want, "{name}");
    }
}

#[test]
fn test_format_error() {
    assert!(format_error_opt(None).is_empty(), "nil error");

    let msg = format_error(d(&wrapf(
        "error receiving from stream",
        e("unexpected end of JSON input"),
    )));
    assert!(msg.contains("closed unexpectedly before it completed its response"));
    assert!(msg.contains("prefill"));
    assert!(msg.contains("mid-stream"));
    assert!(!msg.contains("unexpected end of JSON input"));

    let err: BoxError = Box::new(ContextOverflowError::wrap(e("prompt is too long")));
    let msg = format_error(d(&err));
    assert!(msg.contains("context window"));
    assert!(msg.contains("Compact the conversation"));
    assert!(!msg.contains("prompt is too long"));

    let err = wrapf("outer", ContextOverflowError::wrap(e("prompt is too long")));
    let msg = format_error(d(&err));
    assert!(msg.contains("context window"));
    assert!(msg.contains("Compact the conversation"));

    assert_eq!(
        format_error(d(&e("authentication failed"))),
        "authentication failed"
    );

    let err: BoxError = Box::new(ContextOverflowError::wrap(StatusError::new(
        400,
        e("prompt is too long: 226360 tokens > 200000 maximum"),
    )));
    let msg = format_error(d(&err));
    assert!(msg.contains("context window"));
    assert!(msg.contains("Compact the conversation"));
}

fn se_str(code: u16, inner: &str) -> String {
    StatusError::new(code, e(inner)).to_string()
}

#[test]
fn test_status_error_parses_provider_body() {
    let cases: &[(&str, u16, &str, &str)] = &[
        ("opaque proxy body", 400, r#"POST "https://ai-backend-service-stage.docker.com/proxy/v1/messages?beta=true": 400 Bad Request {"message":"Bad Request"}"#, "HTTP 400: Bad Request"),
        ("anthropic-style body", 400, r#"POST "https://api.anthropic.com/v1/messages": 400 Bad Request {"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 226360 tokens > 200000 maximum"}}"#, "HTTP 400: invalid_request_error: prompt is too long: 226360 tokens > 200000 maximum"),
        ("anthropic-style body keeps the request id", 400, r#"POST "https://api.anthropic.com/v1/messages": 400 Bad Request (Request-ID: req_abc123) {"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: Field required"}}"#, "HTTP 400: invalid_request_error: max_tokens: Field required (Request-ID: req_abc123)"),
        ("openai-style body", 400, r#"POST "https://api.openai.com/v1/chat/completions": 400 Bad Request {"error":{"message":"Invalid model 'foo-bar'","type":"invalid_request_error","param":"model","code":"model_not_found"}}"#, "HTTP 400: invalid_request_error: Invalid model 'foo-bar' (code=model_not_found, param=model)"),
        ("gemini-style body", 400, r#"{"error":{"code":400,"message":"Invalid value at 'contents[0].parts[0]'","status":"INVALID_ARGUMENT"}}"#, "HTTP 400: Invalid value at 'contents[0].parts[0]' (code=400, status=INVALID_ARGUMENT)"),
        ("openai-style null param", 401, r#"POST "/v1/chat": 401 Unauthorized {"error":{"message":"Incorrect API key provided","type":"invalid_request_error","param":null,"code":"invalid_api_key"}}"#, "HTTP 401: invalid_request_error: Incorrect API key provided (code=invalid_api_key)"),
        ("no JSON body", 429, "rate limit exceeded", "HTTP 429: rate limit exceeded"),
        ("JSON without useful fields", 500, r#"POST "/v1/x": 500 Internal Server Error {"foo":"bar"}"#, r#"HTTP 500: POST "/v1/x": 500 Internal Server Error {"foo":"bar"}"#),
        ("braces inside string values", 400, r#"POST "/v1/x": 400 Bad Request {"error":{"type":"invalid_request_error","message":"unexpected token '}' in payload"}}"#, "HTTP 400: invalid_request_error: unexpected token '}' in payload"),
        // extra: status equal to type (case-insensitive) is omitted
        ("status equals type", 400, r#"{"error":{"type":"INVALID","message":"m","status":"invalid"}}"#, "HTTP 400: INVALID: m"),
        ("null message fields", 400, r#"{"error":{"message":null},"message":null}"#, r#"HTTP 400: {"error":{"message":null},"message":null}"#),
    ];
    for (name, code, inner, want) in cases {
        assert_eq!(se_str(*code, inner), *want, "{name}");
    }

    let err = se(
        400,
        r#"POST "/v1/messages": 400 Bad Request {"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 226360 tokens > 200000 maximum"}}"#,
    );
    assert!(is_context_overflow_error(d(&err)));
}

#[test]
fn test_parse_retry_after_header() {
    for (name, value, want) in [
        ("empty", "", 0),
        ("zero seconds", "0", 0),
        ("negative seconds", "-1", 0),
        ("invalid string", "foo", 0),
        ("5 seconds", "5", 5),
        ("30 seconds", "30", 30),
        ("120 seconds", "120", 120),
        ("whitespace is invalid like Go Atoi", " 5", 0),
    ] {
        assert_eq!(
            parse_retry_after_header(value),
            Duration::from_secs(want),
            "{name}"
        );
    }

    let future = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(10));
    let got = parse_retry_after_header(&future);
    assert!(
        got > Duration::ZERO && got <= Duration::from_secs(11),
        "{got:?}"
    );

    let past = httpdate::fmt_http_date(SystemTime::now() - Duration::from_secs(10));
    assert_eq!(parse_retry_after_header(&past), Duration::ZERO);
}

#[test]
fn test_retry_after_from_headers() {
    use serde_json::json;
    let h = |v: Value| v.as_object().unwrap().clone();
    let cases = [
        ("seconds string", h(json!({"retry-after": "5"})), 5_000),
        ("seconds number", h(json!({"Retry-After": 7})), 7_000),
        ("whole float", h(json!({"retry-after": 30.0})), 30_000),
        (
            "fractional float invalid",
            h(json!({"retry-after": 1.5})),
            0,
        ),
        (
            "ms wins",
            h(json!({"retry-after": "5", "retry-after-ms": "250"})),
            250,
        ),
        (
            "invalid seconds does not mask ms",
            h(json!({"retry-after": "soon", "RETRY-AFTER-MS": 40})),
            40,
        ),
        (
            "invalid ms falls back",
            h(json!({"retry-after": " 2 ", "retry-after-ms": "-3"})),
            2_000,
        ),
        ("bool ignored", h(json!({"retry-after": true})), 0),
        (
            "overflow ignored",
            h(json!({"retry-after": "9223372036854775807"})),
            0,
        ),
        ("empty", h(json!({})), 0),
    ];
    for (name, headers, want_ms) in cases {
        assert_eq!(
            retry_after_from_headers(&headers),
            Duration::from_millis(want_ms),
            "{name}"
        );
    }
}

#[test]
fn test_status_error() {
    assert_eq!(
        se_str(429, "rate limit exceeded"),
        "HTTP 429: rate limit exceeded"
    );

    let s = StatusError::new(500, e("sentinel"));
    assert!(s.source().unwrap().downcast_ref::<Plain>().is_some());

    let wrapped = wrapf(
        "outer",
        StatusError::new(429, e("rate limited")).with_retry_after(Duration::from_secs(10)),
    );
    let found = find_in_chain::<StatusError>(d(&wrapped)).unwrap();
    assert_eq!(found.status_code, 429);
    assert_eq!(found.retry_after, Duration::from_secs(10));
}

#[test]
fn test_wrap_http_error() {
    let result = wrap_http_error(200, None, e("original"));
    assert_eq!(result.to_string(), "original");
    assert!(find_in_chain::<StatusError>(d(&result)).is_none());

    let result = wrap_http_error(429, None, e("rate limited"));
    let s = find_in_chain::<StatusError>(d(&result)).unwrap();
    assert_eq!(s.status_code, 429);
    assert_eq!(s.retry_after, Duration::ZERO);
    assert_eq!(result.to_string(), "HTTP 429: rate limited");

    let result = wrap_http_error(429, Some("30"), e("rate limited"));
    let s = find_in_chain::<StatusError>(d(&result)).unwrap();
    assert_eq!(s.retry_after, Duration::from_secs(30));

    let result = wrap_http_error(500, None, e("internal server error"));
    let s = find_in_chain::<StatusError>(d(&result)).unwrap();
    assert_eq!(s.status_code, 500);
    assert_eq!(s.retry_after, Duration::ZERO);

    let result = wrap_http_error(429, None, e("sentinel"));
    assert!(find_in_chain::<Plain>(d(&result)).is_some_and(|p| p.0 == "sentinel"));

    // extra: boundary 399 vs 400
    assert!(find_in_chain::<StatusError>(d(&wrap_http_error(399, None, e("x")))).is_none());
    assert!(find_in_chain::<StatusError>(d(&wrap_http_error(400, None, e("x")))).is_some());
}

#[test]
fn test_classify_model_error() {
    let secs = Duration::from_secs;
    let cases: Vec<(&str, BoxError, bool, bool, Duration)> = vec![
        ("context canceled", Box::new(ContextError::Canceled), false, false, secs(0)),
        ("context deadline exceeded", Box::new(ContextError::DeadlineExceeded), false, false, secs(0)),
        ("context overflow", e("prompt is too long: 200000 tokens > 100000 maximum"), false, false, secs(0)),
        ("schema enforcement failed", wrapf("anthropic", SchemaEnforcementFailed), true, false, secs(0)),
        ("429 message fallback, no RetryAfter", e("POST /v1/chat: 429 Too Many Requests"), false, true, secs(0)),
        ("429 StatusError no retry-after", se(429, "rate limited"), false, true, secs(0)),
        ("429 StatusError with retry-after", Box::new(StatusError::new(429, e("rate limited")).with_retry_after(secs(20))), false, true, secs(20)),
        ("500 StatusError", se(500, "internal server error"), true, false, secs(0)),
        ("529 StatusError", se(529, "overloaded"), true, false, secs(0)),
        ("408 StatusError", se(408, "timeout"), true, false, secs(0)),
        ("500 message fallback", e("500 internal server error"), true, false, secs(0)),
        ("502 message fallback", e("502 bad gateway"), true, false, secs(0)),
        ("401 StatusError", se(401, "unauthorized"), false, false, secs(0)),
        ("403 StatusError", se(403, "forbidden"), false, false, secs(0)),
        ("401 message fallback", e("401 unauthorized"), false, false, secs(0)),
        ("vertex transient 400 StatusError", se(400, "Error 400, Message: Please ensure that the number of function response parts is equal to the number of function call parts of the function call turn., Status: INVALID_ARGUMENT, Details: []"), true, false, secs(0)),
        ("vertex transient 400 wrapped in stream error", wrapf("error receiving from stream", se(400, "number of function response parts")), true, false, secs(0)),
        ("vertex transient 400 message fallback (no StatusError)", e("400 Bad Request: Please ensure that the number of function response parts is equal to the number of function call parts"), true, false, secs(0)),
        ("network timeout", mock_timeout(), true, false, secs(0)),
        ("wrapped StatusError is found", wrapf("model failed", StatusError::new(429, e("rate limited")).with_retry_after(secs(15))), false, true, secs(15)),
        ("ContextOverflowError wrapping a StatusError", Box::new(ContextOverflowError::wrap(StatusError::new(400, e("prompt is too long")))), false, false, secs(0)),
        // extra: deadline wrapping a 503 is still not retried (caller tore down)
        ("deadline outranks 503", wrapf("503 Service Unavailable", ContextError::DeadlineExceeded), false, false, secs(0)),
    ];
    for (name, err, retryable, rate_limited, retry_after) in cases {
        assert_eq!(
            classify_model_error(d(&err)),
            (retryable, rate_limited, retry_after),
            "{name}"
        );
    }
}

#[test]
fn test_status_error_edge_cases() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "empty JSON object",
            r#"POST "/v1/x": 400 Bad Request {}"#,
            r#"HTTP 400: POST "/v1/x": 400 Bad Request {}"#,
        ),
        (
            "malformed JSON",
            r#"POST "/v1/x": 400 Bad Request {"error":{"message":"test""#,
            r#"HTTP 400: POST "/v1/x": 400 Bad Request {"error":{"message":"test""#,
        ),
        (
            "multiple JSON objects extracts first",
            r#"POST "/v1/x": 400 Bad Request {"message":"First"} {"message":"Second"}"#,
            "HTTP 400: First",
        ),
        (
            "unicode in error message",
            r#"POST "/v1/x": 400 Bad Request {"message":"Invalid emoji: 😀"}"#,
            "HTTP 400: Invalid emoji: 😀",
        ),
        (
            "request-id with special characters",
            r#"POST "/v1/x": 400 Bad Request (Request-ID: req_abc-123_XYZ) {"message":"test"}"#,
            "HTTP 400: test (Request-ID: req_abc-123_XYZ)",
        ),
        (
            "brace in URL before JSON",
            r#"POST "https://api.example.com/v1/messages?param={value}": 400 Bad Request {"message":"test"}"#,
            "HTTP 400: test",
        ),
        // extra
        (
            "object followed by garbage",
            r#"x {"message":"ok"}garbage"#,
            "HTTP 400: ok",
        ),
        (
            "unicode before brace",
            r#"lỗi 🙃 {"message":"ok"}"#,
            "HTTP 400: ok",
        ),
    ];
    for (name, inner, want) in cases {
        assert_eq!(se_str(400, inner), *want, "{name}");
    }

    let s = se_str(
        400,
        r#"{"error":{"code":9007199254740992,"message":"test"}}"#,
    );
    assert!(s.contains("test") && s.contains("code="), "{s}");

    let s = se_str(
        400,
        r#"{"error":{"message":"Expected format: {\"key\":\"value\"}"}}"#,
    );
    assert!(s.contains(r#"Expected format: {"key":"value"}"#), "{s}");
}

#[test]
fn test_first_json_object_size_cap() {
    let big = format!("{{\"message\":\"{}\"}}", "a".repeat((1 << 20) + 10));
    assert_eq!(first_json_object(&big), None);
    assert_eq!(first_json_object("no braces"), None);
    assert_eq!(first_json_object(""), None);
}

#[test]
fn test_scalar_string_edge_cases() {
    use serde_json::json;
    for (name, input, want) in [
        ("nil", Value::Null, ""),
        ("empty string", json!(""), ""),
        ("normal string", json!("test"), "test"),
        ("whole number", json!(400.0), "400"),
        ("decimal number", json!(2.75), "2.75"),
        ("negative whole", json!(-500.0), "-500"),
        ("zero", json!(0.0), "0"),
        ("bool true", json!(true), "true"),
        ("bool false", json!(false), "false"),
        ("int", json!(429), "429"),
        ("tiny float uses exponent", json!(0.00001), "1e-05"),
        ("big fractional uses exponent", json!(1.5e22), "1.5e+22"),
    ] {
        assert_eq!(scalar_string(&input), want, "{name}");
    }
}

#[test]
fn test_retryable_http_status() {
    let cases: Vec<(&str, BoxError, bool)> = vec![
        ("429 rate-limit StatusError", se(429, "rate limited"), true),
        ("408 request timeout StatusError", se(408, "timeout"), true),
        ("500 server error StatusError", se(500, "internal server error"), true),
        ("503 unavailable StatusError", se(503, "service unavailable"), true),
        ("529 overloaded StatusError", se(529, "overloaded"), true),
        ("400 bad request StatusError", se(400, "bad request"), false),
        ("401 unauthorized StatusError", se(401, "unauthorized"), false),
        ("403 forbidden StatusError", se(403, "forbidden"), false),
        ("404 not found StatusError", se(404, "not found"), false),
        ("connection refused", e("connection refused: dial tcp 127.0.0.1:9999"), false),
        ("no such host", e("no such host: example.invalid"), false),
        ("503 in plain text", e("upstream: 503 Service Unavailable"), true),
        ("429 in plain text", e("provider said: 429 Too Many Requests"), true),
        (
            "429 StatusError + DeadlineExceeded in chain",
            Box::new(Wrapped {
                msg: "start budget exceeded: context deadline exceeded, provider said: HTTP 429: rate limited".into(),
                src: se(429, "rate limited"),
            }),
            true,
        ),
        ("bare DeadlineExceeded", Box::new(ContextError::DeadlineExceeded), false),
        ("bare Canceled", Box::new(ContextError::Canceled), false),
    ];
    for (name, err, want) in cases {
        assert_eq!(retryable_http_status(d(&err)), want, "{name}");
    }
}

#[test]
fn test_invalid_function_call_classification() {
    for detail in [
        "",
        "timeout",
        "500",
        "429",
        "number of function response parts",
        "token limit",
        "request too large",
        "image exceeds",
        "unexpected EOF",
        r#"{"error":{"code":"context_length_exceeded"}}"#,
    ] {
        let err: BoxError = Box::new(Wrapped {
            msg: format!("stream failed: {InvalidFunctionCall}: {detail}"),
            src: Box::new(InvalidFunctionCall),
        });
        let err = d(&err);
        assert_eq!(
            classify_model_error(err),
            (false, false, Duration::ZERO),
            "{detail}"
        );
        assert!(!is_retryable_model_error(err), "{detail}");
        assert_eq!(extract_http_status_code(err), 0, "{detail}");
        assert!(!retryable_http_status(err), "{detail}");
        assert!(!is_context_overflow_error(err), "{detail}");
        assert_eq!(overflow_kind_of(err), None, "{detail}");
        assert!(!is_stream_truncation_error(err), "{detail}");
        assert_eq!(format_error(err), err.to_string(), "{detail}");
    }
}

#[test]
fn test_chain_text_dedupes_and_appends() {
    // Wrapped already shows its source: no duplicate.
    let w = wrapf("outer", e("inner"));
    assert_eq!(chain_text(d(&w)), "outer: inner");
    // A Display that hides its source gets it appended.
    let s = se(400, r#"{"message":"m"}"#);
    assert_eq!(chain_text(d(&s)), r#"HTTP 400: m: {"message":"m"}"#);
}

#[test]
fn test_works_with_anyhow() {
    let err = anyhow::Error::new(StatusError::new(503, e("busy"))).context("calling model");
    let dynerr: &(dyn StdError + Send + Sync + 'static) = err.as_ref();
    assert!(retryable_http_status(dynerr));
    assert_eq!(classify_model_error(dynerr), (true, false, Duration::ZERO));
}
