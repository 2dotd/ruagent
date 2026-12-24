//! Port of docker-agent `pkg/configsize`: limits remotely loaded agent
//! configurations.

use std::io::{self, Read};

pub const MAX_BYTES: u64 = 32 << 20;

/// Go `ErrTooLarge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("agent configuration exceeds {} MiB limit ({} bytes maximum)", MAX_BYTES >> 20, MAX_BYTES)]
pub struct TooLarge;

/// Go `configsize.Read`. A [`TooLarge`] is returned as the inner error of an
/// `io::Error` of kind `InvalidData`; use [`is_too_large`] to detect it.
pub fn read(r: impl Read) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    r.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    check(data)
}

/// Size check for bodies already buffered (async readers).
pub fn check(data: Vec<u8>) -> io::Result<Vec<u8>> {
    if data.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, TooLarge));
    }
    Ok(data)
}

pub fn is_too_large(err: &io::Error) -> bool {
    err.get_ref().is_some_and(|e| e.is::<TooLarge>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_up_to_limit() {
        let data = vec![b'a'; MAX_BYTES as usize];
        assert_eq!(read(&data[..]).unwrap().len(), MAX_BYTES as usize);
    }

    #[test]
    fn rejects_over_limit() {
        let data = vec![b'a'; MAX_BYTES as usize + 1];
        let err = read(&data[..]).unwrap_err();
        assert!(is_too_large(&err));
        assert_eq!(
            err.to_string(),
            "agent configuration exceeds 32 MiB limit (33554432 bytes maximum)"
        );
    }

    #[test]
    fn empty_input() {
        assert!(read(&b""[..]).unwrap().is_empty());
        assert!(!is_too_large(&io::Error::other("x")));
    }
}
