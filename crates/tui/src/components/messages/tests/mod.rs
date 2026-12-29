//! Tests for `components::messages`, ported 1:1 from Go `pkg/tui/components/messages/*_test.go`.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::animation::Runtime;
use crate::ansi;
use crate::core::layout::Model as LayoutModel;
use crate::service::SessionState as ServiceSessionState;
use crate::types::Message;

use super::common::{shared_message, SessionState};
use super::Model;

mod active_suffix_selection_test;
mod clipboard_test;
mod copyfeedback_test;
mod dead_copy_icons_test;
mod deferred_tail_owner_test;
mod deferred_tail_reentry_test;
mod embedded_state_test;
mod final_answer_test;
mod generated_media_test;
mod hover_stream_regression_test;
mod message_group_test;
mod messages_test;
mod reasoning_reset_test;
mod resize_test;
mod result_meta_test;
mod scroll_sync_test;
mod segmented_stream_test;
mod selection_test;
mod slack_test;
mod sticky_test;
mod sticky_work_test;
mod stop_animations_test;
mod stream_cancel_boundary_test;
mod transcript_representation_regression_test;
mod transform_test;
mod trim_test;
mod urldetect_rune_prefix_test;
mod urldetect_test;
mod work_boundaries_test;
mod work_compact_preview_test;
mod work_drag_test;
mod work_fresh_test;
mod work_integration_test;
mod work_order_test;
mod work_projection_test;

pub(super) static STICKY_TEST_LOCK: Mutex<()> = Mutex::new(());
pub(super) static CLIPBOARD_TEST_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());
pub(super) static IMAGE_TEST_LOCK: Mutex<()> = Mutex::new(());

pub(super) fn sticky_lock() -> MutexGuard<'static, ()> {
    STICKY_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) async fn clipboard_lock() -> tokio::sync::MutexGuard<'static, ()> {
    CLIPBOARD_TEST_LOCK.lock().await
}

pub(super) fn image_lock() -> MutexGuard<'static, ()> {
    IMAGE_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) fn new_state() -> Arc<dyn SessionState> {
    Arc::new(ServiceSessionState::new(None))
}

pub(super) fn new_model(width: usize, height: usize) -> Model {
    Model::new_scrollable_view(Runtime::new(), width, height, new_state(), Vec::new())
}

pub(super) fn hover_action_model(msg: Message) -> Model {
    let mut m = new_model(80, 24);
    let shared = shared_message(msg);
    let view = m.create_message_view(&shared);
    m.messages.push(shared);
    m.views.push(view);
    m.render_dirty = true;
    let _ = m.view();
    m
}

pub(super) fn find_label(m: &Model, label: &str) -> (usize, usize) {
    for (i, rendered) in m.rendered_lines.iter().enumerate() {
        let plain = ansi::strip(rendered);
        if let Some((before, _)) = plain.split_once(label) {
            return (i, ansi::string_width(before));
        }
    }
    panic!("label {label:?} not found in rendered lines");
}
