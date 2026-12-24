//! `processMCPContent` and helpers from `pkg/tools/mcp/mcp.go`: converts an
//! MCP `CallToolResult` into the agent's `ToolCallResult`.

use base64::Engine;
use rmcp::model::{CallToolResult, ContentBlock, ResourceContents};
use ruagent_core::tools::{DocumentContent, MediaContent, ToolCallResult};

/// Converts an MCP tool result. Separate content blocks are separate items
/// (FastMCP returns one block per list element), so text blocks are joined
/// with `\n` unless one side already has whitespace at the seam.
pub fn process_mcp_content(result: &CallToolResult) -> ToolCallResult {
    let mut text = String::new();
    let mut images = Vec::new();
    let mut audios = Vec::new();
    let mut documents = Vec::new();

    let mut write = |s: &str| {
        if s.is_empty() {
            return;
        }
        if !text.is_empty() && !ends_with_space(&text) && !starts_with_space(s) {
            text.push('\n');
        }
        text.push_str(s);
    };

    for block in &result.content {
        match block {
            ContentBlock::Text(t) => write(&t.text),
            ContentBlock::Image(i) => images.push(media(&i.data, &i.mime_type)),
            ContentBlock::Audio(a) => audios.push(media(&a.data, &a.mime_type)),
            ContentBlock::ResourceLink(link) => {
                if link.name.is_empty() {
                    write(&link.uri);
                } else {
                    // Escape ] in name and ) in URI to keep the markdown link intact.
                    let name = link.name.replace(']', "\\]");
                    let uri = link.uri.replace(')', "%29");
                    write(&format!("[{name}]({uri})"));
                }
            }
            ContentBlock::Resource(embedded) => match &embedded.resource {
                ResourceContents::TextResourceContents { text: t, .. } => write(t),
                ResourceContents::BlobResourceContents {
                    uri,
                    mime_type,
                    blob,
                    ..
                } => {
                    if blob.is_empty() {
                        continue;
                    }
                    let mime = mime_type.as_deref().unwrap_or("");
                    if mime.starts_with("image/") || mime == "application/pdf" {
                        documents.push(DocumentContent {
                            name: embedded_resource_name(uri, mime),
                            uri: uri.clone(),
                            data: blob.clone(),
                            mime_type: mime.to_string(),
                            ..Default::default()
                        });
                    } else if mime.starts_with("text/") {
                        let bytes = decode_b64(blob);
                        documents.push(DocumentContent {
                            name: embedded_resource_name(uri, mime),
                            uri: uri.clone(),
                            text: String::from_utf8_lossy(&bytes).into_owned(),
                            mime_type: mime.to_string(),
                            ..Default::default()
                        });
                    } else if mime.starts_with("audio/") {
                        audios.push(media(blob, mime));
                    } else {
                        let len = decode_b64(blob).len();
                        write(&format!("[embedded resource {uri} ({mime}, {len} bytes)]"));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    ToolCallResult {
        output: if text.is_empty() {
            "no output".into()
        } else {
            text
        },
        is_error: result.is_error.unwrap_or(false),
        images,
        audios,
        documents,
        structured_content: result.structured_content.clone(),
        ..Default::default()
    }
}

fn ends_with_space(s: &str) -> bool {
    s.chars().next_back().is_some_and(char::is_whitespace)
}

fn starts_with_space(s: &str) -> bool {
    s.chars().next().is_some_and(char::is_whitespace)
}

/// rmcp keeps media as base64 text already (Go decodes then re-encodes), so
/// the data passes through; malformed base64 is re-encoded from raw bytes.
fn media(data: &str, mime: &str) -> MediaContent {
    let data = match base64::engine::general_purpose::STANDARD.decode(data) {
        Ok(_) => data.to_string(),
        Err(_) => base64::engine::general_purpose::STANDARD.encode(data.as_bytes()),
    };
    MediaContent {
        data,
        mime_type: mime.to_string(),
    }
}

fn decode_b64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .unwrap_or_else(|_| s.as_bytes().to_vec())
}

/// File name for an embedded resource: last path segment of the URI, else a
/// mime-based default.
pub(crate) fn embedded_resource_name(uri: &str, mime: &str) -> String {
    if !uri.is_empty() {
        let path = url::Url::parse(uri)
            .ok()
            .map(|u| u.path().to_string())
            .filter(|p| !p.is_empty());
        let path = path.as_deref().unwrap_or(uri);
        if let Some(base) = path.trim_end_matches('/').rsplit('/').next() {
            if !base.is_empty() && base != "." {
                return base.to_string();
            }
        }
    }
    match mime {
        "application/pdf" => "resource.pdf",
        "image/jpeg" => "resource.jpg",
        "image/png" => "resource.png",
        "image/gif" => "resource.gif",
        "image/webp" => "resource.webp",
        _ => "resource",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn b64(s: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(s)
    }

    fn result(content: Value) -> CallToolResult {
        serde_json::from_value(json!({ "content": content })).unwrap()
    }

    fn text(t: &str) -> Value {
        json!({"type": "text", "text": t})
    }

    fn link(name: &str, uri: &str) -> Value {
        json!({"type": "resource_link", "name": name, "uri": uri})
    }

    fn blob(uri: &str, mime: &str, data: &str) -> Value {
        json!({"type": "resource", "resource": {"uri": uri, "mimeType": mime, "blob": b64(data)}})
    }

    fn media_v(data: &str, mime: &str) -> MediaContent {
        MediaContent {
            data: data.into(),
            mime_type: mime.into(),
        }
    }

    struct Case {
        name: &'static str,
        input: CallToolResult,
        output: &'static str,
        is_error: bool,
        images: Vec<MediaContent>,
        audios: Vec<MediaContent>,
        documents: Vec<DocumentContent>,
        structured: Option<Value>,
    }

    fn case(name: &'static str, input: CallToolResult, output: &'static str) -> Case {
        Case {
            name,
            input,
            output,
            is_error: false,
            images: vec![],
            audios: vec![],
            documents: vec![],
            structured: None,
        }
    }

    #[test]
    fn process_mcp_content_table() {
        let cases = vec![
            case("text only", result(json!([text("hello")])), "hello"),
            case("empty response", result(json!([])), "no output"),
            case(
                "separate text blocks do not run together",
                result(json!([text("alpha.txt"), text("beta.txt"), text("gamma.txt")])),
                "alpha.txt\nbeta.txt\ngamma.txt",
            ),
            case(
                "text block already ending in a newline is not doubled",
                result(json!([text("line one\n"), text("line two")])),
                "line one\nline two",
            ),
            case("empty text block adds no separator", result(json!([text("a"), text(""), text("b")])), "a\nb"),
            case(
                "separate resource links do not run together",
                result(json!([link("a", "file:///a"), link("b", "file:///b")])),
                "[a](file:///a)\n[b](file:///b)",
            ),
            case(
                "one string split across text blocks gets a newline at the split",
                result(json!([text(r#"{"id":"abc"#), text(r#"def"}"#)])),
                "{\"id\":\"abc\ndef\"}",
            ),
            Case {
                images: vec![media_v("aW1hZ2VkYXRh", "image/png")],
                ..case(
                    "image only",
                    result(json!([{"type": "image", "data": b64("imagedata"), "mimeType": "image/png"}])),
                    "no output",
                )
            },
            Case {
                images: vec![media_v("c2NyZWVuc2hvdA==", "image/jpeg")],
                ..case(
                    "text and image",
                    result(json!([text("Here is the screenshot"), {"type": "image", "data": b64("screenshot"), "mimeType": "image/jpeg"}])),
                    "Here is the screenshot",
                )
            },
            Case {
                is_error: true,
                images: vec![media_v("ZXJyb3I=", "image/png")],
                ..case(
                    "error with image",
                    serde_json::from_value(json!({"isError": true, "content": [text("error occurred"), {"type": "image", "data": b64("error"), "mimeType": "image/png"}]})).unwrap(),
                    "error occurred",
                )
            },
            Case {
                audios: vec![media_v("YXVkaW9kYXRh", "audio/wav")],
                ..case(
                    "audio only",
                    result(json!([{"type": "audio", "data": b64("audiodata"), "mimeType": "audio/wav"}])),
                    "no output",
                )
            },
            Case {
                audios: vec![media_v("cmVjb3JkaW5n", "audio/mp3")],
                ..case(
                    "text and audio",
                    result(json!([text("Here is the recording"), {"type": "audio", "data": b64("recording"), "mimeType": "audio/mp3"}])),
                    "Here is the recording",
                )
            },
            Case {
                images: vec![media_v("aW1n", "image/png")],
                audios: vec![media_v("YXVk", "audio/wav")],
                ..case(
                    "text image and audio",
                    result(json!([text("multimedia"), {"type": "image", "data": b64("img"), "mimeType": "image/png"}, {"type": "audio", "data": b64("aud"), "mimeType": "audio/wav"}])),
                    "multimedia",
                )
            },
            case(
                "resource link with name",
                result(json!([link("my-doc", "file:///path/to/doc.txt")])),
                "[my-doc](file:///path/to/doc.txt)",
            ),
            case(
                "resource link without name",
                result(json!([link("", "file:///path/to/doc.txt")])),
                "file:///path/to/doc.txt",
            ),
            case(
                "text and resource link",
                result(json!([text("See: "), link("readme", "file:///README.md")])),
                "See: [readme](file:///README.md)",
            ),
            case(
                "resource link name with bracket is escaped",
                result(json!([link("doc]name", "file:///doc.txt")])),
                r"[doc\]name](file:///doc.txt)",
            ),
            case(
                "resource link URI with paren is escaped",
                result(json!([link("doc", "file:///path(1)/doc.txt")])),
                "[doc](file:///path(1%29/doc.txt)",
            ),
            case(
                "embedded text resource",
                result(json!([{"type": "resource", "resource": {"uri": "file:///notes.txt", "mimeType": "text/plain", "text": "hello world"}}])),
                "hello world",
            ),
            case(
                "text ack and embedded text resource concatenate",
                result(json!([text("downloaded "), {"type": "resource", "resource": {"uri": "file:///notes.txt", "mimeType": "text/plain", "text": "hello world"}}])),
                "downloaded hello world",
            ),
            Case {
                documents: vec![DocumentContent {
                    name: "image.png".into(),
                    uri: "file:///image.png".into(),
                    data: "UE5HQllURVM=".into(),
                    mime_type: "image/png".into(),
                    ..Default::default()
                }],
                ..case(
                    "embedded image resource routes to documents",
                    result(json!([blob("file:///image.png", "image/png", "PNGBYTES")])),
                    "no output",
                )
            },
            Case {
                documents: vec![DocumentContent {
                    name: "notes.md".into(),
                    uri: "file:///notes.md".into(),
                    text: "# Notes".into(),
                    mime_type: "text/markdown".into(),
                    ..Default::default()
                }],
                ..case(
                    "embedded text blob resource routes to documents",
                    result(json!([blob("file:///notes.md", "text/markdown", "# Notes")])),
                    "no output",
                )
            },
            Case {
                audios: vec![media_v("V0FWQllURVM=", "audio/wav")],
                ..case(
                    "embedded audio resource routes to audios",
                    result(json!([blob("file:///clip.wav", "audio/wav", "WAVBYTES")])),
                    "no output",
                )
            },
            Case {
                documents: vec![DocumentContent {
                    name: "image.jpg".into(),
                    uri: "file:///image.jpg".into(),
                    data: "SlBHQllURVM=".into(),
                    mime_type: "image/jpeg".into(),
                    ..Default::default()
                }],
                ..case(
                    "text ack and embedded image resource",
                    result(json!([text("here you go"), blob("file:///image.jpg", "image/jpeg", "JPGBYTES")])),
                    "here you go",
                )
            },
            Case {
                documents: vec![DocumentContent {
                    name: "doc.pdf".into(),
                    uri: "file:///doc.pdf".into(),
                    data: "UERGQllURVM=".into(),
                    mime_type: "application/pdf".into(),
                    ..Default::default()
                }],
                ..case(
                    "embedded pdf resource routes to documents",
                    result(json!([blob("file:///doc.pdf", "application/pdf", "PDFBYTES")])),
                    "no output",
                )
            },
            case(
                "embedded unsupported blob still emits a marker",
                result(json!([blob("file:///archive.zip", "application/zip", "ZIPBYTES")])),
                "[embedded resource file:///archive.zip (application/zip, 8 bytes)]",
            ),
            Case {
                structured: Some(json!({"status": "ok", "count": 42.0})),
                ..case(
                    "structured content passed through",
                    serde_json::from_value(json!({"content": [text("done")], "structuredContent": {"status": "ok", "count": 42.0}})).unwrap(),
                    "done",
                )
            },
            case("nil structured content", result(json!([text("hello")])), "hello"),
            Case {
                structured: Some(json!({"key": "value"})),
                ..case(
                    "structured content without text",
                    serde_json::from_value(json!({"content": [], "structuredContent": {"key": "value"}})).unwrap(),
                    "no output",
                )
            },
        ];

        for c in cases {
            let got = process_mcp_content(&c.input);
            assert_eq!(got.output, c.output, "{}", c.name);
            assert_eq!(got.is_error, c.is_error, "{}", c.name);
            assert_eq!(got.images, c.images, "{}", c.name);
            assert_eq!(got.audios, c.audios, "{}", c.name);
            assert_eq!(got.documents, c.documents, "{}", c.name);
            assert_eq!(got.structured_content, c.structured, "{}", c.name);
        }
    }

    // Go "embedded resource with nil contents is no-op": rmcp's type has no
    // nil resource; the nearest wire case is an empty blob.
    #[test]
    fn embedded_empty_blob_is_noop() {
        let r = result(
            json!([{"type": "resource", "resource": {"uri": "file:///x", "mimeType": "image/png", "blob": ""}}]),
        );
        let got = process_mcp_content(&r);
        assert_eq!(got.output, "no output");
        assert!(got.documents.is_empty());
    }

    #[test]
    fn unicode_text_is_joined_on_char_boundaries() {
        let got = process_mcp_content(&result(json!([
            text("héllo\u{3000}"),
            text("世界"),
            text("🎉")
        ])));
        // U+3000 (ideographic space) counts as whitespace, like Go unicode.IsSpace.
        assert_eq!(got.output, "héllo\u{3000}世界\n🎉");
    }

    #[test]
    fn large_text_result_is_preserved() {
        let big = "x".repeat(4 * 1024 * 1024);
        let got = process_mcp_content(&result(json!([text(&big)])));
        assert_eq!(got.output.len(), big.len());
    }

    #[test]
    fn embedded_resource_names() {
        let cases = [
            ("file:///dir/report.pdf", "application/pdf", "report.pdf"),
            ("https://h/a/b.png?x=1", "image/png", "b.png"),
            ("", "application/pdf", "resource.pdf"),
            ("", "image/jpeg", "resource.jpg"),
            ("", "image/png", "resource.png"),
            ("", "image/gif", "resource.gif"),
            ("", "image/webp", "resource.webp"),
            ("", "application/zip", "resource"),
            ("file:///", "image/png", "resource.png"),
        ];
        for (uri, mime, want) in cases {
            assert_eq!(
                embedded_resource_name(uri, mime),
                want,
                "uri={uri:?} mime={mime}"
            );
        }
    }
}
