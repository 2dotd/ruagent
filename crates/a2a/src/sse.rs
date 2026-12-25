//! Port of a2a-go v2 `internal/sse` (Server-Sent Events framing for the A2A
//! JSON-RPC streaming methods).
//!
//! Wire format matches the Go writer exactly:
//! - headers: `Content-Type: text/event-stream`, `Cache-Control: no-cache`,
//!   `Connection: keep-alive`, `X-Accel-Buffering: no`
//! - data frames: `id: <uuid v4>\ndata: <payload>\n\n`
//! - keep-alive: `: keep-alive\n\n` (SSE comment)
//! - parsing: consecutive `data:` lines of one event are joined with `\n`
//!   until a blank line (WHATWG SSE).

use futures::Stream;

/// `sse.ContentEventStream`.
pub const CONTENT_EVENT_STREAM: &str = "text/event-stream";
/// `sse.MaxSSETokenSize` (10MB) — the default 64KB buffer is insufficient
/// for large A2A payloads.
pub const MAX_SSE_TOKEN_SIZE: usize = 10 * 1024 * 1024;

const SSE_DATA_PREFIX: &[u8] = b"data:";
const SSE_ID_PREFIX: &str = "id:";
/// Go `WriteKeepAlive` payload (an SSE comment).
pub const KEEP_ALIVE: &str = ": keep-alive\n\n";

/// Response headers written before the first event (`SSEWriter.WriteHeaders`).
pub fn sse_headers() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Content-Type", CONTENT_EVENT_STREAM),
        ("Cache-Control", "no-cache"),
        ("Connection", "keep-alive"),
        ("X-Accel-Buffering", "no"),
    ]
}

/// One data frame: random event ID (UUIDv4 in Go) plus the payload.
pub fn data_frame(payload: &[u8]) -> String {
    let event_id = uuid::Uuid::new_v4().to_string();
    format!(
        "{SSE_ID_PREFIX} {event_id}\ndata: {}\n\n",
        String::from_utf8_lossy(payload)
    )
}

/// Keep-alive comment frame.
pub fn keep_alive() -> String {
    KEEP_ALIVE.to_string()
}

/// Async parser over an SSE byte stream: yields the joined payload of each
/// event (Go `ParseDataStream`). Non-`data:` lines (comments, `id:`) are
/// skipped; a blank line (or EOF) ends an event. Events with no accumulated
/// data are not yielded.
pub fn parse_events<R>(reader: R) -> impl Stream<Item = Result<Vec<u8>, std::io::Error>>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    use tokio::io::AsyncBufReadExt;

    futures::stream::unfold(
        (reader, Vec::<u8>::new()),
        |(mut reader, mut event)| async move {
            loop {
                // Read one line (unbounded like Go's bufio scanner up to the
                // 10MB token cap enforced by the caller's framing).
                let mut line = Vec::new();
                let read = reader.read_until(b'\n', &mut line).await;
                let read = match read {
                    Ok(n) => n,
                    Err(e) => {
                        return Some((Err(e), (reader, Vec::new())));
                    }
                };
                if read == 0 {
                    // EOF: flush a pending event, then end the stream.
                    if !event.is_empty() {
                        return Some((Ok(std::mem::take(&mut event)), (reader, event)));
                    }
                    return None;
                }
                // Strip the trailing newline (and \r for CRLF streams).
                if line.last() == Some(&b'\n') {
                    line.pop();
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                }
                if line.is_empty() {
                    // Blank line: event boundary.
                    if !event.is_empty() {
                        return Some((Ok(std::mem::take(&mut event)), (reader, event)));
                    }
                    continue;
                }
                if let Some(rest) = line.strip_prefix(SSE_DATA_PREFIX) {
                    // One optional space after the colon is part of framing.
                    let data = match rest.first() {
                        Some(b' ') => &rest[1..],
                        _ => rest,
                    };
                    if !event.is_empty() {
                        event.push(b'\n');
                    }
                    event.extend_from_slice(data);
                }
                // Everything else (id:, comments, unknown fields) is skipped.
            }
        },
    )
}

/// Client-side convenience: parse a full SSE response body (e.g. from
/// reqwest bytes) into event payloads. Blocking; not for use inside an
/// async context.
pub fn parse_body(body: &[u8]) -> Vec<Vec<u8>> {
    use futures::StreamExt;
    // Owned cursor: `parse_events` requires a `'static` reader.
    let owned = std::io::Cursor::new(body.to_vec());
    futures::executor::block_on(async {
        parse_events(owned)
            .map(|r| r.expect("in-memory SSE parse"))
            .collect::<Vec<_>>()
            .await
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use pretty_assertions::assert_eq;

    #[tokio::test]
    async fn data_frame_shape() {
        let frame = data_frame(b"{\"a\":1}");
        assert!(frame.starts_with("id: "));
        assert!(frame.ends_with("\ndata: {\"a\":1}\n\n"));
        let lines: Vec<&str> = frame.lines().collect();
        assert_eq!(lines.len(), 3); // id, data, empty
    }

    #[tokio::test]
    async fn parse_single_event() {
        let body = "id: abc\ndata: hello\n\n";
        let events: Vec<_> = parse_events(body.as_bytes())
            .map(|r| r.unwrap())
            .collect()
            .await;
        assert_eq!(events, vec![b"hello".to_vec()]);
    }

    #[tokio::test]
    async fn parse_joins_multiline_data() {
        let body = "data: first\ndata: second\n\n";
        let events: Vec<_> = parse_events(body.as_bytes())
            .map(|r| r.unwrap())
            .collect()
            .await;
        assert_eq!(events, vec![b"first\nsecond".to_vec()]);
    }

    #[tokio::test]
    async fn parse_skips_comments_and_id_lines() {
        let body = ": keep-alive\n\nid: 9\ndata: payload\n\nid: 10\ndata: next\n\n";
        let events: Vec<_> = parse_events(body.as_bytes())
            .map(|r| r.unwrap())
            .collect()
            .await;
        assert_eq!(events, vec![b"payload".to_vec(), b"next".to_vec()]);
    }

    #[tokio::test]
    async fn parse_flushes_at_eof_without_trailing_blank() {
        let body = "data: tail";
        let events: Vec<_> = parse_events(body.as_bytes())
            .map(|r| r.unwrap())
            .collect()
            .await;
        assert_eq!(events, vec![b"tail".to_vec()]);
    }

    #[tokio::test]
    async fn parse_no_empty_events() {
        let body = "\n\nid: x\ndata: a\n\n\n";
        let events: Vec<_> = parse_events(body.as_bytes())
            .map(|r| r.unwrap())
            .collect()
            .await;
        assert_eq!(events, vec![b"a".to_vec()]);
    }

    #[tokio::test]
    async fn parse_no_space_after_colon() {
        let body = "data:hello\n\n";
        let events: Vec<_> = parse_events(body.as_bytes())
            .map(|r| r.unwrap())
            .collect()
            .await;
        assert_eq!(events, vec![b"hello".to_vec()]);
    }

    #[test]
    fn parse_body_sync_helper() {
        let events = parse_body(b"data: x\n\ndata: y\n\n");
        assert_eq!(events, vec![b"x".to_vec(), b"y".to_vec()]);
    }
}
