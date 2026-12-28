//! Tests for [`super`] (`tool_name.rs`).
//!
//! Ports `TestToolNameWriterBoundaries` and the `toolNameMeta` boundary
//! asserts of `TestToolNamesLiveReplayAndPermissionWire` from
//! docker-agent `pkg/acp/message_ids_test.go`. The live/replay cases of that
//! test need the agent + session layer and stay pending in the ledger.

use std::io::{self, Write as _};

use super::*;

/// Go `shortToolNameWriter` (message_ids_test.go:226-228): accepts one byte
/// less than requested, silently.
struct ShortWriter;

impl io::Write for ShortWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len() - 1)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Go `TestToolNameWriterBoundaries` (message_ids_test.go:187-224).
#[test]
fn tool_name_writer_boundaries() {
    for method in ["session/update", "session/request_permission"] {
        for kind in ["tool_call", "tool_call_update"] {
            // Go builds the call via json.Marshal of a map holding a
            // json.RawMessage rawInput; a literal keeps the precision-
            // sensitive number byte-exact like the Go fixture does.
            let (key, update_field) = if method == "session/update" {
                ("update", format!(r#""sessionUpdate":"{kind}","#))
            } else {
                ("toolCall", String::new())
            };
            let input = format!(
                r#"{{"jsonrpc":"2.0","method":"{method}","params":{{"{key}":{{{update_field}"toolCallId":"opaque","title":"Read file","_meta":{{"{TOOL_NAME_KEY}":"read_file","other":"kept"}},"rawInput":{{"large":9007199254740993,"nested":{{"_meta":{{"{TOOL_NAME_KEY}":"untouched"}}}}}}}}}}}}"#
            );
            let mut out = Vec::new();
            let n = ToolNameWriter::new(&mut out)
                .write(input.as_bytes())
                .expect("promote carrier");
            assert_eq!(n, input.len(), "write reports the input length");
            let s = String::from_utf8(out).expect("utf8 output");
            assert!(s.contains(r#""name":"read_file""#), "missing name: {s}");
            assert!(
                s.contains("9007199254740993"),
                "rawInput precision lost: {s}"
            );
            assert!(s.contains(r#""other":"kept""#), "sibling meta lost: {s}");
            assert!(
                s.contains(&format!(r#""{TOOL_NAME_KEY}":"untouched""#)),
                "nested carrier inside rawInput must stay untouched: {s}"
            );
            assert!(
                !s.contains(&format!(r#""{TOOL_NAME_KEY}":"read_file""#)),
                "promoted carrier must be removed from _meta: {s}"
            );
            assert!(s.ends_with('\n'), "output must be a single line: {s}");
        }
    }

    // Non-boundary lines pass through byte for byte (Go message_ids_test.go:209-215).
    for input in [
        format!(r#"{{"method":"other","params":{{"_meta":{{"{TOOL_NAME_KEY}":"x"}}}}}}"#),
        format!(
            r#"{{"method":"session/update","params":{{"update":{{"sessionUpdate":"agent_message_chunk","_meta":{{"{TOOL_NAME_KEY}":"x"}}}}}}}}"#
        ),
    ] {
        let mut out = Vec::new();
        let n = ToolNameWriter::new(&mut out)
            .write(input.as_bytes())
            .expect("passthrough");
        assert_eq!(n, input.len());
        assert_eq!(out, input.as_bytes(), "passthrough must be byte-identical");
    }

    // A conflicting protocol `name` fails and writes nothing (Go :216-220).
    let input = format!(
        r#"{{"method":"session/update","params":{{"update":{{"sessionUpdate":"tool_call","name":"conflict","_meta":{{"{TOOL_NAME_KEY}":"x"}}}}}}}}"#
    );
    let mut out = Vec::new();
    let err = ToolNameWriter::new(&mut out)
        .write(input.as_bytes())
        .expect_err("conflicting name must fail");
    assert!(out.is_empty(), "nothing may be written on conflict");
    assert!(
        err.to_string().contains("conflicting ACP tool name"),
        "{err}"
    );

    // A sink accepting one byte less surfaces ErrShortWrite (Go :221-223).
    let input = format!(
        r#"{{"method":"session/update","params":{{"update":{{"sessionUpdate":"tool_call","_meta":{{"{TOOL_NAME_KEY}":"x"}}}}}}}}"#
    );
    let err = ToolNameWriter::new(ShortWriter)
        .write(input.as_bytes())
        .expect_err("short write must fail");
    assert_eq!(err.kind(), io::ErrorKind::WriteZero);
}

/// Go `TestToolNamesLiveReplayAndPermissionWire` tail
/// (message_ids_test.go:276-278) plus the positive boundary.
#[test]
fn tool_name_meta_boundaries() {
    assert!(tool_name_meta("").is_none(), "empty name");
    assert!(
        tool_name_meta(&"a".repeat(1025)).is_none(),
        "over 1024 bytes"
    );
    assert!(tool_name_meta("bad\nname").is_none(), "control character");
    // Go's invalid-UTF-8 case (string([]byte{255})) is unrepresentable:
    // Rust `str` is always valid UTF-8.
    assert!(
        tool_name_meta(&"a".repeat(1024)).is_some(),
        "1024 bytes is the limit"
    );
    assert!(
        tool_name_meta(&"é".repeat(513)).is_none(),
        "the bound is bytes, not chars"
    );
    let meta = tool_name_meta("read_file").expect("valid name");
    assert_eq!(meta.len(), 1);
    assert_eq!(
        meta.get(TOOL_NAME_KEY),
        Some(&Value::String("read_file".to_string()))
    );
}

/// Edge paths without a Go counterpart (full-test-cases addendum): every
/// malformed branch of `ToolNameWriter::write`.
#[test]
fn tool_name_writer_error_paths() {
    // Carrier present but the line is not valid JSON -> hard error.
    let input = format!(r#"{{"method":"session/update", BROKEN "{TOOL_NAME_KEY}""#);
    let err = ToolNameWriter::new(Vec::new())
        .write(input.as_bytes())
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);

    // params not an object -> hard error (carrier present to pass the fast path).
    let input = format!(r#"{{"method":"session/update","params":7,"note":"{TOOL_NAME_KEY}"}}"#);
    ToolNameWriter::new(Vec::new())
        .write(input.as_bytes())
        .unwrap_err();

    // Missing tool call under `update` -> hard error.
    let input = format!(
        r#"{{"method":"session/update","params":{{"update":7}},"note":"{TOOL_NAME_KEY}"}}"#
    );
    ToolNameWriter::new(Vec::new())
        .write(input.as_bytes())
        .unwrap_err();

    // Carrier value not a string -> invalid carrier.
    let input = format!(
        r#"{{"method":"session/update","params":{{"update":{{"sessionUpdate":"tool_call","_meta":{{"{TOOL_NAME_KEY}":7}}}}}}}}"#
    );
    let err = ToolNameWriter::new(Vec::new())
        .write(input.as_bytes())
        .unwrap_err();
    assert!(
        err.to_string().contains("invalid ACP tool name carrier"),
        "{err}"
    );

    // Carrier value with a control character -> invalid carrier.
    let input = format!(
        r#"{{"method":"session/update","params":{{"update":{{"sessionUpdate":"tool_call","_meta":{{"{TOOL_NAME_KEY}":"bad\nname"}}}}}}}}"#
    );
    let err = ToolNameWriter::new(Vec::new())
        .write(input.as_bytes())
        .unwrap_err();
    assert!(
        err.to_string().contains("invalid ACP tool name carrier"),
        "{err}"
    );

    // Existing protocol `name` not a string -> conflict error.
    let input = format!(
        r#"{{"method":"session/update","params":{{"update":{{"sessionUpdate":"tool_call","name":7,"_meta":{{"{TOOL_NAME_KEY}":"x"}}}}}}}}"#
    );
    let err = ToolNameWriter::new(Vec::new())
        .write(input.as_bytes())
        .unwrap_err();
    assert!(
        err.to_string().contains("conflicting ACP tool name"),
        "{err}"
    );

    // No carrier at all -> passthrough, byte-identical.
    let input = r#"{"method":"session/update","params":{"update":{"sessionUpdate":"tool_call"}}}"#;
    let mut out = Vec::new();
    let n = ToolNameWriter::new(&mut out)
        .write(input.as_bytes())
        .expect("passthrough");
    assert_eq!(n, input.len());
    assert_eq!(out, input.as_bytes());

    // flush passes through to the sink.
    let mut writer = ToolNameWriter::new(Vec::new());
    writer.flush().expect("flush");
}
