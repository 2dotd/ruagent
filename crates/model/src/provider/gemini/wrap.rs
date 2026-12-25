//! Port of `gemini/wrap.go`: HTTP/stream error shaping plus a LOCAL,
//! stdlib-only secret redaction.
//!
//! Go delegates redaction to `github.com/docker/portcullis`; the Rust
//! counterpart lives in `crates/hooks` (regex + crc32fast), which `ruagent-model`
//! does not depend on. The scanners below cover the same rule families with
//! hand-rolled matching (GitHub PATs keep the CRC32 checksum validation);
//! documented deviations: PEM detection is an approximation of the upstream
//! regex, and multi-alternative patterns are split into prefix groups.

use std::error::Error as StdError;
use std::fmt;

use ruagent_support::modelerrors::{
    self as modelerrors, find_in_chain, wrap_http_error, BoxError,
};

use super::classify::{classify_by_message, RequestRejectionCategory};

/// Go `ErrInvalidFunctionCall`: returned when Gemini fails to produce a valid
/// function call.
pub use modelerrors::InvalidFunctionCall;

/// The part of an HTTP error the retry loop and rejection classification
/// need. `message` is the provider's own error message, never the raw
/// response body (Go: the SDK's `interactions.Error`/`genai.APIError`
/// union, collapsed into one type because the genai SDK is not ported).
#[derive(Debug, Clone)]
pub struct GeminiApiError {
    pub status: u16,
    pub message: String,
    /// Raw `Retry-After` header value, when the response carried one.
    pub retry_after: Option<String>,
}

impl fmt::Display for GeminiApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.message.is_empty() {
            write!(f, "gemini API error: HTTP {}", self.status)
        } else {
            write!(f, "gemini API error: {}", self.message)
        }
    }
}

impl StdError for GeminiApiError {}

/// Go `wrapGeminiError`: wraps an API error in a [`modelerrors::StatusError`]
/// so the retry loop sees the status code and Retry-After header. HTTP 400
/// rejections are decorated with a bounded [`RequestRejectionCategory`]
/// derived only from the provider's message. Other errors pass through
/// unchanged.
pub fn wrap_gemini_error(err: BoxError) -> BoxError {
    let Some(api_err) = find_in_chain::<GeminiApiError>(err.as_ref()) else {
        return err;
    };
    let status = api_err.status;
    let message = api_err.message.clone();
    let retry_after = api_err.retry_after.clone();

    let mut wrapped = err;
    if status == 400 {
        let (category, _) = classify_by_message(&message);
        wrapped = Box::new(ApiRejectionError::new(category, message, wrapped));
    }
    wrap_http_error(status, retry_after.as_deref(), wrapped)
}

/// Go `APIRejectionError`: adds a fixed category hint and a bounded,
/// sanitized provider message to an HTTP 400. Retaining message context
/// supports phrase-based overflow/retry classification.
#[derive(Debug)]
pub struct ApiRejectionError {
    pub category: RequestRejectionCategory,
    /// The provider's raw error message.
    pub message: String,
    source: BoxError,
}

impl ApiRejectionError {
    pub fn new(category: RequestRejectionCategory, message: String, source: BoxError) -> Self {
        Self {
            category,
            message,
            source,
        }
    }
}

impl fmt::Display for ApiRejectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "provider rejected the request ({}): {}",
            self.category,
            category_hint(self.category)
        )?;
        let detail = sanitize_api_message(&self.message);
        if !detail.is_empty() {
            write!(f, " — provider message: {detail}")?;
        }
        Ok(())
    }
}

impl StdError for ApiRejectionError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(self.source.as_ref())
    }
}

/// Go `streamErrorStatuses`: maps google.rpc status names found in mid-stream
/// error codes to HTTP statuses, so the runtime retries them like HTTP errors.
const STREAM_ERROR_STATUSES: [(&str, u16); 4] = [
    ("RESOURCE_EXHAUSTED", 429),
    ("UNAVAILABLE", 503),
    ("DEADLINE_EXCEEDED", 504),
    ("INTERNAL", 500),
];

/// The `error` member of an Interactions SSE `error` event.
#[derive(Debug, Clone, Default)]
pub struct InteractionError {
    pub code: Option<String>,
    pub message: Option<String>,
}

/// Go `streamEventError`: converts an error event received mid-stream.
pub fn stream_event_error(e: Option<&InteractionError>) -> BoxError {
    let code = e.and_then(|e| e.code.as_deref()).unwrap_or("");
    let message = e.and_then(|e| e.message.as_deref()).unwrap_or("");
    let parts: Vec<&str> = [code, message]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    let err = provider_failure("gemini", &parts.join(": "));
    if find_in_chain::<InvalidFunctionCall>(err.as_ref()).is_some() {
        return err;
    }
    let normalized = code.replace('-', "_").to_uppercase();
    for (code_name, status) in STREAM_ERROR_STATUSES {
        if normalized.contains(code_name) {
            return wrap_http_error(status, None, err);
        }
    }
    err
}

/// Go `interactionError`: reports an interaction that ended without
/// completing. `status` is the wire status string ("failed", "cancelled", …).
pub fn interaction_error(status: &str, detail: &str) -> BoxError {
    provider_failure(&format!("gemini: interaction {status}"), detail)
}

/// Go `invalidFunctionCallMarkers`: identify Gemini's malformed or unexpected
/// tool call failures, which the runtime retries.
const INVALID_FUNCTION_CALL_MARKERS: [&str; 4] = [
    "malformed_function_call",
    "malformed function call",
    "unexpected_tool_call",
    "unexpected tool call",
];

/// Go `providerFailure`. The invalid-function-call case wraps
/// [`InvalidFunctionCall`] as the error's source so
/// [`modelerrors::classify_model_error`] recognises it (Go's `%w`).
fn provider_failure(prefix: &str, message: &str) -> BoxError {
    let lower = message.to_lowercase();
    for marker in INVALID_FUNCTION_CALL_MARKERS {
        if lower.contains(marker) {
            return Box::new(InvalidFunctionCallFailure {
                text: format!("{prefix}: {InvalidFunctionCall}: {message}"),
            });
        }
    }
    if message.is_empty() {
        return Box::new(TextError(prefix.to_string()));
    }
    Box::new(TextError(format!("{prefix}: {message}")))
}

#[derive(Debug)]
struct InvalidFunctionCallFailure {
    text: String,
}

impl fmt::Display for InvalidFunctionCallFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl StdError for InvalidFunctionCallFailure {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(&InvalidFunctionCall)
    }
}

#[derive(Debug)]
struct TextError(String);

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl StdError for TextError {}

/// Go `maxSanitizedAPIErrorMessageBytes`: bounds the provider message
/// preserved in [`ApiRejectionError`]'s Display: enough for downstream
/// substring classification (e.g. "input token count"), well short of an
/// unbounded response body.
pub const MAX_SANITIZED_API_ERROR_MESSAGE_BYTES: usize = 300;

/// Go `sanitizeAPIErrorMessage`: returns a bounded, single-line,
/// secret-redacted rendering of a provider message. Braces are rewritten to
/// parentheses so a JSON envelope embedded in the message (e.g. a proxy
/// forwarding an upstream body) can't be re-parsed by
/// `modelerrors::StatusError`'s Display and override this package's category
/// and hint.
pub fn sanitize_api_message(message: &str) -> String {
    if message.is_empty() {
        return String::new();
    }
    let mut b = String::with_capacity(message.len());
    for r in message.chars() {
        match r {
            c if (c as u32) < 0x20 || c as u32 == 0x7f => b.push(' '),
            '{' => b.push('('),
            '}' => b.push(')'),
            c => b.push(c),
        }
    }
    // Go strings.Join(strings.Fields(b.String()), " ")
    let collapsed = b.split_whitespace().collect::<Vec<_>>().join(" ");
    let redacted = redact(&collapsed);
    truncate_utf8_bytes(&redacted, MAX_SANITIZED_API_ERROR_MESSAGE_BYTES).to_string()
}

/// Go `chat.TruncateUTF8Bytes` (only exists `pub(crate)` in `crates/hooks`).
fn truncate_utf8_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Go `categoryHint`: returns a short, safe, actionable explanation for a
/// [`RequestRejectionCategory`]. It never echoes provider-supplied text.
pub fn category_hint(c: RequestRejectionCategory) -> &'static str {
    match c {
        RequestRejectionCategory::MissingResponseModalities => {
            "the response may need an explicit output modality (e.g. image) that this request didn't set"
        }
        RequestRejectionCategory::IncompatibleFunctionOrBuiltinTools => {
            "the combination of tools enabled for this request may not be supported by this model"
        }
        RequestRejectionCategory::IncompatibleToolConfig => {
            "the tool-invocation configuration may not be supported by this model"
        }
        RequestRejectionCategory::StructuredOutputConflict => {
            "structured output may conflict with another option in this request"
        }
        RequestRejectionCategory::ModelOrAPICapabilityMismatch => {
            "this model may not support a feature enabled for this request (e.g. thinking/reasoning)"
        }
        RequestRejectionCategory::Other => {
            "the request shape may be incompatible with this model or its current configuration"
        }
    }
}

// ---------------------------------------------------------------------------
// Local secret redaction (see module docs). Public surface mirrors
// `crates/hooks/src/portcullis.rs`: MARKER / redact.

/// Replacement for every detected secret; no rule matches it, so redaction
/// is idempotent.
pub const MARKER: &str = "[REDACTED]";

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn class_alnum_upper_digits(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit()
}

fn class_alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

fn class_alnum_underscore_dash(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn class_slack(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'+' || b == b'/'
}

/// Scans for `prefix` followed by a bounded run of `class` characters
/// (`min..=max`), bounded on both sides by non-token characters (the upstream
/// regex's `(?:^|[^0-9A-Za-z_])` prefix and its "must not be followed by a
/// token character" suffix).
fn scan_class(
    text: &str,
    prefixes: &[&str],
    class: fn(u8) -> bool,
    min: usize,
    max: usize,
    validator: Option<fn(&str) -> bool>,
    out: &mut Vec<(usize, usize)>,
) {
    let bytes = text.as_bytes();
    for &prefix in prefixes {
        let mut from = 0usize;
        while let Some(rel) = text[from..].find(prefix) {
            let pos = from + rel;
            from = pos + 1;
            if pos > 0 && is_token_char(bytes[pos - 1]) {
                continue;
            }
            let mut end = pos + prefix.len();
            let mut run = 0;
            while end < bytes.len() && run < max && class(bytes[end]) {
                end += 1;
                run += 1;
            }
            if run < min {
                continue;
            }
            if end < bytes.len() && is_token_char(bytes[end]) {
                continue;
            }
            if validator.is_some_and(|v| !v(&text[pos + prefix.len()..end])) {
                continue;
            }
            out.push((pos, end));
        }
    }
}

/// GitHub tokens end in a 6-char base62 CRC32 of the 30-char body (Go
/// `validGitHubChecksum`; the validator receives the 36-char body+suffix).
fn valid_github_checksum(rest: &str) -> bool {
    if rest.len() != 36 {
        return false;
    }
    let (body, suffix) = rest.split_at(30);
    base62_crc32(body) == suffix
}

fn base62_crc32(body: &str) -> String {
    const BASE62: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut checksum = u64::from(crc32_ieee(body.as_bytes()));
    let mut out = [b'0'; 6];
    for slot in out.iter_mut().rev() {
        *slot = BASE62[(checksum % 62) as usize];
        checksum /= 62;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// CRC-32 (IEEE, as used by `hash/crc32.ChecksumIEEE`), bitwise.
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Go `github_pat_[a-zA-Z0-9]{22}_[a-zA-Z0-9]{59}`.
fn scan_github_pat_full(text: &str, out: &mut Vec<(usize, usize)>) {
    let bytes = text.as_bytes();
    const PREFIX: &str = "github_pat_";
    let mut from = 0usize;
    while let Some(rel) = text[from..].find(PREFIX) {
        let pos = from + rel;
        from = pos + 1;
        if pos > 0 && is_token_char(bytes[pos - 1]) {
            continue;
        }
        let mut end = pos + PREFIX.len();
        let n1 = take_run(bytes, end, &class_alnum, 22);
        end += n1;
        if n1 != 22 || bytes.get(end) != Some(&b'_') {
            continue;
        }
        end += 1;
        let n2 = take_run(bytes, end, &class_alnum, 59);
        end += n2;
        if n2 != 59 {
            continue;
        }
        if end < bytes.len() && is_token_char(bytes[end]) {
            continue;
        }
        out.push((pos, end));
    }
}

fn take_run(bytes: &[u8], mut at: usize, class: &dyn Fn(u8) -> bool, max: usize) -> usize {
    let mut run = 0;
    while at < bytes.len() && run < max && class(bytes[at]) {
        at += 1;
        run += 1;
    }
    run
}

/// Go `sk-ant-(?:api|admin)\d{2}-[A-Za-z0-9_\-]{80,}`.
fn scan_sk_ant(text: &str, out: &mut Vec<(usize, usize)>) {
    let bytes = text.as_bytes();
    for kind in ["api", "admin"] {
        let prefix = format!("sk-ant-{kind}");
        let mut from = 0usize;
        while let Some(rel) = text[from..].find(&prefix) {
            let pos = from + rel;
            from = pos + 1;
            if pos > 0 && is_token_char(bytes[pos - 1]) {
                continue;
            }
            let mut end = pos + prefix.len();
            // \d{2}
            if end + 2 > bytes.len()
                || !bytes[end].is_ascii_digit()
                || !bytes[end + 1].is_ascii_digit()
                || bytes.get(end + 2) != Some(&b'-')
            {
                continue;
            }
            end += 3;
            let run = take_run(bytes, end, &class_alnum_underscore_dash, usize::MAX);
            if run < 80 {
                continue;
            }
            end += run;
            if end < bytes.len() && is_token_char(bytes[end]) {
                continue;
            }
            out.push((pos, end));
        }
    }
}

/// Go `sk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_\-]{20,}T3BlbkFJ[A-Za-z0-9_\-]{20,}`.
fn scan_openai_legacy(text: &str, out: &mut Vec<(usize, usize)>) {
    let bytes = text.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = text[from..].find("sk-") {
        let pos = from + rel;
        from = pos + 1;
        if pos > 0 && is_token_char(bytes[pos - 1]) {
            continue;
        }
        let mut start = pos + 3;
        for pfx in ["proj-", "svcacct-", "admin-"] {
            if text[start..].starts_with(pfx) {
                start += pfx.len();
                break;
            }
        }
        // The class run between "sk-" and the T3BlbkFJ marker (bounded scan).
        let Some(marker_rel) = text[start..].find("T3BlbkFJ") else {
            continue;
        };
        let marker = start + marker_rel;
        let mid = &text[start..marker];
        if mid.len() < 20 || !mid.bytes().all(class_alnum_underscore_dash) {
            continue;
        }
        let mut end = marker + "T3BlbkFJ".len();
        let run = take_run(bytes, end, &class_alnum_underscore_dash, usize::MAX);
        if run < 20 {
            continue;
        }
        end += run;
        if end < bytes.len() && is_token_char(bytes[end]) {
            continue;
        }
        out.push((pos, end));
    }
}

/// Go `eyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}`.
/// The class excludes '.', so runs stop at segment boundaries and no
/// backtracking is needed.
fn scan_jwt(text: &str, out: &mut Vec<(usize, usize)>) {
    let bytes = text.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = text[from..].find("eyJ") {
        let pos = from + rel;
        from = pos + 1;
        if pos > 0 && is_token_char(bytes[pos - 1]) {
            continue;
        }
        let mut end = pos + 3;
        let r1 = take_run(bytes, end, &class_alnum_underscore_dash, usize::MAX);
        if r1 < 10 || bytes.get(end + r1) != Some(&b'.') {
            continue;
        }
        end += r1 + 1;
        if !text[end..].starts_with("eyJ") {
            continue;
        }
        end += 3;
        let r2 = take_run(bytes, end, &class_alnum_underscore_dash, usize::MAX);
        if r2 < 10 || bytes.get(end + r2) != Some(&b'.') {
            continue;
        }
        end += r2 + 1;
        let r3 = take_run(bytes, end, &class_alnum_underscore_dash, usize::MAX);
        if r3 < 10 {
            continue;
        }
        end += r3;
        if end < bytes.len() && is_token_char(bytes[end]) {
            continue;
        }
        out.push((pos, end));
    }
}

/// PEM private key blocks: an approximation of the upstream
/// `-----BEGIN…PRIVATE KEY…-----…-----END…PRIVATE KEY…-----` regex — the
/// BEGIN/END structure is required, but the exact header grammar is not
/// re-validated.
fn scan_pem(text: &str, out: &mut Vec<(usize, usize)>) {
    let mut from = 0usize;
    while let Some(rel) = text[from..].find("-----BEGIN") {
        let start = from + rel;
        from = start + 1;
        let Some(end_rel) = text[start..].find("-----END") else {
            break;
        };
        let after_end = start + end_rel + "-----END".len();
        if !text[start..after_end].contains("PRIVATE KEY") {
            continue;
        }
        let Some(dash_rel) = text[after_end..].find("-----") else {
            break;
        };
        let end = after_end + dash_rel + 5;
        out.push((start, end));
        from = end;
    }
}

/// Byte spans of detected secrets, sorted and merged (Go `find`).
fn find(text: &str) -> Vec<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    let mut spans: Vec<(usize, usize)> = Vec::new();

    // Keyword prefilter: a rule is skipped unless its (lowercased) keyword
    // occurs in the text; the AWS rule has no keyword and always scans.
    scan_class(
        text,
        &[
            "AKIA", "AGPA", "AIDA", "AROA", "AIPA", "ANPA", "ANVA", "ASIA",
        ],
        class_alnum_upper_digits,
        16,
        16,
        None,
        &mut spans,
    );
    scan_class(
        text,
        &["A3T"],
        class_alnum_upper_digits,
        17,
        17,
        None,
        &mut spans,
    );
    if lower.contains("gh") {
        scan_class(
            text,
            &["ghp_", "gho_", "ghu_", "ghs_", "ghr_"],
            class_alnum,
            36,
            36,
            Some(valid_github_checksum),
            &mut spans,
        );
    }
    if lower.contains("github_pat_") {
        scan_github_pat_full(text, &mut spans);
    }
    if lower.contains("glpat-") {
        scan_class(
            text,
            &["glpat-"],
            class_alnum_underscore_dash,
            20,
            20,
            None,
            &mut spans,
        );
    }
    if lower.contains("hf_") {
        scan_class(text, &["hf_"], class_alnum, 34, 40, None, &mut spans);
    }
    if lower.contains("dckr_") {
        scan_class(
            text,
            &["dckr_pat_", "dckr_oat_"],
            class_alnum_underscore_dash,
            27,
            27,
            None,
            &mut spans,
        );
    }
    if lower.contains("sk-ant-") {
        scan_sk_ant(text, &mut spans);
    }
    if lower.contains("t3blbkfj") {
        scan_openai_legacy(text, &mut spans);
    }
    if lower.contains("sk-proj-") {
        scan_class(
            text,
            &["sk-proj-"],
            class_alnum_underscore_dash,
            40,
            usize::MAX,
            None,
            &mut spans,
        );
    }
    if lower.contains("xox") {
        scan_class(
            text,
            &["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"],
            class_alnum_underscore_dash,
            10,
            usize::MAX,
            None,
            &mut spans,
        );
    }
    if lower.contains("hooks.slack.com") {
        scan_class(
            text,
            &["https://hooks.slack.com/services/"],
            class_slack,
            43,
            usize::MAX,
            None,
            &mut spans,
        );
    }
    if lower.contains("aiza") {
        scan_class(
            text,
            &["AIza"],
            class_alnum_underscore_dash,
            35,
            35,
            None,
            &mut spans,
        );
    }
    if lower.contains('_') {
        for kind in ["sk", "rk"] {
            for env in ["test", "live", "prod"] {
                let prefix = format!("{kind}_{env}_");
                scan_class(
                    text,
                    &[prefix.as_str()],
                    class_alnum,
                    10,
                    247,
                    None,
                    &mut spans,
                );
            }
        }
    }
    if lower.contains("npm_") {
        scan_class(text, &["npm_"], class_alnum, 36, 36, None, &mut spans);
    }
    if lower.contains("eyj") {
        scan_jwt(text, &mut spans);
    }
    scan_pem(text, &mut spans);

    spans.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in spans {
        match merged.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    merged
}

/// Go `portcullis.Redact`: every secret span becomes [`MARKER`].
pub fn redact(text: &str) -> String {
    let spans = find(text);
    if spans.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (s, e) in spans {
        out.push_str(&text[last..s]);
        out.push_str(MARKER);
        last = e;
    }
    out.push_str(&text[last..]);
    out
}

/// Port of `pkg/internal/portcullistest.FakeGitHubPAT` for tests: a synthetic
/// PAT whose checksum validates. `body` must be 30 base62 chars.
#[cfg(test)]
pub fn fake_github_pat(body: &str) -> String {
    assert_eq!(body.len(), 30, "portcullistest: body must be 30 chars");
    format!("ghp_{body}{}", base62_crc32(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_known_vectors() {
        assert_eq!(crc32_ieee(b""), 0);
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn redacts_github_pat_and_is_idempotent() {
        let tok = fake_github_pat("cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4");
        // portcullis replaces the whole match for rules without a
        // `(?P<secret>)` group (docker PAT), and the secret group — which
        // already spans the prefix — for GitHub. So both tokens (prefixes
        // included) collapse to a single [REDACTED] each.
        let r = redact(&format!("token {tok} and dckr_pat_{}!", "A".repeat(27)));
        assert_eq!(r, "token [REDACTED] and [REDACTED]!");
        assert_eq!(redact(&r), r, "redaction is idempotent");
    }

    #[test]
    fn checksum_guard_rejects_invalid_pat() {
        // 36 valid class chars but a wrong checksum: not a secret.
        let bad = format!("ghp_{}", "a".repeat(36));
        assert!(find(&bad).is_empty());
    }

    #[test]
    fn redacts_google_api_key() {
        let key = format!("AIza{}", "B".repeat(35));
        assert_eq!(redact(&format!("key {key}!")), "key [REDACTED]!");
    }

    #[test]
    fn boundary_rules_hold() {
        // Prefixed by a token char: not detected.
        assert!(find(&format!("xghp_{}", "c".repeat(36))).is_empty());
        // Followed by a token char: not detected.
        assert!(find(&format!("ghp_{}z", "c".repeat(36))).is_empty());
    }

    #[test]
    fn truncate_utf8_bytes_respects_char_boundaries() {
        assert_eq!(truncate_utf8_bytes("héllo", 3), "hé");
        assert_eq!(truncate_utf8_bytes("abc", 10), "abc");
    }

    // ---- wrap_test.go parity ---------------------------------------------
    //
    // Go builds `genai.APIError` / `apierrors.CreateInteraction*Error`
    // values; the Rust port collapses both SDK error shapes into
    // `GeminiApiError` (the genai SDK is not ported), so tests construct
    // that directly. Go's `Details` ([]map[string]any, the raw response
    // body) has no counterpart field — it cannot leak by construction;
    // the not-surfaced assertions are kept for parity.

    use std::time::Duration;

    use modelerrors::StatusError;

    fn api_err(status: u16, message: &str, retry_after: Option<&str>) -> BoxError {
        Box::new(GeminiApiError {
            status,
            message: message.to_owned(),
            retry_after: retry_after.map(str::to_owned),
        })
    }

    /// Go `TestWrapGeminiError_ValueTypeAPIError`: the empty-body 400 (empty
    /// message, no details) must be classified as a StatusError with a
    /// zero Retry-After and decorated with an ApiRejectionError of the
    /// no-keyword category.
    #[test]
    fn wrap_gemini_error_value_type_api_error() {
        let wrapped = wrap_gemini_error(api_err(400, "", None));

        let se = find_in_chain::<StatusError>(wrapped.as_ref())
            .expect("a Gemini APIError must be classified as a StatusError");
        assert_eq!(se.status_code, 400);
        assert_eq!(
            se.retry_after,
            Duration::ZERO,
            "Gemini exposes no *http.Response, so Retry-After must stay zero"
        );

        let rej = find_in_chain::<ApiRejectionError>(wrapped.as_ref())
            .expect("a 400 must be decorated with ApiRejectionError");
        assert_eq!(
            rej.category,
            RequestRejectionCategory::Other,
            "an empty message has no keyword to classify against"
        );
    }

    /// Go `TestWrapGeminiError_NonBadRequestPassesThroughRawMessage`: only
    /// 400s get the category override; other statuses keep the raw message
    /// so retry/rate-limit classification keeps working.
    #[test]
    fn wrap_gemini_error_non_bad_request_passes_through_raw_message() {
        let wrapped = wrap_gemini_error(api_err(429, "rate limit exceeded", None));

        let se =
            find_in_chain::<StatusError>(wrapped.as_ref()).expect("StatusError for the 429");
        assert_eq!(se.status_code, 429);

        assert!(
            find_in_chain::<ApiRejectionError>(wrapped.as_ref()).is_none(),
            "only 400s are decorated with ApiRejectionError"
        );

        let (_, rate_limited, _) = modelerrors::classify_model_error(wrapped.as_ref());
        assert!(rate_limited, "429 classification must keep working after the fix");
    }

    /// Go `TestWrapGeminiError_NonGeminiErrorPassesThrough`: errors unrelated
    /// to the Gemini SDK pass through unchanged. Go asserts pointer identity
    /// (`errors.Same`) and `NoError(nil)`; Rust `BoxError` has no nil, and
    /// identity is checked by the error still being the same `io::Error`
    /// with the same message and no StatusError wrapper added.
    #[test]
    fn wrap_gemini_error_non_gemini_error_passes_through() {
        let original: BoxError =
            Box::new(std::io::Error::other("boom"));
        let wrapped = wrap_gemini_error(original);
        let io_err = wrapped
            .downcast_ref::<std::io::Error>()
            .expect("non-Gemini errors pass through unchanged");
        assert_eq!(io_err.to_string(), "boom");
        assert!(find_in_chain::<StatusError>(wrapped.as_ref()).is_none());
    }

    /// Go `TestAPIRejectionError_RedactsSecretsAndNeverLeaksDetails`: the
    /// preserved message is bounded, sanitized, and redacted; Details never
    /// surface.
    #[test]
    fn api_rejection_error_redacts_secrets_and_never_leaks_details() {
        let secret = fake_github_pat("1234567890abcdefghijklmnopqrst");
        let wrapped = wrap_gemini_error(api_err(
            400,
            &format!("invalid argument: token {secret} is not authorized"),
            None,
        ));
        let visible = wrapped.to_string();

        assert!(
            !visible.contains(&secret),
            "a real credential in Message must be redacted"
        );
        assert!(visible.contains(MARKER), "the redaction marker must take its place");
        assert!(
            visible.contains("invalid argument"),
            "surrounding message text must be preserved for classification"
        );
        assert!(!visible.contains("/some/local/path"), "Details must never be surfaced");
        assert!(!visible.contains("Details:"));
    }

    /// Go `TestWrapGeminiError_FormatErrorIsActionableAndSafe`: the
    /// runtime-visible message names the bounded category and hint, keeps
    /// the sanitized provider message visible, and redacts credentials.
    #[test]
    fn wrap_gemini_error_format_error_is_actionable_and_safe() {
        let secret = fake_github_pat("abcdefghijklmnopqrstuvwxyz0123");
        let wrapped = wrap_gemini_error(api_err(
            400,
            &format!("response_modalities: token {secret} rejected"),
            None,
        ));

        let visible = modelerrors::format_error(wrapped.as_ref());

        assert!(visible
            .contains(RequestRejectionCategory::MissingResponseModalities.as_str()));
        assert!(visible.contains("output modality"));
        assert!(
            visible.contains("response_modalities"),
            "the sanitized provider message must stay visible for classification/diagnosis"
        );
        assert!(
            !visible.contains(&secret),
            "a real credential must be redacted even when the surrounding message is preserved"
        );
        assert!(
            !visible.contains('\n'),
            "the visible message must stay a single line"
        );
    }

    /// Go `TestWrapGeminiError_ContextOverflowClassificationSurvivesWrapping`:
    /// preserving a sanitized rendering of the provider message restores
    /// token-overflow classification (auto-compaction triggering).
    #[test]
    fn wrap_gemini_error_context_overflow_classification_survives_wrapping() {
        let wrapped = wrap_gemini_error(api_err(
            400,
            "The input token count (123456) exceeds the maximum number of tokens allowed (100000) for this model.",
            None,
        ));

        assert!(
            modelerrors::is_context_overflow_error(wrapped.as_ref()),
            "a preserved, sanitized provider message must still let modelerrors recognize a Gemini context overflow"
        );
        assert_eq!(
            modelerrors::overflow_kind_of(wrapped.as_ref()),
            Some(modelerrors::OverflowKind::Tokens)
        );
    }

    /// Go `TestWrapGeminiError_TransientFunctionResponseIsRetryable`
    /// (issue #2683): the transient function-response-part-count 400 stays
    /// retryable after classification.
    #[test]
    fn wrap_gemini_error_transient_function_response_is_retryable() {
        let wrapped = wrap_gemini_error(api_err(
            400,
            "Please ensure that the number of function response parts is equal to the number of function call parts of the function call turn.",
            None,
        ));

        let (retryable, rate_limited, _) =
            modelerrors::classify_model_error(wrapped.as_ref());
        assert!(
            retryable,
            "issue #2683's transient function-response 400 must stay retryable after classification"
        );
        assert!(!rate_limited);
    }

    /// Go `TestWrapGeminiError_AuthMessageStaysInformative`: an auth-shaped
    /// 400 keeps the provider's own text instead of a generic hint.
    #[test]
    fn wrap_gemini_error_auth_message_stays_informative() {
        let wrapped =
            wrap_gemini_error(api_err(400, "API key not valid. Please pass a valid API key.", None));
        let visible = modelerrors::format_error(wrapped.as_ref());

        assert!(
            visible.contains("API key not valid"),
            "an auth-shaped 400 must stay informative instead of being replaced by a generic request-shape hint"
        );
        assert!(
            visible.contains(RequestRejectionCategory::Other.as_str()),
            "no documented field keyword matches an auth message"
        );
    }

    /// Go `TestSanitizeAPIErrorMessage` (5 sub-cases): control characters
    /// collapse to one line, secrets redact, output is bounded, and JSON
    /// braces are neutralized against downstream reparsing.
    #[test]
    fn sanitize_api_message_covers_safety_bounds() {
        // "empty"
        assert!(sanitize_api_message("").is_empty());
        // "collapses control characters and newlines to a single line"
        let got = sanitize_api_message("line one\r\nline\ttwo\x00\x1f");
        assert!(!got.contains('\n'));
        assert!(!got.contains('\r'));
        assert!(!got.contains('\t'));
        assert_eq!(got, "line one line two");
        // "redacts a recognizable secret"
        let secret = fake_github_pat("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzz");
        let got = sanitize_api_message(&format!("token {secret} rejected"));
        assert!(!got.contains(&secret));
        assert!(got.contains(MARKER));
        assert!(got.contains("rejected"));
        // "bounds output length"
        let got = sanitize_api_message(&"a".repeat(MAX_SANITIZED_API_ERROR_MESSAGE_BYTES * 2));
        assert!(got.len() <= MAX_SANITIZED_API_ERROR_MESSAGE_BYTES);
        // "neutralizes JSON-object braces so a downstream reparse can't hijack the message"
        let got = sanitize_api_message(
            r#"prefix {"error":{"message":"x","status":"UNAUTHENTICATED"}} suffix"#,
        );
        assert!(!got.contains('{'));
        assert!(!got.contains('}'));
        assert!(got.contains(r#"("error":("message":"x","status":"UNAUTHENTICATED"))"#));
    }

    /// Go `TestWrapGeminiError_JSONShapedMessageEnvelopeStaysInertAndSafe`:
    /// a JSON-object envelope embedded in the provider Message must not be
    /// reparsed by StatusError's Display — the category, hint, redaction and
    /// single-line bound all survive, and Details never surface.
    #[test]
    fn wrap_gemini_error_json_shaped_message_envelope_stays_inert_and_safe() {
        let secret = fake_github_pat("0123456789abcdefghijklmnopqrst");
        let message = format!(
            "Upstream gateway returned {{\"error\":{{\"message\":\"token {secret} rejected\",\"status\":\"UNAUTHENTICATED\"}}}} while forwarding the request"
        );
        let wrapped = wrap_gemini_error(api_err(400, &message, None));

        let formatted = modelerrors::format_error(wrapped.as_ref());
        for visible in [wrapped.to_string(), formatted] {
            assert!(
                visible.contains(RequestRejectionCategory::Other.as_str()),
                "the category must survive an embedded JSON-shaped envelope in Message"
            );
            assert!(
                visible.contains("request shape may be incompatible"),
                "the hint must survive, not be replaced by modelerrors reparsing the embedded JSON body"
            );
            assert!(
                !visible.contains('{'),
                "a JSON-object brace from the provider message must be neutralized before modelerrors.StatusError can reparse it"
            );
            assert!(!visible.contains('}'));
            assert!(
                !visible.contains(&secret),
                "a credential embedded inside the JSON-shaped envelope must still be redacted"
            );
            assert!(visible.contains(MARKER));
            assert!(
                !visible.contains("/etc/passwd"),
                "Details must never be surfaced, JSON-shaped or not"
            );
            assert!(!visible.contains('\n'));
        }
    }

    /// Go `TestClassifyByMessage` (9 table rows): bounded keyword
    /// classification plus the no-match and empty-message fallbacks.
    #[test]
    fn classify_by_message_covers_keyword_rows() {
        for (name, message, want_category, want_matched) in [
            ("empty message", "", RequestRejectionCategory::Other, false),
            ("no keyword match", "something went wrong", RequestRejectionCategory::Other, false),
            ("response_modalities", "Invalid value for response_modalities: must include IMAGE", RequestRejectionCategory::MissingResponseModalities, true),
            ("response_schema", "response_schema is not supported with response_mime_type text/plain", RequestRejectionCategory::StructuredOutputConflict, true),
            ("tool_config", "tool_config.function_calling_config.mode is invalid", RequestRejectionCategory::IncompatibleToolConfig, true),
            ("function_declarations", "function_declarations are not supported for this model", RequestRejectionCategory::IncompatibleFunctionOrBuiltinTools, true),
            ("google_search built-in", "google_search tool is not supported with function calling", RequestRejectionCategory::IncompatibleFunctionOrBuiltinTools, true),
            ("thinking_config", "thinking_config is not supported for this model", RequestRejectionCategory::ModelOrAPICapabilityMismatch, true),
            ("generic not supported", "this feature is not supported by this model", RequestRejectionCategory::ModelOrAPICapabilityMismatch, true),
        ] {
            let (category, matched) = classify_by_message(message);
            assert_eq!(category, want_category, "{name}");
            assert_eq!(matched, want_matched, "{name}");
        }
    }

    /// Go `TestWrapGeminiError_InteractionErrors` (3 sub-cases): Go's
    /// `interactionClientError` (apierrors client/server/APIError shapes)
    /// collapses into `GeminiApiError` here — status, message and the
    /// Retry-After header value are all it carries.
    #[test]
    fn wrap_gemini_error_interaction_errors() {
        // "400 is classified from the provider message"
        let wrapped = wrap_gemini_error(api_err(400, "tool_choice is not supported", None));
        let se = find_in_chain::<StatusError>(wrapped.as_ref()).expect("StatusError");
        assert_eq!(se.status_code, 400);
        let rej =
            find_in_chain::<ApiRejectionError>(wrapped.as_ref()).expect("ApiRejectionError");
        assert_eq!(rej.category, RequestRejectionCategory::IncompatibleToolConfig);
        assert!(wrapped.to_string().contains("tool_choice is not supported"));

        // "429 carries Retry-After"
        let wrapped = wrap_gemini_error(api_err(429, "quota exceeded", Some("3")));
        let se = find_in_chain::<StatusError>(wrapped.as_ref()).expect("StatusError");
        assert_eq!(se.retry_after, Duration::from_secs(3));
        let (_, rate_limited, retry_after) =
            modelerrors::classify_model_error(wrapped.as_ref());
        assert!(rate_limited);
        assert_eq!(retry_after, Duration::from_secs(3));

        // "5xx and unparsable bodies keep their status"
        for err in [
            api_err(503, "backend error", None),
            api_err(502, "unknown content-type received: text/html", None),
        ] {
            let wrapped = wrap_gemini_error(err);
            let se = find_in_chain::<StatusError>(wrapped.as_ref()).expect("StatusError");
            assert!(se.status_code >= 500);
            let (retryable, _, _) = modelerrors::classify_model_error(wrapped.as_ref());
            assert!(retryable);
        }
    }

    /// Go `TestProviderFailure`: the mid-stream and interaction-end error
    /// seams, including the invalid-function-call marker classification.
    #[test]
    fn provider_failure_seam_messages() {
        assert_eq!(stream_event_error(None).to_string(), "gemini");
        assert_eq!(
            interaction_error("cancelled", "").to_string(),
            "gemini: interaction cancelled"
        );

        let err = interaction_error("failed", "Malformed function call: lookup(q=");
        assert!(
            find_in_chain::<modelerrors::InvalidFunctionCall>(err.as_ref()).is_some(),
            "a malformed function call must classify as InvalidFunctionCall"
        );
        assert!(err.to_string().contains("lookup(q="));
    }
}
