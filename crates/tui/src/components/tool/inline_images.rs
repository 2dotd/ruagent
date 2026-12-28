//! Port of `pkg/tui/components/tool`'s `inline_images.go`: the wrapper
//! that appends kitty image markers below a tool view's content.
//!
//! Deviations: Go's `inlineImagesModel` also re-dispatches an optional
//! `ExpandedView()` (anonymous interface) and implements
//! `StopAnimation()` via `animation.StopView`. The Rust `layout::Model`
//! has no optional-view dispatch or stop hook yet, so this wrapper
//! exposes inherent `expanded_view`/`collapsed_view` delegating to the
//! inner model and skips the stop hook; the chat wave wires animation
//! teardown directly when it lands.

use std::sync::Arc;

use crate::core::layout::{Model, Sizeable};
use crate::image::{self, Inline};
use crate::service::SessionStateReader;
use crate::tea::Cmd;

/// Go's `inlineImagesModel`.
pub(super) struct InlineImagesModel {
    pub(super) model: Box<dyn Model>,
    pub(super) images: Vec<Inline>,
    session_state: Arc<dyn SessionStateReader>,
    pub(super) width: usize,
}

/// Go's `withInlineImages`: wraps the model only when it has images.
pub(super) fn with_inline_images(
    model: Box<dyn Model>,
    images: Vec<Inline>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    if images.is_empty() {
        return model;
    }
    Box::new(InlineImagesModel {
        model,
        images,
        session_state,
        width: 0,
    })
}

impl Model for InlineImagesModel {
    fn init(&mut self) -> Cmd {
        self.model.init()
    }

    fn update(&mut self, msg: crate::tea::Msg) -> Cmd {
        self.model.update(msg)
    }

    fn view(&mut self) -> String {
        let content = self.model.view();
        self.render(content)
    }

    fn collapsed_view(&mut self) -> String {
        InlineImagesModel::collapsed_view(self)
    }

    fn expanded_view(&mut self) -> String {
        InlineImagesModel::expanded_view(self)
    }

    fn stop_animation(&mut self) {
        self.model.stop_animation();
    }
}

impl Sizeable for InlineImagesModel {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.width = width;
        self.model.set_size(width, height)
    }
}

impl InlineImagesModel {
    /// Go's `ExpandedView`: renders the inner expanded view with the
    /// image markers. Without the optional-view dispatch the inner
    /// model has no distinct expanded form yet, so this renders the
    /// regular view (ledgered deviation). Unused until the chat wave
    /// wires expanded reasoning blocks.
    #[allow(dead_code)]
    pub(super) fn expanded_view(&mut self) -> String {
        let content = self.model.view();
        self.render(content)
    }

    /// Go's `CollapsedView`: the inner collapsed view when available,
    /// else the regular view (unrendered — no markers, matching Go's
    /// branch that returns `m.model.View()` raw). Unused until the chat
    /// wave wires collapsed reasoning blocks.
    #[allow(dead_code)]
    pub(super) fn collapsed_view(&mut self) -> String {
        self.model.view()
    }

    /// Go's `(*inlineImagesModel).render`.
    fn render(&self, content: String) -> String {
        if self.session_state.hide_tool_results() {
            return content;
        }
        let mut parts: Vec<String> = Vec::with_capacity(self.images.len() + 1);
        let content = content.trim_end_matches('\n');
        if !content.is_empty() {
            parts.push(content.to_string());
        }
        for img in &self.images {
            let lines = image::render_markers(img, self.width);
            if !lines.is_empty() {
                parts.push(lines.join("\n"));
            }
        }
        parts.join("\n")
    }
}
