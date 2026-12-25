//! Differential test: every entry of `testdata/corpus.json` was rendered by
//! docker-agent's Go `FastRenderer` with the default theme. Outputs must be
//! byte-identical, except entries flagged `strip` (syntax-highlighted code,
//! where syntect tokenizes differently from chroma), which compare the
//! visible text only.

use crate::ansi;
use crate::components::markdown::FastRenderer;
use crate::styles;

#[derive(serde::Deserialize)]
struct Entry {
    name: String,
    input: String,
    width: usize,
    #[serde(default)]
    hide_copy_icon: bool,
    #[serde(default)]
    allow_sgr: bool,
    #[serde(default)]
    strip: bool,
    output: String,
}

fn first_diff(a: &str, b: &str) -> String {
    let idx = a.bytes().zip(b.bytes()).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
    let start = idx.saturating_sub(60);
    let lo = |s: &str| {
        let mut st = start.min(s.len());
        while !s.is_char_boundary(st) {
            st -= 1;
        }
        let mut en = (idx + 60).min(s.len());
        while !s.is_char_boundary(en) {
            en += 1;
        }
        s[st..en].to_string()
    };
    format!("at byte {idx}:\n  got  {:?}\n  want {:?}", lo(a), lo(b))
}

#[test]
fn corpus_matches_go_renderer() {
    let _g = styles::test_lock();
    styles::apply_theme(None);
    let data = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/components/markdown/testdata/corpus.json"
    ))
    .unwrap();
    let entries: Vec<Entry> = serde_json::from_str(&data).unwrap();
    let mut failures = Vec::new();
    for e in &entries {
        let mut r = FastRenderer::new(e.width);
        if e.hide_copy_icon {
            r = r.hide_copy_icon();
        }
        if e.allow_sgr {
            r = r.allow_sgr();
        }
        let got = r.render(&e.input);
        let (got, want) = if e.strip {
            (ansi::strip(&got), ansi::strip(&e.output))
        } else {
            (got, e.output.clone())
        };
        if got != want {
            failures.push(format!("{}: {}", e.name, first_diff(&got, &want)));
        }
    }
    assert!(failures.is_empty(), "{} of {} differ:\n{}", failures.len(), entries.len(), failures.join("\n"));
}
