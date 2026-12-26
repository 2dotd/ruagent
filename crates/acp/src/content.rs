//! Port of docker-agent `pkg/acp/content.go`: the pure resource-link
//! helpers (lines 151-211) — `resourceLinkName`, `resourceLinkPath`,
//! `isDriveLetter`, `stringOrDefault` — plus the prompt assembly
//! `buildUserMessage`/`readResourceLink` (lines 20-149). The latter are Go
//! `*Agent` methods reaching into Agent state (`supportsClientReadTextFile`,
//! `resolveSessionPath`, `conn.ReadTextFile`); the port keeps them free
//! functions over a [`ResourceLinkClient`] seam the pending acp `Agent`
//! implements (the crate's seam convention — see docs/port/acp.md).
//!
//! The display-name sanitizer (`chat.SanitizeDisplayName`,
//! `pkg/chat/display_name.go`) is not exposed by `crates/core`'s chat module
//! yet, so it is ported here as a private local helper — deviation: move it
//! to the core chat module once that ports its sanitizers.
//!
//! URL parsing is a focused replica of Go `net/url` (`url.go` `Parse`,
//! `parse`, `getScheme`, `setPath`, `unescape`) covering exactly the fields
//! the helpers inspect: scheme, opaque, userinfo presence, host, decoded
//! path. Deviations (all decision-equivalent for these checks, see ledger):
//! - Go `parseHost` validates IP-literal structure, ports, and host escapes;
//!   skipped here — acceptance requires `host == ""` or `"localhost"`, and
//!   any host Go would reject is never either, so Go's parse error and the
//!   replica's accept-then-reject funnel to the same outcome.
//! - The decoded path must be valid UTF-8 (Rust `String`); Go keeps
//!   arbitrary bytes. A non-UTF-8 decode takes the parse-error fallback.
//! - `filepath` semantics are cfg-split (unix identity; windows
//!   approximation — not exercised on this platform).
//! - Go returns `(string, bool)` from `resourceLinkPath`; every caller and
//!   test inspects only the bool, so the Rust port collapses to
//!   `Option<String>` (the false cases' carried raw URI is unobservable).

use async_trait::async_trait;
use ruagent_core::chat::{Document, DocumentSource, MessagePart, MessagePartType};
use ruagent_core::Context;
use ruagent_platform::promptattach::{self, mediatype};
use ruagent_runtime::session::Message;

use crate::sdk::types_gen::{
    ContentBlock, ContentBlockResourceLink, EmbeddedResourceResource,
};

// ---------------------------------------------------------------------------
// Display-name sanitizer (local copy of pkg/chat/display_name.go)
// ---------------------------------------------------------------------------

/// Go `chat.MaxSanitizedFieldBytes` (display_name.go:14): the canonical
/// UTF-8-safe bound on sanitized display-name fields.
const MAX_SANITIZED_FIELD_BYTES: usize = 128;

/// Go `chat.TruncateUTF8Bytes` (display_name.go:21): the longest prefix of
/// `s` that is at most `max_bytes` and still valid UTF-8 — never splits a
/// multi-byte rune (Go's `utf8.RuneStart` check == "not a continuation
/// byte", i.e. `b & 0xC0 != 0x80`).
fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && s.as_bytes()[end] & 0xC0 == 0x80 {
        end -= 1;
    }
    &s[..end]
}

/// Go `chat.SanitizeDisplayName` (display_name.go:49). Private local copy —
/// see module docs. Control characters, path separators, and '<'/'>' are
/// rewritten to '_'; residual ".." sequences are rewritten too (ReplaceAll
/// loop until absent); the result is capped at [`MAX_SANITIZED_FIELD_BYTES`]
/// (UTF-8-safe) and trimmed of surrounding whitespace (Go `strings.TrimSpace`
/// and Rust `str::trim` agree on the Unicode White_Space property).
fn sanitize_display_name(name: &str) -> String {
    let name = name.trim();
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '/' | '\\' | '<' | '>' => out.push('_'),
            c if c < '\u{20}' || c == '\u{7f}' => out.push('_'),
            c => out.push(c),
        }
    }
    let mut sanitized = out;
    // str::replace replaces every non-overlapping occurrence, matching
    // Go's strings.ReplaceAll; the loop reaches the same fixed point.
    while sanitized.contains("..") {
        sanitized = sanitized.replace("..", "_");
    }
    let sanitized = truncate_utf8_bytes(sanitized.trim(), MAX_SANITIZED_FIELD_BYTES);
    sanitized.trim().to_string()
}

// ---------------------------------------------------------------------------
// Platform path helpers (filepath / path)
// ---------------------------------------------------------------------------

#[cfg(unix)]
const PATH_SEPARATOR: &str = "/";

#[cfg(windows)]
const PATH_SEPARATOR: &str = "\\";

/// Go `filepath.ToSlash` — unix: identity.
#[cfg(unix)]
fn to_slash(path: &str) -> std::borrow::Cow<'_, str> {
    std::borrow::Cow::Borrowed(path)
}

/// Go `filepath.ToSlash` — windows: '\' → '/'.
#[cfg(windows)]
fn to_slash(path: &str) -> std::borrow::Cow<'_, str> {
    if path.contains('\\') {
        std::borrow::Cow::Owned(path.replace('\\', "/"))
    } else {
        std::borrow::Cow::Borrowed(path)
    }
}

/// Go `filepath.FromSlash` — unix: identity.
#[cfg(unix)]
fn from_slash(path: &str) -> std::borrow::Cow<'_, str> {
    std::borrow::Cow::Borrowed(path)
}

/// Go `filepath.FromSlash` — windows: '/' → '\'.
#[cfg(windows)]
fn from_slash(path: &str) -> std::borrow::Cow<'_, str> {
    if path.contains('/') {
        std::borrow::Cow::Owned(path.replace('/', "\\"))
    } else {
        std::borrow::Cow::Borrowed(path)
    }
}

/// Go `filepath.IsAbs` — unix: starts with '/'.
#[cfg(unix)]
fn is_abs(path: &str) -> bool {
    path.starts_with('/')
}

/// Go `filepath.IsAbs` (windows): drive-letter volume ("C:"/"C:\\") or UNC
/// volume ("\\server\share"). Approximation of the `SplitVolumeName` edge
/// cases — not reachable from the resource-link tests on any platform where
/// those tests run.
#[cfg(windows)]
fn is_abs(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return true;
    }
    path.starts_with("\\\\")
}

/// Go `isDriveLetter` (content.go:202) — only the `Separator == '\\'`
/// branch of `resourceLinkPath` uses it, hence windows-only here.
#[cfg(windows)]
fn is_drive_letter(c: u8) -> bool {
    c.is_ascii_alphabetic()
}

/// Go `path.Base` (path.go): "" → "."; strip trailing '/'; keep the last
/// element after the last '/'; all-slashes → "/".
fn path_base(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(i) => trimmed[i + 1..].to_string(),
        None if trimmed.is_empty() => "/".to_string(),
        None => trimmed.to_string(),
    }
}

/// Go `filepath.Base` — unix is `path.Base`.
#[cfg(unix)]
fn filepath_base(path: &str) -> String {
    path_base(path)
}

/// Go `filepath.Base` (windows): drop the volume name ("C:" or
/// "\\host\share"), trailing separators, then the last element after the
/// last '/' or '\'. Approximation — see [`is_abs`].
#[cfg(windows)]
fn filepath_base(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut rest = path;
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        rest = &rest[2..];
    } else if bytes.len() >= 2 && bytes[0] == b'\\' && bytes[1] == b'\\' {
        // UNC \\host\share: skip the leading '\\', then two components.
        let mut idx = 2usize;
        let mut comps = 0;
        while comps < 2 {
            match rest[idx..].find(['\\', '/']) {
                Some(i) => {
                    idx += i + 1;
                    comps += 1;
                }
                None => {
                    idx = rest.len();
                    break;
                }
            }
        }
        rest = &rest[idx.min(rest.len())..];
    }
    let trimmed = rest.trim_end_matches(['\\', '/']);
    match trimmed.rfind(['\\', '/']) {
        Some(i) => trimmed[i + 1..].to_string(),
        None if trimmed.is_empty() => PATH_SEPARATOR.to_string(),
        None => trimmed.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Go net/url parse replica (resource-link decision surface)
// ---------------------------------------------------------------------------

/// What the resource-link helpers inspect after Go `url.Parse`.
struct ContentUrl {
    scheme: String,
    opaque: String,
    /// Go `URL.Host`: the raw authority host including any `:port`, as
    /// written (Go does not normalize or lowercase it).
    host: String,
    /// Go `URL.User != nil` — set even for empty userinfo
    /// (`file://@localhost/...` parses to `&Userinfo{username: ""}`).
    has_userinfo: bool,
    /// Go `URL.Path`: decoded once via setPath (unescape, encodePath mode).
    path: String,
}

/// Focused replica of Go `net/url` `Parse` + `parse` for the checks
/// [`resource_link_path`] and [`resource_link_name`] make. Deviations:
/// module docs (host validation skipped, UTF-8 decode requirement).
fn content_url_parse(raw: &str) -> Result<ContentUrl, String> {
    // Parse cuts the fragment at the first '#' before parse() runs; an
    // invalid fragment escape fails the whole Parse (setFragment →
    // unescape). The CTL check below runs on the head only, mirroring Go.
    let (head, frag) = match raw.split_once('#') {
        Some((h, f)) => (h, Some(f)),
        None => (raw, None),
    };
    if let Some(f) = frag.filter(|f| !f.is_empty()) {
        check_percent_escapes(f)?;
    }
    // stringContainsCTLByte (url.go parse).
    if head.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("net/url: invalid control character in URL".to_string());
    }
    let (scheme, rest) = get_scheme(head)?;
    // Go lowercases the scheme after getScheme.
    let scheme = scheme.to_lowercase();
    // Query cut: ForceQuery (single trailing '?') vs cut at first '?' —
    // the same remainder; RawQuery is never inspected here.
    let rest = match rest.find('?') {
        Some(i) => &rest[..i],
        None => rest,
    };
    if !rest.starts_with('/') {
        if !scheme.is_empty() {
            // Rootless paths are opaque; setPath is not run on them.
            return Ok(ContentUrl {
                scheme,
                opaque: rest.to_string(),
                host: String::new(),
                has_userinfo: false,
                path: String::new(),
            });
        }
        // Scheme-less relative reference: the first path segment must not
        // contain a colon (issue #16822).
        let first = rest.split('/').next().unwrap_or(rest);
        if first.contains(':') {
            return Err("first path segment in URL cannot contain colon".to_string());
        }
    }
    // Authority branch condition (viaRequest == false):
    // (scheme != "" || !rest.starts_with("///")) && rest.starts_with("//")
    if rest.starts_with("//") && (!scheme.is_empty() || !rest.starts_with("///")) {
        let after = &rest[2..];
        let (authority, path_rest) = match after.find('/') {
            Some(i) => (&after[..i], &after[i..]),
            None => (after, ""),
        };
        // parseAuthority splits at the LAST '@'; host validation skipped
        // (module docs). Empty userinfo still sets User (Go parseUser("")).
        let (has_userinfo, host) = match authority.rfind('@') {
            Some(i) => (true, &authority[i + 1..]),
            None => (false, authority),
        };
        return Ok(ContentUrl {
            scheme,
            opaque: String::new(),
            host: host.to_string(),
            has_userinfo,
            path: unescape_path(path_rest)?,
        });
    }
    // setPath (OmitHost branch or scheme-less reference).
    Ok(ContentUrl {
        scheme,
        opaque: String::new(),
        host: String::new(),
        has_userinfo: false,
        path: unescape_path(rest)?,
    })
}

/// Go `getScheme` (url.go): a leading alpha run, then digits/`+`/`-`/`.`
/// (a digit at position 0 means "no scheme"), terminated by `:`. Any other
/// byte before `:` means "no scheme" with the whole input as the remainder.
fn get_scheme(raw: &str) -> Result<(&str, &str), String> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() {
            // keep scanning
        } else if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' {
            if i == 0 {
                return Ok(("", raw));
            }
        } else if c == b':' {
            if i == 0 {
                return Err("missing protocol scheme".to_string());
            }
            return Ok((&raw[..i], &raw[i + 1..]));
        } else {
            return Ok(("", raw));
        }
        i += 1;
    }
    Ok(("", raw))
}

/// Go `unescape(s, encodePath)`: decode `%XX` with hex validation; every
/// other byte passes through ('+' is only special in query components, and
/// the host-mode escape rules do not apply). Deviation: the decoded bytes
/// must be valid UTF-8 (module docs).
fn unescape_path(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err("invalid percent-escape".to_string());
            }
            out.push((unhex(bytes[i + 1]) << 4) | unhex(bytes[i + 2]));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "decoded path is not valid UTF-8".to_string())
}

/// The `%XX` well-formedness scan of Go `unescape`, without decoding —
/// used for the fragment (Parse fails the whole call on a bad escape).
fn check_percent_escapes(s: &str) -> Result<(), String> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err("invalid percent-escape".to_string());
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Ok(())
}

fn unhex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}

// ---------------------------------------------------------------------------
// Resource-link helpers (content.go)
// ---------------------------------------------------------------------------

/// Go `resourceLinkPath` (content.go:169): resolve a resource-link URI to a
/// native filesystem path. Accepts absolute native paths verbatim (literal
/// percent signs stay literal), `file:` URIs with empty/`localhost` host
/// (path decoded exactly once), and scheme-less parseable references; the
/// parse-error fallback accepts inputs that cannot be URLs (no colon, not
/// "//"-prefixed) as native relative paths. Go returns `(string, bool)`;
/// the bool-only observation surface makes `Option<String>` equivalent
/// (module docs).
pub fn resource_link_path(raw_uri: &str) -> Option<String> {
    if raw_uri.is_empty() || raw_uri.contains('\0') {
        return None;
    }
    // Native paths are not URL-escaped, including literal percent signs.
    if is_abs(raw_uri) {
        if to_slash(raw_uri).starts_with("//") {
            return None;
        }
        return Some(raw_uri.to_string());
    }
    let parsed = match content_url_parse(raw_uri) {
        Err(_) => {
            // Parse error: accept as a native relative path when the input
            // cannot be a URL (invalid percent escapes etc.).
            if !raw_uri.contains(':') && !to_slash(raw_uri).starts_with("//") {
                return Some(raw_uri.to_string());
            }
            return None;
        }
        Ok(u) => u,
    };
    if parsed.scheme.is_empty() {
        // Scheme-less reference: accepted only without an authority.
        return match parsed.host.is_empty() {
            true => Some(raw_uri.to_string()),
            false => None,
        };
    }
    if parsed.scheme != "file"
        || !parsed.opaque.is_empty()
        || parsed.has_userinfo
        || !(parsed.host.is_empty() || parsed.host == "localhost")
    {
        return None;
    }
    // url.Parse has already decoded Path; a second unescape changes
    // literal filenames.
    // `mut` is only written on windows (drive-letter strip below).
    #[allow(unused_mut)]
    let mut path = parsed.path;
    if path.contains('\0') || path.starts_with("//") {
        return None;
    }
    #[cfg(windows)]
    {
        let bytes = path.as_bytes();
        if bytes.len() < 4 || bytes[0] != b'/' || !is_drive_letter(bytes[1]) || &bytes[2..4] != b":/"
        {
            return None;
        }
        path = path[1..].to_string();
    }
    let path = from_slash(&path).into_owned();
    match is_abs(&path) {
        true => Some(path),
        false => None,
    }
}

/// Go `resourceLinkName` (content.go:151): a safe, bounded display name for
/// a resource link — the sanitized `Name` when non-empty, else the base of
/// the URI's decoded file path, else the base of the resolved native path,
/// else "resource".
pub fn resource_link_name(rl: &ContentBlockResourceLink) -> String {
    let name = sanitize_display_name(&rl.name);
    if !name.is_empty() {
        return name;
    }
    // Display names do not require a URI to resolve on the agent's host OS.
    if let Ok(uri) = content_url_parse(&rl.uri) {
        if uri.scheme == "file" && !uri.has_userinfo && (uri.host.is_empty() || uri.host == "localhost")
        {
            let base = sanitize_display_name(&path_base(&uri.path));
            if !base.is_empty() && base != "." && base != "/" {
                return base;
            }
        }
    }
    if let Some(path) = resource_link_path(&rl.uri) {
        let base = sanitize_display_name(&filepath_base(&path));
        if !base.is_empty() && base != "." && base != PATH_SEPARATOR {
            return base;
        }
    }
    "resource".to_string()
}

/// Go `stringOrDefault` (content.go:206).
pub fn string_or_default<'a>(s: Option<&'a str>, def: &'a str) -> &'a str {
    s.unwrap_or(def)
}

// ---------------------------------------------------------------------------
// buildUserMessage / readResourceLink (content.go:20-149)
// ---------------------------------------------------------------------------

/// The Agent-side seams [`read_resource_link`] reaches for: Go
/// `(a *Agent).supportsClientReadTextFile` (agent.go:1128),
/// `(a *Agent).resolveSessionPath` (agent.go:1140) and `a.conn.ReadTextFile`
/// (content.go:138). The pending acp `Agent` implements this trait; tests
/// stand in with a no-client stub. Errors are display messages — Go's
/// `readResourceLink` discards error contents (it logs and returns the
/// `(string, false)` fallback), so the typed errors the Agent methods
/// produce are unobservable through this seam.
#[async_trait]
pub trait ResourceLinkClient: Send + Sync {
    /// Go `(a *Agent).supportsClientReadTextFile`:
    /// `a.clientFS.ReadTextFile && a.conn != nil`.
    fn supports_client_read_text_file(&self) -> bool;
    /// Go `(a *Agent).resolveSessionPath(sessionID, userPath)` — synchronous
    /// in Go (session-map lookup + path-root check, no I/O).
    fn resolve_session_path(&self, session_id: &str, user_path: &str) -> Result<String, String>;
    /// Go `a.conn.ReadTextFile(ctx, ReadTextFileRequest{SessionId, Path:
    /// resolvedPath})` → `resp.Content`.
    async fn read_text_file(
        &self,
        ctx: &Context,
        session_id: &str,
        path: &str,
    ) -> Result<String, String>;
}

/// Go `(a *Agent).readResourceLink` (content.go:117): read the text file a
/// resource link references through the client filesystem. `None` models
/// Go's `(string, false)` — every failure mode logs and falls back to the
/// placeholder text.
pub async fn read_resource_link(
    ctx: &Context,
    session_id: &str,
    rl: &ContentBlockResourceLink,
    client: &dyn ResourceLinkClient,
) -> Option<String> {
    if !client.supports_client_read_text_file() {
        tracing::debug!("ACP client does not support reading resource links");
        return None;
    }
    let Some(path) = resource_link_path(&rl.uri) else {
        tracing::debug!(uri = %rl.uri, "Unsupported ACP resource link URI");
        return None;
    };
    let resolved_path = match client.resolve_session_path(session_id, &path) {
        Ok(resolved) => resolved,
        Err(err) => {
            tracing::warn!(path = %path, error = %err, "Blocked unsafe file resource link");
            return None;
        }
    };
    if ctx.is_cancelled() {
        return None;
    }
    match client.read_text_file(ctx, session_id, &resolved_path).await {
        Ok(content) => Some(content),
        Err(err) => {
            tracing::debug!(path = %resolved_path, error = %err, "Failed to read resource link");
            None
        }
    }
}

/// Go `(a *Agent).buildUserMessage` (content.go:20): assemble the ACP
/// prompt content blocks into a session user message — joined plain text
/// plus document attachments (resource links read through the client,
/// embedded text/blob resources, images, audio). Returns the message
/// `session.UserMessage` builds (uuid message id, user role, RFC3339
/// timestamp); `multi_content` stays empty unless a rich part made it in
/// (Go's nil-vs-empty `MultiContent` distinction is unobservable here —
/// an empty part list serializes identically).
pub async fn build_user_message(
    ctx: &Context,
    session_id: &str,
    prompt: &[ContentBlock],
    client: &dyn ResourceLinkClient,
) -> Message {
    let mut parts: Vec<String> = Vec::new();
    let mut multi_content: Vec<MessagePart> = Vec::new();
    let mut has_rich_content = false;

    for content in prompt {
        match content {
            ContentBlock::Text(block) => {
                append_text(&mut parts, &mut multi_content, &block.text);
            }
            ContentBlock::ResourceLink(rl) => {
                tracing::debug!(uri = %rl.uri, name = %rl.name, "Processing resource link");
                if let Some(file_content) = read_resource_link(ctx, session_id, rl, client).await {
                    append_document(
                        &mut parts,
                        &mut multi_content,
                        &mut has_rich_content,
                        &resource_link_name(rl),
                        string_or_default(rl.mime_type.as_deref(), "text/plain"),
                        DocumentSource {
                            inline_text: file_content,
                            ..Default::default()
                        },
                    );
                } else {
                    append_text(
                        &mut parts,
                        &mut multi_content,
                        &format!(
                            "\n[Referenced file: {} (content unavailable)]\n",
                            resource_link_name(rl)
                        ),
                    );
                }
            }
            ContentBlock::Resource(block) => match &block.resource {
                // Go's nil-checks on `TextResourceContents`/
                // `BlobResourceContents` map to the union variants; the
                // Go neither-set zero value is unrepresentable (the union
                // decode rejects it — see sdk deviations).
                EmbeddedResourceResource::TextResourceContents(text) => {
                    let name = resource_link_name(&ContentBlockResourceLink {
                        uri: text.uri.clone(),
                        ..Default::default()
                    });
                    append_document(
                        &mut parts,
                        &mut multi_content,
                        &mut has_rich_content,
                        &name,
                        string_or_default(text.mime_type.as_deref(), "text/plain"),
                        DocumentSource {
                            inline_text: text.text.clone(),
                            ..Default::default()
                        },
                    );
                }
                EmbeddedResourceResource::BlobResourceContents(blob) => {
                    let name = resource_link_name(&ContentBlockResourceLink {
                        uri: blob.uri.clone(),
                        ..Default::default()
                    });
                    match promptattach::decode_base64(&blob.blob) {
                        Ok(data) => append_document(
                            &mut parts,
                            &mut multi_content,
                            &mut has_rich_content,
                            &name,
                            string_or_default(blob.mime_type.as_deref(), ""),
                            DocumentSource {
                                inline_data: data,
                                ..Default::default()
                            },
                        ),
                        Err(_) => append_text(
                            &mut parts,
                            &mut multi_content,
                            &format!("[Attachment: {name} (content unavailable)]"),
                        ),
                    }
                }
            },
            ContentBlock::Image(block) => {
                let is_image = mediatype::parse_media_type(&block.mime_type)
                    .map(|(media_type, _)| media_type.starts_with("image/"))
                    .unwrap_or(false);
                if !is_image {
                    append_text(
                        &mut parts,
                        &mut multi_content,
                        "[Attachment: image (content unavailable)]",
                    );
                    continue;
                }
                match promptattach::decode_base64(&block.data) {
                    Ok(data) => append_document(
                        &mut parts,
                        &mut multi_content,
                        &mut has_rich_content,
                        "image",
                        &block.mime_type,
                        DocumentSource {
                            inline_data: data,
                            ..Default::default()
                        },
                    ),
                    Err(_) => append_text(
                        &mut parts,
                        &mut multi_content,
                        "[Attachment: image (content unavailable)]",
                    ),
                }
            }
            ContentBlock::Audio(block) => {
                let (mime_type, ok) = promptattach::audio_mime(&block.mime_type);
                let data = promptattach::decode_base64(&block.data);
                match (ok, data) {
                    (true, Ok(data)) if !data.is_empty() => {
                        has_rich_content = true;
                        multi_content.push(MessagePart {
                            kind: Some(MessagePartType::Document),
                            text: String::new(),
                            image_url: None,
                            file: None,
                            document: Some(Document {
                                name: "audio".to_string(),
                                mime_type,
                                size: data.len() as i64,
                                source: DocumentSource {
                                    inline_data: data,
                                    ..Default::default()
                                },
                            }),
                        });
                        // Keep audio-only turns meaningful when a
                        // model/provider drops the bytes.
                        append_text(&mut parts, &mut multi_content, promptattach::AUDIO_NOTE);
                    }
                    _ => append_text(
                        &mut parts,
                        &mut multi_content,
                        "[Attachment: audio (content unavailable)]",
                    ),
                }
            }
        }
    }

    let mut message = Message::user(parts.concat());
    if has_rich_content {
        message.message.multi_content = multi_content;
    }
    message
}

/// Go `appendText` closure (content.go:27): empty text is skipped;
/// otherwise it joins the plain content and becomes a text part.
fn append_text(parts: &mut Vec<String>, multi_content: &mut Vec<MessagePart>, text: &str) {
    if text.is_empty() {
        return;
    }
    parts.push(text.to_string());
    multi_content.push(MessagePart {
        kind: Some(MessagePartType::Text),
        text: text.to_string(),
        image_url: None,
        file: None,
        document: None,
    });
}

/// Go `appendDocument` closure (content.go:35): build the attachment
/// document via `promptattach.Document`; on failure fall back to the
/// placeholder text, otherwise mark the message rich, add the document
/// part, and append the note.
fn append_document(
    parts: &mut Vec<String>,
    multi_content: &mut Vec<MessagePart>,
    has_rich_content: &mut bool,
    name: &str,
    mime_type: &str,
    source: DocumentSource,
) {
    match promptattach::document(name, mime_type, source) {
        Err(_) => append_text(
            parts,
            multi_content,
            &format!("[Attachment: {name} (content unavailable)]"),
        ),
        Ok((doc, note)) => {
            *has_rich_content = true;
            multi_content.push(MessagePart {
                kind: Some(MessagePartType::Document),
                text: String::new(),
                image_url: None,
                file: None,
                document: Some(doc),
            });
            append_text(parts, multi_content, &note);
        }
    }
}

#[cfg(test)]
#[path = "content_tests.rs"]
mod content_tests;
