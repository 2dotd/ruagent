//! Port of `docker-agent/pkg/tui/components/message/message.go`.

mod styled_lines;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::animation::Runtime as AnimRuntime;
use crate::ansi;
use crate::components::markdown::{self, CodeBlock, FastRenderer, IncrementalRenderer};
use crate::components::spinner::{Mode as SpinnerMode, Spinner};
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::image::{self, Inline, MarkdownReference};
use crate::lipgloss;
use crate::markdowntransform::{Display, Input, Surface};
use crate::messages::{ImageRenderingChangedMsg, ThemeChangedMsg};
use crate::styles;
use crate::tea::{self, Cmd, Msg};
use crate::types::{
    AssistantMedia, Message, MessageType, AGENT_RETURN_LABEL, ERROR_RETRY_LABEL,
    MESSAGE_ACTION_SEPARATOR, MESSAGE_COPY_LABEL, USER_MESSAGE_EDIT_LABEL,
};

use styled_lines::styled_assistant_lines;

const MAX_USER_MESSAGE_LINES: usize = 30;
const COLLAPSED_USER_MESSAGE_LINES: usize = 5;

static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(1);

/// Line-oriented active assistant rendering (`AssistantSegments`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AssistantSegments {
    pub header: Vec<String>,
    pub stable: Vec<String>,
    pub tail: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct AssistantStreamLines {
    width: usize,
    stable: String,
    stable_lines: Vec<String>,
    header_key: String,
    header_lines: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct MarkdownImagesLoadedMsg {
    pub target_id: u64,
    pub requested: Vec<MarkdownReference>,
    pub images: HashMap<String, Inline>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct MarkdownImageRenderedMsg;

/// `ImageLoadTarget`: returns the view id a completed image load belongs to.
pub fn image_load_target(msg: &Msg) -> Option<u64> {
    msg.downcast_ref::<MarkdownImagesLoadedMsg>()
        .map(|m| m.target_id)
}

#[derive(Debug, Clone)]
struct MarkdownImagePlaceholder {
    token: String,
    lines: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct RenderCache {
    valid: bool,
    content: String,
    kind: MessageType,
    width: usize,
    selected: bool,
    hovered: bool,
    expanded: bool,
    editable: bool,
    result: String,
    image_id: usize,
}

/// Port of `message.messageModel`.
pub struct MessageView {
    id: u64,
    markdown: Option<Arc<Display>>,
    surface: Surface,
    markdown_version: u64,
    streaming: bool,
    message: Message,

    width: usize,
    height: usize,
    selected: bool,
    hovered: bool,
    expanded: bool,
    spinner: Spinner,

    render_cache: RenderCache,
    code_blocks: Vec<CodeBlock>,
    md_renderer: Option<IncrementalRenderer>,
    stream_lines: AssistantStreamLines,
    theme_generation: u64,
    agent_color_generation: u64,
    segment_code_blocks: Vec<CodeBlock>,
    content_buf: String,
    image_scan_offset: isize,
    finalized: bool,

    markdown_images: HashMap<String, Inline>,
    loading_images: HashSet<String>,
    markdown_image_id: usize,
}

impl MessageView {
    pub fn new(ar: Arc<AnimRuntime>, msg: Message) -> Self {
        let image_scan_offset = if msg.kind == MessageType::Assistant {
            let refs = image::markdown_references(&msg.content);
            next_unresolved_image_opener(&msg.content, 0, &refs)
        } else {
            -1
        };
        Self {
            id: NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed),
            markdown: None,
            surface: Surface::new(),
            markdown_version: 0,
            streaming: false,
            message: msg,
            width: 80,
            height: 1,
            selected: false,
            hovered: false,
            expanded: false,
            spinner: Spinner::new_themed(ar, SpinnerMode::Both, || {
                styles::current().spinner_dots_accent_style.clone()
            }),
            render_cache: RenderCache::default(),
            code_blocks: Vec::new(),
            md_renderer: None,
            stream_lines: AssistantStreamLines::default(),
            theme_generation: 0,
            agent_color_generation: 0,
            segment_code_blocks: Vec::new(),
            content_buf: String::new(),
            image_scan_offset,
            finalized: false,
            markdown_images: HashMap::new(),
            loading_images: HashSet::new(),
            markdown_image_id: 0,
        }
    }

    /// `WithMarkdownDisplay`: rewrites assistant Markdown before rendering.
    pub fn with_markdown_display(mut self, display: Arc<Display>) -> Self {
        self.markdown = Some(display);
        self
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn set_message(&mut self, msg: Message) -> Cmd {
        self.finalized = false;
        if let Some(r) = &mut self.md_renderer {
            if !msg.content.starts_with(&self.message.content) {
                r.reset();
            }
        }
        self.content_buf.clear();
        self.content_buf.push_str(&msg.content);
        self.message = msg;
        self.image_scan_offset = -1;
        self.render_cache.valid = false;
        if self.message.kind != MessageType::Assistant {
            return Cmd::none();
        }
        let refs = image::markdown_references(&self.message.content);
        self.image_scan_offset = next_unresolved_image_opener(&self.message.content, 0, &refs);
        self.load_markdown_image_references(refs)
    }

    pub fn append_content(&mut self, content: &str) -> Cmd {
        if content.is_empty() {
            return Cmd::none();
        }
        if self.content_buf.is_empty() && !self.message.content.is_empty() {
            self.content_buf.push_str(&self.message.content);
        }
        self.streaming = true;
        let old_len = self.content_buf.len();
        self.content_buf.push_str(content);
        self.message.content = self.content_buf.clone();
        self.render_cache.valid = false;

        if self.image_scan_offset < 0 {
            let mut scan_start = old_len.saturating_sub(1);
            while scan_start > 0 && !self.message.content.is_char_boundary(scan_start) {
                scan_start -= 1;
            }
            if let Some(rel) = self.message.content[scan_start..].find("![") {
                self.image_scan_offset = (scan_start + rel) as isize;
            }
        }
        if self.image_scan_offset < 0 {
            return Cmd::none();
        }
        let refs = image::markdown_references(&self.message.content);
        self.image_scan_offset = next_unresolved_image_opener(
            &self.message.content,
            self.image_scan_offset as usize,
            &refs,
        );
        self.load_markdown_image_references(refs)
    }

    fn load_markdown_images(&mut self, msg: &Message) -> Cmd {
        if msg.kind != MessageType::Assistant {
            return Cmd::none();
        }
        let refs = image::markdown_references(&msg.content);
        self.load_markdown_image_references(refs)
    }

    fn load_markdown_image_references(&mut self, refs: Vec<MarkdownReference>) -> Cmd {
        let mut pending = Vec::with_capacity(refs.len());
        for r in refs {
            if self.markdown_images.contains_key(&r.source)
                || self.loading_images.contains(&r.source)
            {
                continue;
            }
            self.loading_images.insert(r.source.clone());
            pending.push(r);
        }
        if pending.is_empty() {
            return Cmd::none();
        }
        let target_id = self.id;
        tea::Cmd(Some(Box::pin(async move {
            // Go's message.go passes context.Background() here; cancellation
            // arrives via the tea loop dropping the Cmd future.
            let ctx = ruagent_core::context::Context::background();
            let mut loaded = HashMap::new();
            for r in &pending {
                if let Some(img) = image::load_markdown_reference(&ctx, r).await {
                    loaded.insert(r.source.clone(), img);
                }
            }
            Some(Box::new(MarkdownImagesLoadedMsg {
                target_id,
                requested: pending,
                images: loaded,
            }) as Msg)
        })))
    }

    pub fn set_selected(&mut self, selected: bool) {
        if self.selected != selected {
            self.selected = selected;
            self.render_cache.valid = false;
        }
    }

    pub fn set_hovered(&mut self, hovered: bool) {
        if self.hovered != hovered {
            self.hovered = hovered;
            self.render_cache.valid = false;
        }
    }

    pub fn toggle(&mut self) {
        self.expanded = !self.expanded;
        self.render_cache.valid = false;
    }

    pub fn is_toggle_line(&mut self, line_idx: usize) -> bool {
        if self.message.kind != MessageType::User {
            return false;
        }
        let content = self
            .message
            .content
            .trim_end_matches(['\n', '\r', '\t', ' ']);
        if content.matches('\n').count() < MAX_USER_MESSAGE_LINES {
            return false;
        }
        let h = self.height(self.width);
        line_idx >= h.saturating_sub(3)
    }

    fn ensure_theme(&mut self) {
        let theme = styles::theme_generation();
        let agent = styles::agent_color_generation();
        if self.agent_color_generation != agent {
            self.agent_color_generation = agent;
            self.render_cache = RenderCache::default();
        }
        if self.theme_generation == theme {
            return;
        }
        self.theme_generation = theme;
        self.render_cache = RenderCache::default();
        self.stream_lines = AssistantStreamLines::default();
        if let Some(r) = &mut self.md_renderer {
            r.reset();
        }
    }

    pub fn rendered_segments(&mut self, width: usize) -> (AssistantSegments, bool) {
        self.ensure_theme();
        if self.message.kind != MessageType::Assistant
            || self.message.content.is_empty()
            || self.selected
            || !self.markdown_images.is_empty()
            || !self.message.assistant_media.is_empty()
        {
            return (AssistantSegments::default(), false);
        }

        let st = styles::current();
        let message_style = st.assistant_message_style.clone();
        let inner_width = width.saturating_sub(message_style.get_horizontal_frame_size());
        let display_md = self.display_markdown(inner_width);
        let has_display = self.markdown.is_some();

        let mut parts = {
            if let Some(r) = &mut self.md_renderer {
                r.set_width(inner_width);
            } else {
                self.md_renderer = Some(self.new_markdown_renderer(inner_width));
            }
            self.md_renderer
                .as_mut()
                .expect("md_renderer initialized")
                .render_parts(&display_md)
        };
        if has_display {
            parts.code_blocks.clear();
        }

        let width_changed = self.stream_lines.width != width;
        if width_changed || !parts.stable_prefix.starts_with(&self.stream_lines.stable) {
            self.stream_lines.width = width;
            self.stream_lines.stable.clear();
            self.stream_lines.stable_lines.clear();
        }
        if self.stream_lines.stable != parts.stable_prefix {
            let mut delta = &parts.stable_prefix[self.stream_lines.stable.len()..];
            if !self.stream_lines.stable.is_empty() {
                delta = delta.strip_prefix('\n').unwrap_or(delta);
            }
            self.stream_lines
                .stable_lines
                .extend(styled_assistant_lines(&message_style, width, delta));
            self.stream_lines.stable = parts.stable_prefix.clone();
        }

        let header = action_row(inner_width, self.hovered, &[MESSAGE_COPY_LABEL]);
        if self.stream_lines.header_key != header || width_changed {
            self.stream_lines.header_key = header.clone();
            self.stream_lines.header_lines = styled_assistant_lines(&message_style, width, &header);
        }
        let mut tail_lines = styled_assistant_lines(&message_style, width, &parts.mutable_tail);
        if !parts.mutable_tail.is_empty() && !parts.stable_prefix.is_empty() {
            let sep = styled_assistant_lines(&message_style, width, &" ".repeat(inner_width));
            let mut combined = sep;
            combined.extend(tail_lines);
            tail_lines = combined;
        }

        let prefix_lines = self.stream_lines.header_lines.len();
        self.segment_code_blocks.clear();
        for cb in parts.code_blocks {
            self.segment_code_blocks.push(CodeBlock {
                content: cb.content,
                line: cb.line + prefix_lines,
            });
        }
        self.code_blocks = self.segment_code_blocks.clone();

        (
            AssistantSegments {
                header: self.stream_lines.header_lines.clone(),
                stable: self.stream_lines.stable_lines.clone(),
                tail: tail_lines,
            },
            true,
        )
    }

    pub fn render(&mut self, width: usize) -> String {
        self.ensure_theme();
        let cacheable = !self.is_spinner_driven() && !self.finalized;
        if cacheable && self.render_cache.valid {
            let c = &self.render_cache;
            if c.width == width
                && c.kind == self.message.kind
                && c.selected == self.selected
                && c.hovered == self.hovered
                && c.expanded == self.expanded
                && c.editable == self.message.session_position.is_some()
                && c.content == self.message.content
                && c.image_id == self.markdown_image_id
            {
                return c.result.clone();
            }
        }

        let result = self.render_uncached(width);
        if cacheable {
            self.render_cache = RenderCache {
                valid: true,
                content: self.message.content.clone(),
                kind: self.message.kind,
                width,
                selected: self.selected,
                hovered: self.hovered,
                expanded: self.expanded,
                editable: self.message.session_position.is_some(),
                result: result.clone(),
                image_id: self.markdown_image_id,
            };
        }
        result
    }

    pub fn is_spinner_driven(&self) -> bool {
        match self.message.kind {
            MessageType::Spinner | MessageType::Loading => true,
            MessageType::Assistant => {
                self.message.content.is_empty() && self.message.assistant_media.is_empty()
            }
            _ => false,
        }
    }

    fn render_uncached(&mut self, width: usize) -> String {
        let st = styles::current();
        match self.message.kind {
            MessageType::Spinner => {
                if self.message.content.is_empty() {
                    return self.spinner.view();
                }
                let glyph = st
                    .spinner_dots_accent_style
                    .clone()
                    .margin_left(2)
                    .render(self.spinner.raw_frame());
                let sender_style = styles::agent_accent_style_for(&self.message.sender);
                format!("{glyph} {}", sender_style.render(&self.message.content))
            }
            MessageType::User => {
                let message_style = if self.selected && self.message.session_position.is_some() {
                    st.selected_user_message_style.clone()
                } else {
                    st.user_message_style.clone()
                };
                let content = format_user_content(&self.message.content, self.expanded, &st);
                let inner_width = width.saturating_sub(message_style.get_horizontal_frame_size());
                let mut labels = Vec::new();
                if self.message.session_position.is_some() {
                    labels.push(USER_MESSAGE_EDIT_LABEL);
                }
                labels.push(MESSAGE_COPY_LABEL);
                let top_row = action_row(inner_width, self.hovered || self.selected, &labels);
                message_style
                    .padding_top(0)
                    .width(width)
                    .render(&format!("{top_row}\n{content}"))
            }
            MessageType::Assistant => {
                if self.message.content.is_empty() && self.message.assistant_media.is_empty() {
                    return self.spinner.view();
                }
                let message_style = if self.selected {
                    st.selected_message_style.clone()
                } else {
                    st.assistant_message_style.clone()
                };
                let inner_render_width =
                    width.saturating_sub(message_style.get_horizontal_frame_size());
                let display_md = self.display_markdown(inner_render_width);
                let (content, placeholders) =
                    self.markdown_image_placeholders(&display_md, inner_render_width);
                let (rendered, code_blocks) =
                    self.render_assistant_markdown(&content, inner_render_width);
                let (rendered, code_blocks) =
                    replace_markdown_image_placeholders(&rendered, code_blocks, &placeholders);
                let rendered = append_assistant_media_lines(
                    &rendered,
                    &self.message.assistant_media,
                    inner_render_width,
                );

                let inner_width = width.saturating_sub(message_style.get_horizontal_frame_size());
                let top_row = action_row(
                    inner_width,
                    self.hovered || self.selected,
                    &[MESSAGE_COPY_LABEL],
                );

                const LINE_OFFSET: usize = 1;
                self.code_blocks = code_blocks
                    .into_iter()
                    .map(|cb| CodeBlock {
                        content: cb.content,
                        line: cb.line + LINE_OFFSET,
                    })
                    .collect();

                message_style
                    .width(width)
                    .render(&format!("{top_row}\n{rendered}"))
            }
            MessageType::ShellOutput => {
                let input = format!("```console\n{}\n```", self.message.content);
                let (rendered, blocks) = FastRenderer::new(width).render_with_code_blocks(&input);
                self.code_blocks = blocks;
                rendered
            }
            MessageType::Cancelled => st.warning_style.render("⚠ stream cancelled ⚠"),
            MessageType::AgentReturn => render_agent_transition(
                &self.message.sender,
                AGENT_RETURN_LABEL,
                &self.message.content,
                width,
            ),
            MessageType::AgentHandoff => {
                render_agent_transition(&self.message.sender, "─►", &self.message.content, width)
            }
            MessageType::AgentDelegation => {
                render_agent_transition(&self.message.sender, "calls", &self.message.content, width)
            }
            MessageType::Welcome => {
                let message_style = st.welcome_message_style.clone();
                let content = preserve_line_breaks(&self.message.content);
                let inner_w = width.saturating_sub(message_style.get_horizontal_frame_size());
                let (rendered, blocks) =
                    FastRenderer::new(inner_w).render_with_code_blocks(&content);
                let line_offset =
                    message_style.get_border_top_size() + message_style.get_padding()[0];
                self.code_blocks = blocks
                    .into_iter()
                    .map(|cb| CodeBlock {
                        content: cb.content,
                        line: cb.line + line_offset,
                    })
                    .collect();
                message_style
                    .width(width.saturating_sub(1))
                    .render(rendered.trim_end_matches(['\n', '\r', '\t', ' ']))
            }
            MessageType::Error => {
                let retry_hint = st.muted_style.render(ERROR_RETRY_LABEL);
                let content = format!("{}\n\n{retry_hint}", self.message.content);
                st.error_message_style
                    .clone()
                    .width(width.saturating_sub(1))
                    .render(&content)
            }
            MessageType::Loading => {
                let spinner_view = self.spinner.view();
                let spinner_width = ansi::string_width(&spinner_view) + 1;
                let max_desc_width = width.saturating_sub(spinner_width);
                let mut description = self.message.content.clone();
                if max_desc_width > 0 && ansi::string_width(&description) > max_desc_width {
                    description = ansi::truncate(&description, max_desc_width, "…");
                }
                format!("{spinner_view} {}", st.muted_style.render(&description))
            }
            _ => self.message.content.clone(),
        }
    }

    fn markdown_image_placeholders(
        &self,
        content: &str,
        width: usize,
    ) -> (String, Vec<MarkdownImagePlaceholder>) {
        let refs = image::markdown_references(content);
        let st = styles::current();
        let mut output = String::new();
        let mut placeholders = Vec::with_capacity(refs.len());
        let mut cursor = 0;
        for (i, r) in refs.iter().enumerate() {
            let Some(img) = self.markdown_images.get(&r.source) else {
                continue;
            };
            if r.start < cursor || r.end <= r.start {
                continue;
            }
            let marker_lines = image::render_markers(img, width);
            if marker_lines.is_empty() {
                continue;
            }
            let raw_name = if r.alt.is_empty() { &img.name } else { &r.alt };
            let name = markdown::strip_terminal_controls(raw_name);
            let mut lines = Vec::with_capacity(marker_lines.len() + 1);
            if !name.is_empty() {
                lines.push(format!("  {}", st.muted_style.render(&name)));
            }
            lines.extend(marker_lines);
            let token = format!("CAGENTIMAGEPLACEHOLDER{i}TOKEN");

            output.push_str(&content[cursor..r.start]);
            output.push_str(&format!("\n\n{token}\n\n"));
            cursor = r.end;
            placeholders.push(MarkdownImagePlaceholder { token, lines });
        }
        if placeholders.is_empty() {
            return (content.to_string(), Vec::new());
        }
        output.push_str(&content[cursor..]);
        (output, placeholders)
    }

    fn render_assistant_markdown(
        &mut self,
        content: &str,
        width: usize,
    ) -> (String, Vec<CodeBlock>) {
        let has_display = self.markdown.is_some();
        let (rendered, mut blocks) = if self.finalized {
            let mut r = self.new_markdown_renderer(width);
            r.render_with_code_blocks(content)
        } else {
            if let Some(r) = &mut self.md_renderer {
                r.set_width(width);
            } else {
                self.md_renderer = Some(self.new_markdown_renderer(width));
            }
            self.md_renderer
                .as_mut()
                .expect("md_renderer initialized")
                .render_with_code_blocks(content)
        };
        if has_display {
            blocks.clear();
        }
        (rendered, blocks)
    }

    fn new_markdown_renderer(&self, width: usize) -> IncrementalRenderer {
        let r = IncrementalRenderer::new(width);
        if self.markdown.is_some() {
            r.hide_copy_icon().allow_sgr()
        } else {
            r
        }
    }

    pub fn assistant_action_row(&self) -> isize {
        if self.message.kind != MessageType::Assistant
            || (self.message.content.is_empty() && self.message.assistant_media.is_empty())
        {
            -1
        } else {
            0
        }
    }

    pub fn height(&mut self, width: usize) -> usize {
        let content = self.render(width);
        content.matches('\n').count() + 1
    }

    pub fn message(&self) -> &Message {
        &self.message
    }

    pub fn code_blocks(&self) -> &[CodeBlock] {
        &self.code_blocks
    }

    pub fn stop_animation(&mut self) {
        if matches!(
            self.message.kind,
            MessageType::Spinner | MessageType::Loading
        ) {
            self.spinner.stop();
        }
    }

    pub fn finalize(&mut self) {
        if self.message.kind != MessageType::Assistant {
            return;
        }
        self.render_cache = RenderCache::default();
        self.image_scan_offset = -1;
        if let Some(r) = &mut self.md_renderer {
            r.reset();
        }
        self.md_renderer = None;
        self.finalized = true;
    }

    pub fn streaming(&self) -> bool {
        self.streaming
    }

    pub fn set_streaming(&mut self, streaming: bool) {
        if self.streaming != streaming {
            self.render_cache.valid = false;
        }
        self.streaming = streaming;
    }

    pub fn refresh_markdown(&mut self) -> (bool, Cmd) {
        let Some(display) = &self.markdown else {
            return (false, Cmd::none());
        };
        let version = display.version(&self.surface);
        if version == self.markdown_version {
            return (false, Cmd::none());
        }
        self.markdown_version = version;
        self.render_cache.valid = false;
        (true, self.load_transformed_images())
    }

    fn load_transformed_images(&mut self) -> Cmd {
        if self.message.kind != MessageType::Assistant {
            return Cmd::none();
        }
        let Some(display) = &self.markdown else {
            return Cmd::none();
        };
        let Some(transformed) = display.result(&self.surface) else {
            return Cmd::none();
        };
        let refs = image::markdown_references(&transformed);
        self.load_markdown_image_references(refs)
    }

    fn display_markdown(&self, width: usize) -> String {
        let Some(display) = &self.markdown else {
            return self.message.content.clone();
        };
        display.markdown(
            &self.surface,
            Input {
                markdown: markdown::strip_terminal_controls(&self.message.content),
                message_type: "assistant".to_string(),
                is_streaming: self.streaming,
                available_width: width.max(1),
                session_id: self.message.session_id.clone(),
                message_id: self.message.message_id.clone(),
            },
        )
    }

    pub fn has_live_render_state(&self) -> bool {
        !self.render_cache.result.is_empty() || self.md_renderer.is_some()
    }

    pub fn get_size(&self) -> (usize, usize) {
        (self.width, self.height)
    }
}

impl Sizeable for MessageView {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        if self.width != width {
            self.render_cache.valid = false;
        }
        self.width = width;
        self.height = height;
        Cmd::none()
    }
}

impl LayoutModel for MessageView {
    fn init(&mut self) -> Cmd {
        let mut cmds = Vec::new();
        if matches!(
            self.message.kind,
            MessageType::Spinner | MessageType::Loading
        ) {
            cmds.push(self.spinner.init());
        }
        let img_cmd = self.load_markdown_images(&self.message.clone());
        if !img_cmd.is_none() {
            cmds.push(img_cmd);
        }
        tea::batch(cmds)
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if msg.is::<ImageRenderingChangedMsg>() {
            self.render_cache.valid = false;
            return Cmd::none();
        }
        if msg.is::<ThemeChangedMsg>() {
            self.render_cache.valid = false;
            if let Some(r) = &mut self.md_renderer {
                r.reset();
            }
            self.stream_lines = AssistantStreamLines::default();
            return Cmd::none();
        }
        if let Some(loaded) = msg.downcast_ref::<MarkdownImagesLoadedMsg>() {
            if loaded.target_id == self.id {
                for r in &loaded.requested {
                    if !loaded.images.contains_key(&r.source) {
                        self.loading_images.remove(&r.source);
                    }
                }
                if !loaded.images.is_empty() {
                    for (k, v) in &loaded.images {
                        self.markdown_images.insert(k.clone(), v.clone());
                    }
                    self.markdown_image_id += 1;
                    self.render_cache.valid = false;
                }
                return tea::Cmd(Some(Box::pin(async {
                    Some(Box::new(MarkdownImageRenderedMsg) as Msg)
                })));
            }
        }
        if matches!(
            self.message.kind,
            MessageType::Spinner | MessageType::Loading
        ) {
            return self.spinner.update(msg);
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        self.render(self.width)
    }

    fn set_hovered(&mut self, hovered: bool) {
        MessageView::set_hovered(self, hovered);
    }

    fn set_selected(&mut self, selected: bool) {
        MessageView::set_selected(self, selected);
    }

    fn stop_animation(&mut self) {
        MessageView::stop_animation(self);
    }
}

fn next_unresolved_image_opener(
    content: &str,
    mut start: usize,
    refs: &[MarkdownReference],
) -> isize {
    while start < content.len() {
        let Some(rel) = content[start..].find("![") else {
            return -1;
        };
        let opener = start + rel;
        let resolved = refs.iter().any(|r| r.start <= opener && opener < r.end);
        if !resolved {
            return opener as isize;
        }
        start = opener + 2;
    }
    -1
}

fn format_user_content(raw: &str, expanded: bool, st: &styles::Styles) -> String {
    let c = raw.trim_end_matches(['\n', '\r', '\t', ' ']);
    if c.is_empty() {
        return raw.to_string();
    }
    let total_lines = c.matches('\n').count() + 1;
    if total_lines > MAX_USER_MESSAGE_LINES {
        if !expanded {
            let mut lines = c.split('\n');
            let visible: Vec<&str> = lines.by_ref().take(COLLAPSED_USER_MESSAGE_LINES).collect();
            let hidden_count = total_lines - COLLAPSED_USER_MESSAGE_LINES;
            let indicator = st
                .muted_style
                .render(&format!("[+] expand {hidden_count} more lines"));
            return format!("{}\n\n{indicator}", visible.join("\n"));
        }
        let indicator = st.muted_style.render("[-] collapse");
        return format!("{c}\n\n{indicator}");
    }
    c.to_string()
}

fn replace_markdown_image_placeholders(
    rendered: &str,
    mut code_blocks: Vec<CodeBlock>,
    placeholders: &[MarkdownImagePlaceholder],
) -> (String, Vec<CodeBlock>) {
    if placeholders.is_empty() {
        return (rendered.to_string(), code_blocks);
    }
    let mut by_token: HashMap<&str, &[String]> = HashMap::with_capacity(placeholders.len());
    for p in placeholders {
        by_token.insert(p.token.as_str(), &p.lines);
    }

    let lines: Vec<&str> = rendered.split('\n').collect();
    let mut result = Vec::with_capacity(lines.len());
    let mut shifts: Vec<(usize, isize)> = Vec::new();
    for (line_index, line) in lines.iter().enumerate() {
        let token = ansi::strip(line);
        let token = token.trim();
        if let Some(replacement) = by_token.get(token) {
            result.extend(replacement.iter().cloned());
            shifts.push((line_index, replacement.len() as isize - 1));
        } else {
            result.push((*line).to_string());
        }
    }
    for cb in &mut code_blocks {
        let orig = cb.line;
        for &(shift_line, delta) in &shifts {
            if shift_line < orig {
                cb.line = (cb.line as isize + delta).max(0) as usize;
            }
        }
    }
    (result.join("\n"), code_blocks)
}

fn append_assistant_media_lines(rendered: &str, media: &[AssistantMedia], width: usize) -> String {
    let mut blocks = Vec::with_capacity(media.len());
    for m in media {
        let lines = assistant_media_lines(m, width);
        if !lines.is_empty() {
            blocks.push(lines.join("\n"));
        }
    }
    if blocks.is_empty() {
        return rendered.to_string();
    }
    let joined = blocks.join("\n\n");
    let trimmed = rendered.trim_end_matches(['\n', '\r', '\t', ' ']);
    if trimmed.is_empty() {
        joined
    } else {
        format!("{trimmed}\n\n{joined}")
    }
}

fn assistant_media_lines(media: &AssistantMedia, width: usize) -> Vec<String> {
    let st = styles::current();
    if let Some(img) = &media.image {
        let markers = image::render_markers(img, width);
        if !markers.is_empty() {
            let mut lines = Vec::with_capacity(markers.len() + 1);
            let name = markdown::strip_terminal_controls(&img.name);
            if !name.is_empty() {
                lines.push(format!("  {}", st.muted_style.render(&name)));
            }
            lines.extend(markers);
            return lines;
        }
    }
    let fallback = markdown::strip_terminal_controls(&media.fallback);
    if fallback.is_empty() {
        return Vec::new();
    }
    vec![st.muted_style.clone().width(width).render(&fallback)]
}

fn action_row(inner_width: usize, show: bool, labels: &[&str]) -> String {
    if !show {
        return " ".repeat(inner_width);
    }
    let mut active = labels.to_vec();
    let mut joined = active.join(MESSAGE_ACTION_SEPARATOR);
    while active.len() > 1 && ansi::string_width(&joined) > inner_width {
        active.remove(0);
        joined = active.join(MESSAGE_ACTION_SEPARATOR);
    }
    joined = ansi::truncate(&joined, inner_width, "");
    let padding = inner_width.saturating_sub(ansi::string_width(&joined));
    let st = styles::current();
    format!("{}{}", " ".repeat(padding), st.muted_style.render(&joined))
}

fn render_agent_transition(
    from_agent: &str,
    connector: &str,
    to_agent: &str,
    width: usize,
) -> String {
    let st = styles::current();
    let line = format!(
        "{}{}{}",
        styles::agent_badge_style_for(from_agent)
            .margin_left(2)
            .render(from_agent),
        st.muted_style.render(&format!(" {connector} ")),
        styles::agent_badge_style_for(to_agent).render(to_agent)
    );
    if width == 0 {
        return line;
    }
    let wrapped = lipgloss::wrap(&line, width, "");
    wrapped
        .split('\n')
        .map(|l| ansi::truncate(l, width, ""))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn preserve_line_breaks(s: &str) -> String {
    if !s.contains('\n') {
        return preserve_indentation(s);
    }
    s.split('\n')
        .map(preserve_indentation)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn preserve_indentation(line: &str) -> String {
    if line.is_empty() || !line.starts_with(' ') {
        return line.to_string();
    }
    let leading_spaces = line.chars().take_while(|&c| c == ' ').count();
    if leading_spaces == 0 {
        return line.to_string();
    }
    format!(
        "{}{}",
        "\u{00A0}".repeat(leading_spaces),
        &line[leading_spaces..]
    )
}
