//! Port of `pkg/skills/github.go`: GitHub source URL parsing.
//!
//! Recognizes `https://github.com/owner/repo[/tree/ref/directory]` sources —
//! optionally carrying `ref`/`path` query parameters — and parses them into
//! a [`GitHubSource`]. Only this parsing slice lands here; the resolution,
//! download, archive, and load functions (the rest of `github.go` and
//! `github_archive.go`) arrive with later slices.
//!
//! Deviations from Go:
//! - Go's `(githubSource, bool, error)` triple becomes
//!   `Result<Option<GitHubSource>, InvalidGitHubSource>`: `Ok(None)` is
//!   Go's "not a GitHub source" (`false, nil`); `Err` is Go's "recognized
//!   but invalid" (`true, err`).
//! - The url crate normalizes the URL while parsing and hides default ports
//!   (`port()` is `None` for `https://host:443`), so the userinfo and
//!   explicit-port checks (Go's `u.User`/`u.Port()`) read the raw input
//!   string instead.
//! - Go's `url.PathUnescape`/`url.QueryUnescape` return raw bytes without
//!   UTF-8 validation; the port's decoders reject invalid UTF-8 (strictly
//!   safer; no Go test covers it).
//! - The url crate normalizes the path while parsing (dot segments,
//!   percent-encoding); Go's `url.Parse` keeps the raw path. No Go test
//!   exercises a dot-segment path.

use std::fmt;

use url::Url;

use crate::skills::remote::is_valid_skill_name;

/// Go `githubSource` (github.go:29-33).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitHubSource {
    pub repository: String,
    pub r#ref: String,
    pub directory: String,
}

/// Go's `invalid()` error (github.go:47-49): a URL recognized as a GitHub
/// source that fails validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidGitHubSource;

impl fmt::Display for InvalidGitHubSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "expected https://github.com/owner/repo[/tree/ref/directory], \
             optionally with ref and path query parameters",
        )
    }
}

impl std::error::Error for InvalidGitHubSource {}

/// Go `parseGitHubSource` (github.go:42-104).
///
/// GitHub tree URLs use one escaped segment for the ref; query parameters
/// also support branches containing slashes without confusing them with
/// directories.
pub fn parse_github_source(source: &str) -> Result<Option<GitHubSource>, InvalidGitHubSource> {
    // Go: u, err := url.Parse(source); a parse failure or a host that is not
    // github.com (case-insensitive) means "not a GitHub source", not an
    // error.
    let url = match Url::parse(source) {
        Ok(url) => url,
        Err(_) => return Ok(None),
    };
    if !url
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
    {
        return Ok(None);
    }

    // Go: invalid() closure (github.go:47-49).
    let invalid =
        || -> Result<Option<GitHubSource>, InvalidGitHubSource> { Err(InvalidGitHubSource) };

    // Go: u.Scheme != "https" || u.User != nil || u.Port() != "" ||
    // u.Fragment != "". The url crate normalizes the stored URL and hides
    // default ports ("https://host:443" parses identically to
    // "https://host"), so the userinfo and explicit-port checks read the raw
    // input: the authority runs from "://" to the first '/', '?' or '#'; a
    // '@' there is userinfo (Go's u.User != nil), and a ':' after the last
    // '@' is an explicit port — the host is already known to be github.com
    // (ASCII, no colon), so host[:port] is everything after that '@'.
    let authority = match source.split_once("://") {
        Some((_, rest)) => {
            // Special schemes carry the "//" authority marker.
            let rest = rest.strip_prefix("//").unwrap_or(rest);
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            &rest[..end]
        }
        None => "",
    };
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host_port)| host_port);
    if url.scheme() != "https"
        || authority.contains('@')
        || host_port.contains(':')
        || url.fragment().is_some_and(|fragment| !fragment.is_empty())
    {
        return invalid();
    }

    // Go: strings.Split(strings.Trim(u.EscapedPath(), "/"), "/")
    let escaped_segments: Vec<&str> = url.path().trim_matches('/').split('/').collect();
    if escaped_segments.len() < 2 {
        return invalid();
    }
    let mut segments = Vec::with_capacity(escaped_segments.len());
    for escaped in escaped_segments {
        // Go: url.PathUnescape per segment; a bad escape → invalid.
        match path_unescape(escaped) {
            Some(segment) => segments.push(segment),
            None => return invalid(),
        }
    }
    // Go: segments[1] = strings.TrimSuffix(segments[1], ".git")
    if segments[1].ends_with(".git") {
        let without_git = segments[1].len() - ".git".len();
        segments[1].truncate(without_git);
    }
    // Go: the repository owner and name must be valid skill names.
    if !is_valid_skill_name(&segments[0]) || !is_valid_skill_name(&segments[1]) {
        return invalid();
    }
    // Go: strings.ToLower(strings.Join(segments[:2], "/"))
    let mut result = GitHubSource {
        repository: segments[..2].join("/").to_lowercase(),
        ..Default::default()
    };
    if segments.len() > 2 {
        // Go: len(segments) < 4 || segments[2] != "tree" → invalid.
        if segments.len() < 4 || segments[2] != "tree" {
            return invalid();
        }
        result.r#ref = segments[3].clone();
        if segments.len() > 4 {
            // Go: strings.Join(segments[4:], "/")
            result.directory = segments[4..].join("/");
        }
    }

    // Go: url.ParseQuery(u.RawQuery) plus the caller's key checks, folded
    // into one pass: split on '&'; a ';' in a setting, an unknown key, or a
    // repeated key is invalid; an empty setting is skipped; a setting without
    // '=' has an empty value; key and value go through QueryUnescape (any
    // decode error → invalid).
    let mut query_ref: Option<String> = None;
    let mut query_path: Option<String> = None;
    for item in url.query().unwrap_or("").split('&') {
        if item.contains(';') {
            return invalid();
        }
        if item.is_empty() {
            continue;
        }
        let (raw_key, raw_value) = item.split_once('=').unwrap_or((item, ""));
        let key = match query_unescape(raw_key) {
            Some(key) => key,
            None => return invalid(),
        };
        let value = match query_unescape(raw_value) {
            Some(value) => value,
            None => return invalid(),
        };
        let slot = match key.as_str() {
            "ref" => &mut query_ref,
            "path" => &mut query_path,
            _ => return invalid(),
        };
        if slot.is_some() {
            return invalid();
        }
        *slot = Some(value);
    }
    // Go: a query ref/path may not collide with a tree-URL ref/directory and
    // may not be empty.
    if let Some(value) = query_ref {
        if !result.r#ref.is_empty() || value.is_empty() {
            return invalid();
        }
        result.r#ref = value;
    }
    if let Some(value) = query_path {
        if !result.directory.is_empty() || value.is_empty() {
            return invalid();
        }
        result.directory = value;
    }

    // Go: strings.ContainsAny(result.ref, "\x00\r\n\t ") || (directory != ""
    // && !validGitHubPath(directory)).
    if result.r#ref.contains(['\0', '\r', '\n', '\t', ' '])
        || (!result.directory.is_empty() && !valid_github_path(&result.directory))
    {
        return invalid();
    }
    Ok(Some(result))
}

/// Go `validGitHubPath` (github.go:266-286).
fn valid_github_path(value: &str) -> bool {
    // Go: value == "" || value != path.Clean(value) || strings.HasPrefix(value, "/")
    if value.is_empty() || value != path_clean(value) || value.starts_with('/') {
        return false;
    }
    for segment in value.split('/') {
        if segment == "." || segment == ".." || segment.ends_with('.') || segment.ends_with(' ') {
            return false;
        }
        for c in segment.chars() {
            // Go: c < 0x20 || strings.ContainsRune(`\:*?"<>|`, c)
            if c < '\u{20}' || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                return false;
            }
        }
        // Go: base := strings.ToUpper(strings.SplitN(segment, ".", 2)[0])
        let base = segment
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        // Go: reserved Windows device names (case-insensitive, extension
        // ignored); COM1-COM9 and LPT1-LPT9.
        if base == "CON"
            || base == "PRN"
            || base == "AUX"
            || base == "NUL"
            || (base.len() == 4
                && (base.starts_with("COM") || base.starts_with("LPT"))
                && base.as_bytes()[3].is_ascii_digit())
        {
            return false;
        }
    }
    true
}

/// Go `path.Clean`: lexical path normalization (slash-separated, POSIX
/// semantics — no Windows volume names), used by [`valid_github_path`].
fn path_clean(value: &str) -> String {
    if value.is_empty() {
        return ".".to_string();
    }
    let rooted = value.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    let mut dotdot = false;
    for segment in value.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            match out.last() {
                // Go: pop when the last kept element is neither ".." nor a
                // just-pushed ".." (the dotdot flag).
                Some(&last) if last != ".." && !dotdot => {
                    out.pop();
                    dotdot = false;
                }
                // Go: rooted paths drop a ".." with nothing above it (there
                // is no parent of "/"); otherwise keep it.
                _ => {
                    if !rooted || !out.is_empty() {
                        out.push("..");
                        dotdot = true;
                    }
                }
            }
        } else {
            out.push(segment);
            dotdot = false;
        }
    }
    let mut cleaned = out.join("/");
    if rooted {
        cleaned = format!("/{cleaned}");
    }
    if cleaned.is_empty() {
        cleaned = ".".to_string();
    }
    cleaned
}

/// Go `url.PathUnescape` on one path segment: decode `%XX` octets, leave
/// `+` untouched; `None` on an invalid escape.
pub(crate) fn path_unescape(segment: &str) -> Option<String> {
    unescape(segment, false)
}

/// Go `url.QueryUnescape`: decode `%XX` octets and map `+` to a space;
/// `None` on an invalid escape.
fn query_unescape(value: &str) -> Option<String> {
    unescape(value, true)
}

/// Shared `%XX` decoder behind [`path_unescape`] and [`query_unescape`];
/// `plus_is_space` selects Go's QueryUnescape `+` handling.
fn unescape(value: &str, plus_is_space: bool) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let high = (bytes[i + 1] as char).to_digit(16)?;
                let low = (bytes[i + 2] as char).to_digit(16)?;
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go github_test.go:29 `githubTestCommit`.
    const GITHUB_TEST_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    // Go github_test.go TestGitHubSourceParsing (github_test.go:128-175):
    // 7 valid rows, 20 invalid rows, 3 unrecognized rows, each in its own
    // t.Run in Go; the port keeps the same order as labeled blocks.
    #[test]
    fn test_github_source_parsing() {
        // Go: valid rows — require.NoError, require.True(recognized),
        // assert.Equal(githubSource{repository: "owner/repo", ref, directory}).
        let valid = [
            ("https://github.com/Owner/Repo", "", ""),
            ("https://github.com/Owner/Repo.git/", "", ""),
            (
                "https://GITHUB.COM/Owner/Repo/tree/main/skills",
                "main",
                "skills",
            ),
            (
                "https://github.com/Owner/Repo/tree/feature%2Ffoo/skills/nested",
                "feature/foo",
                "skills/nested",
            ),
            (
                "https://github.com/Owner/Repo?ref=feature%2Ffoo&path=skills",
                "feature/foo",
                "skills",
            ),
            ("https://github.com/Owner/Repo/tree/v1.0.0", "v1.0.0", ""),
            // Go: {url: "https://github.com/Owner/Repo?ref=" + githubTestCommit, ref: githubTestCommit}
            (
                "https://github.com/Owner/Repo?ref=0123456789abcdef0123456789abcdef01234567",
                GITHUB_TEST_COMMIT,
                "",
            ),
        ];
        for (url, r#ref, directory) in valid {
            let source = parse_github_source(url)
                .unwrap_or_else(|err| panic!("{url}: unexpected error: {err}"))
                .unwrap_or_else(|| panic!("{url}: expected recognized"));
            assert_eq!(
                source,
                GitHubSource {
                    repository: "owner/repo".to_string(),
                    r#ref: r#ref.to_string(),
                    directory: directory.to_string(),
                },
                "url: {url}"
            );
        }

        // Go: invalid rows — assert.True(recognized), require.Error(err).
        let invalid = [
            "http://github.com/owner/repo",
            "https://user:secret@github.com/owner/repo",
            "https://github.com:443/owner/repo",
            "https://github.com/owner/repo#fragment",
            "https://github.com/owner",
            "https://github.com/owner/repo/blob/main/SKILL.md",
            "https://github.com/owner/repo/tree",
            "https://github.com/owner/repo/tree/main?ref=other",
            "https://github.com/owner/repo?ref=",
            "https://github.com/owner/repo?path=",
            "https://github.com/owner/repo?ref=a&ref=b",
            "https://github.com/owner/repo?token=secret",
            "https://github.com/owner/repo?path=..%2Foutside",
            "https://github.com/owner/repo?path=%2Fabsolute",
            "https://github.com/owner/repo?path=skills%2F..%2Foutside",
            "https://github.com/owner/repo?path=skills%5Coutside",
            "https://github.com/owner/repo?ref=main%0Ainjected",
            "https://github.com/owner/repo?ref=with+space",
            "https://github.com/owner/repo?path=skills%2FCON.txt",
            "https://github.com/owner/repo?path=skills%2Ftrailing.",
        ];
        for source in invalid {
            assert!(
                parse_github_source(source).is_err(),
                "expected recognized+error for {source:?}"
            );
        }

        // Go: unrecognized rows — require.NoError, assert.False(recognized).
        for source in [
            "https://example.com/skills",
            "https://github.com.evil.test/owner/repo",
            "https://api.github.com/repos/owner/repo",
        ] {
            let result = parse_github_source(source);
            assert!(
                result.is_ok(),
                "expected no error for {source:?}, got {result:?}"
            );
            assert!(
                result.unwrap().is_none(),
                "expected not recognized for {source:?}"
            );
        }
    }
}
