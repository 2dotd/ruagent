//! Port of `github.com/JohannesKaufmann/html-to-markdown/v2/plugin/commonmark`
//! (`commonmark.go`, `handle_pre_render.go`, `handle_render.go`,
//! `render_bold_italic.go`, `render_divider.go`, `render_break.go`,
//! `render_comment.go`, `render_blockquote.go`, `render_heading.go`,
//! `render_code.go`, `render_image.go`, `render_link.go`, `render_list.go`)
//! — the CommonMark rendering rules.
//!
//! Fidelity notes:
//!
//! - The plugin configuration is frozen by the public API (docker-agent calls
//!   `ConvertString` with the default options), so every `config` field is a
//!   compile-time constant with its `fillInDefaultConfig` value, and the
//!   `OptionFunc` / `validateConfig` machinery is not ported (validation
//!   always passes for the defaults). Dead config branches (`setext` headings,
//!   `skip` link behaviors, non-inlined link styles) are kept as
//!   constant-guarded code so the structure stays 1:1.
//! - Go's `bytes.TrimSpace(x) == nil` holds exactly when `x` is all
//!   whitespace or empty, so upstream's nil checks become `is_empty()` checks
//!   after a Unicode whitespace trim (verified against Go 1.26).
//! - Go's `append(marker.BytesMarkerCodeBlockNewline, indent...)` relies on
//!   the marker slice having exactly its literal capacity; this port builds a
//!   fresh vector, which is equivalent and avoids any aliasing.
//! - `escapePoundSignAtEnd` indexes `s[len(s)-2]` unconditionally in Go and
//!   would panic on a 1-byte `#`; that is unreachable because `escapeContent`
//!   always inserts the placeholder before `#`, so this port guards with
//!   `len >= 2` instead of panicking.
//! - `renderInlineCode`'s `bytes.Contains(codeContent, "\n")` branch is an
//!   empty `if` in Go (only comments) and is skipped.
//! - `renderComment` renders through `html.Render`, which for a comment node
//!   emits `<!--` + `escapeComment(data)` + `-->`; only that comment form is
//!   reachable here (all other comments are removed in pre-render), so only
//!   `escapeComment` is ported.
//! - `getCodeLanguage`'s `strings.Replace(part, "language-", "", 1)` replaces
//!   the *first occurrence anywhere* in the class part, not a prefix; ported
//!   with `replacen` to match.

use crate::builtin::fetch::markdown::converter::{
    Context, Converter, RenderStatus, Writer, PRIORITY_LATE, PRIORITY_STANDARD,
};
use crate::builtin::fetch::markdown::dom::{self, node_name, Handle, NodeType};
use crate::builtin::fetch::markdown::domutils;
use crate::builtin::fetch::markdown::{escape, textutils};

/// `config.EmDelimiter` — default `"*"`.
const EM_DELIMITER: &str = "*";
/// `config.StrongDelimiter` — default `"**"`.
const STRONG_DELIMITER: &str = "**";
/// `config.HorizontalRule` — default `"* * *"`.
const HORIZONTAL_RULE: &str = "* * *";
/// `config.BulletListMarker` — default `"-"`.
const BULLET_LIST_MARKER: &str = "-";
/// `config.CodeBlockFence` — default `` "```" ``.
const CODE_BLOCK_FENCE: &str = "```";
/// `config.DisableListEndComment` — default `false`.
const DISABLE_LIST_END_COMMENT: bool = false;
/// `config.HeadingStyle` — default `"atx"`.
const HEADING_STYLE: &str = "atx";
/// `config.LinkEmptyHrefBehavior` — default `"render"`.
const LINK_EMPTY_HREF_BEHAVIOR: &str = "render";
/// `config.LinkEmptyContentBehavior` — default `"render"`.
const LINK_EMPTY_CONTENT_BEHAVIOR: &str = "render";
/// `config.LinkStyle` — default `"inlined"`.
const LINK_STYLE: &str = "inlined";

/// `marker.BytesMarkerCodeBlockNewline` — U+F002, the placeholder for code
/// block newlines until the final post-render pass.
const CODEBLOCK_NEWLINE: [u8; 3] = [0xEF, 0x80, 0x82];

/// `commonmark.Init` — registers everything the commonmark plugin contributes.
pub fn init(conv: &mut Converter) {
    conv.register_pre_renderer(handle_pre_render, PRIORITY_STANDARD);

    // Note: Should run after "collapse" & also after "remove".
    conv.register_pre_renderer(list_end_comment_pre_render, PRIORITY_LATE + 100);

    conv.register_escaped_chars(&[
        '\\', '*', '_', '-', '+', '.', '>', '|', '$', '#', '=', '[', ']', '(', ')', '!', '~', '`',
        '"', '\'',
    ]);
    conv.register_unescaper(escape::is_italic_or_bold, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_block_quote, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_atx_header, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_setext_header, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_divider, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_ordered_list, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_unordered_list, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_image_or_link, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_fenced_code, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_inline_code, PRIORITY_STANDARD);
    conv.register_unescaper(escape::is_backslash, PRIORITY_STANDARD);

    conv.register_renderer(handle_render, PRIORITY_STANDARD);

    conv.register_text_transformer(handle_text_transform, PRIORITY_LATE);

    conv.register_post_renderer(handle_post_render_codeblock_newline, PRIORITY_LATE);
}

/// `commonmark.handlePostRenderCodeBlockNewline` — turn the U+F002 code-block
/// newline markers back into real newlines.
fn handle_post_render_codeblock_newline(_ctx: &Context<'_>, content: &[u8]) -> Vec<u8> {
    let mut out = content.to_vec();
    textutils::replace_all_bytes(&mut out, &CODEBLOCK_NEWLINE, b"\n");
    out
}

/// `commonmark.handleTextTransform` — inside links, un-escape the `]` that
/// follows an escaping placeholder.
fn handle_text_transform(ctx: &Context<'_>, content: &str) -> String {
    if ctx.is_inside_link() {
        // Go: `strings.Replace(content, string(marker.MarkerEscaping)+`]`, `\]`, -1)`
        // where `marker.MarkerEscaping` is the bell character.
        return content.replace("\u{7}]", "\\]");
    }

    content.to_string()
}

/// The inline list-end-comment pre-renderer registered by `Init`
/// (Go uses an anonymous closure here).
fn list_end_comment_pre_render(_ctx: &Context<'_>, doc: &Handle) {
    if DISABLE_LIST_END_COMMENT {
        // Early return if the feature is unwanted.
        return;
    }

    domutils::add_list_end_comments(doc);
}

// ---------------------------------------------------------------------------
// handle_pre_render.go — name predicates + pass order
// ---------------------------------------------------------------------------

fn name_is_bold(node: &Handle) -> bool {
    let name = node_name(node);
    name == "strong" || name == "b"
}
fn name_is_italic(node: &Handle) -> bool {
    let name = node_name(node);
    name == "em" || name == "i"
}

fn name_is_bold_or_italic(node: &Handle) -> bool {
    name_is_bold(node) || name_is_italic(node)
}
fn name_is_both_bold_or_italic(a: &Handle, b: &Handle) -> bool {
    if name_is_bold(a) && name_is_bold(b) {
        return true;
    }
    if name_is_italic(a) && name_is_italic(b) {
        return true;
    }

    false
}

fn name_is_pre(node: &Handle) -> bool {
    node_name(node) == "pre"
}
fn name_is_inline_code(node: &Handle) -> bool {
    let name = node_name(node);
    // The upstream Go list repeats "code"; the duplicate is dropped here
    // (same behavior, one comparison fewer).
    name == "code" || name == "samp" || name == "kbd" || name == "tt" || name == "var"
}

fn name_is_link(node: &Handle) -> bool {
    node_name(node) == "a"
}

fn name_is_both_link(a: &Handle, b: &Handle) -> bool {
    node_name(a) == "a" && node_name(b) == "a"
}

fn name_is_heading(node: &Handle) -> bool {
    matches!(
        node_name(node).as_str(),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
    )
}

/// `commonmark.handlePreRender` — the tree-normalization passes, in the exact
/// upstream order.
fn handle_pre_render(_ctx: &Context<'_>, doc: &Handle) {
    domutils::rename_fake_spans(doc);

    // - - - Bold / Italic - - - //
    domutils::remove_redundant(doc, &name_is_both_bold_or_italic);
    domutils::merge_adjacent(doc, &name_is_bold_or_italic);

    // - - - Code - - - //
    domutils::remove_empty_code(doc);
    domutils::swap_tags(doc, &name_is_inline_code, &name_is_pre);
    domutils::merge_adjacent(doc, &name_is_inline_code);

    domutils::add_space(doc, &name_is_bold_or_italic, &name_is_inline_code);

    // - - - Link - - - //
    domutils::remove_redundant(doc, &name_is_both_link);
    domutils::swap_tags(doc, &name_is_bold_or_italic, &name_is_link);

    // - - - Heading - - - //
    domutils::swap_tags(doc, &name_is_link, &name_is_heading);
    domutils::leaf_block_alternatives(doc);

    // - - - List - - - //
    domutils::move_list_items(doc);
}

// ---------------------------------------------------------------------------
// handle_render.go — the render dispatch
// ---------------------------------------------------------------------------

/// `commonmark.handleRender` — the single render handler registered by the
/// plugin; returns [`RenderStatus::TryNext`] for names it doesn't own.
pub fn handle_render(ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    match node_name(n).as_str() {
        "strong" | "b" | "em" | "i" => render_bold_italic(ctx, w, n),
        "hr" => render_divider(ctx, w, n),
        "br" => render_break(ctx, w, n),
        "ul" | "ol" => render_list_container(ctx, w, n),

        "pre" => render_block_code(ctx, w, n),
        "code" | "var" | "samp" | "kbd" | "tt" => render_inline_code(ctx, w, n),

        "blockquote" => render_blockquote(ctx, w, n),

        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => render_heading(ctx, w, n),

        "img" => render_image(ctx, w, n),

        "a" => render_link(ctx, w, n),

        "#comment" => render_comment(ctx, w, n),

        _ => RenderStatus::TryNext,
    }
}

// ---------------------------------------------------------------------------
// render_bold_italic.go
// ---------------------------------------------------------------------------

/// `commonmark.getDelimiter`.
fn get_delimiter(n: &Handle) -> &'static [u8] {
    match node_name(n).as_str() {
        "strong" | "b" => STRONG_DELIMITER.as_bytes(),
        "em" | "i" => EM_DELIMITER.as_bytes(),
        _ => b"",
    }
}

fn render_bold_italic(ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    let mut buf = Writer::new();
    ctx.render_child_nodes(&mut buf, n);

    // Depending on the options & whether it is bold or italic there is going
    // to be a different delimiter.
    let delimiter = get_delimiter(n);
    let content = buf.into_bytes();

    // If there is a newline character between the start and end delimiter the
    // delimiters won't be recognized. Either we remove all newline characters
    // OR on _every_ line we put start & end delimiters.
    let content = textutils::delimiter_for_every_line(&content, delimiter);

    w.write(&content);

    RenderStatus::Success
}

// ---------------------------------------------------------------------------
// render_divider.go
// ---------------------------------------------------------------------------

fn render_divider(_ctx: &Context<'_>, w: &mut Writer, _n: &Handle) -> RenderStatus {
    w.write_string("\n\n");
    w.write_string(HORIZONTAL_RULE);
    w.write_string("\n\n");

    RenderStatus::Success
}

// ---------------------------------------------------------------------------
// render_break.go
// ---------------------------------------------------------------------------

fn render_break(_ctx: &Context<'_>, w: &mut Writer, _n: &Handle) -> RenderStatus {
    // Render a "hard line break".
    w.write_string("  \n");
    RenderStatus::Success
}

// ---------------------------------------------------------------------------
// render_comment.go
// ---------------------------------------------------------------------------

fn render_comment(_ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    let data = n.borrow().data.clone();

    if data == domutils::LIST_END_COMMENT_DATA {
        // We definitely want to render the list end comments that were just
        // added.
        w.write_rune('\n');
        w.write_rune('\n');
        // `html.Render(w, n)` for a comment node:
        w.write_string("<!--");
        write_escaped_comment(w, &data);
        w.write_string("-->");
        w.write_rune('\n');
        w.write_rune('\n');
        return RenderStatus::Success;
    }

    // Fallback to the normal settings for comments.
    RenderStatus::TryNext
}

/// `html.escapeComment` — escape `&`, and `>` only when it could end the
/// comment (after `!` or `-`, or at the very start of the data).
fn write_escaped_comment(w: &mut Writer, s: &str) {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return;
    }

    let mut i = 0;
    for j in 0..bytes.len() {
        let escaped: &[u8] = match bytes[j] {
            b'&' => b"&amp;",

            b'>' => {
                if j > 0 {
                    let prev = bytes[j - 1];
                    if prev != b'!' && prev != b'-' {
                        continue;
                    }
                }
                b"&gt;"
            }

            _ => continue,
        };

        if i < j {
            w.write(&bytes[i..j]);
        }
        w.write(escaped);
        i = j + 1;
    }

    if i < bytes.len() {
        w.write(&bytes[i..]);
    }
}

// ---------------------------------------------------------------------------
// render_blockquote.go
// ---------------------------------------------------------------------------

fn render_blockquote(ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    let mut buf = Writer::new();
    ctx.render_child_nodes(&mut buf, n);

    let content = buf.into_bytes();
    let content = textutils::trim_space(&content);
    if content.is_empty() {
        // Go: `content == nil` — `bytes.TrimSpace` returns nil exactly for
        // all-whitespace (or empty) input.
        return RenderStatus::Success;
    }

    let content = textutils::trim_consecutive_newlines(content);
    let content = textutils::trim_unnecessary_hard_line_breaks(&content);
    let content = textutils::prefix_lines(&content, b"> ");

    w.write_rune('\n');
    w.write_rune('\n');
    w.write(&content);
    w.write_rune('\n');
    w.write_rune('\n');

    RenderStatus::Success
}

// ---------------------------------------------------------------------------
// render_heading.go
// ---------------------------------------------------------------------------

/// Go's `multipleSpacesR` (`  +` → `" "`): runs of two or more ASCII spaces
/// collapse to a single space. The regex crate is str-only, so this is an
/// equivalent byte scan.
fn collapse_multiple_spaces(content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len());
    let mut i = 0;
    while i < content.len() {
        if content[i] == b' ' {
            let mut j = i;
            while j < content.len() && content[j] == b' ' {
                j += 1;
            }
            if j - i >= 2 {
                out.push(b' ');
            } else {
                out.extend_from_slice(&content[i..j]);
            }
            i = j;
        } else {
            out.push(content[i]);
            i += 1;
        }
    }
    out
}

fn setext_underline(level: i32, width: usize) -> Vec<u8> {
    let ch = if level == 1 { b'=' } else { b'-' };
    vec![ch; width]
}

fn atx_prefix(level: i32) -> Vec<u8> {
    vec![b'#'; level as usize]
}

fn get_heading_level(name: &str) -> i32 {
    match name {
        "h1" => 1,
        "h2" => 2,
        "h3" => 3,
        "h4" => 4,
        "h5" => 5,
        "h6" => 6,
        _ => 6,
    }
}

/// `runeCount` — count runes, skipping the escaping marker.
fn rune_count(chars: &[u8]) -> usize {
    // Go: `runeCount([]rune(string(part)))` — invalid bytes each become one
    // U+FFFD rune, exactly like the lossy conversion here.
    String::from_utf8_lossy(chars)
        .chars()
        .filter(|&c| c != '\u{7}') // marker.MarkerEscaping
        .count()
}

fn get_underline_width(content: &[u8], min_val: usize) -> usize {
    let mut width = 0;

    for part in textutils::split_bytes(content, b'\n') {
        // Count how wide the line should be, while using the rune count to
        // correctly count ä, ö, ...
        let w = rune_count(part);
        if w > width {
            width = w;
        }
    }

    // Technically the minimum value is only one character, but one dash could
    // easily trigger a heading.
    if width < min_val {
        return min_val;
    }

    width
}

/// `escapePoundSignAtEnd` — force-escape a trailing `#` by overriding its
/// placeholder with a backslash.
///
/// -1 `#`, -2 placeholder, -3 maybe `\`.
fn escape_pound_sign_at_end(s: &mut [u8]) {
    if s.is_empty() || s[s.len() - 1] != b'#' {
        // We don't have a # at the end, so there is no work to do...
        return;
    }
    if s.len() >= 3 && s[s.len() - 3] == b'\\' {
        // It is already escaped, so there is no work to do...
        return;
    }

    // Because we have a # at the end, we should manually force the escaping
    // by overriding the placeholder.
    // (Go indexes `s[len(s)-2]` unconditionally; a 1-byte `#` would panic
    // there, but it is unreachable — `escape_content` always precedes `#`
    // with the placeholder.)
    if s.len() >= 2 {
        s[s.len() - 2] = b'\\';
    }
}

fn render_heading(ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    let level = get_heading_level(&node_name(n));

    let mut buf = Writer::new();
    ctx.render_child_nodes(&mut buf, n);
    let mut content = buf.into_bytes();

    if textutils::trim_space(&content).is_empty() {
        return RenderStatus::Success;
    }

    if HEADING_STYLE == "setext" && level < 3 {
        // Note: We don't want to use `TrimUnnecessaryHardLineBreaks` here,
        // since `EscapeMultiLine` also takes care of newlines.
        content = textutils::trim_consecutive_newlines(&content);
        content = textutils::escape_multiline(&content);

        let width = get_underline_width(&content, 3);
        let underline = setext_underline(level, width);

        w.write_string("\n\n");
        w.write(&content);
        w.write_rune('\n');
        w.write(&underline);
        w.write_string("\n\n");
    } else {
        textutils::replace_all_bytes(&mut content, b"\n", b" ");
        textutils::replace_all_bytes(&mut content, b"\r", b" ");
        // Replace multiple spaces by one space.
        content = collapse_multiple_spaces(&content);

        content = textutils::trim_space(&content).to_vec();

        // A # sign at the end would be removed otherwise.
        escape_pound_sign_at_end(&mut content);

        w.write_string("\n\n");
        w.write(&atx_prefix(level));
        w.write_rune(' ');
        w.write(&content);
        w.write_string("\n\n");
    }

    RenderStatus::Success
}

// ---------------------------------------------------------------------------
// render_code.go
// ---------------------------------------------------------------------------

fn render_inline_code(_ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    // TODO: configure delimeter in options?
    let fence_char = '`';

    let (code_content, _info_string) = get_code_without_tags(n);

    // TODO: configurable function to decide if inline or block?
    // (Go's `bytes.Contains(codeContent, "\n")` branch is empty — skipped.)

    if textutils::trim_space(&code_content).is_empty() {
        // Go: `bytes.TrimSpace(codeContent) == nil`. No stripping occurs if
        // the code span contains _only_ spaces.
        w.write_rune(fence_char);
        w.write(&code_content);
        w.write_rune(fence_char);
        return RenderStatus::Success;
    }

    // Newlines in the text aren't great, since this is inline code and not a
    // code block. Newlines will be stripped anyway in the browser, but it
    // won't be recognized as code from the markdown parser when there is more
    // than one newline.
    let code_content = textutils::collapse_inline_code_content(&code_content);

    let mut code = String::from_utf8_lossy(&code_content).into_owned();

    let mut max_count = textutils::calculate_code_fence_occurrences(fence_char, &code);
    max_count += 1;

    let fence: String = std::iter::repeat_n(fence_char, max_count).collect();

    // Code contains a backtick as first character.
    if code.starts_with('`') {
        code = format!(" {}", code);
    }
    // Code contains a backtick as last character.
    if code.ends_with('`') {
        code = format!("{} ", code);
    }

    w.write_string(&fence);
    w.write_string(&code);
    w.write_string(&fence);

    RenderStatus::Success
}

fn render_block_code(_ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    let (mut code, info_string) = get_code_without_tags(n);

    if code.ends_with(b"\n") {
        code.truncate(code.len() - 1);
    }

    let fence_char = CODE_BLOCK_FENCE
        .chars()
        .next()
        .expect("CodeBlockFence is never empty");
    let code_str = String::from_utf8_lossy(&code);
    let fence = textutils::calculate_code_fence(fence_char, &code_str);

    // We want to keep the original content inside the code block untouched.
    // Because multiple newlines would be trimmed, we temporarily replace it
    // with another character.
    textutils::replace_all_bytes(&mut code, b"\n", &CODEBLOCK_NEWLINE);

    w.write_string("\n\n");
    w.write_string(&fence);
    w.write_string(&info_string);
    w.write_rune('\n');
    w.write(&code);
    w.write_rune('\n');
    w.write_string(&fence);
    w.write_string("\n\n");

    RenderStatus::Success
}

/// `getCodeLanguage` — the first class part containing `"language-"` or
/// `"lang-"`, with the first occurrence of either token removed (anywhere in
/// the part, like Go's `strings.Replace(..., 1)`).
fn get_code_language(n: &Handle) -> String {
    let class = dom::get_attribute_or(n, "class", "");

    for part in class.split(' ') {
        if !part.contains("language-") && !part.contains("lang-") {
            continue;
        }

        let part = part.replacen("language-", "", 1);
        let part = part.replacen("lang-", "", 1);

        return part;
    }

    String::new()
}

/// `getCodeWithoutTags` — collect the text content of the node tree (mapping
/// `br` / `div` to newlines, skipping style / script / textarea) and extract
/// the info string from the first code / pre element.
fn get_code_without_tags(start_node: &Handle) -> (Vec<u8>, String) {
    let mut buf: Vec<u8> = Vec::new();
    let mut info_string = String::new();

    fn f(buf: &mut Vec<u8>, info_string: &mut String, n: &Handle) {
        let node = n.borrow();

        if node.node_type == NodeType::Element && (node.data == "code" || node.data == "pre") {
            // TODO: what if multiple elements have an info string?
            if info_string.is_empty() {
                *info_string = get_code_language(n);
            }
        }

        // - - - //

        if node.node_type == NodeType::Element
            && (node.data == "style" || node.data == "script" || node.data == "textarea")
        {
            return;
        }
        if node.node_type == NodeType::Element && (node.data == "br" || node.data == "div") {
            buf.push(b'\n');
        }

        if node.node_type == NodeType::Text {
            buf.extend_from_slice(node.data.as_bytes());
            return;
        }

        drop(node);
        for c in dom::all_child_nodes(n) {
            f(buf, info_string, &c);
        }
    }

    f(&mut buf, &mut info_string, start_node);

    (buf, info_string)
}

// ---------------------------------------------------------------------------
// render_image.go
// ---------------------------------------------------------------------------

/// `escapeAlt` — escape `[` / `]` in the alt text unless already escaped by a
/// preceding backslash (checked on the *original* previous byte).
fn escape_alt(alt_string: &str) -> String {
    let alt = alt_string.as_bytes();

    let mut buf: Vec<u8> = Vec::with_capacity(alt.len());
    for i in 0..alt.len() {
        if alt[i] == b'[' || alt[i] == b']' {
            let prev_index = i as isize - 1;
            if prev_index < 0 || alt[prev_index as usize] != b'\\' {
                buf.push(b'\\');
            }
        }
        buf.push(alt[i]);
    }

    // Only ASCII backslashes are inserted into valid UTF-8, so the lossy
    // round-trip cannot alter the bytes.
    String::from_utf8_lossy(&buf).into_owned()
}

fn render_image(ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    let mut src = dom::get_attribute_or(n, "src", "");
    src = src.trim().to_string();
    if src.is_empty() {
        return RenderStatus::TryNext;
    }

    let src = ctx.assemble_absolute_url("img", &src);

    let mut title = dom::get_attribute_or(n, "title", "");
    title = title.replace('\n', " ");

    let mut alt = dom::get_attribute_or(n, "alt", "");
    alt = alt.replace('\n', " ");

    // The alt description will be placed between two square brackets `[alt]`
    // so make sure that those characters are escaped.
    let alt = escape_alt(&alt);

    w.write_rune('!');
    w.write_rune('[');
    w.write_string(&alt);
    w.write_rune(']');
    w.write_rune('(');
    w.write_string(&src);
    if !title.is_empty() {
        // The destination and title must be seperated by a space.
        w.write_rune(' ');
        w.write(&textutils::surround_by_quotes(title.as_bytes()));
    }
    w.write_rune(')');

    RenderStatus::Success
}

// ---------------------------------------------------------------------------
// render_link.go
// ---------------------------------------------------------------------------

/// `commonmark.link` — the parts of an inlined link.
struct Link<'a> {
    before: &'a [u8],
    content: &'a [u8],
    after: &'a [u8],

    href: String,
    title: String,
}

/// `commonmark.renderLinkInlined`.
fn render_link_inlined(w: &mut Writer, l: &Link<'_>) -> RenderStatus {
    w.write(l.before);
    w.write_rune('[');
    w.write(l.content);
    w.write_rune(']');
    w.write_rune('(');
    w.write_string(&l.href);
    if !l.title.is_empty() {
        // The destination and title must be separated by a space.
        w.write_rune(' ');
        w.write(&textutils::surround_by_quotes(l.title.as_bytes()));
    }
    w.write_rune(')');
    w.write(l.after);

    RenderStatus::Success
}

fn render_link(ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    let ctx = ctx.with_inside_link();

    let mut href = dom::get_attribute_or(n, "href", "");

    href = href.trim().to_string();
    let href = ctx.assemble_absolute_url("a", &href);

    if href.is_empty() && LINK_EMPTY_HREF_BEHAVIOR == "skip" {
        // There is *no href* for the link. Now we have two options:
        // Continue rendering as a link OR skip to let other renderers take
        // over. (Unreachable: the behavior is frozen to "render".)
        return RenderStatus::TryNext;
    }

    let mut title = dom::get_attribute_or(n, "title", "");
    title = title.replace('\n', " ");

    let mut buf = Writer::new();
    ctx.render_child_nodes(&mut buf, n);
    let content = buf.into_bytes();

    if textutils::trim_space(&content).is_empty() && LINK_EMPTY_CONTENT_BEHAVIOR == "skip" {
        // There is *no content* inside the link. Now we have two options:
        // Continue rendering as a link OR skip to let other renderers take
        // over. (Unreachable: the behavior is frozen to "render".)
        return RenderStatus::TryNext;
    }

    if href.is_empty() {
        // A link without href is valid, like e.g. [text]()
        // But a title would make it invalid.
        title = String::new();
    }

    let (left_extra, trimmed, right_extra) = textutils::surrounding_spaces(&content);

    // Note: We don't want to use `TrimUnnecessaryHardLineBreaks` here,
    // since `EscapeMultiLine` also takes care of newlines.
    let trimmed = textutils::trim_consecutive_newlines(trimmed);
    let trimmed = textutils::escape_multiline(&trimmed);

    let l = Link {
        before: left_extra,
        content: &trimmed,
        after: right_extra,
        href,
        title,
    };

    if LINK_STYLE == "inlined" {
        return render_link_inlined(w, &l);
    }
    RenderStatus::TryNext
}

// ---------------------------------------------------------------------------
// render_list.go
// ---------------------------------------------------------------------------

/// `getStartAt` — Go's `strconv.Atoi` accepts an optional sign and digits and
/// fails on anything else (including overflow), exactly like `parse::<i64>`.
fn get_start_at(node: &Handle) -> i64 {
    let start_val = dom::get_attribute_or(node, "start", "1");
    start_val.parse::<i64>().unwrap_or(1)
}

/// Go's `fmt.Sprintf("%0{maxLen}d", value)` — zero-padding with the sign
/// placed before the padding.
fn format_list_number(value: i64, width: usize) -> String {
    let s = value.to_string();
    if s.len() >= width {
        return s;
    }
    let pad = "0".repeat(width - s.len());
    if let Some(rest) = s.strip_prefix('-') {
        format!("-{}{}", pad, rest)
    } else {
        format!("{}{}", pad, s)
    }
}

/// `commonmark.getPrefixFunc`.
fn get_prefix_func(n: &Handle, slice_length: usize) -> impl Fn(usize) -> String {
    let start_at = get_start_at(n);
    let is_ul = n.borrow().data == "ul";

    move |slice_index: usize| {
        if is_ul {
            return format!("{} ", BULLET_LIST_MARKER);
        }

        let current_index = start_at + slice_index as i64;
        let last_index = start_at + slice_length as i64 - 1;
        let max_length = last_index.to_string().len();

        // Pad the numbers so that all prefix numbers in the list take up the
        // same space. `%02d.` -> "01. "
        format!("{}. ", format_list_number(current_index, max_length))
    }
}

fn render_multi_line_list_item(w: &mut Writer, content: &[u8], indent_count: usize) {
    let lines = textutils::split_bytes(content, b'\n');
    let indent: Vec<u8> = vec![b' '; indent_count];

    let mut indented_codeblock_newline = CODEBLOCK_NEWLINE.to_vec();
    indented_codeblock_newline.extend_from_slice(&indent);

    for (i, line) in lines.iter().enumerate() {
        // Add indent to code block newlines.
        let mut line = line.to_vec();
        textutils::replace_all_bytes(&mut line, &CODEBLOCK_NEWLINE, &indented_codeblock_newline);

        if i != 0 {
            // The first line is already indented through the prefix, all
            // other lines need the correct amount of spaces.
            w.write(&indent);
        }
        w.write(&line);

        if i + 1 < lines.len() {
            w.write_rune('\n');
        }
    }
}

fn render_list_container(ctx: &Context<'_>, w: &mut Writer, n: &Handle) -> RenderStatus {
    let children = dom::all_child_nodes(n);
    let mut items: Vec<Vec<u8>> = Vec::with_capacity(children.len());

    for child in &children {
        let mut buf = Writer::new();
        ctx.render_nodes(&mut buf, std::slice::from_ref(child));

        let mut content = buf.into_bytes();
        content = textutils::trim_space(&content).to_vec();
        if content.is_empty() {
            // Go: `content == nil` — `bytes.TrimSpace` returns nil exactly
            // for all-whitespace (or empty) input.
            continue;
        }

        items.push(content);
    }

    if items.is_empty() {
        return RenderStatus::Success;
    }

    let get_prefix = get_prefix_func(n, items.len());
    let indent_count = get_prefix(0).chars().count();

    w.write_string("\n\n");
    for (i, item) in items.iter().enumerate() {
        w.write_string(&get_prefix(i));

        let item = textutils::trim_consecutive_newlines(item);
        let item = textutils::trim_unnecessary_hard_line_breaks(&item);
        let item = ctx.un_escape_content(&item);

        // An item might have different lines that each must be indented with
        // the correct count of spaces.
        render_multi_line_list_item(w, &item, indent_count);

        if i + 1 < items.len() {
            w.write_rune('\n');
        }
    }
    w.write_string("\n\n");

    RenderStatus::Success
}
