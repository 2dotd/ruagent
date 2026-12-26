//! Port of docker-agent `pkg/acp/tool_name.go`.
//!
//! The pinned ACP SDK has no stable tool-name field, so docker-agent carries
//! the tool name in a `_meta` entry (`docker-agent/internal-acp-tool-name`)
//! and promotes it to the protocol `name` field at the two tool-call wire
//! boundaries (`session/update`, `session/request_permission`) via
//! [`ToolNameWriter`]. [`tool_name_meta`] builds the carrier map.

use std::collections::{BTreeMap, HashMap};
use std::io;

use serde_json::value::RawValue;
use serde_json::Value;

/// Go `toolNameKey` (tool_name.go:12).
pub const TOOL_NAME_KEY: &str = "docker-agent/internal-acp-tool-name";

/// Go `toolNameMeta` (tool_name.go:14-24): the carrier map for a valid tool
/// name, or `None` when the name is empty, longer than 1024 bytes, or holds
/// control characters.
///
/// Deviation: Go's `!utf8.ValidString(name)` guard is unrepresentable — Rust
/// [`str`] is always valid UTF-8.
pub fn tool_name_meta(name: &str) -> Option<HashMap<String, Value>> {
    if name.is_empty() || name.len() > 1024 || name.chars().any(char::is_control) {
        return None;
    }
    let mut meta = HashMap::new();
    meta.insert(TOOL_NAME_KEY.to_string(), Value::String(name.to_string()));
    Some(meta)
}

fn json_io_err<E: std::error::Error + Send + Sync + 'static>(e: E) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

/// Go `bytes.Contains(p, []byte(toolNameKey))` (tool_name.go:31).
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.len() <= haystack.len() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Go `toolNameWriter` (tool_name.go:28-117): an `io.Writer` wrapper that
/// promotes the internal tool-name carrier to the protocol `name` field at
/// the two tool-call boundaries. Every other line passes through byte for
/// byte.
pub struct ToolNameWriter<W> {
    output: W,
}

impl<W> ToolNameWriter<W> {
    /// Go `&toolNameWriter{output: output}`.
    pub fn new(output: W) -> Self {
        Self { output }
    }
}

impl<W: io::Write> io::Write for ToolNameWriter<W> {
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        // Go tool_name.go:31-33: no carrier anywhere -> passthrough.
        if !contains(p, TOOL_NAME_KEY.as_bytes()) {
            return self.output.write(p);
        }
        // Go tool_name.go:34-37: malformed message -> hard error.
        let mut message: BTreeMap<String, Box<RawValue>> =
            serde_json::from_slice(p).map_err(json_io_err)?;
        // Go tool_name.go:38-44: method missing or not one of the two
        // boundaries -> passthrough.
        let method: String = match message
            .get("method")
            .and_then(|raw| serde_json::from_str(raw.get()).ok())
        {
            Some(m) => m,
            None => return self.output.write(p),
        };
        if method != "session/update" && method != "session/request_permission" {
            return self.output.write(p);
        }
        // Go tool_name.go:45-48: params unmarshal failure -> hard error.
        let mut params: BTreeMap<String, Box<RawValue>> = message
            .get("params")
            .and_then(|raw| serde_json::from_str(raw.get()).ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing or invalid params"))?;
        // Go tool_name.go:49-56.
        let key = if method == "session/update" {
            "update"
        } else {
            "toolCall"
        };
        let mut call: BTreeMap<String, Box<RawValue>> = params
            .get(key)
            .and_then(|raw| serde_json::from_str(raw.get()).ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing or invalid tool call"))?;
        // Go tool_name.go:57-62: only tool-call updates carry the carrier.
        if method == "session/update" {
            let kind: String = match call
                .get("sessionUpdate")
                .and_then(|raw| serde_json::from_str(raw.get()).ok())
            {
                Some(k) => k,
                None => return self.output.write(p),
            };
            if kind != "tool_call" && kind != "tool_call_update" {
                return self.output.write(p);
            }
        }
        // Go tool_name.go:63-72: absent or carrier-less `_meta` -> passthrough.
        let mut meta: BTreeMap<String, Box<RawValue>> = match call.get("_meta") {
            Some(raw) => serde_json::from_str(raw.get()).map_err(json_io_err)?,
            None => BTreeMap::new(),
        };
        // Go reads then deletes the carrier (tool_name.go:69-72, 84); taking
        // it out here is behaviorally identical and RawValue is not Clone.
        let raw_name = match meta.remove(TOOL_NAME_KEY) {
            Some(raw) => raw,
            None => return self.output.write(p),
        };
        // Go tool_name.go:73-76: carrier must be a valid tool name.
        let name: String = serde_json::from_str(raw_name.get()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid ACP tool name carrier")
        })?;
        if tool_name_meta(&name).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid ACP tool name carrier",
            ));
        }
        // Go tool_name.go:77-82: an existing `name` must agree with the carrier.
        if let Some(existing) = call.get("name") {
            let value: String = serde_json::from_str(existing.get())
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "conflicting ACP tool name",
                    )
                })?;
            if value != name {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "conflicting ACP tool name",
                ));
            }
        }
        // Go tool_name.go:83-93: promote the carrier, then clean `_meta`.
        call.insert("name".to_string(), raw_name);
        if meta.is_empty() {
            call.remove("_meta");
        } else {
            let encoded = serde_json::to_vec(&meta).map_err(json_io_err)?;
            let raw = serde_json::from_slice(&encoded).map_err(json_io_err)?;
            call.insert("_meta".to_string(), raw);
        }
        // Go tool_name.go:94-107: re-encode call -> params -> message.
        let call_encoded = serde_json::to_vec(&call).map_err(json_io_err)?;
        let call_raw = serde_json::from_slice(&call_encoded).map_err(json_io_err)?;
        params.insert(key.to_string(), call_raw);
        let params_encoded = serde_json::to_vec(&params).map_err(json_io_err)?;
        let params_raw = serde_json::from_slice(&params_encoded).map_err(json_io_err)?;
        message.insert("params".to_string(), params_raw);
        // Go tool_name.go:108-116: one line out; short write is an error.
        let mut encoded = serde_json::to_vec(&message).map_err(json_io_err)?;
        encoded.push(b'\n');
        let n = self.output.write(&encoded)?;
        if n != encoded.len() {
            // Go `io.ErrShortWrite` maps to `WriteZero` (the sink accepted
            // less than it was asked to).
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short write promoting ACP tool name",
            ));
        }
        Ok(p.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

#[cfg(test)]
#[path = "tool_name_tests.rs"]
mod tool_name_tests;