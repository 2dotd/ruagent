//! 1:1 port of `github.com/temoto/robotstxt@v1.1.2` (`scanner.go`,
//! `parser.go`, `robotstxt.go`), the robots.txt parser docker-agent's fetch
//! toolset uses (`robotstxt.FromBytes` + `RobotsData.TestAgent`).
//!
//! Only the surface docker-agent exercises is ported: [`from_bytes`] and
//! [`RobotsData::test_agent`]. `FromStatusAndBytes`/`FromResponse`/`FromString`
//! are omitted (unused by docker-agent; its `fetchRobots` handles status
//! codes itself).
//!
//! Fidelity notes:
//!
//! - The scanner is byte-faithful: invalid UTF-8 yields one U+FFFD per bad
//!   byte (Go's `utf8.DecodeRune`), counted but never surfaced (`Quiet`
//!   upstream). Line/column tracking is dropped — upstream uses it only for
//!   error messages it never prints.
//! - `FindGroup` iterates a `BTreeMap` instead of Go's randomized map; the
//!   selection is deterministic either way (longest agent-prefix wins, ties
//!   impossible between distinct keys).
//! - Group `Agent` field is never assigned upstream (the parser stores agent
//!   names as map keys only); not ported.

use std::collections::BTreeMap;
use std::time::Duration;

use regex::Regex;

/// Go `tokEOL`: the newline token emitted by the scanner.
const TOK_EOL: &str = "\n";

/// Go `RobotsData`.
#[derive(Debug, Default, Clone)]
pub struct RobotsData {
    groups: BTreeMap<String, Group>,
    allow_all: bool,
    disallow_all: bool,
    /// Go `RobotsData.Host`.
    pub host: String,
    /// Go `RobotsData.Sitemaps`.
    pub sitemaps: Vec<String>,
}

/// Go `Group`.
#[derive(Debug, Default, Clone)]
struct Group {
    rules: Vec<Rule>,
    /// Go `Group.CrawlDelay` (seconds; stored for parse fidelity, unused by
    /// docker-agent).
    #[allow(dead_code)]
    crawl_delay: Duration,
}

/// Go `rule`.
#[derive(Debug, Clone)]
struct Rule {
    path: String,
    allow: bool,
    pattern: Option<Regex>,
}

/// Go `emptyGroup`: no rules, allows everything.
static EMPTY_GROUP: Group = Group {
    rules: Vec::new(),
    crawl_delay: Duration::ZERO,
};

/// Go `ParseError`.
#[derive(Debug)]
pub struct ParseError {
    /// Go `ParseError.Errs` (stringified).
    pub errs: Vec<String>,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = String::from("Parse error(s): \n");
        for e in &self.errs {
            s.push_str(e);
            s.push('\n');
        }
        write!(f, "{s}")
    }
}

impl std::error::Error for ParseError {}

impl RobotsData {
    /// Go `FromBytes`. Empty/whitespace-only bodies allow everything; parse
    /// errors surface as [`ParseError`].
    pub fn from_bytes(body: &[u8]) -> Result<RobotsData, ParseError> {
        // Go: `bytes.TrimSpace(body)` — `str::trim` matches Go's
        // `unicode.IsSpace` (same White_Space property).
        if String::from_utf8_lossy(body).trim().is_empty() {
            return Ok(RobotsData {
                allow_all: true,
                ..Default::default()
            });
        }

        let mut sc = ByteScanner::new();
        sc.feed(body, true);
        let tokens = sc.scan_all();

        // Go: special case worth optimization — comment-only files yield no
        // tokens.
        if tokens.is_empty() {
            return Ok(RobotsData {
                allow_all: true,
                ..Default::default()
            });
        }

        let mut parser = Parser { tokens, pos: 0 };
        let (groups, host, sitemaps, errs) = parser.parse_all();
        if !errs.is_empty() {
            return Err(ParseError { errs });
        }

        Ok(RobotsData {
            groups,
            allow_all: false,
            disallow_all: false,
            host,
            sitemaps,
        })
    }

    /// Go `RobotsData.TestAgent`: whether the agent may fetch `path`.
    pub fn test_agent(&self, path: &str, agent: &str) -> bool {
        if self.allow_all {
            return true;
        }
        if self.disallow_all {
            return false;
        }
        // The user-agent is non-case-sensitive (Google's spec).
        self.find_group(agent).test(path)
    }

    /// Go `RobotsData.FindGroup`: the group with the most specific
    /// user-agent that still prefix-matches, else the empty group (allow).
    ///
    /// Deviation (upstream quirk kept): matching is a raw prefix test on the
    /// lowercased agent name, so an agent "botx" matches a "bot" group.
    fn find_group(&self, agent: &str) -> &Group {
        let agent = agent.to_lowercase();
        let mut prefix_len = 0usize;
        let mut ret: Option<&Group> = None;

        if let Some(g) = self.groups.get("*") {
            // Weakest match possible.
            ret = Some(g);
            prefix_len = 1;
        }
        for (a, g) in &self.groups {
            if a != "*" && agent.starts_with(a.as_str()) {
                let l = a.len();
                if l > prefix_len {
                    prefix_len = l;
                    ret = Some(g);
                }
            }
        }

        ret.unwrap_or(&EMPTY_GROUP)
    }
}

impl Group {
    /// Go `Group.Test`.
    fn test(&self, path: &str) -> bool {
        match self.find_rule(path) {
            Some(r) => r.allow,
            // By default, there are no restrictions for the designated
            // crawlers (Google's spec).
            None => true,
        }
    }

    /// Go `Group.findRule`: the longest-matching rule (wildcard patterns
    /// count as matching their own pattern-string length).
    fn find_rule(&self, path: &str) -> Option<&Rule> {
        let mut prefix_len = 0usize;
        let mut ret: Option<&Rule> = None;

        for r in &self.rules {
            if let Some(pattern) = &r.pattern {
                if pattern.is_match(path) {
                    // Consider this a match equal to the length of the
                    // pattern. The order of precedence for rules with
                    // wildcards is undefined (Google's spec).
                    let l = pattern.as_str().len();
                    if l > prefix_len {
                        prefix_len = l;
                        ret = Some(r);
                    }
                }
            } else if r.path == "/" && prefix_len == 0 {
                // Weakest match possible.
                prefix_len = 1;
                ret = Some(r);
            } else if path.starts_with(r.path.as_str()) {
                let l = r.path.len();
                if l > prefix_len {
                    prefix_len = l;
                    ret = Some(r);
                }
            }
        }
        ret
    }
}

// ---------------------------------------------------------------------------
// scanner (Go scanner.go)
// ---------------------------------------------------------------------------

struct ByteScanner<'a> {
    buf: &'a [u8],
    /// Byte offset into `buf`.
    pos: usize,
    /// Go `ch`: current rune codepoint; `None` is Go's `-1` (EOF).
    ch: Option<char>,
    key_token_found: bool,
    last_chunk: bool,
    /// Go `ErrorCount` (illegal UTF-8; never surfaced upstream).
    #[allow(dead_code)]
    error_count: usize,
}

impl<'a> ByteScanner<'a> {
    /// Go `newByteScanner` (quiet mode: errors are counted, never printed).
    fn new() -> Self {
        Self {
            buf: &[],
            pos: 0,
            ch: None,
            key_token_found: false,
            last_chunk: false,
            error_count: 0,
        }
    }

    /// Go `feed`.
    fn feed(&mut self, input: &'a [u8], end: bool) {
        self.buf = input;
        self.pos = 0;
        self.last_chunk = end;

        // Read first char into look-ahead buffer.
        if !self.next_char() {
            return;
        }

        // Skip UTF-8 byte order mark.
        if self.ch == Some('\u{FEFF}') {
            self.next_char();
        }
    }

    /// Go `scan`: one token, or "" at end of input.
    fn scan(&mut self) -> String {
        // Go guards `lastChunk && Offset > len(buf)`; the offset never
        // exceeds the buffer length, so the guard is unreachable upstream
        // and dropped here.

        self.skip_space();

        let Some(ch) = self.ch else {
            return String::new();
        };

        // EOL: skip subsequent newline chars, emit newline as separate token.
        if is_eol(ch) {
            self.key_token_found = false;
            while let Some(c) = self.ch {
                if is_eol(c) {
                    self.next_char();
                } else {
                    break;
                }
            }
            return TOK_EOL.to_string();
        }

        // Skip comments.
        if ch == '#' {
            self.key_token_found = false;
            self.skip_until_eol();
            if self.ch.is_none() {
                return String::new();
            }
            // emit newline as separate token
            return TOK_EOL.to_string();
        }

        // else we found something
        let mut tok = String::new();
        tok.push(ch);
        self.next_char();
        while let Some(c) = self.ch {
            if is_space(c) || is_eol(c) {
                break;
            }
            // Do not consider ":" to be a token separator if a first key
            // token has already been found on this line (avoid cutting an
            // absolute URL after the "http:").
            if c == ':' && !self.key_token_found {
                self.next_char();
                self.key_token_found = true;
                break;
            }
            tok.push(c);
            self.next_char();
        }
        tok
    }

    /// Go `scanAll`.
    fn scan_all(&mut self) -> Vec<String> {
        let mut results = Vec::with_capacity(64);
        loop {
            let tok = self.scan();
            if tok.is_empty() {
                break;
            }
            results.push(tok);
        }
        results
    }

    /// Go `isSpace`: WhitespaceChars = {' ', '\t', '\v'}.
    fn skip_space(&mut self) {
        while let Some(c) = self.ch {
            if is_space(c) {
                self.next_char();
            } else {
                break;
            }
        }
    }

    /// Go `skipUntilEol`.
    fn skip_until_eol(&mut self) {
        while let Some(c) = self.ch {
            if is_eol(c) {
                break;
            }
            self.next_char();
        }
        // skip subsequent newline chars
        while let Some(c) = self.ch {
            if is_eol(c) {
                self.next_char();
            } else {
                break;
            }
        }
    }

    /// Go `nextChar`: reads the next Unicode char.
    fn next_char(&mut self) -> bool {
        if self.pos >= self.buf.len() {
            self.ch = None;
            return false;
        }
        let (r, w) = decode_rune(&self.buf[self.pos..]);
        if r == 0xFFFD && w == 1 {
            // Go: `s.error(pos, "illegal UTF-8 encoding")` — quiet, counted.
            self.error_count += 1;
        }
        self.pos += w;
        self.ch = char::from_u32(r);
        true
    }
}

/// Go `isEol`.
fn is_eol(c: char) -> bool {
    c == '\n' || c == '\r'
}

/// Go `isSpace` (WhitespaceChars).
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{b}')
}

/// Go `utf8.DecodeRune` semantics: invalid encodings yield
/// `(U+FFFD, 1)` — one replacement char per bad byte.
fn decode_rune(buf: &[u8]) -> (u32, usize) {
    let Some(&b0) = buf.first() else {
        return (0xFFFD, 0);
    };
    if b0 < 0x80 {
        return (b0 as u32, 1);
    }
    let (size, r): (usize, u32) = match b0 {
        0xC2..=0xDF => (2, (b0 & 0x1F) as u32),
        0xE0..=0xEF => (3, (b0 & 0x0F) as u32),
        0xF0..=0xF4 => (4, (b0 & 0x07) as u32),
        // 0x80..=0xC1 (stray continuations / overlong leads) and 0xF5..=0xFF
        _ => return (0xFFFD, 1),
    };
    if buf.len() < size {
        // Truncated sequence: Go returns (RuneError, 1).
        return (0xFFFD, 1);
    }
    let mut r = r;
    for &b in &buf[1..size] {
        if b & 0xC0 != 0x80 {
            return (0xFFFD, 1);
        }
        r = (r << 6) | (b & 0x3F) as u32;
    }
    // Overlong forms, surrogates and > U+10FFFF are all rejected by the
    // range/surrogate checks (the range bounds also exclude every
    // non-shortest form).
    if r < min_for_size(size) || r > 0x10FFFF || (0xD800..=0xDFFF).contains(&r) {
        return (0xFFFD, 1);
    }
    (r, size)
}

/// Minimal codepoint for each encoded length (rejects overlong forms).
fn min_for_size(size: usize) -> u32 {
    match size {
        2 => 0x80,
        3 => 0x800,
        _ => 0x10000,
    }
}

// ---------------------------------------------------------------------------
// parser (Go parser.go)
// ---------------------------------------------------------------------------

/// Go `lineType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineType {
    Ignore,
    Unknown,
    UserAgent,
    Allow,
    Disallow,
    CrawlDelay,
    Sitemap,
    Host,
}

/// Go `lineInfo`.
#[derive(Debug)]
struct LineInfo {
    t: LineType,
    /// Go `lineInfo.k` (string representation of the key; unused downstream).
    #[allow(dead_code)]
    k: String,
    /// Go `lineInfo.vs` (string value).
    vs: String,
    /// Go `lineInfo.vf` (float value).
    vf: f64,
    /// Go `lineInfo.vr` (regexp value).
    vr: Option<Regex>,
}

impl LineInfo {
    fn ignore() -> Self {
        Self {
            t: LineType::Ignore,
            k: String::new(),
            vs: String::new(),
            vf: 0.0,
            vr: None,
        }
    }
}

enum ParseLineOutcome {
    Eof,
    Err(String),
    Line(LineInfo),
}

struct Parser {
    tokens: Vec<String>,
    pos: usize,
}

impl Parser {
    /// Go `parseAll`.
    fn parse_all(&mut self) -> (BTreeMap<String, Group>, String, Vec<String>, Vec<String>) {
        let mut groups: BTreeMap<String, Group> = BTreeMap::new();
        let mut agents: Vec<String> = Vec::new();
        let mut is_empty_group = true;
        let mut host = String::new();
        let mut sitemaps: Vec<String> = Vec::new();
        let mut errs: Vec<String> = Vec::new();

        // Reset internal fields; tokens are assigned at creation time.
        self.pos = 0;

        loop {
            let li = match self.parse_line() {
                ParseLineOutcome::Eof => break,
                ParseLineOutcome::Err(e) => {
                    errs.push(e);
                    continue;
                }
                ParseLineOutcome::Line(li) => li,
            };

            match li.t {
                LineType::UserAgent => {
                    // Two successive user-agent lines are part of the same
                    // group.
                    if !is_empty_group {
                        // End previous group.
                        agents = Vec::new();
                    }
                    if agents.is_empty() {
                        is_empty_group = true;
                    }
                    agents.push(li.vs);
                }
                LineType::Disallow | LineType::Allow => {
                    // Error if no current group.
                    if agents.is_empty() {
                        let word = if li.t == LineType::Allow {
                            "Allow"
                        } else {
                            "Disallow"
                        };
                        errs.push(format!("{word} before User-agent at token #{}.", self.pos));
                    } else {
                        is_empty_group = false;
                        let rule = Rule {
                            path: li.vs.clone(),
                            allow: li.t == LineType::Allow,
                            pattern: li.vr.clone(),
                        };
                        parse_group_map(&mut groups, &agents, |g| g.rules.push(rule.clone()));
                    }
                }
                LineType::Host => host = li.vs,
                LineType::Sitemap => sitemaps.push(li.vs),
                LineType::CrawlDelay => {
                    if agents.is_empty() {
                        errs.push(format!(
                            "Crawl-delay before User-agent at token #{}.",
                            self.pos
                        ));
                    } else {
                        is_empty_group = false;
                        let delay = Duration::from_secs_f64(li.vf);
                        parse_group_map(&mut groups, &agents, |g| g.crawl_delay = delay);
                    }
                }
                LineType::Ignore | LineType::Unknown => {}
            }
        }
        (groups, host, sitemaps, errs)
    }

    /// Go `parseLine`.
    fn parse_line(&mut self) -> ParseLineOutcome {
        let Some(t1) = self.pop_token() else {
            // proper EOF
            return ParseLineOutcome::Eof;
        };
        let Some(t2) = self.peek_token() else {
            // EOF, no value associated with the token, so ignore token.
            return ParseLineOutcome::Eof;
        };

        match t1.to_lowercase().as_str() {
            "\n" => {
                // Don't consume t2 and continue parsing.
                ParseLineOutcome::Line(LineInfo::ignore())
            }
            // Handling of <field> elements with simple errors / typos
            // (eg "useragent" instead of "user-agent") is undefined and may
            // be interpreted as correct directives (Google's spec). The
            // user-agent is non-case-sensitive.
            "user-agent" | "useragent" => {
                let t2 = t2.to_lowercase();
                self.pop_token();
                if !t2.is_empty() {
                    ParseLineOutcome::Line(LineInfo {
                        t: LineType::UserAgent,
                        k: t1,
                        vs: t2,
                        vf: 0.0,
                        vr: None,
                    })
                } else {
                    ParseLineOutcome::Line(LineInfo::ignore())
                }
            }
            // When no path is specified, the directive is ignored (so an
            // empty Disallow CAN be an allow; Google's spec).
            "disallow" => self.return_path_val(LineType::Disallow, t1, t2),
            "allow" => self.return_path_val(LineType::Allow, t1, t2),
            // Host directive to specify main site mirror (Yandex).
            "host" => self.return_string_val(LineType::Host, t1, t2),
            // Non-group field, applies to the host as a whole.
            "sitemap" => self.return_string_val(LineType::Sitemap, t1, t2),
            // Several major crawlers support a Crawl-delay parameter.
            "crawl-delay" | "crawldelay" => {
                self.pop_token();
                match t2.parse::<f64>() {
                    // Deviation: Go's message is `strconv.ParseFloat:
                    // parsing "x": invalid syntax`; reproduced approximately.
                    Err(_) => ParseLineOutcome::Err(format!(
                        "strconv.ParseFloat: parsing {t2:?}: invalid syntax"
                    )),
                    Ok(cd) if cd < 0.0 || cd.is_infinite() || cd.is_nan() => {
                        ParseLineOutcome::Err(format!("Crawl-delay invalid value '{t2}'"))
                    }
                    Ok(cd) => ParseLineOutcome::Line(LineInfo {
                        t: LineType::CrawlDelay,
                        k: t1,
                        vs: String::new(),
                        vf: cd,
                        vr: None,
                    }),
                }
            }
            _ => {
                // Consume t2 token.
                self.pop_token();
                ParseLineOutcome::Line(LineInfo {
                    t: LineType::Unknown,
                    k: t1,
                    vs: String::new(),
                    vf: 0.0,
                    vr: None,
                })
            }
        }
    }

    /// Go `parseLine`'s `returnStringVal` closure.
    fn return_string_val(&mut self, t: LineType, k: String, t2: String) -> ParseLineOutcome {
        self.pop_token();
        if !t2.is_empty() {
            ParseLineOutcome::Line(LineInfo {
                t,
                k,
                vs: t2,
                vf: 0.0,
                vr: None,
            })
        } else {
            ParseLineOutcome::Line(LineInfo::ignore())
        }
    }

    /// Go `parseLine`'s `returnPathVal` closure: normalize the path (add
    /// leading "/" if missing, remove trailing "*"), compile wildcards
    /// (`*`, `$`) into a regexp.
    fn return_path_val(&mut self, t: LineType, k: String, t2: String) -> ParseLineOutcome {
        self.pop_token();
        if t2.is_empty() {
            return ParseLineOutcome::Line(LineInfo::ignore());
        }
        let mut t2 = t2;
        if !t2.starts_with('*') && !t2.starts_with('/') {
            t2 = format!("/{t2}");
        }
        let t2 = t2.trim_end_matches('*');
        // From google's spec: `*` designates 0 or more instances of any
        // valid character, `$` designates the end of the URL.
        if t2.contains('*') || t2.contains('$') {
            // Must compile a regexp, this is a pattern. Escape first.
            let quoted = quote_meta(t2);
            let replaced = quoted.replace("\\*", ".*").replace("\\$", "$");
            match Regex::new(&replaced) {
                Ok(r) => ParseLineOutcome::Line(LineInfo {
                    t,
                    k,
                    vs: String::new(),
                    vf: 0.0,
                    vr: Some(r),
                }),
                Err(e) => ParseLineOutcome::Err(format!("error parsing regexp: {e}")),
            }
        } else {
            // Simple string path.
            ParseLineOutcome::Line(LineInfo {
                t,
                k,
                vs: t2.to_string(),
                vf: 0.0,
                vr: None,
            })
        }
    }

    fn pop_token(&mut self) -> Option<String> {
        let tok = self.peek_token()?;
        self.pos += 1;
        Some(tok)
    }

    fn peek_token(&self) -> Option<String> {
        self.tokens.get(self.pos).cloned()
    }
}

/// Go `parseGroupMap`: apply `f` to the group of every listed agent,
/// creating groups as needed.
fn parse_group_map(
    groups: &mut BTreeMap<String, Group>,
    agents: &[String],
    f: impl Fn(&mut Group),
) {
    for a in agents {
        let g = groups.entry(a.clone()).or_default();
        f(g);
    }
}

/// Go `regexp.QuoteMeta`: escape the special bytes `` \.+*?()|[]{}^$ ``.
fn quote_meta(s: &str) -> String {
    const SPECIAL: &[u8] = br"\.+*?()|[]{}^$";
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() && SPECIAL.contains(&(c as u8)) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_comment_only_allow_all() {
        assert!(RobotsData::from_bytes(b"")
            .unwrap()
            .test_agent("/", "anybot"));
        assert!(RobotsData::from_bytes(b"   \n\r\n ")
            .unwrap()
            .test_agent("/", "anybot"));
        assert!(RobotsData::from_bytes(b"# only a comment\n")
            .unwrap()
            .test_agent("/x", "anybot"));
    }

    #[test]
    fn disallow_blocks_prefix() {
        let r = RobotsData::from_bytes(b"User-agent: *\nDisallow: /private\n").unwrap();
        assert!(!r.test_agent("/private", "somebot"));
        assert!(!r.test_agent("/private/secret", "somebot"));
        assert!(r.test_agent("/public", "somebot"));
        assert!(r.test_agent("", "somebot"));
    }

    #[test]
    fn disallow_before_user_agent_is_parse_error() {
        let e = RobotsData::from_bytes(b"Disallow: /x\n").unwrap_err();
        assert_eq!(e.errs.len(), 1);
        assert!(e.errs[0].starts_with("Disallow before User-agent at token #"));
        assert!(e.to_string().starts_with("Parse error(s): \n"));
    }

    #[test]
    fn agent_group_specificity_and_case() {
        let r = RobotsData::from_bytes(
            b"User-agent: bot\nDisallow: /a\n\nUser-agent: *\nDisallow: /b\n",
        )
        .unwrap();
        // "bot" group is more specific than "*"
        assert!(!r.test_agent("/a", "Bot"));
        assert!(r.test_agent("/b", "Bot"));
        // other agents fall to "*"
        assert!(!r.test_agent("/b", "other"));
        assert!(r.test_agent("/a", "other"));
    }

    #[test]
    fn wildcard_patterns() {
        let r = RobotsData::from_bytes(b"User-agent: *\nDisallow: /*pdf$\n").unwrap();
        assert!(!r.test_agent("/x/file.pdf", "bot"));
        // Case differs; the compiled pattern is case-sensitive.
        assert!(r.test_agent("/x/file.PDF", "bot"));
        assert!(r.test_agent("/x/file.pdfx", "bot"));
        let r2 = RobotsData::from_bytes(b"User-agent: *\nDisallow: /*foo\n").unwrap();
        assert!(!r2.test_agent("/axfoo", "bot"));
        assert!(!r2.test_agent("/foo", "bot"));
        assert!(r2.test_agent("/bar", "bot"));
    }

    #[test]
    fn allow_trumps_longer_disallow() {
        // Longest match wins (Google's spec).
        let r =
            RobotsData::from_bytes(b"User-agent: *\nDisallow: /private\nAllow: /private/public\n")
                .unwrap();
        assert!(!r.test_agent("/private/x", "bot"));
        assert!(r.test_agent("/private/public/x", "bot"));
    }

    #[test]
    fn root_disallow_weakest_match() {
        let r = RobotsData::from_bytes(b"User-agent: *\nDisallow: /\nAllow: /\n").unwrap();
        // Both "/": first wins at prefixLen 1; Allow comes second but the
        // `r.path == "/" && prefixLen == 0` branch no longer fires, and
        // HasPrefix len 1 is not > 1, so the Disallow stays.
        assert!(!r.test_agent("/anything", "bot"));
    }

    #[test]
    fn colon_in_value_not_split_after_key() {
        // "http://x" inside a sitemap value must survive the ":" split.
        let r =
            RobotsData::from_bytes(b"User-agent: *\nSitemap: http://example.com/s.xml\n").unwrap();
        assert_eq!(r.sitemaps, vec!["http://example.com/s.xml".to_string()]);
        assert!(r.test_agent("/x", "bot"));
    }

    #[test]
    fn comments_and_blank_lines_ignored() {
        let r =
            RobotsData::from_bytes(b"# comment\n\nUser-agent: bot\nDisallow: /x # trailing\n\n")
                .unwrap();
        assert!(!r.test_agent("/x", "bot"));
    }

    #[test]
    fn useragent_typo_accepted() {
        let r = RobotsData::from_bytes(b"useragent: bot\ndisallow: /x\n").unwrap();
        assert!(!r.test_agent("/x", "bot"));
    }

    #[test]
    fn two_user_agents_same_group() {
        let r = RobotsData::from_bytes(b"User-agent: a\nUser-agent: b\nDisallow: /x\n").unwrap();
        assert!(!r.test_agent("/x", "a"));
        assert!(!r.test_agent("/x", "b"));
    }

    #[test]
    fn crawl_delay_parse() {
        let r = RobotsData::from_bytes(b"User-agent: *\nCrawl-delay: 5.5\n").unwrap();
        assert_eq!(
            r.groups.get("*").unwrap().crawl_delay,
            Duration::from_secs_f64(5.5)
        );
        assert!(RobotsData::from_bytes(b"User-agent: *\nCrawl-delay: -1\n").is_err());
        assert!(RobotsData::from_bytes(b"User-agent: *\nCrawl-delay: abc\n").is_err());
    }

    #[test]
    fn decode_rune_matches_go_utf8() {
        // valid
        assert_eq!(decode_rune(b"a"), (b'a' as u32, 1));
        assert_eq!(decode_rune("\u{a0}".as_bytes()), (0xA0, 2));
        assert_eq!(decode_rune("\u{20AC}".as_bytes()), (0x20AC, 3));
        assert_eq!(decode_rune("\u{1F600}".as_bytes()), (0x1F600, 4));
        // invalid leads and continuations
        assert_eq!(decode_rune(&[0x80]), (0xFFFD, 1));
        assert_eq!(decode_rune(&[0xC0, 0x80]), (0xFFFD, 1));
        assert_eq!(decode_rune(&[0xC1, 0xBF]), (0xFFFD, 1));
        assert_eq!(decode_rune(&[0xF5]), (0xFFFD, 1));
        // truncated
        assert_eq!(decode_rune(&[0xE2, 0x82]), (0xFFFD, 1));
        // surrogate + too large
        assert_eq!(decode_rune(&[0xED, 0xA0, 0x80]), (0xFFFD, 1));
        assert_eq!(decode_rune(&[0xF4, 0x90, 0x80, 0x80]), (0xFFFD, 1));
        // valid U+FFFD is 3 bytes and NOT an error indicator
        assert_eq!(decode_rune("\u{FFFD}".as_bytes()), (0xFFFD, 3));
    }

    #[test]
    fn quote_meta_escapes_go_special_set() {
        assert_eq!(
            quote_meta(r"a.b*c?d(e)f|g[h]i{j}k^l$m\n"),
            r"a\.b\*c\?d\(e\)f\|g\[h\]i\{j\}k\^l\$m\\n"
        );
        assert_eq!(quote_meta("plain"), "plain");
    }
}
