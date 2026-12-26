//! Tests for [`super`] (`content.rs`).
//!
//! The Go tables of `TestResourceLinkPathDecodesOnce` (content_test.go:152)
//! and `TestResourceLinkNameIsSafeAndBounded` (agent_test.go:83) are ported
//! 1:1; the edge tests pin the sanitizer and parser semantics traced from
//! the Go sources cited in the module docs.

use crate::sdk::types_gen::ContentBlockResourceLink;

use super::*;

/// Go content_test.go:144 `fileURI`: `(&url.URL{Scheme: "file",
/// Path: p}).String()`. URL.String writes "file:" + "//" (Path non-empty,
/// no host/user) + escape(p, encodePath); shouldEscape leaves unreserved
/// and the path-allowed reserved characters ($ & + , / : ; = @) verbatim
/// and percent-encodes everything else with uppercase hex.
fn file_uri(path: &str) -> String {
    let mut escaped = String::new();
    for b in path.bytes() {
        if matches!(
            b,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'$' | b'&'
                | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'@'
        ) {
            escaped.push(b as char);
        } else {
            escaped.push_str(&format!("%{b:02X}"));
        }
    }
    format!("file://{escaped}")
}

fn resource_link(name: &str, uri: &str) -> ContentBlockResourceLink {
    ContentBlockResourceLink {
        name: name.into(),
        uri: uri.into(),
        ..Default::default()
    }
}

/// Go `TestResourceLinkPathDecodesOnce` (content_test.go:152): file URIs
/// round-trip through exactly one decode; relative paths pass through; the
/// rejection table holds; double-encoded input decodes once.
#[test]
fn resource_link_path_decodes_once() {
    let root = tempfile::tempdir().expect("tempdir");
    for name in ["a b.txt", "a%20b.txt", "100%.txt", "%2e%2e.txt", "hash#query?.txt"] {
        let expected = root.path().join(name);
        let expected = expected.to_string_lossy().into_owned();
        let got = resource_link_path(&file_uri(&expected));
        assert_eq!(got.as_deref(), Some(expected.as_str()), "file URI for {name:?}");
    }
    for path in ["relative.txt", "a%20b.txt", "100%.txt"] {
        assert_eq!(resource_link_path(path).as_deref(), Some(path), "relative {path:?}");
    }
    for uri in [
        "",
        "file:///bad%zz",
        "file:relative",
        "file://remote/share/file",
        "file://user@localhost/path",
        "https://example.com/file",
        "file:////server/share/file",
        "file:///bad%00name",
        "//server/share/file",
    ] {
        assert!(resource_link_path(uri).is_none(), "{uri:?} must be rejected");
    }
    let got = resource_link_path("file:///C:/work/a%2520b.txt");
    #[cfg(unix)]
    assert_eq!(got.as_deref(), Some("/C:/work/a%20b.txt"));
    #[cfg(windows)]
    assert_eq!(got.as_deref(), Some("C:\\work\\a%20b.txt"));
}

/// Go `TestResourceLinkNameIsSafeAndBounded` (agent_test.go:83): the name
/// passes through the sanitizer; the file-URI base is sanitized and bounded;
/// a remote URI falls back to "resource".
#[test]
fn resource_link_name_is_safe_and_bounded() {
    let long_name = "é".repeat(100) + "\nforged";
    let rl = resource_link(&long_name, "");
    assert_eq!(resource_link_name(&rl), sanitize_display_name(&long_name));

    let rl = resource_link("", "file:///tmp/unsafe%0Aname.png");
    let got = resource_link_name(&rl);
    assert_eq!(got, "unsafe_name.png");
    assert!(got.len() <= MAX_SANITIZED_FIELD_BYTES);

    let rl = resource_link("", "https://example.com/private.png");
    assert_eq!(resource_link_name(&rl), "resource");
}

/// Edges of the local sanitizer copy (pkg/chat/display_name.go): trimming,
/// separator/angle/control rewrites, ".." collapse, and UTF-8-safe
/// truncation.
#[test]
fn sanitize_display_name_edges() {
    assert_eq!(sanitize_display_name(""), "");
    assert_eq!(sanitize_display_name("   \t\n "), "");
    assert_eq!(sanitize_display_name("  spaced  "), "spaced");
    // separators and angle brackets → '_'
    assert_eq!(sanitize_display_name("a/b\\c<d>e"), "a_b_c_d_e");
    // control characters → '_' (NUL, 0x1f, 0x7f)
    assert_eq!(sanitize_display_name("a\0b\x1fc\x7fd"), "a_b_c_d");
    // ".." collapse (ReplaceAll loop until absent)
    assert_eq!(sanitize_display_name("a..b"), "a_b");
    assert_eq!(sanitize_display_name(".."), "_");
    assert_eq!(sanitize_display_name("...."), "__");
    assert_eq!(sanitize_display_name("x...y"), "x_.y");
    assert_eq!(sanitize_display_name("../.."), "___");
    // multibyte truncation at a rune boundary: 100×2-byte é + 7 bytes
    // → the first 64 é (128 bytes exactly).
    let long = "é".repeat(100) + "\nforged";
    let got = sanitize_display_name(&long);
    assert_eq!(got, "é".repeat(64));
    assert!(got.len() <= MAX_SANITIZED_FIELD_BYTES);
    // never splits a rune: 127 'a' + é + tail cuts before the é.
    let got = sanitize_display_name(&("a".repeat(127) + "é" + "tail"));
    assert_eq!(got, "a".repeat(127));
    // whitespace is trimmed again after truncation.
    let got = sanitize_display_name(&format!("{} ", "a".repeat(200)));
    assert_eq!(got, "a".repeat(128));
}

/// Edges of the resource-link path resolution beyond the Go tables:
/// literal-percent native paths, NUL, "//" prefixes, host case/port,
/// userinfo (including empty), fragment/query cuts, opaque, empty decoded
/// path, and the parse-error fallback.
#[test]
fn resource_link_path_edges() {
    // native absolute paths keep literal percent signs (no URL decoding)
    assert_eq!(resource_link_path("/tmp/100%.txt").as_deref(), Some("/tmp/100%.txt"));
    assert_eq!(resource_link_path("/tmp/a%20b.txt").as_deref(), Some("/tmp/a%20b.txt"));
    // NUL anywhere rejects (raw check before parsing)
    assert!(resource_link_path("/tmp/a\0b").is_none());
    assert!(resource_link_path("file:///a\0b").is_none());
    // "//" prefix rejects even though it starts with '/'
    assert!(resource_link_path("//server/share").is_none());
    // localhost host accepted; port, case, other hosts, userinfo rejected
    assert_eq!(
        resource_link_path("file://localhost/tmp/x").as_deref(),
        Some("/tmp/x")
    );
    assert!(resource_link_path("file://localhost:8080/tmp/x").is_none());
    assert!(resource_link_path("file://LOCALHOST/tmp/x").is_none());
    assert!(resource_link_path("file://@localhost/tmp/x").is_none());
    // empty host is accepted (OmitHost)
    assert_eq!(resource_link_path("file:///tmp/x").as_deref(), Some("/tmp/x"));
    // fragment cut before parsing; a CTL byte in the fragment is not
    // inspected by Go's Parse either (the CTL check runs on the head).
    assert_eq!(resource_link_path("file:///tmp/x#frag").as_deref(), Some("/tmp/x"));
    assert!(resource_link_path("file:///tmp/x#bad%zz").is_none());
    assert_eq!(resource_link_path("file:///a#\u{1}").as_deref(), Some("/a"));
    // query cut
    assert_eq!(resource_link_path("file:///tmp/x?q=1").as_deref(), Some("/tmp/x"));
    // opaque rejected
    assert!(resource_link_path("file:relative").is_none());
    // empty decoded path is not absolute
    assert!(resource_link_path("file://localhost").is_none());
    // decoded NUL rejected
    assert!(resource_link_path("file:///a%00b").is_none());
    // scheme-less reference without host passes through verbatim
    assert_eq!(
        resource_link_path("relative/dir/file.txt").as_deref(),
        Some("relative/dir/file.txt")
    );
    // parse-error fallback: no colon, not "//" → native relative
    assert_eq!(resource_link_path("100%.txt").as_deref(), Some("100%.txt"));
    // parse-error fallback with a colon → reject
    assert!(resource_link_path("1foo:bar%zz").is_none());
}

/// Edges of [`string_or_default`] (content.go:206).
#[test]
fn string_or_default_edges() {
    assert_eq!(string_or_default(None, "def"), "def");
    assert_eq!(string_or_default(Some("value"), "def"), "value");
    assert_eq!(string_or_default(Some(""), "def"), "");
}

// ---------------------------------------------------------------------------
// buildUserMessage (content.go:20) — the agent_test.go ports
// ---------------------------------------------------------------------------

/// Go agent_test.go:69 `&Agent{sessions: make(map[string]*Session)}` — no
/// connection and zero-value client capabilities, so
/// `supportsClientReadTextFile` is false and every resource link falls
/// back to placeholder text.
struct NoClient;

#[async_trait::async_trait]
impl super::ResourceLinkClient for NoClient {
    fn supports_client_read_text_file(&self) -> bool {
        false
    }
    fn resolve_session_path(&self, _: &str, _: &str) -> Result<String, String> {
        unreachable!("supports_client_read_text_file() is false")
    }
    async fn read_text_file(
        &self,
        _: &ruagent_core::Context,
        _: &str,
        _: &str,
    ) -> Result<String, String> {
        unreachable!("supports_client_read_text_file() is false")
    }
}

/// Go content_test.go:35 `testPNGBase64`: a w×1 RGBA PNG, standard
/// base64. The Go `image/png` encoder and the Rust `image` crate produce
/// different bytes for the same pixels; both are valid PNGs and these
/// tests only consume decodable ones (mime + dimensions), so parity is
/// behavioural, not byte-exact.
fn test_png_base64(w: usize) -> String {
    use base64::Engine;
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(w as u32, 1)
        .write_to(&mut buf, image::ImageOutputFormat::Png)
        .expect("encode png");
    base64::engine::general_purpose::STANDARD.encode(buf.into_inner())
}

/// Go agent_test.go:66
/// `TestBuildUserContent_ResourceLinkFallbackDoesNotExposeAbsoluteURI`.
#[tokio::test]
async fn build_user_content_resource_link_fallback_does_not_expose_absolute_uri() {
    let ctx = ruagent_core::Context::background();
    let uri = "file:///var/folders/40/w2lqxd4564132ydf4v_7s5wh0000gn/T/TemporaryItems/Screenshot%202026-06-15.png";

    let msg = super::build_user_message(
        &ctx,
        "missing-session",
        &[crate::sdk::helpers::resource_link_block("Screenshot 2026-06-15.png", uri)],
        &NoClient,
    )
    .await;
    let content = &msg.message.content;

    assert!(content.contains("Screenshot 2026-06-15.png"));
    assert!(content.contains("content unavailable"));
    assert!(!content.contains(uri));
    assert!(!content.contains("/var/folders"));
}

/// Go agent_test.go:96 `TestBuildUserMessage_ImageContent`. (Go's
/// `require.NotNil(t, msg)` is unrepresentable — the port always returns
/// the message.)
#[tokio::test]
async fn build_user_message_image_content() {
    let ctx = ruagent_core::Context::background();
    let msg = super::build_user_message(
        &ctx,
        "session-id",
        &[
            crate::sdk::helpers::text_block("look at this"),
            crate::sdk::helpers::image_block(test_png_base64(1), "image/png"),
        ],
        &NoClient,
    )
    .await;

    assert_eq!(msg.message.content, "look at this");
    assert_eq!(msg.message.multi_content.len(), 2);
    assert_eq!(
        msg.message.multi_content[0].kind,
        Some(ruagent_core::chat::MessagePartType::Text)
    );
    assert_eq!(msg.message.multi_content[0].text, "look at this");
    assert_eq!(
        msg.message.multi_content[1].kind,
        Some(ruagent_core::chat::MessagePartType::Document)
    );
    let document = msg
        .message
        .multi_content[1]
        .document
        .as_ref()
        .expect("document part");
    assert_eq!(document.mime_type, "image/png");
}

