//! 1:1 port of `k3a/html2text@v1.5.2` (`html2text.go` + `entity.go`), the
//! TEXT converter docker-agent's fetch toolset uses
//! (`formatHandlers["text"].convertFromHTML = html2text.HTML2Text`).
//!
//! The upstream is a streaming state machine over the raw HTML bytes (no
//! DOM): tags toggle `shouldOutput`, a stack of "bad" tag names
//! (`head`/`script`/`style`/`a`) suppresses text, HTML comments are skipped
//! wholesale, and block-ish tags (`p`, headings, `br`, list ends) emit line
//! breaks guarded by `canPrintNewline`.
//!
//! Fidelity notes:
//!
//! - Default output uses CRLF line breaks (Go `WIN_LBR`), matching
//!   `HTML2Text(body)` as docker-agent calls it.
//! - Go's `unicode.IsSpace`/`IsControl` map exactly onto Rust's
//!   `char::is_whitespace`/`char::is_control`; `unicode.Cf` is reproduced
//!   from the Go 1.26 range tables.
//! - Go's `url.Parse` in `isBadHref` is more permissive than any strict
//!   parser; since `parseAndSanitizeHref` already stripped control chars,
//!   only invalid `%` escapes and the scheme check are observable, and both
//!   are reimplemented directly (see [`is_bad_href`]).

use std::sync::OnceLock;

use regex::Regex;

use crate::builtin::fetch::entities;

/// Go `WIN_LBR`.
pub const WIN_LBR: &str = "\r\n";
/// Go `UNIX_LBR`.
pub const UNIX_LBR: &str = "\n";
/// Go `defaultAllowedSchemes`.
pub const DEFAULT_ALLOWED_SCHEMES: &[&str] = &["http", "https", "mailto", "tel", "sms"];

/// Go `options` (functional options collapsed to a struct; docker-agent only
/// ever uses the defaults, but the shapes are kept for port fidelity).
#[derive(Clone, Debug)]
pub struct Options {
    /// Go `lbr`: line-break string.
    pub lbr: &'static str,
    /// Go `linksInnerText`.
    pub links_inner_text: bool,
    /// Go `listPrefix`.
    pub list_prefix: String,
    /// Go `keepSpaces`.
    pub keep_spaces: bool,
    /// Go `allowedSchemes` (nil = [`DEFAULT_ALLOWED_SCHEMES`]).
    pub allowed_schemes: Option<Vec<String>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            lbr: WIN_LBR,
            links_inner_text: false,
            list_prefix: String::new(),
            keep_spaces: false,
            allowed_schemes: None,
        }
    }
}

/// Go `HTML2Text`: convert with the package defaults (CRLF breaks).
pub fn html2text(html: &str) -> String {
    html2text_with_options(html, &Options::default())
}

/// Go `HTML2TextWithOptions`.
pub fn html2text_with_options(html: &str, opts: &Options) -> String {
    let in_len = html.len();
    let mut tag_start = 0usize;
    // Go `badTagStack`: stack of open tag names for <head>, <script>, <style>, <a>
    let mut bad_tag_stack: Vec<String> = Vec::new();
    let mut should_output = true;
    // Go `hrefs`: stack of sanitized <a> hrefs (HTML entities decoded)
    let mut hrefs: Vec<String> = Vec::new();
    // Go `tagQuoteChar`: 0 = no quote, '"' or '\'' inside a quoted attr value
    let mut tag_quote_char = 0u32;
    // Go `canPrintNewline`
    let mut can_print_newline = false;
    // Go `skipUntil`: byte index until which to skip content (HTML comments)
    let mut skip_until: i64 = -1;

    let mut out = String::with_capacity(html.len());

    for (i, r) in html.char_indices() {
        if skip_until >= 0 && (i as i64) < skip_until {
            continue;
        }
        skip_until = -1;

        if in_len > 0 && i + 1 == in_len {
            // prevent new line at the end of the document
            can_print_newline = false;
        }

        if is_ignored_char(r) {
            continue;
        }

        // new lines and spaces adding a single space if not there yet
        if is_collapsible_whitespace(r) && should_output && bad_tag_stack.is_empty() {
            if !is_space(r) || !opts.keep_spaces {
                write_space(&mut out);
                continue;
            }
        } else if r == '&' && should_output && bad_tag_stack.is_empty() {
            // possible html entity
            if let Some(m) = entity_re().captures(&html[i + 1..]) {
                if let Some(ent) = parse_html_entity(&m[1]) {
                    for er in ent.chars() {
                        if is_ignored_char(er) {
                            // skip
                        } else if is_collapsible_whitespace(er) {
                            write_space(&mut out);
                        } else {
                            out.push(er);
                        }
                    }
                    skip_until = (i + m.get(0).map_or(0, |m| m.len()) + 1) as i64;
                    continue;
                }
            }
            // Not a recognized entity: fall through and emit the '&' literally.
        } else if r == '"' {
            // double-quote in attribute
            if !should_output {
                tag_quote_char = match tag_quote_char {
                    0x22 => 0,
                    0 => 0x22,
                    q => q,
                };
            }
        } else if r == '\'' {
            // single-quote in attribute
            if !should_output {
                tag_quote_char = match tag_quote_char {
                    0x27 => 0,
                    0 => 0x27,
                    q => q,
                };
            }
        } else if r == '<' && (!should_output || starts_markup(html, i)) {
            // start of a tag
            if tag_quote_char != 0 {
                continue; // inside attribute quotes, not a real tag start
            }
            // Check for HTML comments <!-- ... -->
            if i + 3 < in_len && &html[i..i + 4] == "<!--" {
                match html[i + 4..].find("-->") {
                    Some(close_idx) => {
                        // Skip over the entire comment including -->
                        skip_until = (i + 4 + close_idx + 3) as i64;
                    }
                    None => {
                        // No closing --> found; skip rest of input
                        skip_until = in_len as i64;
                    }
                }
                continue;
            }
            tag_start = i + 1;
            should_output = false;
            continue;
        } else if r == '>' && !should_output {
            // end of a tag
            if tag_quote_char != 0 {
                continue; // inside attribute quotes, not a real tag end
            }
            should_output = true;
            let tag = &html[tag_start..i];
            let tag_lowercase = tag.to_lowercase();
            let tag_name_lowercase = parse_tag_name(&tag_lowercase);

            if tag_name_lowercase == "/ul" || tag_name_lowercase == "/ol" {
                out.push_str(opts.lbr);
            } else if tag_name_lowercase == "li" || tag_name_lowercase == "li/" {
                if !opts.list_prefix.is_empty() {
                    out.push_str(opts.lbr);
                    out.push_str(&opts.list_prefix);
                } else {
                    out.push_str(opts.lbr);
                }
            } else if headers_re().is_match(tag_name_lowercase) {
                if can_print_newline {
                    out.push_str(opts.lbr);
                    out.push_str(opts.lbr);
                }
                can_print_newline = false;
            } else if tag_name_lowercase == "br" || tag_name_lowercase == "br/" {
                // new line
                out.push_str(opts.lbr);
            } else if tag_name_lowercase == "p" || tag_name_lowercase == "/p" {
                if can_print_newline {
                    out.push_str(opts.lbr);
                    out.push_str(opts.lbr);
                }
                can_print_newline = false;
            } else if tag_name_lowercase == "/a" {
                // end of link
                // links can be empty can happen if isBadHref matches the link
                if !opts.links_inner_text {
                    // end of unwanted block - only pop if <a> is on top
                    if bad_tag_stack.last().is_some_and(|t| t == "a") {
                        bad_tag_stack.pop();
                    }
                }

                if let Some(last) = hrefs.pop() {
                    if !last.is_empty() && bad_tag_stack.is_empty() {
                        if opts.links_inner_text {
                            out.push_str(" <");
                            out.push_str(&last);
                            out.push('>');
                        } else {
                            out.push_str(&last);
                        }
                    }
                }
            } else if tag_name_lowercase == "a" {
                // start of link
                if !opts.links_inner_text {
                    // unwanted block
                    bad_tag_stack.push("a".to_string());
                }

                // parse link href
                match href_attr_re().captures(tag) {
                    Some(m) => {
                        let link = m
                            .get(2)
                            .or_else(|| m.get(3))
                            .or_else(|| m.get(4))
                            .map_or("", |g| g.as_str());
                        let link = parse_and_sanitize_href(link);

                        if !is_bad_href(&link, opts.allowed_schemes.as_deref()) {
                            hrefs.push(link);
                        } else {
                            hrefs.push(String::new()); // maintain stack alignment
                        }
                    }
                    None => hrefs.push(String::new()), // maintain stack alignment
                }
            } else if bad_tagnames_re().is_match(tag_name_lowercase) {
                // unwanted block
                bad_tag_stack.push(tag_name_lowercase.to_string());
            } else if let Some(opening) = tag_name_lowercase.strip_prefix('/') {
                if bad_tagnames_re().is_match(opening) {
                    // end of unwanted block - only pop if matching tag is on top
                    if bad_tag_stack.last().is_some_and(|t| t == opening) {
                        bad_tag_stack.pop();
                    }
                }
            }
            continue;
        }

        if should_output && bad_tag_stack.is_empty() {
            can_print_newline = true;
            out.push(r);
        }
    }

    out
}

// ---------------------------------------------------------------------------
// regexes (OnceLock; compiled once per process)
// ---------------------------------------------------------------------------

fn entity_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Go: `(?i)^(#(?:x[a-f0-9]+|[0-9]+)|[a-zA-Z]{1,32});?`
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(#(?:x[a-f0-9]+|[0-9]+)|[a-zA-Z]{1,32});?").expect("valid regex")
    })
}

fn numeric_entity_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Go: `(?i)^#(x?[a-f0-9]+)`
    RE.get_or_init(|| Regex::new(r"(?i)^#(x?[a-f0-9]+)").expect("valid regex"))
}

fn headers_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Go: `^(\/)?h[1-6]$`
    RE.get_or_init(|| Regex::new(r"^(/)?h[1-6]$").expect("valid regex"))
}

fn bad_tagnames_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Go: `^(head|script|style)$`
    RE.get_or_init(|| Regex::new(r"^(head|script|style)$").expect("valid regex"))
}

fn href_attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Go: `(?i)[ \t\n\r\f]href\s*=\s*('([^']*?)'|"([^"]*?)"|([^\s"'`=<>]+))`
    // Go's `\s` is the ASCII set [\t\n\f\r ], spelled out here because Rust's
    // `\s` is Unicode-aware.
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)[ \t\n\r\f]href[ \t\n\r\f]*=[ \t\n\r\f]*('([^']*?)'|"([^"]*?)"|([^ \t\n\r\f "'`=<>]+))"#,
        )
        .expect("valid regex")
    })
}

// ---------------------------------------------------------------------------
// Go helpers
// ---------------------------------------------------------------------------

/// Go `parseHTMLEntity`: named table first, then numeric (`&#NN;`/`&#xNN;`).
/// `Some("")` means "valid entity, empty value" (Go's `("", true)`).
fn parse_html_entity(ent_name: &str) -> Option<String> {
    if let Some(c) = entities::lookup(ent_name) {
        return Some(c.to_string());
    }

    if let Some(m) = numeric_entity_re().captures(ent_name) {
        let digits = &m[1];
        let mut base = 10;
        let mut digits = digits;
        if let Some(first) = digits.chars().next() {
            if first == 'x' || first == 'X' {
                base = 16;
                digits = &digits[1..];
            }
        }

        if let Ok(n) = i64::from_str_radix(digits, base) {
            // ignore null char, legacy override, out of range or lone surrogates
            if n == 0
                || (0x80..=0x9F).contains(&n)
                || n > 0x10FFFF
                || (0xD800..=0xDFFF).contains(&n)
            {
                return Some(String::new());
            }
            if let Some(c) = char::from_u32(n as u32) {
                return Some(c.to_string());
            }
        }
    }

    None
}

/// Go `startsMarkup`: whether the '<' at `html[i]` begins markup.
fn starts_markup(html: &str, i: usize) -> bool {
    let bytes = html.as_bytes();
    if i + 1 >= bytes.len() {
        return false;
    }
    let c = bytes[i + 1];
    c == b'/' || c == b'!' || c == b'?' || (c | 0x20 >= b'a' && c | 0x20 <= b'z')
}

/// Go `parseTagName`.
fn parse_tag_name(s: &str) -> &str {
    for (i, r) in s.char_indices() {
        if matches!(r, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            return &s[..i];
        }
        if i > 0 && r == '/' {
            // tags like <br/>
            return &s[..i];
        }
    }
    s
}

/// Go `htmlEntitiesToText` (public wrapper: `HTMLEntitiesToText`).
pub fn html_entities_to_text(html_ents_text: &str) -> String {
    html_entities_to_text_ctx(html_ents_text, false)
}

fn html_entities_to_text_ctx(html_ents_text: &str, href_context: bool) -> String {
    let mut out = String::new();
    let mut ent_skip: isize = 0;

    for (i, r) in html_ents_text.char_indices() {
        if ent_skip > 0 {
            ent_skip -= r.len_utf8() as isize;
            continue;
        }

        if r == '&' {
            // possible html entity
            if let Some(m) = entity_re().captures(&html_ents_text[i + 1..]) {
                if let Some(ent) = parse_html_entity(&m[1]) {
                    for er in ent.chars() {
                        if !href_context && is_collapsible_whitespace(er) {
                            write_space(&mut out);
                        } else {
                            out.push(er);
                        }
                    }
                    ent_skip = m.get(0).map_or(0, |m| m.len()) as isize;
                    continue;
                }
            }
        }

        if !href_context && is_collapsible_whitespace(r) {
            write_space(&mut out);
        } else {
            out.push(r);
        }
    }

    out
}

/// Go `writeSpace`.
fn write_space(out: &mut String) {
    if out.as_bytes().last() != Some(&b' ') {
        out.push(' ');
    }
}

/// Go `isIgnoredChar`: control characters (except HTML whitespace) and the
/// Unicode soft hyphen.
fn is_ignored_char(r: char) -> bool {
    if is_html_whitespace(r) {
        return false;
    }
    r.is_control() || r == '\u{ad}'
}

/// Go `isSpace`: runes treated as space characters.
fn is_space(r: char) -> bool {
    r == ' ' || ('\u{2008}'..='\u{200B}').contains(&r)
}

/// Go `isHTMLWhitespace`.
fn is_html_whitespace(r: char) -> bool {
    matches!(r, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

/// Go `isCollapsibleWhitespace`.
fn is_collapsible_whitespace(r: char) -> bool {
    is_html_whitespace(r) || r == '\u{2028}' || r == '\u{2029}'
}

/// Go `isZeroWidth`: zero-width spaces and invisible format characters.
fn is_zero_width(r: char) -> bool {
    matches!(
        r,
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'
    ) || is_cf(r)
}

/// Go `unicode.Is(unicode.Cf, r)` — Go 1.26 range tables.
fn is_cf(r: char) -> bool {
    let c = r as u32;
    c == 0x00AD
        || (0x0600..=0x0605).contains(&c)
        || c == 0x061C
        || c == 0x06DD
        || c == 0x070F
        || (0x0890..=0x0891).contains(&c)
        || c == 0x08E2
        || c == 0x180E
        || (0x200B..=0x200F).contains(&c)
        || (0x202A..=0x202E).contains(&c)
        || (0x2060..=0x2064).contains(&c)
        || (0x2066..=0x206F).contains(&c)
        || c == 0xFEFF
        || (0xFFF9..=0xFFFB).contains(&c)
        || (0x110BD..=0x110CD).contains(&c)
        || (0x13430..=0x1343F).contains(&c)
        || (0x1BCA0..=0x1BCA3).contains(&c)
        || (0x1D173..=0x1D17A).contains(&c)
        || c == 0xE0001
        || (0xE0020..=0xE007F).contains(&c)
}

/// Go `parseAndSanitizeHref`.
fn parse_and_sanitize_href(link: &str) -> String {
    let decoded = html_entities_to_text_ctx(link, true);
    decoded
        .trim()
        .chars()
        .filter_map(|r| match r {
            ' ' => Some(r),
            '\\' => Some('/'),
            _ if r.is_whitespace() || is_ignored_char(r) || is_zero_width(r) => None,
            _ => Some(r),
        })
        .collect()
}

/// Go `isBadHref`: whether a link href is a valid and allowed URL.
///
/// Deviation: Go runs `url.Parse` (permissive, rejects control chars and
/// malformed `%` escapes); control chars were already stripped by
/// [`parse_and_sanitize_href`], so the observable behavior reduces to the
/// escape check plus scheme comparison, reimplemented here (a host containing
/// a literal space would be rejected by Go's parser but accepted here; no
/// docker-agent test exercises that).
fn is_bad_href(link: &str, allowed_schemes: Option<&[String]>) -> bool {
    // Go url.Parse: "invalid URL escape"
    let bytes = link.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let ok = i + 2 < bytes.len()
                && bytes[i + 1].is_ascii_hexdigit()
                && bytes[i + 2].is_ascii_hexdigit();
            if !ok {
                return true;
            }
            i += 3;
            continue;
        }
        i += 1;
    }

    // Scheme per RFC 3986 / Go `getScheme`: ALPHA *( ALPHA / DIGIT / "+" /
    // "-" / "." ) ":"; a ':' after '/' '?' '#' means "no scheme".
    let mut scheme_end = None;
    for (idx, c) in link.char_indices() {
        match c {
            ':' => {
                scheme_end = Some(idx);
                break;
            }
            '/' | '?' | '#' => break,
            _ => {}
        }
    }
    let Some(colon) = scheme_end else {
        // No scheme: relative reference — allowed.
        return false;
    };
    let scheme = &link[..colon];
    let mut chars = scheme.chars();
    let valid = matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.');
    if !valid {
        // Not a syntactic scheme (Go would parse this as a path or fail);
        // treat like Go's empty-scheme case: allowed.
        return false;
    }

    let allowed = |sch: &str| scheme.eq_ignore_ascii_case(sch.trim_end_matches(':'));
    let matches = match allowed_schemes {
        Some(schemes) => schemes.iter().any(|s| allowed(s)),
        None => DEFAULT_ALLOWED_SCHEMES.iter().any(|s| allowed(s)),
    };
    !matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tag_name_cuts_at_space_and_slash() {
        assert_eq!(parse_tag_name("a href=x"), "a");
        assert_eq!(parse_tag_name("br/"), "br");
        assert_eq!(parse_tag_name("/p"), "/p");
        assert_eq!(parse_tag_name("div"), "div");
    }

    #[test]
    fn entity_parsing() {
        assert_eq!(parse_html_entity("amp"), Some("&".to_string()));
        assert_eq!(parse_html_entity("AMP"), Some("&".to_string()));
        assert_eq!(parse_html_entity("nbsp"), Some('\u{a0}'.to_string()));
        assert_eq!(parse_html_entity("#65"), Some("A".to_string()));
        assert_eq!(parse_html_entity("#x41"), Some("A".to_string()));
        assert_eq!(parse_html_entity("#X41"), Some("A".to_string()));
        // null, legacy overrides, surrogates, out-of-range: valid but empty
        assert_eq!(parse_html_entity("#0"), Some(String::new()));
        assert_eq!(parse_html_entity("#x80"), Some(String::new()));
        assert_eq!(parse_html_entity("#xD800"), Some(String::new()));
        assert_eq!(parse_html_entity("#1114112"), Some(String::new()));
        // U+10FFFF is the max valid codepoint
        assert_eq!(
            parse_html_entity("#1114111"),
            Some('\u{10FFFF}'.to_string())
        );
        // overflow and unknown: not entities
        assert_eq!(parse_html_entity("#99999999999999999999"), None);
        assert_eq!(parse_html_entity("nosuch"), None);
    }

    #[test]
    fn simple_text_passes_through() {
        assert_eq!(html2text("hello"), "hello");
    }

    #[test]
    fn script_and_style_suppressed() {
        assert_eq!(html2text("a<script>x()</script>b"), "ab");
        assert_eq!(html2text("<style>p{}</style>c"), "c");
    }

    #[test]
    fn paragraph_breaks() {
        assert_eq!(html2text("<p>one</p><p>two</p>"), "one\r\n\r\ntwo");
    }

    #[test]
    fn anchors_emit_href_only() {
        // Link inner text is suppressed (k3a treats <a> as a bad tag); only
        // the sanitized href is emitted at </a>.
        assert_eq!(
            html2text(r#"<a href="http://example.com/">link</a>"#),
            "http://example.com/"
        );
        // No trailing CRLF: the final `>` suppresses canPrintNewline.
        assert_eq!(
            html2text(r#"<p>see <a href="https://example.com/p?x=1&amp;y=2">this</a> ok</p>"#),
            "see https://example.com/p?x=1&y=2 ok"
        );
    }

    #[test]
    fn javascript_href_dropped() {
        assert_eq!(html2text(r#"<a href="javascript:alert(1)">x</a>"#), "");
    }
}
