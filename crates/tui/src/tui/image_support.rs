//! Port of `docker-agent/pkg/tui/image_support.go`.

use crate::image;
use crate::messages::ImageRenderingChangedMsg;
use crate::tea::{self, Cmd};

use super::model::AppModel;

impl AppModel {
    /// Go `syncImageRendering`: publishes the writer's rendering state and,
    /// when it flipped, invalidates every chat's cached image rows.
    pub(crate) fn sync_image_rendering(&mut self, before: bool) -> Cmd {
        let Some(writer) = self.image_writer.as_ref() else {
            return Cmd::none();
        };
        let enabled = writer.rendering_enabled();
        image::set_rendering_enabled(enabled);
        if before == enabled {
            return Cmd::none();
        }
        self.update_all_chats_cmd(|| tea::msg(ImageRenderingChangedMsg))
    }
}
