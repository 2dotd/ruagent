//! Port of docker-agent `pkg/chat/data_uri.go`.

use thiserror::Error;

use super::base64_bounded::{decode_base64_bounded, Base64BoundedError};
use super::MAX_INLINE_BINARY_SIZE;

/// Errors from [`parse_data_uri`]. Wording mirrors the Go sentinels the
/// attach pipeline asserts on.
#[derive(Debug, Error)]
pub enum DataUriError {
    #[error("not a data URI")]
    NotADataUri,
    #[error("data URI missing comma separator")]
    MissingComma,
    #[error("data URI is not base64-encoded (only base64 data URIs are supported)")]
    NotBase64Encoded,
    #[error("base64 decode: {0}")]
    Base64Decode(#[from] Base64BoundedError),
}

/// Go `parseDataURI` (package-private): parses a data URI of the form
/// "data:<mime>;base64,<payload>". Returns the MIME type and decoded bytes.
pub(crate) fn parse_data_uri(uri: &str) -> Result<(String, Vec<u8>), DataUriError> {
    let rest = uri.strip_prefix("data:").ok_or(DataUriError::NotADataUri)?;

    let (header, payload) = rest.split_once(',').ok_or(DataUriError::MissingComma)?;

    // Header is "<mime>[;charset=…];base64" or "<mime>" (plain text,
    // unsupported here). Go's CutSuffix is case-sensitive; so is this.
    let mime_type = header
        .strip_suffix(";base64")
        .ok_or(DataUriError::NotBase64Encoded)?;

    // Strip any charset parameter (e.g. "image/png;charset=utf-8;base64" →
    // "image/png").
    let mime_type = match mime_type.find(';') {
        Some(idx) => &mime_type[..idx],
        None => mime_type,
    };
    let mime_type = mime_type.trim();
    let mime_type = if mime_type.is_empty() {
        "application/octet-stream"
    } else {
        mime_type
    };

    let data = decode_base64_bounded(payload, MAX_INLINE_BINARY_SIZE)
        .map_err(DataUriError::Base64Decode)?;
    Ok((mime_type.to_string(), data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_data_uri_cases() {
        // Go TestParseDataURI (data_uri_test.go).
        struct Case<'a> {
            name: &'a str,
            uri: &'a str,
            mime_type: &'a str,
            data: &'a str,
            err: &'a str,
        }
        let cases = [
            Case {
                name: "base64",
                uri: "data:text/plain;base64,aGk=",
                mime_type: "text/plain",
                data: "hi",
                err: "",
            },
            Case {
                name: "charset",
                uri: "data:text/plain;charset=utf-8;base64,aGk=",
                mime_type: "text/plain",
                data: "hi",
                err: "",
            },
            Case {
                name: "empty mime",
                uri: "data:;base64,aGk=",
                mime_type: "application/octet-stream",
                data: "hi",
                err: "",
            },
            Case {
                name: "empty payload",
                uri: "data:text/plain;base64,",
                mime_type: "text/plain",
                data: "",
                err: "",
            },
            Case {
                name: "missing prefix",
                uri: "text/plain;base64,aGk=",
                mime_type: "",
                data: "",
                err: "not a data URI",
            },
            Case {
                name: "missing comma",
                uri: "data:text/plain;base64",
                mime_type: "",
                data: "",
                err: "missing comma",
            },
            Case {
                name: "missing suffix",
                uri: "data:text/plain,hello",
                mime_type: "",
                data: "",
                err: "not base64-encoded",
            },
            Case {
                name: "suffix in middle",
                uri: "data:text/plain;base64;charset=utf-8,aGk=",
                mime_type: "",
                data: "",
                err: "not base64-encoded",
            },
            Case {
                name: "case sensitive suffix",
                uri: "data:text/plain;BASE64,aGk=",
                mime_type: "",
                data: "",
                err: "not base64-encoded",
            },
            Case {
                name: "invalid payload",
                uri: "data:text/plain;base64,!",
                mime_type: "",
                data: "",
                err: "base64 decode",
            },
        ];

        for tc in cases {
            let got = parse_data_uri(tc.uri);
            if !tc.err.is_empty() {
                let err = got.expect_err(tc.name);
                assert!(err.to_string().contains(tc.err), "{}: got {err}", tc.name);
                continue;
            }
            let (mime_type, data) = got.unwrap_or_else(|e| panic!("{}: {e}", tc.name));
            assert_eq!(mime_type, tc.mime_type, "{}", tc.name);
            assert_eq!(String::from_utf8_lossy(&data), tc.data, "{}", tc.name);
        }
    }
}
