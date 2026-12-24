use std::io;
use std::sync::Mutex;

use super::unpoison;

/// Concurrency-safe byte buffer; implements [`io::Write`] (also for `&Buffer`)
/// so it can back a log handler or subprocess stderr.
#[derive(Debug, Default)]
pub struct Buffer {
    buf: Mutex<Vec<u8>>,
}

impl Buffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends `p`; always writes all bytes.
    pub fn write(&self, p: &[u8]) -> usize {
        unpoison(self.buf.lock()).extend_from_slice(p);
        p.len()
    }

    /// Buffered content (lossy UTF-8, like Go's string conversion of bytes).
    pub fn string(&self) -> String {
        String::from_utf8_lossy(&unpoison(self.buf.lock())).into_owned()
    }

    /// A copy of the buffered content, safe to retain and modify.
    pub fn bytes(&self) -> Vec<u8> {
        unpoison(self.buf.lock()).clone()
    }

    pub fn len(&self) -> usize {
        unpoison(self.buf.lock()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn reset(&self) {
        unpoison(self.buf.lock()).clear();
    }

    /// Returns the content and resets the buffer atomically.
    pub fn drain(&self) -> String {
        let taken = std::mem::take(&mut *unpoison(self.buf.lock()));
        String::from_utf8_lossy(&taken).into_owned()
    }
}

impl io::Write for &Buffer {
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        Ok(Buffer::write(self, p))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl io::Write for Buffer {
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        Ok(Buffer::write(self, p))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn test_buffer_write() {
        let b = Buffer::new();
        assert_eq!(b.write(b"hello"), 5);
        assert_eq!(b.write(b" world"), 6);
        assert_eq!(b.string(), "hello world");
    }

    #[test]
    fn test_buffer_io_write() {
        use std::io::Write;
        let b = Buffer::new();
        write!(&b, "x={}", 1).unwrap();
        assert_eq!(b.string(), "x=1");
    }

    #[test]
    fn test_buffer_bytes() {
        let b = Buffer::new();
        b.write(b"hello");
        let mut got = b.bytes();
        assert_eq!(got, b"hello");
        got[0] = b'H';
        assert_eq!(b.string(), "hello");
    }

    #[test]
    fn test_buffer_len() {
        let b = Buffer::new();
        assert_eq!(b.len(), 0);
        assert!(b.is_empty());
        b.write(b"abc");
        assert_eq!(b.len(), 3);
        b.write(b"de");
        assert_eq!(b.len(), 5);
    }

    #[test]
    fn test_buffer_reset() {
        let b = Buffer::new();
        b.write(b"hello");
        b.reset();
        assert_eq!(b.len(), 0);
        assert!(b.string().is_empty());
    }

    #[test]
    fn test_buffer_drain() {
        let b = Buffer::new();
        b.write(b"hello");
        assert_eq!(b.drain(), "hello");
        assert_eq!(b.len(), 0);
        assert!(b.string().is_empty());
    }

    #[test]
    fn test_buffer_unicode_and_invalid_utf8() {
        let b = Buffer::new();
        b.write("héllo 世界".as_bytes());
        assert_eq!(b.string(), "héllo 世界");
        b.reset();
        b.write(&[0xff, b'a']);
        assert_eq!(b.string(), "\u{fffd}a");
        assert_eq!(b.bytes(), vec![0xff, b'a']);
    }

    #[test]
    fn test_buffer_concurrent() {
        let b = Arc::new(Buffer::new());
        const WRITERS: usize = 100;
        let mut hs = Vec::new();
        for i in 0..WRITERS {
            let b = b.clone();
            hs.push(std::thread::spawn(move || {
                b.write(format!("{i:03}").as_bytes());
            }));
        }
        for _ in 0..50 {
            let b = b.clone();
            hs.push(std::thread::spawn(move || {
                let _ = b.string();
                let _ = b.len();
                let _ = b.bytes();
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(b.len(), WRITERS * 3);
    }
}
