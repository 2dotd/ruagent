//! Port of the AG-UI Go SDK's `pkg/encoding/sse/writer.go`: the SSE framing
//! of AG-UI events. `agui/server.go` streams every run event through this
//! writer (SDK `NewSSEWriter`).
//!
//! Deviations from Go, recorded in `docs/port/serve-agui.md`:
//! - The writer carries no encoder or logger: encoding is `serde_json` on the
//!   typed [`Event`] enum, and logging is `tracing` (global), so the Go
//!   `WithLogger` has no counterpart.
//! - Flushing is the caller's job: the Go writer flushes `http.Flusher`s it
//!   finds on the writer; the Rust port writes to any `Write` and leaves the
//!   flush to the transport (the `sseStream` adapter in `server.rs`).
//! - The SDK's `CustomEvent`, `WriteErrorEvent` and content negotiation are
//!   not ported: `docker-agent` never calls them.

use std::io::Write;

use crate::agui::events::Event;

/// Errors of writing one SSE frame, with the Go writer's messages.
#[derive(Debug, thiserror::Error)]
pub enum SseError {
    /// Go: `event encoding failed: %w`.
    #[error("event encoding failed: {0}")]
    Encode(String),
    /// Go: `SSE write failed: %w`.
    #[error("SSE write failed: {0}")]
    Write(String),
}

/// SDK `sse.SSEWriter`: frames events as `data: <json>\n\n`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SseWriter;

impl SseWriter {
    /// SDK `NewSSEWriter`.
    pub fn new() -> Self {
        Self
    }

    /// SDK `WriteEvent`: one event, no SSE event-type line.
    pub fn write_event<W: Write>(&self, writer: &mut W, event: &Event) -> Result<(), SseError> {
        self.write_event_with_type(writer, event, "")
    }

    /// SDK `WriteEventWithType`: an event with an SSE event-type line.
    ///
    /// The Go writer reads the event's timestamp for the frame's `id:` line;
    /// the server never sets one (the wire types omit `timestamp`), so the
    /// port passes no id.
    pub fn write_event_with_type<W: Write>(
        &self,
        writer: &mut W,
        event: &Event,
        event_type: &str,
    ) -> Result<(), SseError> {
        let json = serde_json::to_vec(event).map_err(|e| SseError::Encode(e.to_string()))?;
        let frame = create_sse_frame(&json, event_type, None);
        self.write_frame(writer, frame)
    }

    /// SDK `WriteBytes`: raw JSON bytes as one frame, no event type.
    pub fn write_bytes<W: Write>(&self, writer: &mut W, data: &[u8]) -> Result<(), SseError> {
        let frame = create_sse_frame(data, "", None);
        self.write_frame(writer, frame)
    }

    fn write_frame<W: Write>(&self, writer: &mut W, frame: String) -> Result<(), SseError> {
        writer
            .write_all(frame.as_bytes())
            .map_err(|e| SseError::Write(e.to_string()))
    }
}

/// SDK `createSSEFrame`: the `event:`/`id:`/`data:` lines of one frame. The
/// id is the event's kind and timestamp in milliseconds; the data's newlines
/// are escaped so the frame stays intact.
fn create_sse_frame(json_data: &[u8], event_type: &str, id: Option<(&str, i64)>) -> String {
    let mut frame = String::new();
    if !event_type.is_empty() {
        frame.push_str(&format!("event: {event_type}\n"));
    }
    if let Some((kind, timestamp)) = id {
        frame.push_str(&format!("id: {kind}_{timestamp}\n"));
    }
    let text = String::from_utf8_lossy(json_data);
    let escaped = text.replace('\n', "\\n").replace('\r', "\\r");
    frame.push_str(&format!("data: {escaped}\n"));
    frame.push('\n');
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agui::events::CustomEvent;
    use serde_json::json;

    /// Go's `errorWriter`: every write fails.
    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("write failed"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn custom() -> Event {
        Event::Custom(CustomEvent::new("greeting", json!({"text": "hi"})))
    }

    // Go TestSSEWriter_WriteEvent's "successful write" subcase: the data
    // line and the frame's double newline. The nil-event and encoding-error
    // subcases have no Rust counterpart (the typed enum cannot be nil and
    // always encodes); see the ledger.
    #[test]
    fn write_event_frames_data_line() {
        let mut buf = Vec::new();
        SseWriter::new().write_event(&mut buf, &custom()).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("data: "), "{out}");
        assert!(out.ends_with("\n\n"), "{out}");
        // The frame carries the event's JSON, with its discriminator.
        assert!(out.contains(r#""type":"CUSTOM""#), "{out}");
    }

    // Go TestSSEWriter_WriteBytes's "successful write".
    #[test]
    fn write_bytes_successful() {
        let mut buf = Vec::new();
        SseWriter::new()
            .write_bytes(&mut buf, b"{\"test\":\"data\"}")
            .unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains(r#"data: {"test":"data"}"#), "{out}");
        assert!(out.ends_with("\n\n"), "{out}");
    }

    // Go TestSSEWriter_WriteBytes's "empty bytes".
    #[test]
    fn write_bytes_empty() {
        let mut buf = Vec::new();
        SseWriter::new().write_bytes(&mut buf, b"").unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("data: "), "{out}");
    }

    // Go TestSSEWriter_WriteBytes's "bytes with newlines".
    #[test]
    fn write_bytes_escapes_newlines() {
        let mut buf = Vec::new();
        SseWriter::new()
            .write_bytes(&mut buf, b"line1\nline2\rline3")
            .unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains(r"line1\nline2\rline3"), "{out}");
    }

    // Go TestSSEWriter_WriteBytes's "write error". The "flush error"
    // subcase is deferred: the port leaves flushing to the caller.
    #[test]
    fn write_bytes_write_error() {
        let err = SseWriter::new()
            .write_bytes(&mut FailingWriter, b"{\"test\":\"data\"}")
            .unwrap_err();
        assert!(err.to_string().contains("SSE write failed"), "{err}");
    }

    // Go TestSSEWriter_WriteEventWithType's "successful write with type".
    // The id line needs the event's timestamp, which the server never sets;
    // the frame builder's id path is pinned by create_sse_frame_with_event_id.
    #[test]
    fn write_event_with_type_successful() {
        let mut buf = Vec::new();
        SseWriter::new()
            .write_event_with_type(&mut buf, &custom(), "custom")
            .unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("event: custom\n"), "{out}");
        assert!(out.contains("data: "), "{out}");
    }

    // Go TestSSEWriter_WriteEventWithType's "successful write without type".
    #[test]
    fn write_event_with_type_omits_event_line() {
        let mut buf = Vec::new();
        SseWriter::new()
            .write_event_with_type(&mut buf, &custom(), "")
            .unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(!out.contains("event: "), "{out}");
    }

    // Go TestSSEWriter_WriteEventWithType's "write error". The "nil writer"
    // subcase has no Rust counterpart (&mut W is always present).
    #[test]
    fn write_event_with_type_write_error() {
        let err = SseWriter::new()
            .write_event_with_type(&mut FailingWriter, &custom(), "")
            .unwrap_err();
        assert!(err.to_string().contains("SSE write failed"), "{err}");
    }

    // Go TestCreateSSEFrame's "basic frame".
    #[test]
    fn create_sse_frame_basic() {
        let frame = create_sse_frame(b"{\"test\":\"data\"}", "", None);
        assert_eq!(frame, "data: {\"test\":\"data\"}\n\n");
    }

    // Go TestCreateSSEFrame's "frame with event type".
    #[test]
    fn create_sse_frame_with_event_type() {
        let frame = create_sse_frame(b"{\"test\":\"data\"}", "message", None);
        assert!(frame.starts_with("event: message\n"), "{frame}");
    }

    // Go TestCreateSSEFrame's "frame with event ID".
    #[test]
    fn create_sse_frame_with_event_id() {
        let frame = create_sse_frame(b"{\"test\":\"data\"}", "", Some(("CUSTOM", 123456)));
        assert!(frame.contains("id: CUSTOM_123456\n"), "{frame}");
    }

    // Go TestCreateSSEFrame's "frame with newlines escaped".
    #[test]
    fn create_sse_frame_escapes_newlines() {
        let frame = create_sse_frame(b"line1\nline2\rline3", "", None);
        assert!(frame.contains(r"line1\nline2\rline3"), "{frame}");
    }
}
