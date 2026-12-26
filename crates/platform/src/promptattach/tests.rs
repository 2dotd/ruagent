//! Port of docker-agent `pkg/promptattach/promptattach_test.go`: every Go
//! test func 1:1 with all table subcases kept. Go's map-driven tables become
//! fixed-order arrays; `require.ErrorIs` becomes matching the error variant.
//!
//! No global state is touched, so no `crate::test_lock` is needed.

use super::{decode_data_uri, document, PromptAttachError};
use ruagent_core::chat::{DocumentSource, MAX_INLINE_BINARY_SIZE};

/// Go `base64.StdEncoding.EncodedLen(chat.MaxInlineBinarySize)`.
const ENCODED_LEN: usize = MAX_INLINE_BINARY_SIZE.div_ceil(3) * 4;

fn is_too_large(err: &PromptAttachError) -> bool {
    matches!(err, PromptAttachError::TooLarge)
}

fn is_invalid_text(err: &PromptAttachError) -> bool {
    matches!(err, PromptAttachError::InvalidText)
}

fn is_undecodable(err: &PromptAttachError) -> bool {
    matches!(err, PromptAttachError::Undecodable(_))
}

fn is_invalid_mime(err: &PromptAttachError) -> bool {
    matches!(err, PromptAttachError::InvalidMimeType(_))
}

fn is_invalid_encoding(err: &PromptAttachError) -> bool {
    matches!(err, PromptAttachError::InvalidEncoding(_))
}

#[test]
fn decode_data_uri_cases() {
    // Go TestDecodeDataURI.
    struct Case<'a> {
        name: &'a str,
        uri: &'a str,
        mime_type: &'a str,
        data: &'a str,
    }
    let cases = [
        Case {
            name: "base64",
            uri: "data:image/png;base64,aGVsbG8=",
            mime_type: "image/png",
            data: "hello",
        },
        Case {
            name: "case-insensitive",
            uri: "DATA:image/png;BASE64,aGVsbG8=",
            mime_type: "image/png",
            data: "hello",
        },
        Case {
            name: "parameters",
            uri: "data:text/plain;charset=utf-8;base64,aGVsbG8=",
            mime_type: "text/plain;charset=utf-8",
            data: "hello",
        },
        Case {
            name: "percent-encoded",
            uri: "data:text/plain,hello%20world",
            mime_type: "text/plain",
            data: "hello world",
        },
        Case {
            name: "escaped padding",
            uri: "data:text/plain;base64,SGVsbG8%3D",
            mime_type: "text/plain",
            data: "Hello",
        },
        Case {
            name: "escaped base64",
            uri: "data:image/png;base64,aGVs%62G8%3d",
            mime_type: "image/png",
            data: "hello",
        },
        Case {
            name: "default media",
            uri: "data:,hi",
            mime_type: "text/plain",
            data: "hi",
        },
        Case {
            name: "default with param",
            uri: "data:;charset=utf-8,hi",
            mime_type: "text/plain;charset=utf-8",
            data: "hi",
        },
        Case {
            name: "empty",
            uri: "data:,",
            mime_type: "text/plain",
            data: "",
        },
    ];
    for tc in cases {
        let (mime_type, data) =
            decode_data_uri(tc.uri).unwrap_or_else(|err| panic!("{}: {err}", tc.name));
        assert_eq!(mime_type, tc.mime_type, "{}", tc.name);
        assert_eq!(String::from_utf8_lossy(&data), tc.data, "{}", tc.name);
    }
}

#[test]
fn decode_data_uri_rejects() {
    // Go TestDecodeDataURIRejects — errors must never quote the URI.
    struct Case {
        name: &'static str,
        uri: String,
        want: fn(&PromptAttachError) -> bool,
    }
    let cases = vec![
        Case {
            name: "not a data URI",
            uri: "https://example.com/a.png?token=secret".to_string(),
            want: is_invalid_encoding,
        },
        Case {
            name: "no comma",
            uri: "data:image/png;base64".to_string(),
            want: is_invalid_encoding,
        },
        Case {
            name: "bad MIME",
            uri: "data:image/;base64,aGVsbG8=".to_string(),
            want: is_invalid_mime,
        },
        Case {
            name: "bad base64",
            uri: "data:image/png;base64,@@secret@@".to_string(),
            want: is_invalid_encoding,
        },
        Case {
            name: "bad percent escape",
            uri: "data:text/plain,%zz-secret".to_string(),
            want: is_invalid_encoding,
        },
        Case {
            name: "too large base64",
            uri: format!("data:image/png;base64,{}", "A".repeat(ENCODED_LEN + 4)),
            want: is_too_large,
        },
        Case {
            name: "too large escaped",
            uri: format!("data:image/png;base64,{}", "%41".repeat(ENCODED_LEN + 4)),
            want: is_too_large,
        },
        Case {
            name: "bad escape base64",
            uri: "data:image/png;base64,%zz-secret".to_string(),
            want: is_invalid_encoding,
        },
        Case {
            name: "too large text",
            uri: format!("data:,{}", "x".repeat(MAX_INLINE_BINARY_SIZE + 1)),
            want: is_too_large,
        },
    ];
    for tc in cases {
        let err = decode_data_uri(&tc.uri).expect_err(tc.name);
        assert!((tc.want)(&err), "{}: unexpected error: {err}", tc.name);
        assert!(
            !err.to_string().contains("secret"),
            "{}: error leaks the URI: {err}",
            tc.name
        );
    }
}

#[test]
fn document_error_categories() {
    // Go TestDocumentErrorCategories.
    struct Case {
        name: &'static str,
        mime_type: &'static str,
        data: Vec<u8>,
        want: fn(&PromptAttachError) -> bool,
    }
    let cases = vec![
        Case {
            name: "bad MIME",
            mime_type: "image/",
            data: vec![b'x'],
            want: is_invalid_mime,
        },
        Case {
            name: "undecodable",
            mime_type: "image/png",
            data: b"not an image".to_vec(),
            want: is_undecodable,
        },
        Case {
            name: "bad text",
            mime_type: "text/plain",
            data: vec![0xff],
            want: is_invalid_text,
        },
        Case {
            name: "too large",
            mime_type: "application/pdf",
            data: vec![0u8; MAX_INLINE_BINARY_SIZE + 1],
            want: is_too_large,
        },
    ];
    for tc in cases {
        let err = document(
            "doc",
            tc.mime_type,
            DocumentSource {
                inline_data: tc.data,
                ..Default::default()
            },
        )
        .expect_err(tc.name);
        assert!((tc.want)(&err), "{}: unexpected error: {err}", tc.name);
    }
}
