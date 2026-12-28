//! Port of docker-agent `pkg/tui/messages/session.go`.

use ruagent_runtime::session::Message as SessionMessage;

/// Represents content attached to a message (`Attachment`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Attachment {
    /// Human-readable label (e.g. "paste-1", "main.go"). Go `Name`.
    pub name: String,
    /// The exact image marker or file reference in the draft. Go `Placeholder`.
    pub placeholder: String,
    /// Resolved, absolute path to a file on disk. Empty when inline. Go `FilePath`.
    pub file_path: String,
    /// Raw text content for inline paste attachments. Go `Content`.
    pub content: String,
    /// MIME type of the binary data, if `data` is present. Go `MimeType`.
    pub mime_type: String,
    /// Raw binary content for non-text inline attachments. Go `Data`.
    pub data: Vec<u8>,
}

/// Requests creation of a new session (`NewSessionMsg`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewSessionMsg {
    pub working_dir: String,
}

/// Resets the current tab and starts a new session in the same working directory (`ClearSessionMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClearSessionMsg;

/// Requests exiting the current session (`ExitSessionMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExitSessionMsg;

/// Exits TUI after first assistant response completes (`ExitAfterFirstResponseMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExitAfterFirstResponseMsg;

/// Saves evaluation data to the specified file (`EvalSessionMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalSessionMsg {
    pub filename: String,
}

/// Generates a summary and compacts session history (`CompactSessionMsg`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompactSessionMsg {
    pub additional_prompt: String,
    pub session_id: String,
    pub agent_name: String,
}

/// Copies the entire conversation to clipboard (`CopySessionToClipboardMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CopySessionToClipboardMsg;

/// Copies the last assistant response to clipboard (`CopyLastResponseToClipboardMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CopyLastResponseToClipboardMsg;

/// Restores files from the latest snapshot (`UndoSnapshotMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UndoSnapshotMsg;

/// Requests opening the snapshots dialog (`ShowSnapshotsDialogMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShowSnapshotsDialogMsg;

/// Requests restoring the workspace to a snapshot (`ResetSnapshotMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResetSnapshotMsg {
    pub keep: usize,
}

/// Exports the session to the specified file (`ExportSessionMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSessionMsg {
    pub filename: String,
}

/// Opens the session browser dialog (`OpenSessionBrowserMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OpenSessionBrowserMsg;

/// Loads a session by ID (`LoadSessionMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadSessionMsg {
    pub session_id: String,
}

/// Toggles star on a session; empty ID means current session (`ToggleSessionStarMsg`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToggleSessionStarMsg {
    pub session_id: String,
}

/// Deletes a session by ID (`DeleteSessionMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteSessionMsg {
    pub session_id: String,
}

/// Sets the session title to specified value (`SetSessionTitleMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetSessionTitleMsg {
    pub title: String,
}

/// Regenerates the session title using the AI (`RegenerateTitleMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RegenerateTitleMsg;

/// Requests forking the current session into a new tab (`ForkSessionMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ForkSessionMsg;

/// Opens the `/btw` dialog for an isolated, non-persisted question (`AskSideQuestionMsg`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AskSideQuestionMsg {
    pub question: String,
}

/// Opens the provider-aware `/login` dialog (`OpenLoginDialogMsg`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpenLoginDialogMsg {
    pub provider: String,
}

/// Opens the provider-aware `/logout` dialog (`OpenLogoutDialogMsg`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpenLogoutDialogMsg {
    pub provider: String,
}

/// Notifies components that the stream has been cancelled (`StreamCancelledMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamCancelledMsg {
    pub show_message: bool,
}

/// Clears all queued messages (`ClearQueueMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClearQueueMsg;

/// Restores canceled pending messages to the editor (`RestorePendingMessagesMsg`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestorePendingMessagesMsg {
    pub content: String,
    pub attachments: Vec<Attachment>,
}

/// Toggles split diff view mode (`ToggleSplitDiffMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToggleSplitDiffMsg;

/// Keeps command-line arguments on their original session (`StartupPromptsMsg`).
#[derive(Debug, Clone)]
pub struct StartupPromptsMsg {
    pub session_id: String,
    pub prompts: Vec<String>,
    pub first_attachment: Option<SessionMessage>,
    pub err: Option<String>,
}

/// Contains the content sent to the agent (`SendMsg`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SendMsg {
    pub content: String,
    pub attachments: Vec<Attachment>,
    pub bypass_queue: bool,
    pub queue: bool,
    pub follow_up: bool,
    pub recall: bool,
}

/// Message for the first message with an attachment (`SendAttachmentMsg`).
#[derive(Debug, Clone)]
pub struct SendAttachmentMsg {
    pub content: Option<SessionMessage>,
}

/// Removes a previously attached file from the current session (`DropAttachedFileMsg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropAttachedFileMsg {
    pub path: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_default_is_empty() {
        let a = Attachment::default();
        assert!(a.name.is_empty());
        assert!(a.placeholder.is_empty());
        assert!(a.file_path.is_empty());
        assert!(a.content.is_empty());
        assert!(a.mime_type.is_empty());
        assert!(a.data.is_empty());
    }

    #[test]
    fn attachment_shapes_stay_distinguishable() {
        let file = Attachment {
            name: "main.go".into(),
            placeholder: "@main.go".into(),
            file_path: "/tmp/main.go".into(),
            ..Default::default()
        };
        let paste = Attachment {
            name: "paste-1".into(),
            content: "hello\nworld".into(),
            ..Default::default()
        };
        let image = Attachment {
            name: "paste-2".into(),
            mime_type: "image/png".into(),
            data: vec![0x89, 0x50, 0x4e, 0x47],
            ..Default::default()
        };
        assert_ne!(file, paste);
        assert_ne!(paste, image);
        assert_eq!(image.data, vec![0x89, 0x50, 0x4e, 0x47]);
    }
}
