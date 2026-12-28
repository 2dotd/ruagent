//! Port of `github.com/JohannesKaufmann/html-to-markdown/v2/converter`
//! (`convert.go`, `converter.go`, `ctx.go`, `plugin.go`, `prioritized.go`,
//! `register.go`, `render.go`, `status.go`, `escape.go`) — the plugin-driven
//! conversion pipeline: pre-render passes, the render dispatch, the
//! post-render passes, and the escape / unescape machinery.
//!
//! Fidelity notes:
//!
//! - Go handlers are closures stored in `prioritizedSlice`s that are re-sorted
//!   on every read. Every handler group here has at most 12 entries, for which
//!   Go's `sort.Slice` uses insertion sort (stable), so a single stable sort
//!   per group after registration ([`Converter::finalize`]) yields the exact
//!   same order — including registration order for equal priorities.
//! - Handlers are plain `fn` pointers: the commonmark configuration is frozen
//!   (default options, see [`super::commonmark`]), so no handler needs to
//!   capture anything.
//! - `escapeMode` is always `EscapeModeSmart` (the default); the
//!   `EscapeModeDisabled` branches are unreachable through the frozen public
//!   API.
//! - The only [`Context`] value that is ever read is `"is_inside_link"`
//!   (set in `renderLink`, read in the commonmark text transform); the domain
//!   is always `""`, so `ResolveReference` never runs and only
//!   `defaultAssembleAbsoluteURL` is used.
//! - Go's `bytes.Buffer.Bytes()` is nil exactly when nothing non-empty was
//!   ever written; a Rust `Vec<u8>` is empty in exactly the same cases, so
//!   upstream's `== nil` checks become `is_empty()` checks (see
//!   [`super::textutils`]).
//! - `ConvertNode` can only fail in Go on plugin validation errors or a
//!   missing plugin — neither is reachable with the frozen base + commonmark
//!   setup, so [`convert_node`] is infallible here.

use std::collections::{HashMap, HashSet};

use crate::builtin::fetch::markdown::dom::{
    self, name_is_block_node, name_is_inline_node, node_name, Handle,
};
use crate::builtin::fetch::markdown::escape::{self, PLACEHOLDER};

/// `converter.PriorityEarly`.
pub const PRIORITY_EARLY: i32 = 100;
/// `converter.PriorityStandard`.
pub const PRIORITY_STANDARD: i32 = 500;
/// `converter.PriorityLate`.
pub const PRIORITY_LATE: i32 = 1000;

/// `converter.tagType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagType {
    /// `converter.TagTypeBlock`
    Block,
    /// `converter.TagTypeInline`
    Inline,
    /// `converter.TagTypeRemove` — removed in the _pre-render_ phase.
    Remove,
}

/// `converter.RenderStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderStatus {
    /// `converter.RenderTryNext`
    TryNext,
    /// `converter.RenderSuccess`
    Success,
}

/// `converter.HandlePreRenderFunc`.
pub type PreRenderFn = fn(&Context<'_>, &Handle);
/// `converter.HandleRenderFunc`.
pub type RenderFn = fn(&Context<'_>, &mut Writer, &Handle) -> RenderStatus;
/// `converter.HandlePostRenderFunc`.
pub type PostRenderFn = fn(&Context<'_>, &[u8]) -> Vec<u8>;
/// `converter.HandleTextTransformFunc`.
pub type TextTransformFn = fn(&Context<'_>, &str) -> String;
/// `converter.HandleUnEscapeFunc`.
pub type UnEscaper = fn(chars: &[u8], index: usize) -> i64;

/// `converter.prioritizedValue[V]`.
#[derive(Clone, Copy)]
struct Prioritized<V> {
    value: V,
    priority: i32,
}

/// `converter.Converter` — the plugin registry and the escape machinery.
pub struct Converter {
    /// `converter.markdownChars` — runes that get escape placeholders.
    markdown_chars: HashSet<char>,
    /// `converter.unEscapeHandlers` (sorted by [`Converter::finalize`]).
    unescapers: Vec<Prioritized<UnEscaper>>,
    /// `converter.tagTypes` (each list sorted by [`Converter::finalize`]).
    tag_types: HashMap<String, Vec<Prioritized<TagType>>>,
    /// `converter.preRenderHandlers` (sorted by [`Converter::finalize`]).
    pre_render_handlers: Vec<Prioritized<PreRenderFn>>,
    /// `converter.renderHandlers` (sorted by [`Converter::finalize`]).
    render_handlers: Vec<Prioritized<RenderFn>>,
    /// `converter.postRenderHandlers` (sorted by [`Converter::finalize`]).
    post_render_handlers: Vec<Prioritized<PostRenderFn>>,
    /// `converter.textTransformHandlers` (sorted by [`Converter::finalize`]).
    text_transform_handlers: Vec<Prioritized<TextTransformFn>>,
}

impl Converter {
    /// `converter.NewConverter()` with no options.
    pub fn new() -> Self {
        Converter {
            markdown_chars: HashSet::new(),
            unescapers: Vec::new(),
            tag_types: HashMap::new(),
            pre_render_handlers: Vec::new(),
            render_handlers: Vec::new(),
            post_render_handlers: Vec::new(),
            text_transform_handlers: Vec::new(),
        }
    }

    /// `converter.Register.EscapedChar(chars ...rune)`.
    pub fn register_escaped_chars(&mut self, chars: &[char]) {
        for &ch in chars {
            self.markdown_chars.insert(ch);
        }
    }

    /// `converter.Register.UnEscaper(fn, priority)`.
    pub fn register_unescaper(&mut self, f: UnEscaper, priority: i32) {
        self.unescapers.push(Prioritized { value: f, priority });
    }

    /// `converter.Register.TagType(tagName, tagType, priority)`.
    pub fn register_tag_type(&mut self, tag_name: &str, tag_type: TagType, priority: i32) {
        self.tag_types
            .entry(tag_name.to_string())
            .or_default()
            .push(Prioritized {
                value: tag_type,
                priority,
            });
    }

    /// `converter.Register.PreRenderer(fn, priority)`.
    pub fn register_pre_renderer(&mut self, f: PreRenderFn, priority: i32) {
        self.pre_render_handlers
            .push(Prioritized { value: f, priority });
    }

    /// `converter.Register.Renderer(fn, priority)`.
    pub fn register_renderer(&mut self, f: RenderFn, priority: i32) {
        self.render_handlers
            .push(Prioritized { value: f, priority });
    }

    /// `converter.Register.PostRenderer(fn, priority)`.
    pub fn register_post_renderer(&mut self, f: PostRenderFn, priority: i32) {
        self.post_render_handlers
            .push(Prioritized { value: f, priority });
    }

    /// `converter.Register.TextTransformer(fn, priority)`.
    pub fn register_text_transformer(&mut self, f: TextTransformFn, priority: i32) {
        self.text_transform_handlers
            .push(Prioritized { value: f, priority });
    }

    /// Sort every handler group by priority. Go re-sorts on every read
    /// (`getPreRenderHandlers` & friends); since all registrations happen
    /// before conversion starts, one stable sort per group is equivalent.
    pub fn finalize(&mut self) {
        self.unescapers.sort_by_key(|h| h.priority);
        self.pre_render_handlers.sort_by_key(|h| h.priority);
        self.render_handlers.sort_by_key(|h| h.priority);
        self.post_render_handlers.sort_by_key(|h| h.priority);
        self.text_transform_handlers.sort_by_key(|h| h.priority);
        for types in self.tag_types.values_mut() {
            types.sort_by_key(|t| t.priority);
        }
    }

    /// `converter.Converter.getTagType` — the first (highest-priority)
    /// registered type, falling back to the block / inline node tables.
    pub fn get_tag_type(&self, tag_name: &str) -> Option<TagType> {
        match self.tag_types.get(tag_name) {
            None => {
                if name_is_block_node(tag_name) {
                    Some(TagType::Block)
                } else if name_is_inline_node(tag_name) {
                    Some(TagType::Inline)
                } else {
                    None
                }
            }
            Some(types) if !types.is_empty() => Some(types[0].value),
            Some(_) => {
                if name_is_block_node(tag_name) {
                    Some(TagType::Block)
                } else if name_is_inline_node(tag_name) {
                    Some(TagType::Inline)
                } else {
                    None
                }
            }
        }
    }

    /// `converter.Converter.escapeContent` — insert the escaping placeholder
    /// (bell character) before every markdown-significant character.
    pub fn escape_content(&self, chars: &[u8]) -> Vec<u8> {
        // `conv.escapeMode == EscapeModeDisabled` returns `chars` unchanged;
        // the mode is always smart through the frozen API.
        let mut new_chars: Vec<u8> = Vec::with_capacity(chars.len());
        let mut index = 0;
        while index < chars.len() {
            if chars[index] == 0 {
                // For security reasons, the Unicode character U+0000 must be
                // replaced with the REPLACEMENT CHARACTER (U+FFFD).
                new_chars.extend_from_slice("\u{FFFD}".as_bytes());
                index += 1;
                continue;
            }

            let (r, _) = escape::decode_rune(&chars[index..]);

            if self.markdown_chars.contains(&r) {
                // Only the first byte of the rune gets the placeholder, like
                // Go's `append(newChars, placeholderByte, chars[index])`; the
                // byte loop continues and copies any remaining bytes as-is.
                new_chars.push(PLACEHOLDER);
                new_chars.push(chars[index]);
            } else {
                new_chars.push(chars[index]);
            }
            index += 1;
        }

        new_chars
    }

    /// `converter.Converter.unEscapeContent` — decide per placeholder whether
    /// the escaped character keeps its backslash, using the registered
    /// unescape predicates in priority order.
    pub fn un_escape_content(&self, chars: &[u8]) -> Vec<u8> {
        // `conv.escapeMode == EscapeModeDisabled` returns `chars` unchanged;
        // the mode is always smart through the frozen API.
        // `actionKeep = 0`, `actionEscape = 1`.
        let mut changes = vec![0u8; chars.len()];
        let mut index = 0;
        while index < chars.len() {
            if chars[index] != PLACEHOLDER {
                index += 1;
                continue;
            }
            if index + 1 >= chars.len() {
                break;
            }

            let skip = self.check_elements(chars, index + 1);
            if skip == -1 {
                index += 1;
                continue;
            }
            changes[index] = 1; // actionEscape
                                // Go: `index += skip - 1` followed by the loop's `index++`.
            index += skip as usize;
        }

        let mut new_chars: Vec<u8> = Vec::with_capacity(chars.len());
        for (index, &ch) in chars.iter().enumerate() {
            if ch != PLACEHOLDER {
                new_chars.push(ch);
                continue;
            }

            // What to do with this placeholder? Should we escape or not?
            if changes[index] == 1 {
                new_chars.push(b'\\');
            }
        }
        new_chars
    }

    /// `checkElements` — the first unescaper that claims the position wins.
    fn check_elements(&self, chars: &[u8], index: usize) -> i64 {
        for handler in &self.unescapers {
            let skip = (handler.value)(chars, index);
            if skip != -1 {
                return skip;
            }
        }

        -1
    }
}

/// `converter.Writer` — only the `Write*` methods of `bytes.Buffer`.
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Writer { buf: Vec::new() }
    }

    /// `bytes.Buffer.Write`.
    pub fn write(&mut self, p: &[u8]) {
        self.buf.extend_from_slice(p);
    }

    /// `bytes.Buffer.WriteByte` — unused by the frozen plugin set; kept for
    /// Writer API completeness.
    #[allow(dead_code)]
    pub fn write_byte(&mut self, c: u8) {
        self.buf.push(c);
    }

    /// `bytes.Buffer.WriteRune` — writes the UTF-8 encoding of `r`.
    pub fn write_rune(&mut self, r: char) {
        let mut tmp = [0u8; 4];
        self.buf
            .extend_from_slice(r.encode_utf8(&mut tmp).as_bytes());
    }

    /// `bytes.Buffer.WriteString`.
    pub fn write_string(&mut self, s: &str) {
        self.buf.extend_from_slice(s.as_bytes());
    }

    /// Unused by the frozen plugin set; kept for Writer API completeness.
    #[allow(dead_code)]
    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

/// `converter.Context` — the converter context. Go threads the domain and the
/// `AssembleAbsoluteURL` function through `context.Context`; here they are
/// fixed (empty domain, default function), so only the `"is_inside_link"`
/// value remains.
pub struct Context<'a> {
    conv: &'a Converter,
    /// `ctx.Value("is_inside_link")`.
    is_inside_link: bool,
}

impl<'a> Context<'a> {
    /// `converter.newConverterContext`.
    pub fn new(conv: &'a Converter) -> Self {
        Context {
            conv,
            is_inside_link: false,
        }
    }

    /// `converter.Context.GetTagType`.
    pub fn get_tag_type(&self, tag_name: &str) -> Option<TagType> {
        self.conv.get_tag_type(tag_name)
    }

    /// `converter.Context.EscapeContent`.
    pub fn escape_content(&self, content: &[u8]) -> Vec<u8> {
        self.conv.escape_content(content)
    }

    /// `converter.Context.UnEscapeContent`.
    pub fn un_escape_content(&self, content: &[u8]) -> Vec<u8> {
        self.conv.un_escape_content(content)
    }

    /// `converter.Context.AssembleAbsoluteURL` with the default function and
    /// the always-empty domain.
    pub fn assemble_absolute_url(&self, tag_name: &str, raw_url: &str) -> String {
        super::url::assemble_absolute_url(tag_name, raw_url)
    }

    /// `ctx.Value("is_inside_link").(bool)`.
    pub fn is_inside_link(&self) -> bool {
        self.is_inside_link
    }

    /// `converter.Context.WithValue("is_inside_link", true)`.
    pub fn with_inside_link(&self) -> Context<'a> {
        Context {
            conv: self.conv,
            is_inside_link: true,
        }
    }

    /// `converter.Context.RenderNodes`.
    pub fn render_nodes(&self, w: &mut Writer, nodes: &[Handle]) {
        for node in nodes {
            handle_render_node(self, w, node);
        }
    }

    /// `converter.Context.RenderChildNodes`.
    pub fn render_child_nodes(&self, w: &mut Writer, n: &Handle) {
        let children = dom::all_child_nodes(n);
        self.render_nodes(w, &children);
    }
}

/// `converter.handleRenderNodes` + `handleRenderNode`.
pub fn handle_render_node(ctx: &Context<'_>, w: &mut Writer, node: &Handle) -> RenderStatus {
    let name = node_name(node);

    // - - A: the #text node - - //
    if name == "#text" {
        return handle_render_text(ctx, w, node);
    }

    // - - B: the render handlers - - //
    for handler in &ctx.conv.render_handlers {
        let status = (handler.value)(ctx, w, node);
        if status == RenderStatus::Success {
            return status;
        }
    }

    // - - C: the fallback - - //
    handle_render_fallback(ctx, w, node)
}

/// `converter.handleRenderFallback` — block nodes get blank lines around
/// their children, everything else just renders the children.
fn handle_render_fallback(ctx: &Context<'_>, w: &mut Writer, node: &Handle) -> RenderStatus {
    let tag_name = node_name(node);
    let tag_type = ctx.get_tag_type(&tag_name);

    if tag_type == Some(TagType::Block) {
        w.write_rune('\n');
        w.write_rune('\n');
    }
    ctx.render_child_nodes(w, node);
    if tag_type == Some(TagType::Block) {
        w.write_rune('\n');
        w.write_rune('\n');
    }

    RenderStatus::Success
}

/// `converter.handleRenderText` — run the text through the text-transform
/// handlers (in priority order) and write the result.
fn handle_render_text(ctx: &Context<'_>, w: &mut Writer, node: &Handle) -> RenderStatus {
    let mut content = node.borrow().data.clone();

    for handler in &ctx.conv.text_transform_handlers {
        content = (handler.value)(ctx, &content);
    }

    w.write_string(&content);
    RenderStatus::Success
}

/// `converter.Converter.ConvertNode` — the full pipeline: pre-render passes,
/// the render of the document node, then the post-render passes.
pub fn convert_node(conv: &Converter, doc: &Handle) -> Vec<u8> {
    // Go checks `conv.getError()`, "no render handlers" and "commonmark
    // without base" here; none of those can happen with the frozen plugin
    // setup, so this port is infallible.

    let ctx = Context::new(conv);

    // Pre-Render
    for handler in &conv.pre_render_handlers {
        (handler.value)(&ctx, doc);
    }

    // Render
    let mut w = Writer::new();
    handle_render_node(&ctx, &mut w, doc);

    // Post-Render
    let mut result = w.into_bytes();
    for handler in &conv.post_render_handlers {
        result = (handler.value)(&ctx, &result);
    }

    result
}
