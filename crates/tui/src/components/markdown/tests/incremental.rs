//! Port of `incremental_test.go`.

use crate::components::markdown::*;
use crate::styles::test_lock;

const BENCH: &str = include_str!("../testdata/streaming_benchmark.md");

/// Go `splitIntoStreamingChunks` (sizes in bytes, kept on char boundaries).
pub(crate) fn streaming_chunks(content: &str) -> Vec<&str> {
    const SIZES: [usize; 16] = [3, 4, 3, 5, 2, 4, 3, 4, 5, 3, 2, 4, 3, 4, 3, 5];
    let mut chunks = Vec::new();
    let mut i = 0;
    let mut k = 0;
    while i < content.len() {
        let mut end = (i + SIZES[k % SIZES.len()]).min(content.len());
        while !content.is_char_boundary(end) {
            end += 1;
        }
        chunks.push(&content[i..end]);
        i = end;
        k += 1;
    }
    chunks
}

fn full(width: usize, input: &str) -> String {
    FastRenderer::new(width).render(input)
}

#[test]
fn rendered_parts_preserve_markdown_semantics() {
    let _g = test_lock();
    for (name, input) in [
        ("long heading", "# A long heading that wraps across multiple terminal rows while retaining heading styling and continuation indentation"),
        ("unordered list", "- first list item with enough words to wrap onto a continuation line that stays indented\n- second item"),
        ("ordered list", "1. first ordered item with enough words to wrap onto a continuation line that stays indented\n2. second item"),
        ("mixed blocks", "# Heading\n\nOpening **paragraph** with a [link](https://example.com).\n\n- list item\n  continued content\n\n1. ordered item\n2. next item\n\nFinal `code` paragraph."),
    ] {
        for width in [24, 47, 80] {
            let mut r = IncrementalRenderer::new(width);
            for end in 1..=input.len() {
                let parts = r.render_parts(&input[..end]);
                let got = r.join(&parts.stable_prefix, &parts.mutable_tail);
                assert_eq!(got, full(width, &input[..end]), "{name} width {width} byte {end}");
            }
        }
    }
}

#[test]
fn rendered_parts_match_one_shot_at_every_boundary() {
    let _g = test_lock();
    let input = "Thinking… λ界\n\n# Heading\n\nParagraph with **bold**, `more`, and [link](https://example.com).\n\n- one\n- two\n\n```console\nroot\nmore\n```\n\n## Result\n\nDone.";
    for width in [24, 47, 80] {
        let mut r = IncrementalRenderer::new(width);
        for end in 0..=input.len() {
            if !input.is_char_boundary(end) {
                continue;
            }
            let parts = r.render_parts(&input[..end]);
            let got = r.join(&parts.stable_prefix, &parts.mutable_tail);
            let (want, want_blocks) = FastRenderer::new(width).render_with_code_blocks(&input[..end]);
            assert_eq!(got, want, "width {width} byte {end}");
            assert_eq!(parts.code_blocks, want_blocks, "blocks width {width} byte {end}");
        }
    }
}

#[test]
fn rendered_parts_match_joined_output_at_every_step() {
    let _g = test_lock();
    let chunks = [
        "unfinished *em",
        "phasis* and [li",
        "nk](https://example.com)\n\n",
        "```go\nfmt.Print(\"λ界\")",
        "\n```\n\n- one",
        "\n- two\n\nfinal",
    ];
    let mut inc = IncrementalRenderer::new(64);
    let mut input = String::new();
    for (i, c) in chunks.iter().enumerate() {
        input.push_str(c);
        let parts = inc.render_parts(&input);
        assert_eq!(inc.join(&parts.stable_prefix, &parts.mutable_tail), full(64, &input), "step {i}");
    }
}

#[test]
fn scaling_bound() {
    let _g = test_lock();
    let chunk = "Paragraph with **markdown**, Unicode λ界, and `code`.\n\n";
    for target in [1 << 10, 10 << 10, 50 << 10] {
        let mut r = IncrementalRenderer::new(100);
        let mut input = String::new();
        while input.len() < target {
            input.push_str(chunk);
            let parts = r.render_parts(&input);
            assert!(input.len() - r.cached_input_prefix_len() <= chunk.len());
            assert_eq!(r.cached_output_prefix(), parts.stable_prefix);
        }
        assert!(r.cached_input_prefix_len() >= input.len() - chunk.len());
    }
}

#[test]
fn matches_full_render() {
    let _g = test_lock();
    let expected = full(80, BENCH);
    let mut inc = IncrementalRenderer::new(80);
    let mut acc = String::new();
    let mut got = String::new();
    for c in streaming_chunks(BENCH) {
        acc.push_str(c);
        got = inc.render(&acc);
    }
    assert_eq!(got, expected);
}

#[test]
fn matches_full_render_for_each_step() {
    let _g = test_lock();
    let mut inc = IncrementalRenderer::new(80);
    let mut acc = String::new();
    for (i, c) in streaming_chunks(BENCH).into_iter().enumerate() {
        acc.push_str(c);
        assert_eq!(inc.render(&acc), full(80, &acc), "step {i} (len={})", acc.len());
    }
}

#[test]
fn correctness_for_various_inputs() {
    let _g = test_lock();
    for (name, input) in [
        ("empty", ""),
        ("plain paragraph", "Hello there, this is a single paragraph."),
        ("two paragraphs", "First paragraph.\n\nSecond paragraph."),
        ("heading then paragraph", "# Title\n\nBody text follows."),
        ("code fence then paragraph", "Intro.\n\n```go\nfunc main() {}\n```\n\nOutro."),
        ("open code fence at end", "Intro.\n\n```go\nfunc main() {"),
        ("list followed by code", "- one\n- two\n\n```\ncode\n```"),
        ("blank line inside fence", "```\nline 1\n\nline 3\n```\n\nafter"),
        ("trailing blank line", "Paragraph one.\n\n"),
        ("no trailing newline", "First paragraph.\n\nSecond without trailing newline"),
        ("open fence no trailing newline", "Intro.\n\n```go\nfunc main"),
    ] {
        let expected = full(80, input);
        assert_eq!(IncrementalRenderer::new(80).render(input), expected, "{name}");
        let mut inc = IncrementalRenderer::new(80);
        for end in 1..=input.len() {
            inc.render(&input[..end]);
        }
        assert_eq!(inc.render(input), expected, "{name}: byte-by-byte");
    }
}

#[test]
fn handles_width_changes() {
    let _g = test_lock();
    let sample = "# Title\n\nA paragraph that should wrap nicely at narrow widths.\n\n- one\n- two";
    let mut inc = IncrementalRenderer::new(80);
    inc.render(sample);
    inc.set_width(40);
    assert_eq!(inc.render(sample), full(40, sample));
    inc.set_width(40);
    assert_eq!(inc.render(sample), full(40, sample));
}

#[test]
fn handles_content_replacement() {
    let _g = test_lock();
    let mut inc = IncrementalRenderer::new(80);
    inc.render("Hello there.\n\nMore text.\n\n");
    let next = "# Different\n\nCompletely unrelated content.";
    assert_eq!(inc.render(next), full(80, next));
}

#[test]
fn hide_copy_icon_applies_to_streamed_blocks() {
    let _g = test_lock();
    let mut inc = IncrementalRenderer::new(40).hide_copy_icon();
    let (out, blocks) = inc.render_with_code_blocks("```\nx\n```\n\nafter");
    assert!(blocks.is_empty());
    assert!(!out.contains(CODE_BLOCK_COPY_ICON));
    inc.set_width(30);
    assert!(inc.render_with_code_blocks("```\nx\n```").1.is_empty());
}
