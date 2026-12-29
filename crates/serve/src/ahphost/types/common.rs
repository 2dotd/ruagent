//! Hand-written companions to the generated `ahptypes` wire types.
//!
//! These mirror the hand-written parts of the Go `ahptypes` package
//! (`clients/go@v1.1.0/ahptypes/common.go`): the URI alias, the root
//! resource URI constant, the opaque JSON aliases, and `StringOrMarkdown`
//! with its two-form wire encoding. Everything else lives in `gen_*.rs`.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Go `ahptypes.URI` (`common.go`): a URI string such as `ahp-root://` or
/// `ahp-session:/<uuid>`. A defined string type in Go; an alias here.
pub type URI = String;

/// Go `ahptypes.RootResourceURI` (`common.go`): the well-known channel URI
/// for the root channel. Always present on every host. A `&'static str`
/// (Go types it as `URI`, a defined string type).
pub const ROOT_RESOURCE_URI: &str = "ahp-root://";

/// Go `ahptypes.JSONObject` (`common.go`): a typed alias for an opaque JSON
/// object (`_meta`, `structuredContent`, and other Record<string, unknown>
/// fields).
pub type JSONObject = BTreeMap<String, serde_json::Value>;

/// Go `ahptypes.AnyValue` (`common.go`): an opaque JSON value (the Go
/// counterpart of the TypeScript `unknown` type).
pub type AnyValue = serde_json::Value;

/// Go `ahptypes.StringOrMarkdown` (`common.go`): a wire value that may be
/// either a plain JSON string or `{"markdown": "..."}`. The wrapper
/// preserves which form was decoded so that re-encoding round-trips
/// faithfully.
///
/// The zero value encodes as the empty JSON string `""` (matching the Go
/// client); `plain` and `markdown` are mutually exclusive after decoding.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StringOrMarkdown {
    /// Non-empty iff the value was decoded from the `{"markdown": "..."}`
    /// form (Go `Markdown *string`).
    pub markdown: Option<String>,
    /// Holds the value when decoded from a bare JSON string (Go
    /// `Plain *string`).
    pub plain: Option<String>,
}

impl StringOrMarkdown {
    /// Go `NewStringOrMarkdownPlain`: encodes as a bare JSON string.
    pub fn new_plain(s: impl Into<String>) -> Self {
        Self {
            markdown: None,
            plain: Some(s.into()),
        }
    }

    /// Go `NewStringOrMarkdownMarkdown`: encodes as `{"markdown": s}`.
    pub fn new_markdown(s: impl Into<String>) -> Self {
        Self {
            markdown: Some(s.into()),
            plain: None,
        }
    }

    /// Go `AsText`: the underlying text regardless of which form the value
    /// was decoded from; the empty string for the zero value.
    pub fn as_text(&self) -> &str {
        self.plain
            .as_deref()
            .or(self.markdown.as_deref())
            .unwrap_or("")
    }
}

impl Serialize for StringOrMarkdown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(plain) = &self.plain {
            serializer.serialize_str(plain)
        } else if let Some(markdown) = &self.markdown {
            #[derive(Serialize)]
            struct MarkdownForm<'a> {
                markdown: &'a str,
            }
            MarkdownForm { markdown }.serialize(serializer)
        } else {
            serializer.serialize_str("")
        }
    }
}

impl<'de> Deserialize<'de> for StringOrMarkdown {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(serde::de::Error::custom)
    }
}

impl StringOrMarkdown {
    /// Go `StringOrMarkdown.UnmarshalJSON`: a bare string populates
    /// `plain`; `{"markdown": "..."}` populates `markdown`; `null` (or an
    /// absent value) stays zero; an object without a string `markdown`
    /// member is an error.
    pub fn from_value(value: serde_json::Value) -> Result<Self, String> {
        match value {
            serde_json::Value::Null => Ok(Self::default()),
            serde_json::Value::String(s) => Ok(Self::new_plain(s)),
            serde_json::Value::Object(_) => {
                let markdown = value
                    .get("markdown")
                    .and_then(serde_json::Value::as_str)
                    .ok_or("StringOrMarkdown: object form missing required `markdown` field")?;
                Ok(Self::new_markdown(markdown))
            }
            other => Err(format!("StringOrMarkdown: unexpected wire form {other}")),
        }
    }
}

/// Go `ahptypes.ToolInput` (`state.generated.go`): a tool input given either
/// inline (a bare JSON string) or by reference (a `ContentRef` object).
/// Hand-written because Go gives it a custom Marshal/UnmarshalJSON pair the
/// generator cannot express (see `docs/port/serve-ahphost.md` T-1).
///
/// Encoding mirrors Go: `inline` wins, then `content_ref`, else `null`.
/// Decoding tries a string first, then a `ContentRef` (Go's lenient struct
/// decode, so `null` yields a zero `ContentRef`); anything else errors.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolInput {
    pub inline: Option<String>,
    pub content_ref: Option<super::ContentRef>,
}

impl Serialize for ToolInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(inline) = &self.inline {
            inline.serialize(serializer)
        } else if let Some(content_ref) = &self.content_ref {
            content_ref.serialize(serializer)
        } else {
            serializer.serialize_none()
        }
    }
}

impl<'de> Deserialize<'de> for ToolInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let serde_json::Value::String(inline) = value {
            return Ok(Self {
                inline: Some(inline),
                content_ref: None,
            });
        }
        let value = if value.is_null() {
            serde_json::Value::Object(serde_json::Map::new())
        } else {
            value
        };
        let content_ref = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        Ok(Self {
            inline: None,
            content_ref: Some(content_ref),
        })
    }
}
