//! Port of `docker-agent/pkg/tui/markdown_display.go`.

use crate::markdowntransform::REFRESH_INTERVAL;
use crate::messages::MarkdownTransformedMsg;
use crate::tea::{self, Cmd};

use super::model::AppModel;

impl AppModel {
    /// Go `waitMarkdownTransform`: reports completed display transforms,
    /// batched so a restored transcript refreshes at most once per interval.
    /// The receiver is taken before views refresh, so no completion is missed.
    pub(crate) fn wait_markdown_transform(&self) -> Cmd {
        let Some(display) = &self.markdown else {
            return Cmd::none();
        };
        let mut changed = display.changed();
        changed.mark_unchanged();
        let done = self.markdown_done.clone();
        Cmd::new(async move {
            tokio::select! {
                res = changed.changed() => {
                    if res.is_err() {
                        return None;
                    }
                }
                _ = done.cancelled() => return None,
            }
            tokio::select! {
                _ = tokio::time::sleep(REFRESH_INTERVAL) => Some(tea::msg(MarkdownTransformedMsg)),
                _ = done.cancelled() => None,
            }
        })
    }

    /// Go `handleMarkdownTransformed`.
    pub(crate) fn handle_markdown_transformed(&mut self) -> Cmd {
        let wait = self.wait_markdown_transform();
        tea::batch(vec![
            wait,
            self.update_all_chats_cmd(|| tea::msg(MarkdownTransformedMsg)),
        ])
    }
}
