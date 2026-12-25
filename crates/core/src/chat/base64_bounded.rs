//! Port of docker-agent `pkg/chat/base64_bounded.go`.

use base64::Engine;
use thiserror::Error;

/// Go `chat.ErrInlineDataTooLarge`: returned when a base64 payload would
/// decode to more than the requested byte limit.
#[derive(Debug, Error)]
pub enum Base64BoundedError {
    /// Go `ErrInlineDataTooLarge` ("inline data too large").
    #[error("inline data too large")]
    TooLarge,
    /// The payload is not valid base64. Go returns the stdlib decode error
    /// unwrapped, so a size violation stays distinguishable from malformed
    /// input (`errors.Is(err, ErrInlineDataTooLarge)` in Go terms).
    #[error(transparent)]
    Malformed(#[from] base64::DecodeError),
}

/// Go `chat.DecodeBase64Bounded`: decodes a base64 string while bounding the
/// decoded result to at most `limit` bytes. It performs a cheap pre-check on
/// the encoded length and a post-check on the decoded length, so callers can
/// distinguish a size violation from a malformed payload with
/// [`Base64BoundedError::TooLarge`]. Because base64 works in 3-byte groups,
/// decoding may allocate up to two bytes over `limit` before the post-check
/// rejects the result.
pub fn decode_base64_bounded(encoded: &str, limit: usize) -> Result<Vec<u8>, Base64BoundedError> {
    // Go: base64.StdEncoding.EncodedLen(limit) == (limit + 2) / 3 * 4.
    if encoded.len() > limit.div_ceil(3) * 4 {
        return Err(Base64BoundedError::TooLarge);
    }

    let data = base64::engine::general_purpose::STANDARD.decode(encoded)?;

    if data.len() > limit {
        return Err(Base64BoundedError::TooLarge);
    }

    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_base64_bounded_cases() {
        // Go TestDecodeBase64Bounded (base64_bounded_test.go).
        struct Case<'a> {
            name: &'a str,
            encoded: &'a str,
            limit: usize,
            want: &'a str,
            want_err: bool,
            malformed: bool,
        }
        let cases = [
            Case {
                name: "empty",
                encoded: "",
                limit: 3,
                want: "",
                want_err: false,
                malformed: false,
            },
            Case {
                name: "exact boundary",
                encoded: "Zm9v",
                limit: 3,
                want: "foo",
                want_err: false,
                malformed: false,
            },
            Case {
                name: "padded under limit",
                encoded: "Zg==",
                limit: 3,
                want: "f",
                want_err: false,
                malformed: false,
            },
            Case {
                name: "pre-check rejects oversized",
                encoded: "Zm9vA",
                limit: 3,
                want: "",
                want_err: true,
                malformed: false,
            },
            Case {
                name: "post-check rejects oversized",
                encoded: "Zm9v",
                limit: 2,
                want: "",
                want_err: true,
                malformed: false,
            },
            Case {
                name: "zero limit empty ok",
                encoded: "",
                limit: 0,
                want: "",
                want_err: false,
                malformed: false,
            },
            Case {
                name: "zero limit rejects any",
                encoded: "Zg==",
                limit: 0,
                want: "",
                want_err: true,
                malformed: false,
            },
            Case {
                name: "malformed is not oversize",
                encoded: "!!!",
                limit: 3,
                want: "",
                want_err: false,
                malformed: true,
            },
        ];

        for tc in cases {
            let got = decode_base64_bounded(tc.encoded, tc.limit);
            match (tc.want_err, tc.malformed) {
                (true, _) => assert!(
                    matches!(got, Err(Base64BoundedError::TooLarge)),
                    "{}: expected oversize error, got {got:?}",
                    tc.name
                ),
                (false, true) => {
                    let err = got.expect_err(tc.name);
                    assert!(
                        !matches!(err, Base64BoundedError::TooLarge),
                        "{}: malformed payload must not report oversize",
                        tc.name
                    );
                }
                (false, false) => {
                    let data = got.unwrap_or_else(|e| panic!("{}: {e}", tc.name));
                    assert_eq!(String::from_utf8_lossy(&data), tc.want, "{}", tc.name);
                }
            }
        }
    }
}
