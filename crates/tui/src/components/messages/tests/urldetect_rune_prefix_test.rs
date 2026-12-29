//! Port of `urldetect_rune_prefix_test.go`.

use crate::ansi;

use super::super::urldetect::{
    balance_parens, find_url_spans, has_rune_prefix, is_trailing_punct, is_url_char,
    is_url_word_char, UrlSpan,
};

fn rune_slice_width(runes: &[char]) -> usize {
    let mut buf = [0u8; 4];
    runes
        .iter()
        .map(|&r| ansi::string_width(r.encode_utf8(&mut buf)))
        .sum()
}

fn find_url_spans_oracle(text: &str) -> Vec<UrlSpan> {
    let mut spans = Vec::new();
    let runes: Vec<char> = text.chars().collect();
    let n = runes.len();
    let mut i = 0;
    while i < n {
        let remaining: String = runes[i..].iter().collect();
        let prefix_len = if remaining.starts_with("https://") {
            "https://".len()
        } else if remaining.starts_with("http://") {
            "http://".len()
        } else {
            i += 1;
            continue;
        };
        if i > 0 && is_url_word_char(runes[i - 1]) {
            i += 1;
            continue;
        }
        let url_start = i;
        let mut j = i + prefix_len;
        while j < n && is_url_char(runes[j]) {
            j += 1;
        }
        while j > url_start + prefix_len && is_trailing_punct(runes[j - 1]) {
            j -= 1;
        }
        let raw: String = runes[url_start..j].iter().collect();
        let url = balance_parens(&raw);
        j = url_start + url.chars().count();
        let start_col = rune_slice_width(&runes[..url_start]);
        let end_col = start_col + rune_slice_width(&runes[url_start..j]);
        spans.push(UrlSpan {
            url,
            start_col,
            end_col,
        });
        i = j;
    }
    spans
}

fn rune_prefix_corpus() -> Vec<String> {
    vec![
        "".to_string(),
        "h".to_string(),
        "http".to_string(),
        "http:/".to_string(),
        "http://".to_string(),
        "https://".to_string(),
        "https:/x".to_string(),
        "xhttps://not-a-url.com".to_string(),
        "0http://digit-prefixed.com".to_string(),
        "_http://underscore-ok.com".to_string(),
        "see https://example.com/path?q=1 and http://foo.bar/baz.".to_string(),
        "(https://paren.example.com)".to_string(),
        "https://wiki.example.com/Foo_(bar)".to_string(),
        "https://wiki.example.com/Foo_(bar))".to_string(),
        "https://a.b,https://c.d".to_string(),
        "日本語 https://例え.jp/パス と絵文字🎉 http://emoji.test/🚀 done".to_string(),
        "wide前https://after-cjk.com".to_string(),
        "\x1b]8;;https://osc8.example.com\x1b\\clickable\x1b]8;;\x1b\\ then https://visible.example.com/".to_string(),
        "\x1b[31mhttps://colored.example.com\x1b[0m trailing".to_string(),
        "https://x.y/z!?;:".to_string(),
        "https://a.b ".repeat(50),
    ]
}

#[test]
fn has_rune_prefix_equivalence() {
    let prefixes = ["https://", "http://", "h", "", "https:/x", "http://x"];
    for text in rune_prefix_corpus() {
        let runes: Vec<char> = text.chars().collect();
        for pfx in prefixes {
            for i in 0..runes.len() {
                let tail: String = runes[i..].iter().collect();
                let want = tail.starts_with(pfx);
                let got = has_rune_prefix(&runes[i..], pfx);
                assert_eq!(got, want, "has_rune_prefix({text:?}[{i}..], {pfx:?})");
            }
        }
    }
}

#[test]
fn find_url_spans_rune_prefix_equivalence() {
    for text in rune_prefix_corpus() {
        assert_eq!(
            find_url_spans(&text),
            find_url_spans_oracle(&text),
            "{text:?}"
        );
        let stripped = ansi::strip(&text);
        assert_eq!(
            find_url_spans(&stripped),
            find_url_spans_oracle(&stripped),
            "stripped {text:?}"
        );
    }
}

/// `TestFindURLSpansRunePrefixEquivalenceRandom`. Rust strings are always
/// valid UTF-8, so Go's raw invalid-byte entries become what Go decodes
/// them to (U+FFFD), via `from_utf8_lossy`.
#[test]
fn find_url_spans_rune_prefix_equivalence_random() {
    use rand::{rngs::StdRng, Rng, SeedableRng};
    let raw: [&[u8]; 28] = [
        b"h",
        b"t",
        b"p",
        b"s",
        b":",
        b"/",
        b".",
        b"(",
        b")",
        b",",
        b" ",
        b"a",
        b"Z",
        b"9",
        b"_",
        "日".as_bytes(),
        "🎉".as_bytes(),
        b"\xff",
        b"\xc3",
        b"\xed\xa0\x80",
        b"\x1b",
        b"]",
        b"8",
        b";",
        b"\\",
        b"http://",
        b"https://",
        b"https:/",
    ];
    let alphabet: Vec<String> = raw
        .iter()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .collect();
    let mut r = StdRng::seed_from_u64((7 << 32) | 11);
    for _ in 0..20000 {
        let mut text = String::new();
        for _ in 0..r.gen_range(0..24) {
            text.push_str(&alphabet[r.gen_range(0..alphabet.len())]);
        }
        assert_eq!(find_url_spans(&text), find_url_spans_oracle(&text), "{text:?}");
    }
}
