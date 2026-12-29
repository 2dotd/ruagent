use super::*;
use crate::lipgloss::{self, Color, Position, Style};
use crate::markdowntransform::{Display, Input, Transformer};
use crate::styles;
use crate::tea::Cmd;
use crate::types::{
    agent as make_agent_msg, agent_return as make_agent_return, error as make_error_msg,
    spinner as make_spinner_msg, spinner_labeled as make_spinner_labeled,
    welcome as make_welcome_msg, AssistantMedia, Message, MessageType, AGENT_RETURN_LABEL,
    ERROR_RETRY_LABEL, MESSAGE_COPY_LABEL,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const STREAMING_MARKDOWN_CONTENT: &str = "# Heading\n\nParagraph with **bold** and `code`.\n\n```rust\nfn main() {}\n```\n\n- one\n- two\n";

fn run_cmd(cmd: Cmd) -> Option<Msg> {
    let fut = cmd.0?;
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("tokio test rt")
        .block_on(fut)
}

// Valid 2x1 RGBA PNG bytes (differentiated by tag byte for distinct hashes).
fn test_png_bytes(tag: u8) -> Vec<u8> {
    // Minimal valid 2x1 RGBA PNG header + IHDR + dummy IDAT + IEND.
    // image::png_dimensions only checks signature + IHDR width/height.
    let mut out = vec![
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, // signature
        0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R', // IHDR length + type
        0x00, 0x00, 0x00, 0x02, // width = 2
        0x00, 0x00, 0x00, 0x01, // height = 1
        0x08, 0x06, 0x00, 0x00, 0x00, // 8-bit RGBA
        0x00, 0x00, 0x00, 0x00, // CRC placeholder
        tag,
    ];
    out.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]);
    out
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 0x3f) as usize] as char } else { '=' });
    }
    out
}

fn test_image_uri(tag: u8) -> String {
    let b64 = encode_base64(&test_png_bytes(tag));
    format!("data:image/png;base64,{b64}")
}

fn test_inline_image(name: &str) -> Inline {
    image::from_bytes(name, "image/png", &test_png_bytes(1)).expect("valid inline image")
}

fn line_plain(lines: &[String]) -> Vec<String> {
    lines.iter().map(|l| ansi::strip(l)).collect()
}

fn line_widths_for_message(lines: &[String]) -> Vec<usize> {
    lines.iter().map(|l| ansi::string_width(l)).collect()
}

// --- message_test.go ---

#[test]
fn test_theme_changed_restyles_cached_assistant_markdown() {
    let _guard = styles::test_lock();
    let original = styles::current_theme();
    styles::apply_theme(Some(Arc::new(styles::default_theme())));

    const WIDTH: usize = 80;
    let new_message = || {
        let msg = make_agent_msg(
            MessageType::Assistant,
            "root",
            "# Stable heading\n\nTail with **bold** text.",
        );
        MessageView::new(AnimRuntime::new(), msg)
    };

    let mut existing = new_message();
    let before = existing.render(WIDTH);
    let (before_segments, ok) = existing.rendered_segments(WIDTH);
    assert!(ok);
    assert!(!before_segments.stable.is_empty());

    let mut theme = styles::default_theme();
    theme.markdown.heading = "#123456".to_string();
    theme.colors.text_primary = "#316497".to_string();
    styles::apply_theme(Some(Arc::new(theme)));

    let mut fresh = new_message();
    let want = fresh.render(WIDTH);
    let (want_segments, ok) = fresh.rendered_segments(WIDTH);
    assert!(ok);
    assert_ne!(want_segments.stable, before_segments.stable);
    assert_eq!(ansi::strip(&before), ansi::strip(&want));

    let _ = existing.update(Box::new(ThemeChangedMsg));
    assert_eq!(want, existing.render(WIDTH));
    let (got_segments, ok) = existing.rendered_segments(WIDTH);
    assert!(ok);
    assert_eq!(want_segments, got_segments);

    styles::apply_theme(Some(original));
}

#[test]
fn test_assistant_rendered_segments_match_view_at_every_markdown_boundary() {
    let _guard = styles::test_lock();
    let input = "Thinking… λ界\n\n# Heading\n\nParagraph with **bold**, `more`, and [link](https://example.com).\n\n- one\n- two\n\n```console\nroot\nmore\n```\n\n## Result\n\nDone.";
    for width in [24usize, 47, 80] {
        let mut msg = make_agent_msg(MessageType::Assistant, "root", "");
        let mut m = MessageView::new(AnimRuntime::new(), msg.clone());
        for (end, _) in input.char_indices().chain(std::iter::once((input.len(), '\0'))) {
            if end == 0 {
                continue;
            }
            msg.content = input[..end].to_string();
            let _ = m.set_message(msg.clone());
            let (segments, ok) = m.rendered_segments(width);
            assert!(ok, "width={width} end={end}");
            let segmented_blocks = m.code_blocks().to_vec();
            let mut got = Vec::new();
            got.extend(segments.header);
            got.extend(segments.stable);
            got.extend(segments.tail);

            let rendered = m.render(width);
            let want: Vec<String> = rendered
                .strip_suffix('\n')
                .unwrap_or(&rendered)
                .split('\n')
                .map(String::from)
                .collect();
            let one_shot_blocks = m.code_blocks().to_vec();

            assert_eq!(line_plain(&want), line_plain(&got), "width={width} end={end}");
            assert_eq!(
                line_widths_for_message(&want),
                line_widths_for_message(&got),
                "widths at width={width} end={end}"
            );
            assert_eq!(one_shot_blocks, segmented_blocks, "blocks at width={width} end={end}");
        }
    }
}

#[test]
fn test_assistant_rendered_segments_match_view_across_streaming_boundaries_and_width() {
    let _guard = styles::test_lock();
    let rt = AnimRuntime::new();
    let mut msg = make_agent_msg(MessageType::Assistant, "root", "");
    let mut m = MessageView::new(rt, msg.clone());
    let chunks = [
        "unfinished *em",
        "phasis* and [li",
        "nk](https://example.com)\n\n",
        "```go\nfmt.Print(\"λ界\")",
        "\n```\n\n- one",
        "\n- two\n\nfinal",
    ];
    for width in [80usize, 37, 100] {
        for chunk in chunks {
            msg.content.push_str(chunk);
            let _ = m.set_message(msg.clone());
            let (segments, ok) = m.rendered_segments(width);
            assert!(ok);
            let mut lines = Vec::new();
            lines.extend(segments.header);
            lines.extend(segments.stable);
            lines.extend(segments.tail);
            let rendered = m.render(width);
            let want: Vec<String> = rendered
                .strip_suffix('\n')
                .unwrap_or(&rendered)
                .split('\n')
                .map(String::from)
                .collect();
            assert_eq!(want, lines);
        }
    }
}

#[test]
fn test_assistant_markdown_image_renders_inline() {
    let _image = crate::image::test_lock();
    let _guard = styles::test_lock();
    image::set_rendering_enabled(true);

    let uri = test_image_uri(1);
    let msg = make_agent_msg(
        MessageType::Assistant,
        "assistant",
        &format!("Here it is:\n\n![chart]({uri})"),
    );
    let mut mv = MessageView::new(AnimRuntime::new(), msg.clone());
    mv.set_size(80, 0);

    let cmd = mv.load_markdown_images(&msg);
    assert!(!cmd.is_none());
    let loaded = run_cmd(cmd).expect("loaded msg");
    let _ = mv.update(loaded);

    let view = mv.view();
    assert!(view.contains("cagent-image"));
    let plain = ansi::strip(&view);
    assert!(plain.contains("chart"));
    assert!(!plain.contains('🖼'));
    assert!(!plain.contains("![chart]"));
    assert!(view.find("chart").unwrap() < view.find("cagent-image").unwrap());
}

#[test]
fn test_failed_markdown_image_load_can_retry() {
    let _guard = styles::test_lock();
    let source = "https://example.com/missing.png";
    let msg = make_agent_msg(MessageType::Assistant, "assistant", &format!("![img]({source})"));
    let mut mv = MessageView::new(AnimRuntime::new(), msg.clone());
    mv.loading_images.insert(source.to_string());

    let _ = mv.update(Box::new(MarkdownImagesLoadedMsg {
        target_id: mv.id(),
        requested: vec![MarkdownReference {
            alt: "img".to_string(),
            source: source.to_string(),
            start: 0,
            end: 0,
        }],
        images: HashMap::new(),
    }));

    assert!(mv.loading_images.is_empty());
    assert!(!mv.load_markdown_images(&msg).is_none());
}

#[test]
fn test_replace_markdown_image_placeholders_shifts_code_blocks_by_original_line() {
    let mut lines = vec![String::new(); 13];
    lines[3] = "TOKENA".to_string();
    lines[12] = "TOKENB".to_string();
    let placeholders = vec![
        MarkdownImagePlaceholder {
            token: "TOKENA".to_string(),
            lines: vec![
                "a1".into(),
                "a2".into(),
                "a3".into(),
                "a4".into(),
                "a5".into(),
                "a6".into(),
            ],
        },
        MarkdownImagePlaceholder {
            token: "TOKENB".to_string(),
            lines: vec!["b1".into(), "b2".into(), "b3".into()],
        },
    ];

    let (_, adjusted) = replace_markdown_image_placeholders(
        &lines.join("\n"),
        vec![CodeBlock {
            content: String::new(),
            line: 10,
        }],
        &placeholders,
    );
    assert_eq!(1, adjusted.len());
    assert_eq!(15, adjusted[0].line);
}

#[test]
fn test_error_message_wrapping() {
    let _guard = styles::test_lock();
    let long_error = "This is a very long error message that should wrap to multiple lines when the width is constrained. It contains enough text to exceed typical terminal widths and demonstrate the wrapping behavior.";
    let msg = make_error_msg(long_error);
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    let width = 50;
    mv.set_size(width, 0);

    let rendered = mv.view();
    assert!(!rendered.is_empty());
    let lines: Vec<&str> = rendered.split('\n').collect();
    assert!(lines.len() > 1);
    for line in lines {
        assert!(ansi::string_width(line) <= width + 10);
    }
}

#[test]
fn test_error_message_shows_retry_affordance() {
    let _guard = styles::test_lock();
    let mut mv = MessageView::new(AnimRuntime::new(), make_error_msg("Something went wrong"));
    mv.set_size(80, 0);
    let plain = ansi::strip(&mv.view());
    assert!(plain.contains("Something went wrong"));
    assert!(plain.contains(ERROR_RETRY_LABEL));
}

#[test]
fn test_error_message_with_short_content() {
    let _guard = styles::test_lock();
    let mut mv = MessageView::new(AnimRuntime::new(), make_error_msg("Short error"));
    mv.set_size(80, 0);
    let plain = ansi::strip(&mv.view());
    assert!(plain.contains("Short error"));
}

#[test]
fn test_error_message_preserves_content() {
    let _guard = styles::test_lock();
    let error_content = "Error: Failed to connect to database\nConnection timeout after 30 seconds";
    let mut mv = MessageView::new(AnimRuntime::new(), make_error_msg(error_content));
    mv.set_size(80, 0);
    let plain = ansi::strip(&mv.view());
    assert!(plain.contains("Failed to connect"));
    assert!(plain.contains("database"));
    assert!(plain.contains("timeout"));
}

#[test]
fn test_preserve_line_breaks() {
    const NBSP: &str = "\u{00A0}";
    let cases = [
        ("Hello world", "Hello world".to_string()),
        ("Line one\nLine two", "Line one\nLine two".to_string()),
        ("Para one\n\nPara two", "Para one\n\nPara two".to_string()),
        ("Line one\n", "Line one\n".to_string()),
        (
            "Hello\n   indented\nback",
            format!("Hello\n{NBSP}{NBSP}{NBSP}indented\nback"),
        ),
        ("  indented", format!("{NBSP}{NBSP}indented")),
        ("\tindented", "\tindented".to_string()),
    ];
    for (input, expected) in cases {
        assert_eq!(expected, preserve_line_breaks(input));
    }
}

#[test]
fn test_preserve_indentation() {
    const NBSP: &str = "\u{00A0}";
    let cases = [
        ("hello", "hello".to_string()),
        ("", String::new()),
        (" hello", format!("{NBSP}hello")),
        ("   hello", format!("{NBSP}{NBSP}{NBSP}hello")),
        ("   ", format!("{NBSP}{NBSP}{NBSP}")),
        ("hello world", "hello world".to_string()),
        ("  hello world", format!("{NBSP}{NBSP}hello world")),
    ];
    for (input, expected) in cases {
        assert_eq!(expected, preserve_indentation(input));
    }
}

#[test]
fn test_welcome_message_preserves_line_breaks() {
    let _guard = styles::test_lock();
    let welcome = "Welcome!\n   indented line\nregular line";
    let mut mv = MessageView::new(AnimRuntime::new(), make_welcome_msg(welcome));
    mv.set_size(80, 0);
    let rendered = mv.view();
    assert!(rendered.split('\n').count() > 2);
    assert!(ansi::strip(&rendered).contains("indented"));
}

#[test]
fn test_user_message_collapsible() {
    let _guard = styles::test_lock();
    let lines: Vec<String> = (1..=35).map(|i| format!("Line {i}")).collect();
    let msg = Message {
        kind: MessageType::User,
        content: lines.join("\n"),
        ..Default::default()
    };
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    mv.set_size(80, 0);

    let rendered_plain = ansi::strip(&mv.view());
    assert!(rendered_plain.contains("Line 1"));
    assert!(rendered_plain.contains("Line 5"));
    assert!(!rendered_plain.contains("Line 6"));
    assert!(rendered_plain.contains("[+] expand 30 more lines"));

    let height = mv.height(80);
    assert!(mv.is_toggle_line(height - 1));
    assert!(mv.is_toggle_line(height - 2));
    assert!(mv.is_toggle_line(height - 3));
    assert!(!mv.is_toggle_line(height - 4));

    mv.toggle();
    let expanded_plain = ansi::strip(&mv.view());
    assert!(expanded_plain.contains("Line 1"));
    assert!(expanded_plain.contains("Line 35"));
    assert!(expanded_plain.contains("[-] collapse"));
}

#[test]
fn test_user_message_not_collapsible() {
    let _guard = styles::test_lock();
    let lines: Vec<String> = (1..=10).map(|i| format!("Line {i}")).collect();
    let msg = Message {
        kind: MessageType::User,
        content: lines.join("\n"),
        ..Default::default()
    };
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    mv.set_size(80, 0);

    let rendered_plain = ansi::strip(&mv.view());
    assert!(rendered_plain.contains("Line 10"));
    assert!(!rendered_plain.contains("[+] expand"));
    assert!(!rendered_plain.contains("[-] collapse"));

    let height = mv.height(80);
    assert!(!mv.is_toggle_line(height - 1));
}

#[test]
fn test_labeled_spinner_renders_delegation_context() {
    let _guard = styles::test_lock();
    let msg = make_spinner_labeled("researcher", "root → researcher");
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    mv.set_size(80, 0);

    assert!(mv.is_spinner_driven());
    let out = ansi::strip(&mv.view());
    assert!(out.contains("root → researcher"));
    assert!(out.contains(mv.spinner.raw_frame()));
}

#[test]
fn test_bare_spinner_keeps_playful_view() {
    let _guard = styles::test_lock();
    let mut mv = MessageView::new(AnimRuntime::new(), make_spinner_msg());
    mv.set_size(80, 0);
    assert!(mv.is_spinner_driven());
    assert_eq!(mv.spinner.view(), mv.view());
}

#[test]
fn test_user_message_hover_keeps_height_at_narrow_width() {
    let _guard = styles::test_lock();
    let msg = Message {
        kind: MessageType::User,
        content: "hi".to_string(),
        session_position: Some(0),
        ..Default::default()
    };
    for width in [4usize, 8, 12] {
        let mut mv = MessageView::new(AnimRuntime::new(), msg.clone());
        mv.set_size(width, 0);
        let h = mv.height(width);
        mv.set_hovered(true);
        assert_eq!(h, mv.height(width));
    }
}

#[test]
fn test_agent_return_renders_badges_and_label() {
    let _guard = styles::test_lock();
    let mut mv = MessageView::new(AnimRuntime::new(), make_agent_return("researcher", "root"));
    mv.set_size(80, 0);

    assert!(!mv.is_spinner_driven());
    let out = ansi::strip(&mv.view());
    assert!(out.contains("researcher"));
    assert!(out.contains("root"));
    assert!(out.contains(AGENT_RETURN_LABEL));
    assert!(!out.contains(MESSAGE_COPY_LABEL));

    mv.set_hovered(true);
    assert_eq!(out, ansi::strip(&mv.view()));
}

#[test]
fn test_agent_return_respects_narrow_widths() {
    let _guard = styles::test_lock();
    let msg = make_agent_return("delegation-orchestrator", "implementation-reviewer");
    for width in [10usize, 16, 24, 40] {
        let mut mv = MessageView::new(AnimRuntime::new(), msg.clone());
        mv.set_size(width, 0);
        for line in mv.view().split('\n') {
            assert!(ansi::string_width(line) <= width);
        }
    }
}

#[test]
fn test_assistant_rendered_segments_rebuild_header_on_width_change() {
    let _guard = styles::test_lock();
    let msg = make_agent_msg(MessageType::Assistant, "root", "streamed response");
    let mut m = MessageView::new(AnimRuntime::new(), msg);

    let (wide, ok) = m.rendered_segments(80);
    assert!(ok);
    let (narrow, ok) = m.rendered_segments(32);
    assert!(ok);

    assert_ne!(
        line_widths_for_message(&wide.header),
        line_widths_for_message(&narrow.header)
    );
    for line in &narrow.header {
        assert!(ansi::string_width(line) <= 32);
    }
    let rendered = m.render(32);
    let want: Vec<String> = rendered
        .strip_suffix('\n')
        .unwrap_or(&rendered)
        .split('\n')
        .map(String::from)
        .collect();
    let mut got = Vec::new();
    got.extend(narrow.header);
    got.extend(narrow.stable);
    got.extend(narrow.tail);
    assert_eq!(line_plain(&want), line_plain(&got));
    assert_eq!(line_widths_for_message(&want), line_widths_for_message(&got));
}

#[test]
fn test_assistant_media_renders_inline_after_text() {
    let _image = crate::image::test_lock();
    let _guard = styles::test_lock();
    image::set_rendering_enabled(true);

    let inline = test_inline_image("cat.png");
    let mut msg = make_agent_msg(MessageType::Assistant, "assistant", "Here is your cat:");
    msg.assistant_media = vec![AssistantMedia {
        id: 0,
        key: String::new(),
        image: Some(inline),
        fallback: "Generated image \"cat.png\" saved to: /tmp/cat.png".to_string(),
    }];
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    mv.set_size(80, 0);

    let view = mv.view();
    assert!(view.contains("cagent-image"));
    let plain = ansi::strip(&view);
    assert!(plain.contains("cat.png"));
    assert!(!plain.contains("saved to:"));
    assert!(plain.find("Here is your cat:").unwrap() < view.find("cagent-image").unwrap());
}

#[test]
fn test_assistant_media_only_replaces_spinner_with_visible_content() {
    let _image = crate::image::test_lock();
    let _guard = styles::test_lock();
    image::set_rendering_enabled(true);

    let inline = test_inline_image("cat.png");
    let mut msg = make_agent_msg(MessageType::Assistant, "assistant", "");
    msg.assistant_media = vec![AssistantMedia {
        id: 0,
        key: String::new(),
        image: Some(inline),
        fallback: "Generated image \"cat.png\" saved to: /tmp/cat.png".to_string(),
    }];
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    mv.set_size(80, 0);

    assert!(!mv.is_spinner_driven());
    let view = mv.view();
    assert!(view.contains("cagent-image"));
    assert!(ansi::strip(&view).contains("cat.png"));
}

#[test]
fn test_assistant_media_graphics_disabled_shows_fallback() {
    let _image = crate::image::test_lock();
    let _guard = styles::test_lock();
    image::set_rendering_enabled(false);

    let inline = test_inline_image("cat.png");
    let mut msg = make_agent_msg(MessageType::Assistant, "assistant", "");
    msg.assistant_media = vec![AssistantMedia {
        id: 0,
        key: String::new(),
        image: Some(inline),
        fallback: "Generated image \"cat.png\" saved to: /tmp/artifacts/sess/cat.png".to_string(),
    }];
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    mv.set_size(80, 0);

    let view = mv.view();
    assert!(!view.contains("cagent-image"));
    let plain = ansi::strip(&view);
    assert!(plain.contains("Generated image \"cat.png\" saved to:"));
    assert!(plain.replace('\n', "").contains("/tmp/artifacts/sess/cat.png"));
    image::set_rendering_enabled(true);
}

#[test]
fn test_assistant_media_unrenderable_image_shows_fallback() {
    let _image = crate::image::test_lock();
    let _guard = styles::test_lock();
    image::set_rendering_enabled(true);

    let mut msg = make_agent_msg(MessageType::Assistant, "assistant", "Result:");
    msg.assistant_media = vec![AssistantMedia {
        id: 0,
        key: String::new(),
        image: None,
        fallback: "Generated image \"cat.png\" is unavailable.".to_string(),
    }];
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    mv.set_size(80, 0);

    let plain = ansi::strip(&mv.view());
    assert!(plain.contains("Generated image \"cat.png\" is unavailable."));
    assert!(plain.find("Result:").unwrap() < plain.find("unavailable").unwrap());
}

#[test]
fn test_image_rendering_change_invalidates_message_cache() {
    let _image = crate::image::test_lock();
    let _guard = styles::test_lock();
    image::set_rendering_enabled(false);
    let inline = test_inline_image("generated.png");
    let mut msg = make_agent_msg(MessageType::Assistant, "root", "Here is your cat:");
    msg.assistant_media = vec![AssistantMedia {
        id: 0,
        key: String::new(),
        image: Some(inline),
        fallback: "saved to: /tmp/cat.png".to_string(),
    }];
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    mv.set_size(80, 0);
    assert!(!mv.view().contains("cagent-image"));

    for enabled in [true, false, true] {
        image::set_rendering_enabled(enabled);
        let cmd = mv.update(Box::new(ImageRenderingChangedMsg));
        assert!(cmd.is_none());
        let view = mv.view();
        if enabled {
            assert!(view.contains("cagent-image"));
            assert!(!ansi::strip(&view).contains("saved to:"));
        } else {
            assert!(!view.contains("cagent-image"));
            assert!(ansi::strip(&view).contains("saved to:"));
        }
    }
    image::set_rendering_enabled(true);
}

// --- append_content_test.go ---

#[test]
fn test_append_content_preserves_split_image_opener_and_exact_content() {
    let _guard = styles::test_lock();
    let msg = make_agent_msg(MessageType::Assistant, "root", "prefix ");
    let mut m = MessageView::new(AnimRuntime::new(), msg);
    for chunk in ["!", "[alt]", "(https://example.com/image.png)", " suffix"] {
        let _ = m.append_content(chunk);
    }
    assert_eq!(
        "prefix ![alt](https://example.com/image.png) suffix",
        m.message.content
    );
    assert_eq!(
        "prefix ![alt](https://example.com/image.png) suffix",
        m.content_buf
    );
}

#[test]
fn test_append_content_split_image_schedules_and_renders_inline() {
    let _image = crate::image::test_lock();
    let _guard = styles::test_lock();
    image::set_rendering_enabled(true);
    let uri = test_image_uri(2);
    let mut m = MessageView::new(
        AnimRuntime::new(),
        make_agent_msg(MessageType::Assistant, "root", ""),
    );
    m.set_size(80, 0);
    let chunks = ["!".to_string(), "[alt]".to_string(), format!("({uri})")];
    for chunk in &chunks[..2] {
        assert!(m.append_content(chunk).is_none());
    }
    let cmd = m.append_content(&chunks[2]);
    assert!(!cmd.is_none());
    let loaded = run_cmd(cmd).expect("loaded");
    let _ = m.update(loaded);
    let view = m.view();
    assert!(view.contains("cagent-image"));
    assert!(ansi::strip(&view).contains("alt"));
    assert!(!ansi::strip(&view).contains(&chunks.join("")));
}

#[test]
fn test_append_content_completes_initial_image_across_partitions() {
    let _guard = styles::test_lock();
    let uri = test_image_uri(3);
    let full = format!("prefix ![界]({uri}) suffix");
    for (split, _) in full.char_indices() {
        if split == 0 {
            continue;
        }
        let (initial, appended) = full.split_at(split);
        if !image::markdown_references(initial).is_empty() || !initial.contains("![") {
            continue;
        }
        let mut m = MessageView::new(
            AnimRuntime::new(),
            make_agent_msg(MessageType::Assistant, "root", initial),
        );
        let _ = m.init();
        assert!(m.image_scan_offset >= 0);
        let cmd = m.append_content(appended);
        assert!(!cmd.is_none(), "partition {split} must schedule load");
        let loaded = run_cmd(cmd).expect("loaded");
        let _ = m.update(loaded);
        assert!(m.markdown_images.contains_key(&uri));
        assert_eq!(full, m.message.content);
    }
}

#[test]
fn test_append_content_initial_unresolved_image_forms() {
    let _guard = styles::test_lock();
    let uri = test_image_uri(4);
    for (initial, appended) in [
        ("![alt", format!("]({uri})")),
        ("prefix ![界", format!("]({uri})")),
        ("![alt](", format!("{uri})")),
    ] {
        let mut m = MessageView::new(
            AnimRuntime::new(),
            make_agent_msg(MessageType::Assistant, "root", initial),
        );
        let _ = m.init();
        assert!(m.image_scan_offset >= 0);
        let cmd = m.append_content(&appended);
        assert!(!cmd.is_none());
        let loaded = run_cmd(cmd).expect("loaded");
        let _ = m.update(loaded);
        assert!(m.markdown_images.contains_key(&uri));
    }
}

#[test]
fn test_append_content_schedules_second_image_split_after_first_completion() {
    let _guard = styles::test_lock();
    let first = test_image_uri(5);
    let second = test_image_uri(6);
    let mut m = MessageView::new(
        AnimRuntime::new(),
        make_agent_msg(MessageType::Assistant, "root", ""),
    );

    let cmd = m.append_content(&format!("![one]({first}) ![two"));
    assert!(!cmd.is_none());
    let loaded = run_cmd(cmd).expect("loaded");
    let _ = m.update(loaded);
    assert!(m.image_scan_offset >= 0);

    let cmd = m.append_content(&format!("]({second})"));
    assert!(!cmd.is_none());
    let loaded = run_cmd(cmd).expect("loaded");
    let _ = m.update(loaded);
    assert!(m.markdown_images.contains_key(&first));
    assert!(m.markdown_images.contains_key(&second));
    assert_eq!(-1, m.image_scan_offset);
}

#[test]
fn test_append_content_split_image_syntax_in_code_does_not_fetch() {
    let _guard = styles::test_lock();
    for chunks in [
        vec!["`!", "[inline]", "(https://example.com/inline.png)`"],
        vec!["```md\n!", "[fenced]", "(https://example.com/fenced.png)\n```"],
    ] {
        let mut m = MessageView::new(
            AnimRuntime::new(),
            make_agent_msg(MessageType::Assistant, "root", ""),
        );
        for chunk in chunks {
            assert!(m.append_content(chunk).is_none());
        }
        assert!(m.loading_images.is_empty());
    }
}

#[test]
fn test_append_content_image_scan_state_is_bounded_and_cleared() {
    let _guard = styles::test_lock();
    let mut m = MessageView::new(
        AnimRuntime::new(),
        make_agent_msg(MessageType::Assistant, "root", ""),
    );
    let long = format!("![abandoned{}", "界".repeat(10_000));
    assert!(m.append_content(&long).is_none());
    assert_eq!(0, m.image_scan_offset);
    assert_eq!(long.len(), m.content_buf.len());

    m.finalize();
    assert_eq!(-1, m.image_scan_offset);
    let _ = m.set_message(make_agent_msg(MessageType::Assistant, "root", "reset"));
    assert_eq!(-1, m.image_scan_offset);
}

#[test]
fn test_append_content_image_scan_offset_is_utf8_safe() {
    let _guard = styles::test_lock();
    let mut m = MessageView::new(
        AnimRuntime::new(),
        make_agent_msg(MessageType::Assistant, "root", ""),
    );
    assert!(m.append_content("界!").is_none());
    assert_eq!(-1, m.image_scan_offset);
    assert!(m.append_content("[界").is_none());
    assert_eq!("界".len() as isize, m.image_scan_offset);
    assert_eq!("![界", &m.message.content[m.image_scan_offset as usize..]);
}

#[test]
fn test_image_labels_are_sanitized() {
    let _image = crate::image::test_lock();
    let _guard = styles::test_lock();
    image::set_rendering_enabled(true);
    let uri = test_image_uri(7);
    let msg = make_agent_msg(
        MessageType::Assistant,
        "root",
        &format!("![\x1bDlabel\x07]({uri})"),
    );
    let mut mv = MessageView::new(AnimRuntime::new(), msg);
    mv.set_size(80, 0);
    let cmd = mv.init();
    assert!(!cmd.is_none());
    let loaded = run_cmd(cmd).expect("loaded");
    let _ = mv.update(loaded);
    let view = mv.view();
    assert!(view.contains("cagent-image"));
    assert!(ansi::strip(&view).contains("label"));
    assert!(!view.contains("\x1bD"));
    assert!(!view.contains('\x07'));

    let lines = assistant_media_lines(
        &AssistantMedia {
            id: 0,
            key: String::new(),
            image: None,
            fallback: "file\x1b[2J\x07.png".to_string(),
        },
        40,
    );
    assert_eq!(1, lines.len());
    assert!(!lines[0].contains("\x1b[2J"));
    assert!(ansi::strip(&lines[0]).contains("file.png"));
}

// --- styled_lines_test.go ---

fn reference_assistant_lines(style: &Style, width: usize, content: &str) -> Vec<String> {
    if content.is_empty() {
        return Vec::new();
    }
    let rendered = style.clone().width(width).render(content);
    rendered
        .strip_suffix('\n')
        .unwrap_or(&rendered)
        .split('\n')
        .map(String::from)
        .collect()
}

fn assistant_line_styles(st: &styles::Styles) -> Vec<Style> {
    vec![
        st.assistant_message_style.clone(),
        st.assistant_message_style
            .clone()
            .foreground(lipgloss::color("#c0caf5"))
            .border_foreground(&[lipgloss::color("#414868")]),
        st.assistant_message_style
            .clone()
            .foreground(lipgloss::color("#24283b"))
            .border_foreground(&[lipgloss::color("#a9b1d6")]),
        st.assistant_message_style
            .clone()
            .foreground(Color::NoColor)
            .border_foreground(&[Color::NoColor]),
    ]
}

#[test]
fn test_styled_assistant_lines_match_lipgloss() {
    let _guard = styles::test_lock();
    let st = styles::current();
    let long_unbreakable = "unbreakable".repeat(20);
    let contents = [
        "",
        " ",
        "\n",
        "\n\n",
        "short\na longer line\n",
        "\nleading\n\ntrailing\n",
        "  indented\ttext\r\nnext\rline\n",
        "line\r\n\t\r\n",
        long_unbreakable.as_str(),
        "日本語 👩‍💻 🐳 e\u{0301}\n🇫🇷 combining\u{0301}",
        "\x1b[31mred\nstill red",
        "\x1b[1mbold\x1b[0m normal\nnext",
        "\x1b]8;;https://example.com\x07link\ncontinued\x1b]8;;\x07 tail",
        "\x1b]8;id=1;https://example.com\x1b\\open link\nnext",
        "\x1b[38;2;120;180;240mcolor\x1b[m\n\x1b[2Kcontrol",
        "\x1b[m",
        "\x1b[",
    ];
    for style in assistant_line_styles(&st) {
        assert!(styled_lines::plain_assistant_frame(&style));
        for width in [0usize, 1, 2, 3, 4, 5, 8, 24, 80, 160] {
            for content in contents {
                assert_eq!(
                    reference_assistant_lines(&style, width, content),
                    styled_assistant_lines(&style, width, content),
                    "width {width} content {content:?}"
                );
            }
            if width < 4 {
                continue;
            }
            let rendered = FastRenderer::new(width - style.get_horizontal_frame_size())
                .render(STREAMING_MARKDOWN_CONTENT);
            assert_eq!(
                reference_assistant_lines(&style, width, &rendered),
                styled_assistant_lines(&style, width, &rendered),
                "markdown width {width}"
            );
        }
    }
}

#[test]
fn test_styled_assistant_lines_fallback() {
    let _guard = styles::test_lock();
    let base = styles::current().assistant_message_style.clone();
    let non_plain = vec![
        ("background", base.clone().background(lipgloss::color("#24283b"))),
        ("align", base.clone().align_horizontal(Position::Right)),
        ("padding", base.clone().padding(&[1, 2])),
        ("margin", base.clone().margin(&[1, 2])),
        ("border", base.clone().border_style(lipgloss::normal_border())),
        ("no border", base.clone().border_left(false)),
        ("border top", base.clone().border_top(true)),
        ("border right", base.clone().border_right(true)),
        ("border bottom", base.clone().border_bottom(true)),
    ];
    const CONTENT: &str = "\x1b[31mred\x1b[m\n日本語 🐳\n";
    for (name, style) in non_plain {
        assert!(!styled_lines::plain_assistant_frame(&style), "{name}");
        assert_eq!(
            reference_assistant_lines(&style, 40, CONTENT),
            styled_assistant_lines(&style, 40, CONTENT),
            "{name}"
        );
    }
}

// --- transform_test.go ---

fn recording_display<F>(transform: F) -> (Arc<Display>, std::sync::mpsc::Receiver<Input>)
where
    F: Fn(&str) -> String + Send + Sync + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = Arc::new(Mutex::new(tx));
    let tf: Transformer = Arc::new(move |input: &Input| {
        let _ = tx.lock().unwrap().send(input.clone());
        Ok(transform(&input.markdown))
    });
    let display = Display::new(vec![tf]);
    display.start();
    (display, rx)
}

fn render_transformed(display: &Arc<Display>, mv: &mut MessageView) -> String {
    let mut changed = display.changed();
    let _ = mv.render(60);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), changed.changed())
            .await
            .expect("transform did not complete")
            .expect("watch channel closed");
    });
    let (refreshed, _) = mv.refresh_markdown();
    assert!(refreshed);
    mv.render(60)
}

#[test]
fn test_markdown_display_is_display_only() {
    let _guard = styles::test_lock();
    let (display, inputs) = recording_display(|md| md.replace("[[Done]]", "\x1b[32mDone\x1b[0m"));
    let msg = make_agent_msg(MessageType::Assistant, "root", "[[Done]]");
    let mut mv = MessageView::new(AnimRuntime::new(), msg.clone())
        .with_markdown_display(Arc::clone(&display));

    let rendered = render_transformed(&display, &mut mv);
    assert!(rendered.contains("\x1b[32mDone"));
    assert!(!ansi::strip(&rendered).contains("[[Done]]"));
    assert_eq!("[[Done]]", mv.message().content);
    let first_input = inputs.recv().unwrap();
    assert!(!first_input.is_streaming);

    for i in 0..10 {
        mv.set_hovered(i % 2 == 0);
        let _ = mv.render(60);
    }
    let (refreshed, _) = mv.refresh_markdown();
    assert!(!refreshed);
    assert!(inputs.try_recv().is_err());
    display.stop();
}

#[test]
fn test_markdown_display_streaming_state() {
    let _guard = styles::test_lock();
    let (display, inputs) = recording_display(|md| md.to_string());
    let msg = make_agent_msg(MessageType::Assistant, "root", "partial");
    let mut mv = MessageView::new(AnimRuntime::new(), msg.clone())
        .with_markdown_display(Arc::clone(&display));
    mv.set_streaming(true);
    let _ = render_transformed(&display, &mut mv);
    assert!(inputs.recv().unwrap().is_streaming);

    let _ = mv.set_message(msg);
    assert!(mv.streaming());
    mv.finalize();
    assert!(mv.streaming());
    mv.set_streaming(false);
    let mut changed = display.changed();
    let _ = mv.render(60);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), changed.changed())
            .await
            .unwrap()
            .unwrap();
    });
    assert!(!inputs.recv().unwrap().is_streaming);
    display.stop();
}

#[test]
fn test_markdown_display_disables_code_block_copy() {
    let _guard = styles::test_lock();
    let (display, _) = recording_display(|_| "```go\nreplacement\n```".to_string());
    let msg = make_agent_msg(MessageType::Assistant, "root", "```go\noriginal\n```");
    let mut mv = MessageView::new(AnimRuntime::new(), msg)
        .with_markdown_display(Arc::clone(&display));

    let rendered = render_transformed(&display, &mut mv);
    assert!(ansi::strip(&rendered).contains("replacement"));
    assert!(!rendered.contains(MESSAGE_COPY_LABEL));
    assert!(mv.code_blocks().is_empty());
    let (segments, segmented) = mv.rendered_segments(60);
    assert!(segmented);
    assert!(!segments.tail.join("\n").contains(MESSAGE_COPY_LABEL));
    assert!(mv.code_blocks().is_empty());
    assert!(mv.message().content.contains("original"));
    display.stop();
}

#[test]
fn test_markdown_display_terminal_control_safety() {
    let _guard = styles::test_lock();
    for control in ["\x1b[2J", "\x1b]52;c;cHduZWQ=\x07", "\x07", "\u{009b}2J"] {
        let ctrl = control.to_string();
        let (display, inputs) =
            recording_display(move |md| format!("\x1b[32mtrusted\x1b[0m{ctrl}\n\n{md}"));
        let source = format!("\x1b[31moriginal\x1b[0m{control}\n\n```go\nsource\n```");
        let msg = make_agent_msg(MessageType::Assistant, "root", &source);
        let mut mv = MessageView::new(AnimRuntime::new(), msg)
            .with_markdown_display(Arc::clone(&display));

        let rendered = render_transformed(&display, &mut mv);
        assert_eq!(
            "original\n\n```go\nsource\n```",
            inputs.recv().unwrap().markdown
        );
        assert!(rendered.contains("\x1b[32mtrusted"));
        assert!(!rendered.contains(control));
        assert!(!rendered.contains(MESSAGE_COPY_LABEL));
        assert!(mv.code_blocks().is_empty());
        assert_eq!(source, mv.message().content);
        let (segments, segmented) = mv.rendered_segments(60);
        assert!(segmented);
        assert!(!segments.tail.join("\n").contains(MESSAGE_COPY_LABEL));
        assert!(mv.code_blocks().is_empty());
        display.stop();
    }
}
