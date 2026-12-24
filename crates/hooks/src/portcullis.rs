//! Partial port of `github.com/docker/portcullis` (secret detection and
//! redaction used by the redact_secrets builtin). Upstream ships ~240 rules
//! behind an Aho-Corasick prefilter; this keeps the high-value token
//! families (GitHub with CRC32 checksum, Docker, AWS, OpenAI, Anthropic,
//! Slack, Google, Stripe, GitLab, Hugging Face, npm, JWT, PEM keys). The
//! public surface matches upstream: [`MARKER`], [`contains`], [`redact`].

use std::sync::LazyLock;

use regex::Regex;

/// Replacement for every detected secret; no rule matches it, so
/// redaction is idempotent.
pub const MARKER: &str = "[REDACTED]";

struct Rule {
    keyword: &'static str,
    re: Regex,
    /// Secret must not be followed by a token character.
    bounded: bool,
    validator: Option<fn(&str) -> bool>,
}

fn rule(keyword: &'static str, secret: &str, validator: Option<fn(&str) -> bool>) -> Rule {
    Rule {
        keyword,
        re: Regex::new(&format!(r"(?:^|[^0-9A-Za-z_])(?P<secret>{secret})")).unwrap(),
        bounded: true,
        validator,
    }
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let gh = Some(valid_github_checksum as fn(&str) -> bool);
    vec![
        rule("", r"(?:A3T[A-Z0-9]|AKIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|ASIA)[A-Z0-9]{16}", None),
        rule("gh", r"gh[pousr]_[0-9a-zA-Z]{36}", gh),
        rule("github_pat_", r"github_pat_[a-zA-Z0-9]{22}_[a-zA-Z0-9]{59}", None),
        rule("glpat-", r"glpat-[0-9a-zA-Z\-_]{20}", None),
        rule("hf_", r"hf_[A-Za-z0-9]{34,40}", None),
        rule("dckr_", r"dckr_(?:pat|oat)_[A-Za-z0-9_\-]{27}", None),
        rule("sk-ant-", r"sk-ant-(?:api|admin)\d{2}-[A-Za-z0-9_\-]{80,}", None),
        rule("t3blbkfj", r"sk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_\-]{20,}T3BlbkFJ[A-Za-z0-9_\-]{20,}", None),
        rule("sk-proj-", r"sk-proj-[A-Za-z0-9_\-]{40,}", None),
        rule("xox", r"xox[baprs]-[0-9A-Za-z\-]{10,}", None),
        rule("hooks.slack.com", r"https://hooks\.slack\.com/services/[A-Za-z0-9+/]{43,}", None),
        rule("aiza", r"AIza[0-9A-Za-z_\-]{35}", None),
        rule("_", r"(?:sk|rk)_(?:test|live|prod)_[0-9a-zA-Z]{10,247}", None),
        rule("npm_", r"npm_[A-Za-z0-9]{36}", None),
        rule("eyj", r"eyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}", None),
        Rule {
            keyword: "private key",
            re: Regex::new(
                r"(?P<secret>-----BEGIN[ A-Z0-9_\-]{0,100}PRIVATE KEY(?: BLOCK)?-----[\s\S]*?-----END[ A-Z0-9_\-]{0,100}PRIVATE KEY(?: BLOCK)?-----)",
            )
            .unwrap(),
            bounded: false,
            validator: None,
        },
    ]
});

const BASE62: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// GitHub tokens end in a 6-char base62 CRC32 of the 30-char body.
fn valid_github_checksum(token: &str) -> bool {
    let Some((_, rest)) = token.split_once('_') else {
        return false;
    };
    if rest.len() != 36 {
        return false;
    }
    let (body, suffix) = rest.split_at(30);
    base62_crc32(body) == suffix
}

pub(crate) fn base62_crc32(body: &str) -> String {
    let mut checksum = u64::from(crc32fast::hash(body.as_bytes()));
    let mut out = [b'0'; 6];
    for slot in out.iter_mut().rev() {
        *slot = BASE62[(checksum % 62) as usize];
        checksum /= 62;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Byte spans of detected secrets, sorted and merged.
fn find(text: &str) -> Vec<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    let mut spans = Vec::new();
    for r in RULES.iter() {
        if !r.keyword.is_empty() && !lower.contains(r.keyword) {
            continue;
        }
        let mut at = 0;
        while let Some(c) = r.re.captures_at(text, at) {
            let m = c.name("secret").unwrap();
            at = m.end().max(at + 1);
            let next = text[m.end()..].chars().next();
            if r.bounded && next.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
                continue;
            }
            if r.validator.is_some_and(|v| !v(m.as_str())) {
                continue;
            }
            spans.push((m.start(), m.end()));
        }
    }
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

/// Go `portcullis.Contains`.
pub fn contains(text: &str) -> bool {
    !find(text).is_empty()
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

/// Port of `pkg/internal/portcullistest.FakeGitHubPAT`: a synthetic PAT
/// whose checksum validates. `body` must be 30 base62 chars.
pub fn fake_github_pat(body: &str) -> String {
    assert_eq!(body.len(), 30, "portcullistest: body must be 30 chars");
    format!("ghp_{body}{}", base62_crc32(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_github_pat_detected() {
        let tok = fake_github_pat("cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4");
        assert!(tok.starts_with("ghp_"));
        assert_eq!(tok.len(), 40);
        assert!(contains(&tok));
        assert_eq!(redact(&tok), MARKER);
    }

    #[test]
    #[should_panic]
    fn fake_github_pat_rejects_wrong_length() {
        fake_github_pat("too-short");
    }

    #[test]
    fn bad_checksum_is_not_a_secret() {
        let mut tok = fake_github_pat("cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4");
        tok.replace_range(39.., if tok.ends_with('A') { "B" } else { "A" });
        assert!(!contains(&tok));
    }

    #[test]
    fn redacts_in_context_and_is_idempotent() {
        let s = format!("token {} and dckr_pat_{}!", fake_github_pat("cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4"), "A".repeat(27));
        let r = redact(&s);
        assert_eq!(r, "token [REDACTED] and [REDACTED]!");
        assert_eq!(redact(&r), r);
        assert!(!contains("ls -la ✓ ünïcode"));
    }

    #[test]
    fn longer_token_run_is_not_matched() {
        assert!(!contains(&format!("dckr_pat_{}", "A".repeat(28))));
    }
}
