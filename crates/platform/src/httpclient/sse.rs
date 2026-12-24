//! Incremental Server-Sent Events decoder (WHATWG event-stream parsing), the
//! Rust counterpart of the SDKs' `ssestream.Decoder`. Feed raw bytes in any
//! chunking; complete events come out once their blank-line terminator arrives.

use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures::Stream;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Event {
    /// `event:` field; empty means the default `message` type.
    pub event: String,
    pub data: String,
    pub id: String,
    pub retry: Option<u64>,
}

#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
    /// A trailing `\r` may be the first half of `\r\n` split across chunks.
    pending_cr: bool,
    cur: Event,
    has_data: bool,
    ready: VecDeque<Event>,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, mut chunk: &[u8]) {
        if self.pending_cr {
            self.pending_cr = false;
            if chunk.first() == Some(&b'\n') {
                chunk = &chunk[1..];
            }
        }
        let mut start = 0;
        let mut i = 0;
        while i < chunk.len() {
            match chunk[i] {
                b'\n' | b'\r' => {
                    self.buf.extend_from_slice(&chunk[start..i]);
                    let line = std::mem::take(&mut self.buf);
                    self.process_line(&line);
                    if chunk[i] == b'\r' {
                        if i + 1 == chunk.len() {
                            self.pending_cr = true;
                        } else if chunk[i + 1] == b'\n' {
                            i += 1;
                        }
                    }
                    start = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        self.buf.extend_from_slice(&chunk[start..]);
    }

    /// Flushes an unterminated final event at EOF (the Go SDK decoder does the same).
    pub fn finish(&mut self) {
        if !self.buf.is_empty() {
            let line = std::mem::take(&mut self.buf);
            self.process_line(&line);
        }
        self.dispatch();
    }

    pub fn next_event(&mut self) -> Option<Event> {
        self.ready.pop_front()
    }

    fn dispatch(&mut self) {
        if self.has_data || !self.cur.event.is_empty() {
            let mut ev = std::mem::take(&mut self.cur);
            if ev.data.ends_with('\n') {
                ev.data.pop();
            }
            self.ready.push_back(ev);
        } else {
            self.cur = Event::default();
        }
        self.has_data = false;
    }

    fn process_line(&mut self, line: &[u8]) {
        if line.is_empty() {
            self.dispatch();
            return;
        }
        if line[0] == b':' {
            return;
        }
        let line = String::from_utf8_lossy(line);
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line.as_ref(), ""),
        };
        match field {
            "event" => self.cur.event = value.to_string(),
            "data" => {
                self.cur.data.push_str(value);
                self.cur.data.push('\n');
                self.has_data = true;
            }
            "id" if !value.contains('\0') => self.cur.id = value.to_string(),
            "retry" => self.cur.retry = value.parse().ok(),
            _ => {}
        }
    }
}

/// Byte stream → SSE event stream. Transport errors pass through as `Err`.
pub struct EventStream<S> {
    inner: S,
    decoder: Decoder,
    done: bool,
}

impl<S> EventStream<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            decoder: Decoder::new(),
            done: false,
        }
    }
}

impl<S, E> Stream for EventStream<S>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
{
    type Item = Result<Event, E>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(ev) = self.decoder.next_event() {
                return Poll::Ready(Some(Ok(ev)));
            }
            if self.done {
                return Poll::Ready(None);
            }
            match Pin::new(&mut self.inner).poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(b))) => self.decoder.feed(&b),
                Poll::Ready(Some(Err(e))) => {
                    self.done = true;
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(None) => {
                    self.done = true;
                    self.decoder.finish();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    fn decode_chunks(chunks: &[&[u8]]) -> Vec<Event> {
        let mut d = Decoder::new();
        let mut out = vec![];
        for c in chunks {
            d.feed(c);
            while let Some(e) = d.next_event() {
                out.push(e);
            }
        }
        d.finish();
        while let Some(e) = d.next_event() {
            out.push(e);
        }
        out
    }

    fn data(s: &str) -> Event {
        Event {
            data: s.into(),
            ..Default::default()
        }
    }

    #[test]
    fn simple_events() {
        assert_eq!(
            decode_chunks(&[b"data: a\n\ndata: b\n\n"]),
            vec![data("a"), data("b")]
        );
    }

    #[test]
    fn partial_frames_across_chunks() {
        let full = b"data: {\"x\":1}\n\ndata: [DONE]\n\n";
        for split in 1..full.len() {
            let (a, b) = full.split_at(split);
            assert_eq!(
                decode_chunks(&[a, b]),
                vec![data("{\"x\":1}"), data("[DONE]")],
                "split at {split}"
            );
        }
        let bytes: Vec<&[u8]> = full.chunks(1).collect();
        assert_eq!(
            decode_chunks(&bytes),
            vec![data("{\"x\":1}"), data("[DONE]")]
        );
    }

    #[test]
    fn crlf_and_cr_line_endings() {
        assert_eq!(
            decode_chunks(&[b"data: a\r\n\r\ndata: b\r\rdata: c\n\n"]),
            vec![data("a"), data("b"), data("c")]
        );
        // CRLF split exactly between CR and LF must not produce an empty line.
        assert_eq!(
            decode_chunks(&[b"data: a\r", b"\ndata: b\r\n\r\n"]),
            vec![data("a\nb")]
        );
    }

    #[test]
    fn multiline_data_joined_with_newline() {
        assert_eq!(
            decode_chunks(&[b"data: line1\ndata: line2\ndata\n\n"]),
            vec![data("line1\nline2\n")]
        );
    }

    #[test]
    fn trailing_frame_without_blank_line() {
        assert_eq!(
            decode_chunks(&[b"data: a\n\ndata: tail"]),
            vec![data("a"), data("tail")]
        );
    }

    #[test]
    fn comments_and_unknown_fields_ignored() {
        assert_eq!(
            decode_chunks(&[b": keepalive\n\n:ping\nfoo: bar\ndata: x\n\n"]),
            vec![data("x")]
        );
        // A comment-only block dispatches nothing.
        assert!(decode_chunks(&[b": OPENROUTER PROCESSING\n\n"]).is_empty());
    }

    #[test]
    fn event_type_and_id() {
        let evs = decode_chunks(&[b"event: message_start\nid: 7\nretry: 100\ndata: {}\n\n"]);
        assert_eq!(
            evs,
            vec![Event {
                event: "message_start".into(),
                data: "{}".into(),
                id: "7".into(),
                retry: Some(100)
            }]
        );
    }

    #[test]
    fn no_space_after_colon_and_extra_spaces_kept() {
        assert_eq!(
            decode_chunks(&[b"data:x\ndata:  y\n\n"]),
            vec![data("x\n y")]
        );
    }

    #[test]
    fn utf8_split_across_chunks() {
        let s = "data: héllo 🌍\n\n".as_bytes();
        let pos = s.iter().position(|b| *b == 0xF0).unwrap() + 2;
        let (a, b) = s.split_at(pos);
        assert_eq!(decode_chunks(&[a, b]), vec![data("héllo 🌍")]);
    }

    #[tokio::test]
    async fn event_stream_passes_errors_and_stops() {
        let chunks: Vec<Result<Bytes, &str>> = vec![
            Ok(Bytes::from_static(b"data: a\n\nda")),
            Err("boom"),
            Ok(Bytes::from_static(b"ta: b\n\n")),
        ];
        let mut s = EventStream::new(futures::stream::iter(chunks));
        assert_eq!(s.next().await.unwrap().unwrap(), data("a"));
        assert_eq!(s.next().await.unwrap().unwrap_err(), "boom");
        assert!(s.next().await.is_none());
    }
}
