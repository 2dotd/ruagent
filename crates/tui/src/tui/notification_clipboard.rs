//! Port of `docker-agent/pkg/tui/notification_clipboard.go`.

use crate::clipboard;
use crate::tea::{self, Cmd};

/// Marks an existing notification as copied once its text reached the
/// clipboard (`notificationCopiedMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotificationCopiedMsg {
    pub(crate) id: u64,
}

/// Go `copyNotificationToClipboard`: OSC 52 plus a best-effort platform
/// clipboard write, like the conversation copy handlers.
pub(crate) fn copy_notification_to_clipboard(id: u64, text: String) -> Cmd {
    tea::sequence(vec![
        tea::set_clipboard(text.clone()),
        Cmd::from_fn(move || {
            let _ = clipboard::write(&text);
            Some(Box::new(NotificationCopiedMsg { id }))
        }),
    ])
}
