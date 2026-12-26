//! Port of docker-agent `pkg/tui/messages/session.go`.
//!
//! Only [`Attachment`] has landed (Step 2, PENDING #6); the session-lifecycle
//! message block of the Go file remains with the tui agent (`glm-c1`) per
//! `docs/port/app.md` PENDING #6.

/// Represents content attached to a message. It can be a reference to a file
/// on disk (`file_path` is set), inline text content (`content` is set), or
/// inline binary content (`data` and `mime_type` are set). When `file_path`
/// is set, the consumer reads and classifies the file at send time; inline
/// content is used directly.
///
/// Go `messages.Attachment` (`pkg/tui/messages/session.go:10`). Plain struct
/// in Go (no json tags) → no serde derives here either.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Attachment {
    /// Human-readable label (e.g. "paste-1", "main.go"). Go `Name`.
    pub name: String,
    /// The exact image marker or file reference in the draft. Go `Placeholder`.
    pub placeholder: String,
    /// Resolved, absolute path to a file on disk. Empty when the content is
    /// supplied inline (paste attachments). Go `FilePath`.
    pub file_path: String,
    /// Raw text content. Set for paste attachments whose backing temp file is
    /// cleaned up before the message reaches the app layer. Empty for
    /// file-reference attachments that are read from disk. Go `Content`.
    pub content: String,
    /// MIME type of the binary data, if `data` is present. Go `MimeType`.
    pub mime_type: String,
    /// Raw binary content for non-text inline attachments. Go `Data`.
    pub data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    // Go has no Attachment tests in `pkg/tui/messages`; the literals below
    // mirror the shapes from `pkg/tui/targeted_editor_routing_test.go:66-72`
    // (editor tests, not ported here) as edge coverage for the type itself.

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
        // File-reference attachment (Go editor test: FilePath form).
        let file = Attachment {
            name: "image-1.png".into(),
            placeholder: "@image-1.png".into(),
            file_path: "/w/image-1.png".into(),
            ..Default::default()
        };
        // Inline binary attachment (Go editor test: Data + MimeType form).
        let image = Attachment {
            name: "image-1.png".into(),
            placeholder: "[image-1.png]".into(),
            mime_type: "image/png".into(),
            data: b"sample".to_vec(),
            ..Default::default()
        };
        // Inline paste attachment.
        let paste = Attachment {
            name: "paste-1".into(),
            placeholder: "[paste-1]".into(),
            content: "hello".into(),
            ..Default::default()
        };
        assert_ne!(file, image);
        assert_ne!(image, paste);
        assert_eq!(image.clone(), image);
        assert_eq!(file.clone(), file);
    }
}
