//! Port of the `ahptypes` dependency's own test suite:
//!
//! - `ahptypes_test.go` (8 test funcs)
//! - `chat_source_test.go` (3 test funcs, 6 subtests)
//! - `roundtrip_fixture_test.go` (TestRoundTripCorpus over the shared
//!   113-fixture wire corpus, TestReconnectResultNilVariant,
//!   TestProtocolVersionConstants)
//!
//! Go table subtests become separate `#[test]` fns; the mapping is listed
//! in `docs/port/serve-ahphost.md`. Byte-exact Go comparisons are
//! semantic `serde_json::Value` equalities (ledger deviation D-1:
//! serde_json does not preserve key order, Go returns raw bytes).

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use super::*;

// ─── ahptypes_test.go ────────────────────────────────────────────────────────

/// Go `TestProtocolVersion`.
#[test]
fn protocol_version() {
    assert!(!PROTOCOL_VERSION.trim().is_empty(), "ProtocolVersion is empty");
    let supported = supported_protocol_versions();
    assert!(!supported.is_empty(), "SupportedProtocolVersions is empty");
    assert_eq!(supported, vec!["1.0.0", "0.9.0"], "unexpected released compatibility baselines");
}

/// Go `TestActionEnvelopeRoundTrip`.
#[test]
fn action_envelope_round_trip() {
    const WIRE: &str = r#"{
        "channel": "ahp-session:/s1",
        "action": { "type": "session/titleChanged", "title": "Hello" },
        "serverSeq": 7,
        "origin": null
    }"#;
    let env: ActionEnvelope = serde_json::from_str(WIRE).expect("unmarshal envelope");
    assert_eq!(env.channel, "ahp-session:/s1");
    assert_eq!(env.server_seq, 7);
    match &env.action {
        StateAction::SessionTitleChanged(title) => assert_eq!(title.title, "Hello"),
        other => panic!("action variant = {other:?}, want SessionTitleChanged"),
    }
    // Round-trip again to compare on equal footing.
    let out = serde_json::to_value(&env).expect("marshal envelope");
    let back: ActionEnvelope = serde_json::from_value(out).expect("re-unmarshal envelope");
    assert_eq!(back.server_seq, env.server_seq);
    assert_eq!(back.channel, env.channel);
}

/// Go `TestStateActionUnknownVariant`.
#[test]
fn state_action_unknown_variant() {
    const WIRE: &str = r#"{"type":"future/newAction","foo":42}"#;
    let action: StateAction = serde_json::from_str(WIRE).expect("unmarshal");
    match &action {
        StateAction::Unknown(raw) => {
            // Go compares the re-encoded bytes with the captured raw
            // member; compare semantically (D-1).
            let expected: Value = serde_json::from_str(WIRE).unwrap();
            assert_eq!(serde_json::to_value(raw).unwrap(), expected);
        }
        other => panic!("variant = {other:?}, want Unknown"),
    }
    let out = serde_json::to_value(&action).expect("marshal");
    let expected: Value = serde_json::from_str(WIRE).unwrap();
    assert_eq!(out, expected, "round-trip mismatch");
}

/// Go `TestNonexhaustiveEnumAndUnionRoundTrip`.
#[test]
fn nonexhaustive_enum_and_union_round_trip() {
    // Open raw enum preserves newer wire values.
    const RAW_ENUM: &str = r#""futurePart""#;
    let kind: ResponsePartKind = serde_json::from_str(RAW_ENUM).expect("unmarshal enum");
    assert_eq!(kind, ResponsePartKind::Unknown("futurePart".into()));
    let enum_out = serde_json::to_value(&kind).expect("marshal enum");
    let expected: Value = serde_json::from_str(RAW_ENUM).unwrap();
    assert_eq!(enum_out, expected, "enum round-trip");

    // The union it discriminates preserves newer wire values.
    const RAW_UNION: &str = r#"{"kind":"futurePart","payload":{"preserve":true}}"#;
    let part: ResponsePart = serde_json::from_str(RAW_UNION).expect("unmarshal union");
    assert!(matches!(part, ResponsePart::Unknown(_)), "union variant = {part:?}, want Unknown");
    let union_out = serde_json::to_value(&part).expect("marshal union");
    let expected: Value = serde_json::from_str(RAW_UNION).unwrap();
    assert_eq!(union_out, expected, "union round-trip");
}

/// Go `TestSnapshotStateVariants/session`.
#[test]
fn snapshot_state_variant_session() {
    let wire = r#"{"provider":"p","title":"S","status":0,"lifecycle":"ready","activeClients":[],"chats":[]}"#;
    let s: SnapshotState = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(s, SnapshotState::SessionState(_)), "wrong variant for session snapshot: {s:?}");
}

/// Go `TestSnapshotStateVariants/chat`.
#[test]
fn snapshot_state_variant_chat() {
    let wire = r#"{"resource":"ahp-chat:/c1","title":"C","status":0,"modifiedAt":"2025-03-10T18:42:03.123Z","turns":[]}"#;
    let s: SnapshotState = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(s, SnapshotState::ChatState(_)), "wrong variant for chat snapshot: {s:?}");
}

/// Go `TestSnapshotStateVariants/terminal`.
#[test]
fn snapshot_state_variant_terminal() {
    let wire = r#"{"title":"T","content":[],"claim":{"kind":"client","clientId":"x"}}"#;
    let s: SnapshotState = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(s, SnapshotState::TerminalState(_)), "wrong variant for terminal snapshot: {s:?}");
}

/// Go `TestSnapshotStateVariants/changeset`.
#[test]
fn snapshot_state_variant_changeset() {
    let wire = r#"{"status":"open","files":[]}"#;
    let s: SnapshotState = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(s, SnapshotState::ChangesetState(_)), "wrong variant for changeset snapshot: {s:?}");
}

/// Go `TestSnapshotStateVariants/resourceWatch`.
#[test]
fn snapshot_state_variant_resource_watch() {
    let wire = r#"{"root":"file:///r","recursive":true}"#;
    let s: SnapshotState = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(s, SnapshotState::ResourceWatchState(_)), "wrong variant for resourceWatch snapshot: {s:?}");
}

/// Go `TestSnapshotStateVariants/annotations`.
#[test]
fn snapshot_state_variant_annotations() {
    let wire = r#"{"annotations":[]}"#;
    let s: SnapshotState = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(s, SnapshotState::AnnotationsState(_)), "wrong variant for annotations snapshot: {s:?}");
}

/// Go `TestSnapshotStateVariants/root`.
#[test]
fn snapshot_state_variant_root() {
    let wire = r#"{"agents":[]}"#;
    let s: SnapshotState = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(s, SnapshotState::RootState(_)), "wrong variant for root snapshot: {s:?}");
}

/// Go `TestSessionStatusBitset`.
#[test]
fn session_status_bitset() {
    let s = SessionStatus::IN_PROGRESS.or(SessionStatus::IS_ARCHIVED);
    assert!(s.has(SessionStatus::IN_PROGRESS), "missing InProgress");
    assert!(s.has(SessionStatus::IS_ARCHIVED), "missing IsArchived");
    assert!(!s.has(SessionStatus::IDLE), "unexpectedly has Idle");
    // Unknown future bit survives a round-trip through JSON.
    let unknown_bit = SessionStatus(1 << 31);
    let s = s.or(unknown_bit);
    let raw = serde_json::to_string(&s).expect("marshal bitset");
    let back: SessionStatus = serde_json::from_str(&raw).expect("unmarshal bitset");
    assert_eq!(back, s, "bitset round-trip");
}

/// Go `TestStringOrMarkdownPlainAndObject/plain`.
#[test]
fn string_or_markdown_plain() {
    const WIRE: &str = r#""hello""#;
    let v: StringOrMarkdown = serde_json::from_str(WIRE).expect("unmarshal");
    let out = serde_json::to_value(&v).expect("marshal");
    let expected: Value = serde_json::from_str(WIRE).unwrap();
    assert_eq!(out, expected, "round-trip");
}

/// Go `TestStringOrMarkdownPlainAndObject/object`.
#[test]
fn string_or_markdown_object() {
    const WIRE: &str = r##"{"markdown":"# title"}"##;
    let v: StringOrMarkdown = serde_json::from_str(WIRE).expect("unmarshal");
    let out = serde_json::to_value(&v).expect("marshal");
    let expected: Value = serde_json::from_str(WIRE).unwrap();
    assert_eq!(out, expected, "round-trip");
}

/// Go `TestJsonRpcMessageVariants/request`.
#[test]
fn json_rpc_message_request() {
    let wire = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
    let m: JsonRpcMessage = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(m, JsonRpcMessage::Request(_)), "expected Request variant, got {m:?}");
}

/// Go `TestJsonRpcMessageVariants/notification`.
#[test]
fn json_rpc_message_notification() {
    let wire = r#"{"jsonrpc":"2.0","method":"action","params":{}}"#;
    let m: JsonRpcMessage = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(m, JsonRpcMessage::Notification(_)), "expected Notification variant, got {m:?}");
}

/// Go `TestJsonRpcMessageVariants/success`.
#[test]
fn json_rpc_message_success() {
    let wire = r#"{"jsonrpc":"2.0","id":1,"result":{}}"#;
    let m: JsonRpcMessage = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(m, JsonRpcMessage::SuccessResponse(_)), "expected SuccessResponse variant, got {m:?}");
}

/// Go `TestJsonRpcMessageVariants/error`.
#[test]
fn json_rpc_message_error() {
    let wire = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"x"}}"#;
    let m: JsonRpcMessage = serde_json::from_str(wire).expect("unmarshal");
    assert!(matches!(m, JsonRpcMessage::ErrorResponse(_)), "expected ErrorResponse variant, got {m:?}");
}

// ─── chat_source_test.go ─────────────────────────────────────────────────────

/// Go `TestChatSourceRoutesByKind/fork`.
#[test]
fn chat_source_routes_fork() {
    let value: ChatSource =
        serde_json::from_str(r#"{"kind":"fork","chat":"ahp-chat:/main","turnId":"turn-12"}"#)
            .expect("decode fork");
    match value {
        ChatSource::Fork(fork) => {
            assert_eq!(fork.kind, ChatSourceKind::FORK);
            assert_eq!(fork.turn_id, "turn-12");
        }
        other => panic!("expected ForkChatSource, got {other:?}"),
    }
}

/// Go `TestChatSourceRoutesByKind/sideChat`.
#[test]
fn chat_source_routes_side_chat() {
    let value: ChatSource = serde_json::from_str(
        r#"{"kind":"sideChat","chat":"ahp-chat:/main","turnId":"turn-active","selection":{"text":"const value = compute()","responsePartId":"part-7"}}"#,
    )
    .expect("decode sideChat");
    match value {
        ChatSource::SideChat(side_chat) => {
            assert_eq!(side_chat.kind, ChatSourceKind::SIDE_CHAT);
            assert_eq!(side_chat.turn_id, "turn-active");
            let selection = side_chat
                .selection
                .as_ref()
                .expect("unexpected sideChat selection: None");
            assert_eq!(selection.text, "const value = compute()");
            assert_eq!(selection.response_part_id.as_deref(), Some("part-7"));
        }
        other => panic!("expected SideChatSource, got {other:?}"),
    }
}

/// Go `TestChatSourcePreservesMissingOrUnknownKind/missing kind`.
#[test]
fn chat_source_preserves_missing_kind() {
    const RAW: &str = r#"{"chat":"ahp-chat:/main","turnId":"turn-12"}"#;
    let value: ChatSource = serde_json::from_str(RAW).expect("decode missing kind");
    assert!(matches!(value, ChatSource::Unknown(_)), "expected unknown variant, got {value:?}");
    let encoded = serde_json::to_value(&value).expect("encode missing kind");
    let expected: Value = serde_json::from_str(RAW).unwrap();
    assert_eq!(encoded, expected, "round trip missing kind");
}

/// Go `TestChatSourcePreservesMissingOrUnknownKind/unknown kind`.
#[test]
fn chat_source_preserves_unknown_kind() {
    const RAW: &str = r#"{"kind":"future","chat":"ahp-chat:/main","turnId":"turn-12"}"#;
    let value: ChatSource = serde_json::from_str(RAW).expect("decode unknown kind");
    assert!(matches!(value, ChatSource::Unknown(_)), "expected unknown variant, got {value:?}");
    let encoded = serde_json::to_value(&value).expect("encode unknown kind");
    let expected: Value = serde_json::from_str(RAW).unwrap();
    assert_eq!(encoded, expected, "round trip unknown kind");
}

/// Go `TestChatSourceSerializationForcesExactKinds/fork branch and union
/// ignore contradictory kind`.
#[test]
fn chat_source_serialization_forces_fork_kind() {
    let branch = ForkChatSource {
        kind: ChatSourceKind::SIDE_CHAT,
        chat: "ahp-chat:/main".into(),
        turn_id: "turn-12".into(),
    };
    for raw in [
        serde_json::to_value(&branch).expect("marshal fork branch"),
        serde_json::to_value(ChatSource::Fork(branch)).expect("marshal fork union"),
    ] {
        assert_eq!(raw.get("kind"), Some(&Value::String("fork".into())), "in {raw}");
    }
}

/// Go `TestChatSourceSerializationForcesExactKinds/sideChat branch and
/// union ignore zero kind`.
#[test]
fn chat_source_serialization_forces_side_chat_kind() {
    let branch = SideChatSource {
        chat: "ahp-chat:/main".into(),
        turn_id: "turn-active".into(),
        selection: Some(SideChatSelection {
            text: "const value = compute()".into(),
            response_part_id: Some("part-7".into()),
        }),
        ..Default::default()
    };
    for raw in [
        serde_json::to_value(&branch).expect("marshal sideChat branch"),
        serde_json::to_value(ChatSource::SideChat(branch)).expect("marshal sideChat union"),
    ] {
        assert_eq!(raw.get("kind"), Some(&Value::String("sideChat".into())), "in {raw}");
        let selection = raw.get("selection").expect("sideChat selection missing");
        assert_eq!(selection.get("text"), Some(&Value::String("const value = compute()".into())));
        assert_eq!(selection.get("responsePartId"), Some(&Value::String("part-7".into())));
    }
}

// ─── roundtrip_fixture_test.go ───────────────────────────────────────────────

/// The decoded shape of one corpus JSON file
/// (Go `roundTripFixture`).
#[derive(Deserialize)]
struct RoundTripFixture {
    /// Parsed for completeness; like the Go harness, messages key on the
    /// fixture *file* name, so this field is never read.
    #[allow(dead_code)]
    #[serde(default)]
    name: String,
    #[serde(default, rename = "type")]
    wire_type: String,
    input: Value,
    #[serde(default, rename = "acceptableOutputs")]
    acceptable_outputs: Vec<Value>,
    /// Group B: runtime decoders drop unknown keys and assert the dropped
    /// form; Go (and this port) always asserts `acceptable_outputs[0]`.
    #[serde(default)]
    #[allow(dead_code)]
    group: String,
    #[serde(default)]
    not_applicable: Vec<String>,
}

/// Go `TestRoundTripCorpus`: the cross-language wire round-trip parity
/// gate. Decodes each fixture's `input` as the real generated type named
/// by `type`, re-encodes it, and asserts structural equality with the
/// single canonical `acceptableOutputs[0]` (key-order independent, value-
/// and key-presence sensitive; integral floats normalize to ints like Go's
/// `normalizeNumbers`). Failures aggregate so one run reports every
/// divergence.
#[test]
fn round_trip_corpus() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/ahphost/types-round-trips");
    let entries = std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    let mut fixture_files: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".json"))
        .collect();
    fixture_files.sort();

    // Loaded-something guard: the checkout must actually include the corpus.
    assert!(!fixture_files.is_empty(), "no round-trip fixtures found in {}", dir.display());

    let mut failures: Vec<String> = Vec::new();
    let mut ran_real = 0usize;
    for name in &fixture_files {
        let raw = std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"));
        let fx: RoundTripFixture =
            serde_json::from_slice(&raw).unwrap_or_else(|e| panic!("{name}: parse fixture: {e}"));

        // Honor notApplicable (legacy field): skip clients listed there.
        if fx.not_applicable.iter().any(|skip| skip == "go") {
            continue;
        }
        assert!(!fx.wire_type.is_empty(), "{name}: missing `type`");
        assert!(!fx.acceptable_outputs.is_empty(), "{name}: fixture made no assertions");
        // Enforce single canonical form.
        assert_eq!(
            fx.acceptable_outputs.len(),
            1,
            "{name}: acceptableOutputs must have exactly 1 entry; got {}",
            fx.acceptable_outputs.len()
        );

        ran_real += 1;
        let mut reencoded = match decode_and_reencode(&fx.wire_type, &fx.input) {
            Ok(v) => v,
            Err(e) => {
                failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        let mut expected = fx.acceptable_outputs[0].clone();
        normalize_integral_numbers(&mut reencoded);
        normalize_integral_numbers(&mut expected);
        if reencoded != expected {
            failures.push(format!(
                "{name}: re-encoded output does not match the canonical acceptableOutput.\n  got:      {reencoded}\n  expected: {expected}"
            ));
        }
    }
    assert!(ran_real > 0, "no fixtures asserted for real");
    assert!(
        failures.is_empty(),
        "{} of {} fixtures diverged:\n{}",
        failures.len(),
        fixture_files.len(),
        failures.join("\n")
    );
}

/// Go `decodeAndReencode`: decodes the input into the real generated type
/// named by `type` and re-encodes it. Adding a wire type to the corpus is
/// a deliberate edit here — the corpus never decodes arbitrary types
/// reflectively.
fn decode_and_reencode(typ: &str, input: &Value) -> Result<Value, String> {
    fn rt<T: serde::de::DeserializeOwned + serde::Serialize>(typ: &str, input: &Value) -> Result<Value, String> {
        let typed: T = serde_json::from_value(input.clone()).map_err(|e| format!("decode {typ}: {e}"))?;
        serde_json::to_value(typed).map_err(|e| format!("re-encode {typ}: {e}"))
    }
    match typ {
        "ActionEnvelope" => rt::<ActionEnvelope>(typ, input),
        "StateAction" => rt::<StateAction>(typ, input),
        "Customization" => rt::<Customization>(typ, input),
        "SessionStatus" => rt::<SessionStatus>(typ, input),
        "StringOrMarkdown" => rt::<StringOrMarkdown>(typ, input),
        "JsonRpcMessage" => rt::<JsonRpcMessage>(typ, input),
        "ChangesetOperationTarget" => rt::<ChangesetOperationTarget>(typ, input),
        "ChatInputQuestion" => rt::<ChatInputQuestion>(typ, input),
        "SessionSummary" => rt::<SessionSummary>(typ, input),
        "SessionAddedParams" => rt::<SessionAddedParams>(typ, input),
        "PartialSessionSummary" => rt::<PartialSessionSummary>(typ, input),
        "Implementation" => rt::<Implementation>(typ, input),
        "InitializeResult" => rt::<InitializeResult>(typ, input),
        "CreateChatParams" => rt::<CreateChatParams>(typ, input),
        "ChatSource" => rt::<ChatSource>(typ, input),
        "Snapshot" => rt::<Snapshot>(typ, input),
        "SubscribeParams" => rt::<SubscribeParams>(typ, input),
        "SubscribeResult" => rt::<SubscribeResult>(typ, input),
        "ReconnectResult" => rt::<ReconnectResult>(typ, input),
        "ChannelFrameParams" => rt::<ChannelFrameParams>(typ, input),
        "ChannelCreditParams" => rt::<ChannelCreditParams>(typ, input),
        "ReconnectParams" => rt::<ReconnectParams>(typ, input),
        "TcpDataParams" => rt::<TcpDataParams>(typ, input),
        "TcpEofParams" => rt::<TcpEofParams>(typ, input),
        "TcpResetParams" => rt::<TcpResetParams>(typ, input),
        "CreateTcpConnectionParams" => rt::<CreateTcpConnectionParams>(typ, input),
        "ResourceReadParams" => rt::<ResourceReadParams>(typ, input),
        "ResourceReadResult" => rt::<ResourceReadResult>(typ, input),
        "AuthenticateParams" => rt::<AuthenticateParams>(typ, input),
        other => Err(format!("round-trip fixture: unknown wire type {other:?}. Add a decode entry to decode_and_reencode.")),
    }
}

/// Go `normalizeNumbers`: integral floats compare equal to ints
/// (serde_json cross-variant `Number` equality is false otherwise).
fn normalize_integral_numbers(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(normalize_integral_numbers),
        Value::Object(map) => map.values_mut().for_each(normalize_integral_numbers),
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 {
                    // Saturating casts + round-trip check: std has no
                    // TryFrom<f64> for ints, and the check rejects values
                    // outside the integer range (kept as f64).
                    if f >= 0.0 {
                        let u = f as u64;
                        if u as f64 == f {
                            *value = Value::Number(u.into());
                        }
                    } else {
                        let i = f as i64;
                        if i as f64 == f {
                            *value = Value::Number(i.into());
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// Go `TestReconnectResultNilVariant`.
///
/// Go marshals the zero-value `ReconnectResult` (nil interface `Value`) —
/// and nil-pointer variants — as `null`. The generated Rust strict union
/// carries the same nil state as its `Null` variant (Default, not
/// constructible from wire input); decoding `null` errors like Go's
/// `missingDiscriminatorError`, and unknown discriminators error too.
#[test]
fn reconnect_result_nil_variant() {
    let nil = ReconnectResult::default();
    let data = serde_json::to_value(&nil).expect("marshal nil reconnect variant");
    assert_eq!(data, Value::Null, "expected null for nil reconnect variant, got {data}");

    let err = serde_json::from_value::<ReconnectResult>(Value::Null)
        .expect_err("null must not decode into the strict ReconnectResult union");
    assert!(err.to_string().contains("discriminator"), "unexpected error: {err}");

    let err = serde_json::from_value::<ReconnectResult>(serde_json::json!({"type": "future"}))
        .expect_err("unknown discriminator must error");
    assert!(err.to_string().contains("unknown type"), "unexpected error: {err}");
}

/// Go `TestProtocolVersionConstants`.
#[test]
fn protocol_version_constants() {
    assert!(!PROTOCOL_VERSION.trim().is_empty(), "ProtocolVersion must be non-empty");
    let supported = supported_protocol_versions();
    assert!(!supported.is_empty(), "SupportedProtocolVersions() must be non-empty");
    assert_eq!(supported, vec!["1.0.0", "0.9.0"], "unexpected released compatibility baselines");
}
