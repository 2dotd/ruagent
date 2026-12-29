//! Port of `docker-agent/pkg/tui/page/chat/render.go`.

use crate::lipgloss::Style;

/// Memoizes the rendered chat pane across banner/grip/sidebar-only frames (`chatPaneCache`).
#[derive(Debug, Clone, Default)]
pub(crate) struct ChatPaneCache {
    messages_view: String,
    width: usize,
    height: usize,
    generation: u64,
    rendered: String,
}

impl ChatPaneCache {
    pub(crate) fn render(
        &mut self,
        messages_view: &str,
        width: usize,
        height: usize,
        generation: u64,
        chat_style: &Style,
    ) -> &str {
        if self.generation == generation
            && self.width == width
            && self.height == height
            && self.messages_view == messages_view
            && !self.rendered.is_empty()
        {
            return &self.rendered;
        }

        self.messages_view = messages_view.to_string();
        self.width = width;
        self.height = height;
        self.generation = generation;
        self.rendered = chat_style
            .clone()
            .width(width)
            .height(height)
            .render(messages_view);
        &self.rendered
    }
}
