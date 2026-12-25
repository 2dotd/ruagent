//! Port of `pkg/model/provider/bedrock/native_blocks.go`: native Converse
//! content blocks kept exactly as streamed so signed and redacted reasoning
//! can be replayed verbatim.

use std::collections::BTreeMap;

use ruagent_core::chat::{self, Message, ProviderState, PROVIDER_STATE_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::types::ContentBlock;
use super::PROVIDER_STATE_NAME;

/// Go `nativeBlock`: one Converse content block, kept exactly as streamed.
/// Field order and `omitempty` rules mirror the Go struct so the recorded
/// JSON matches `encoding/json` output.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NativeBlock {
    #[serde(rename = "type")]
    pub rtype: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
    /// Go `Data []byte` → base64 string in JSON.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "serde_base64_bytes"
    )]
    pub data: Vec<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Go `Input json.RawMessage`; the recorder stores validated JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
}

mod serde_base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    use super::super::types;

    pub fn serialize<S: Serializer>(v: &Vec<u8>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        types::decode(&s).ok_or_else(|| serde::de::Error::custom("invalid base64"))
    }
}

/// One block under accumulation: streamed text, raw tool-input bytes and the
/// stopped flag live outside the JSON-facing struct.
#[derive(Debug, Default)]
struct RecordedBlock {
    block: NativeBlock,
    text: String,
    input: Vec<u8>,
    stopped: bool,
}

/// Go `blockRecorder`: accumulates content blocks by ContentBlockIndex.
/// Reasoning blocks may start with a delta, so any event creates its block.
/// `BTreeMap` iterates in index order like Go's `slices.Sorted(maps.Keys(..))`.
#[derive(Debug, Default)]
pub struct BlockRecorder {
    model: String,
    blocks: BTreeMap<i64, RecordedBlock>,
}

impl BlockRecorder {
    pub fn new(model: &str) -> Self {
        Self {
            model: model.to_owned(),
            blocks: BTreeMap::new(),
        }
    }

    fn get(&mut self, idx: i64, typ: &str) -> &mut RecordedBlock {
        self.blocks.entry(idx).or_insert_with(|| RecordedBlock {
            block: NativeBlock {
                rtype: typ.to_owned(),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    /// Go `blockRecorder.start` (tool_use blocks only).
    pub fn start(&mut self, idx: i64, tool_id: &str, tool_name: &str) {
        let b = self.get(idx, "tool_use");
        b.block.id = tool_id.to_owned();
        b.block.name = tool_name.to_owned();
    }

    /// Go `blockRecorder.delta`; `delta` is the parsed
    /// `ContentBlockDeltaEvent.delta` JSON value.
    pub fn delta(&mut self, idx: i64, delta: &Value) {
        if let Some(text) = delta.get("text").and_then(Value::as_str) {
            let b = self.get(idx, "text");
            b.text.push_str(text);
            return;
        }
        if let Some(input) = delta
            .get("toolUse")
            .and_then(|t| t.get("input"))
            .and_then(Value::as_str)
        {
            let b = self.get(idx, "tool_use");
            b.input.extend_from_slice(input.as_bytes());
            return;
        }
        if let Some(rc) = delta.get("reasoningContent") {
            if let Some(text) = rc.get("text").and_then(Value::as_str) {
                let b = self.get(idx, "reasoning");
                b.text.push_str(text);
            } else if let Some(sig) = rc.get("signature").and_then(Value::as_str) {
                let b = self.get(idx, "reasoning");
                b.block.signature.push_str(sig);
            } else if let Some(redacted) = rc.get("redactedContent").and_then(Value::as_str) {
                if let Some(bytes) = super::types::decode(redacted) {
                    let b = self.get(idx, "redacted_reasoning");
                    b.block.data.extend_from_slice(&bytes);
                }
            }
        }
    }

    /// Go `blockRecorder.stop`.
    pub fn stop(&mut self, idx: i64) {
        if let Some(b) = self.blocks.get_mut(&idx) {
            b.stopped = true;
        }
    }

    /// Go `blockRecorder.state`: the recorded blocks in index order, or
    /// `None` when nothing was recorded or a block is incomplete — partial
    /// state is never replayed.
    pub fn state(&self) -> Option<ProviderState> {
        if self.blocks.is_empty() {
            return None;
        }
        let mut blocks = Vec::with_capacity(self.blocks.len());
        for b in self.blocks.values() {
            if !b.stopped {
                return None;
            }
            let mut block = b.block.clone();
            block.text = b.text.clone();
            if block.rtype == "tool_use" {
                let input = if b.input.is_empty() {
                    b"{}".to_vec()
                } else {
                    b.input.clone()
                };
                // Go: json.Valid(input) — invalid accumulated JSON is not replayed.
                let input: Value = serde_json::from_slice(&input).ok()?;
                block.input = Some(input);
            }
            blocks.push(block);
        }
        Some(ProviderState {
            provider: PROVIDER_STATE_NAME.to_owned(),
            version: PROVIDER_STATE_VERSION,
            model: self.model.clone(),
            content: Value::Array(
                blocks
                    .into_iter()
                    .map(serde_json::to_value)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?,
            ),
            ..Default::default()
        })
    }
}

/// Go `replayNativeBlocks`: rebuilds the recorded Converse blocks when the
/// message still matches them. `None` means no replayable state, so the
/// caller falls back to the flattened fields.
pub fn replay_native_blocks(msg: &Message) -> Option<Vec<ContentBlock>> {
    let state = chat::replayable_provider_state(msg, PROVIDER_STATE_NAME)?;
    let blocks = parse_blocks(&state.content)?;
    if !native_blocks_describe(msg, &blocks) {
        return None;
    }
    let (out, ok) = to_content_blocks(&blocks);
    ok.then_some(out)
}

/// Go `recoveredNativeBlocks`: rebuilds msg's own recorded blocks in their
/// original order, taking text, tool names and arguments from msg. Runtime
/// transforms (sanitized tool names, redacted arguments) change only those,
/// so the signed and redacted reasoning stays valid.
///
/// `keep_reasoning` replays the recorded reasoning even when the flattened
/// copy was rewritten (e.g. by redact_secrets): the API requires it in the
/// active tool loop, and it goes back only to the provider that produced it.
pub fn recovered_native_blocks(msg: &Message, keep_reasoning: bool) -> Option<Vec<ContentBlock>> {
    let state = msg.provider_state.as_ref()?;
    if !chat::has_own_raw_content(msg, PROVIDER_STATE_NAME)
        || state.version > PROVIDER_STATE_VERSION
    {
        return None;
    }
    let mut blocks = parse_blocks(&state.content)?;
    let mut reasoning = String::new();
    let mut text: Vec<usize> = Vec::new();
    let mut call = 0;
    for (i, b) in blocks.iter_mut().enumerate() {
        match b.rtype.as_str() {
            "reasoning" => reasoning.push_str(&b.text),
            "text" => text.push(i),
            "tool_use" => {
                let tc = msg.tool_calls.get(call)?;
                if b.id != tc.id {
                    return None;
                }
                let mut args = tc.function.arguments.clone();
                if args.is_empty() {
                    args = "{}".to_owned();
                }
                let input: Value = serde_json::from_str(&args).ok()?;
                b.name = tc.function.name.clone();
                b.input = Some(input);
                call += 1;
            }
            _ => {}
        }
    }
    if call != msg.tool_calls.len() || (!keep_reasoning && reasoning != msg.reasoning_content) {
        return None;
    }
    // The visible text may have been rewritten as a whole: keep it in the
    // first text block, or before the first tool call when the turn had none.
    let mut patched: Vec<NativeBlock> = Vec::with_capacity(blocks.len() + 1);
    let mut inserted = msg.content.is_empty();
    for (i, b) in blocks.drain(..).enumerate() {
        if b.rtype == "text" {
            if !text.is_empty() && text[0] == i && !msg.content.is_empty() {
                let mut b = b;
                b.text = msg.content.clone();
                patched.push(b);
                inserted = true;
            }
            continue;
        }
        if !inserted && b.rtype == "tool_use" {
            patched.push(NativeBlock {
                rtype: "text".into(),
                text: msg.content.clone(),
                ..Default::default()
            });
            inserted = true;
        }
        patched.push(b);
    }
    if !inserted {
        patched.push(NativeBlock {
            rtype: "text".into(),
            text: msg.content.clone(),
            ..Default::default()
        });
    }
    let (out, ok) = to_content_blocks(&patched);
    (ok && !out.is_empty()).then_some(out)
}

/// Go `recordedReasoning`: whether msg's own recorded blocks hold signed or
/// redacted reasoning, regardless of the editable flattened fields. A state
/// from a newer format cannot be read and is assumed to.
///
/// Go reads the zero-value `ProviderState` when unset: unmarshal of nil
/// content fails and the answer is `true`. Production call sites only reach
/// this behind `HasOwnRawContent`, so the value is unobservable there.
pub fn recorded_reasoning(msg: &Message) -> bool {
    let Some(state) = msg.provider_state.as_ref() else {
        return true;
    };
    if state.version > PROVIDER_STATE_VERSION {
        return true;
    }
    let Some(blocks) = parse_blocks(&state.content) else {
        return true;
    };
    blocks.iter().any(|b| {
        (b.rtype == "reasoning" && !b.signature.is_empty()) || b.rtype == "redacted_reasoning"
    })
}

/// Go `toContentBlocks`: converts recorded blocks to request blocks.
/// Unsigned reasoning (cut off by max_tokens, or another vendor's) cannot be
/// verified by the API and is skipped. `false` for an unknown or malformed
/// block.
fn to_content_blocks(blocks: &[NativeBlock]) -> (Vec<ContentBlock>, bool) {
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks {
        match b.rtype.as_str() {
            "reasoning" => {
                if b.signature.is_empty() {
                    continue;
                }
                out.push(ContentBlock::ReasoningText {
                    text: b.text.clone(),
                    signature: b.signature.clone(),
                });
            }
            "redacted_reasoning" => out.push(ContentBlock::RedactedContent(b.data.clone())),
            "text" => out.push(ContentBlock::Text(b.text.clone())),
            "tool_use" => match b.input.as_ref() {
                // Go unmarshals into map[string]any: a JSON null leaves the
                // map nil and is replaced by an empty object.
                Some(input) if input.is_null() => out.push(ContentBlock::ToolUse {
                    id: b.id.clone(),
                    name: b.name.clone(),
                    input: Value::Object(Map::new()),
                }),
                Some(input) => out.push(ContentBlock::ToolUse {
                    id: b.id.clone(),
                    name: b.name.clone(),
                    input: input.clone(),
                }),
                None => return (Vec::new(), false),
            },
            _ => return (Vec::new(), false),
        }
    }
    (out, true)
}

/// Go `nativeBlocksDescribe`: whether the blocks still match the message as
/// the runtime accumulated it — concatenated text and reasoning, and the same
/// tool calls in order with JSON-equal arguments.
fn native_blocks_describe(msg: &Message, blocks: &[NativeBlock]) -> bool {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tool_uses: Vec<&NativeBlock> = Vec::new();
    for b in blocks {
        match b.rtype.as_str() {
            "text" => text.push_str(&b.text),
            "reasoning" => reasoning.push_str(&b.text),
            "tool_use" => tool_uses.push(b),
            _ => {}
        }
    }
    if text != msg.content
        || reasoning != msg.reasoning_content
        || tool_uses.len() != msg.tool_calls.len()
    {
        return false;
    }
    for (i, tc) in msg.tool_calls.iter().enumerate() {
        let tu = tool_uses[i];
        if tc.id != tu.id
            || tc.function.name != tu.name
            || !same_json(&tc.function.arguments, tu.input.as_ref())
        {
            return false;
        }
    }
    true
}

/// Go `sameJSON`: JSON-equality of tool arguments (empty means `{}`).
fn same_json(arguments: &str, input: Option<&Value>) -> bool {
    let args = if arguments.is_empty() {
        "{}"
    } else {
        arguments
    };
    match serde_json::from_str::<Value>(args) {
        Ok(a) => input.is_some_and(|b| a == *b),
        Err(_) => false,
    }
}

/// Go `checkReplayableThinking`: refuses a thinking request whose active tool
/// loop holds an assistant turn that no longer maps onto its recorded blocks:
/// the API requires that turn's signed thinking, which can no longer be
/// replayed.
pub fn check_replayable_thinking(
    model: &str,
    thinks: bool,
    messages: &[Message],
) -> ruagent_core::Result<()> {
    if !thinks {
        return Ok(());
    }
    for msg in messages.iter().skip(chat::active_tool_loop_start(messages)) {
        if msg.role != chat::MessageRole::Assistant
            || !chat::has_own_raw_content(msg, PROVIDER_STATE_NAME)
            || !recorded_reasoning(msg)
        {
            continue;
        }
        if replay_native_blocks(msg).is_some() {
            continue;
        }
        if recovered_native_blocks(msg, true).is_none() {
            return Err(ruagent_core::Error::Provider(format!(
                "{model}: an assistant turn in the current tool loop changed after it was recorded and its thinking cannot be replayed; start a new user turn to continue"
            )));
        }
    }
    Ok(())
}

fn parse_blocks(content: &Value) -> Option<Vec<NativeBlock>> {
    serde_json::from_value::<Vec<NativeBlock>>(content.clone()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::chat::MessageRole;
    use ruagent_core::tools::ToolCall;
    use ruagent_platform::modelsdev::Id;
    use serde_json::json;

    use super::super::convert::{convert_assistant_content, convert_messages};

    /// Go `sealedMessage`: builds the message the runtime accumulates from
    /// these blocks (concatenated text and reasoning, last signature) and
    /// seals the raw state.
    fn sealed_message(blocks: Vec<NativeBlock>) -> Message {
        let mut msg = Message::assistant("");
        for b in &blocks {
            match b.rtype.as_str() {
                "text" => msg.content.push_str(&b.text),
                "reasoning" => {
                    msg.reasoning_content.push_str(&b.text);
                    msg.thinking_signature = b.signature.clone();
                }
                "tool_use" => msg.tool_calls.push(ToolCall::function(
                    &b.id,
                    &b.name,
                    b.input.as_ref().map(Value::to_string).unwrap_or_default(),
                )),
                _ => {}
            }
        }
        let content = serde_json::to_value(&blocks).unwrap();
        chat::attach_provider_state(
            &mut msg,
            Some(ProviderState {
                provider: PROVIDER_STATE_NAME.to_owned(),
                content,
                ..Default::default()
            }),
        );
        msg
    }

    fn reasoning(text: &str, signature: &str) -> NativeBlock {
        NativeBlock {
            rtype: "reasoning".into(),
            text: text.into(),
            signature: signature.into(),
            ..Default::default()
        }
    }

    fn text_block(text: &str) -> NativeBlock {
        NativeBlock {
            rtype: "text".into(),
            text: text.into(),
            ..Default::default()
        }
    }

    fn tool_use(id: &str, name: &str, input: Value) -> NativeBlock {
        NativeBlock {
            rtype: "tool_use".into(),
            id: id.into(),
            name: name.into(),
            input: Some(input),
            ..Default::default()
        }
    }

    fn redacted(data: Vec<u8>) -> NativeBlock {
        NativeBlock {
            rtype: "redacted_reasoning".into(),
            data,
            ..Default::default()
        }
    }

    fn interleaved() -> Vec<NativeBlock> {
        vec![
            reasoning("a", "s1"),
            text_block("hi"),
            tool_use("t1", "f", json!({"x": 1})),
            reasoning("", "s2"),
        ]
    }

    fn reasoning_of(block: &ContentBlock) -> (&String, &String) {
        match block {
            ContentBlock::ReasoningText { text, signature } => (text, signature),
            other => panic!("expected a reasoning block, got {other:?}"),
        }
    }

    // Go TestConvertAssistantContent_ReplaysNativeBlocks.
    #[test]
    fn convert_assistant_content_replays_native_blocks() {
        let msg = sealed_message(interleaved());
        let blocks = convert_assistant_content(&msg, false);

        assert_eq!(blocks.len(), 4);
        let (text, sig) = reasoning_of(&blocks[0]);
        assert_eq!(text, "a");
        assert_eq!(sig, "s1");

        assert_eq!(blocks[1], ContentBlock::Text("hi".into()));

        assert!(
            matches!(
                &blocks[2],
                ContentBlock::ToolUse { id, name, input }
                    if id == "t1" && name == "f" && input == &json!({"x": 1})
            ),
            "got {:?}",
            blocks[2]
        );

        let (text, sig) = reasoning_of(&blocks[3]);
        assert!(text.is_empty());
        assert_eq!(sig, "s2");
    }

    // Go TestConvertAssistantContent_RedactedBytesSurvive: the recorded bytes
    // survive a JSON round trip of the message.
    #[test]
    fn convert_assistant_content_redacted_bytes_survive() {
        let data = vec![0xff, 0x00, 0x80];
        let msg = sealed_message(vec![redacted(data.clone()), text_block("ok")]);

        let raw = serde_json::to_string(&msg).unwrap();
        let reloaded: Message = serde_json::from_str(&raw).unwrap();

        let blocks = convert_assistant_content(&reloaded, false);
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            blocks[0],
            ContentBlock::RedactedContent(data),
            "redacted bytes survive the round trip"
        );
    }

    // Go TestConvertAssistantContent_RecoversWhenTextEdited: the reasoning is
    // unchanged, so the recorded blocks are replayed in their original order
    // with the edited text substituted.
    #[test]
    fn convert_assistant_content_recovers_when_text_edited() {
        let mut msg = sealed_message(interleaved());
        msg.content = "edited".into();

        let blocks = convert_assistant_content(&msg, false);
        assert_eq!(blocks.len(), 4);
        assert!(matches!(&blocks[0], ContentBlock::ReasoningText { .. }));
        assert_eq!(blocks[1], ContentBlock::Text("edited".into()));
        assert!(matches!(&blocks[2], ContentBlock::ToolUse { .. }));
        assert!(matches!(&blocks[3], ContentBlock::ReasoningText { .. }));
    }

    // Go TestConvertAssistantContent_SkipsUnsignedReasoning: unsigned
    // reasoning (thinking cut off by max_tokens, or another vendor's) cannot
    // be verified, so it is never replayed. It still counts toward the
    // message match, as on the Anthropic replay path.
    #[test]
    fn convert_assistant_content_skips_unsigned_reasoning() {
        let msg = sealed_message(vec![
            reasoning("a", "s1"),
            reasoning("cut", ""),
            text_block("hi"),
        ]);
        let blocks = convert_assistant_content(&msg, false);

        assert_eq!(blocks.len(), 2);
        let (_, sig) = reasoning_of(&blocks[0]);
        assert_eq!(sig, "s1");
        assert_eq!(blocks[1], ContentBlock::Text("hi".into()));
    }

    // Go TestBlockRecorder_AccumulatesDeltasWithoutPerDeltaCopies.
    // Deviation: Go's testing.AllocsPerRun allocation budget has no Rust
    // equivalent here; the accumulation behaviour is ported 1:1 and the
    // budget assertion is dropped (recorded in docs/port/model.md).
    #[test]
    fn block_recorder_accumulates_deltas() {
        const N: i64 = 1000;
        let mut r = BlockRecorder::new("m");
        for _ in 0..N {
            r.delta(0, &json!({"reasoningContent": {"text": "y"}}));
            r.delta(1, &json!({"text": "x"}));
        }

        r.delta(0, &json!({"reasoningContent": {"signature": "sig"}}));
        r.stop(0);
        r.stop(1);
        let state = r.state().expect("complete recorder seals state");
        let blocks: Vec<NativeBlock> = serde_json::from_value(state.content).unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            blocks[0],
            NativeBlock {
                rtype: "reasoning".into(),
                text: "y".repeat(N as usize),
                signature: "sig".into(),
                ..Default::default()
            }
        );
        assert_eq!(
            blocks[1],
            NativeBlock {
                rtype: "text".into(),
                text: "x".repeat(N as usize),
                ..Default::default()
            }
        );
    }

    /// Go `editedNativeTurn`: a Bedrock tool-use turn whose recorded blocks
    /// no longer match it (e.g. a hook redacted its reasoning).
    fn edited_native_turn() -> Message {
        let mut msg = sealed_message(vec![reasoning("t", "s"), tool_use("t1", "read", json!({}))]);
        msg.reasoning_content = "[REDACTED]".into();
        msg
    }

    fn user_msg() -> Message {
        Message::user("q")
    }

    fn result_msg(id: &str) -> Message {
        Message::tool_result(id, "ok", false)
    }

    // Go TestUnreplayableNativeBlocks.
    #[test]
    fn unreplayable_native_blocks_edited_turn_omits_thinking() {
        let msg = edited_native_turn();
        for b in convert_assistant_content(&msg, false) {
            assert!(
                !matches!(b, ContentBlock::ReasoningText { .. }),
                "edited turn must not replay thinking: {b:?}"
            );
        }
    }

    #[test]
    fn unreplayable_native_blocks_edited_turn_in_loop_replays_when_thinking() {
        let history = vec![user_msg(), edited_native_turn(), result_msg("t1")];
        check_replayable_thinking("m", true, &history).unwrap();
        let (msgs, _sys) = convert_messages(&history, &Id::default(), None, None, false, true);
        assert_eq!(msgs.len(), 3);
        let (text, sig) = reasoning_of(&msgs[1].content[0]);
        assert_eq!(text, "t");
        assert_eq!(sig, "s");
    }

    #[test]
    fn unreplayable_native_blocks_earlier_edited_turn_is_not_refused() {
        let history = vec![
            user_msg(),
            edited_native_turn(),
            result_msg("t1"),
            user_msg(),
        ];
        check_replayable_thinking("m", true, &history).unwrap();
    }

    #[test]
    fn unreplayable_native_blocks_thinking_off_is_not_refused() {
        let history = vec![user_msg(), edited_native_turn(), result_msg("t1")];
        check_replayable_thinking("m", false, &history).unwrap();
    }

    // Go TestIntactReasoningSurvivesRuntimeTransforms: runtime transforms
    // change a turn's tool calls without touching its thinking: the recorded
    // reasoning is still replayed, and nothing is refused.
    fn runtime_transform_turn(args: &str) -> Message {
        let mut msg = sealed_message(vec![
            reasoning("t", "s"),
            tool_use("t1", r#"read" path="x"#, json!({"token": "abc"})),
        ]);
        msg.tool_calls[0].function.name = "read".into();
        // Re-stamp the state after the name transform, then mutate the
        // arguments — mirroring the Go test's AttachProviderState ordering.
        let state = msg.provider_state.clone();
        chat::attach_provider_state(&mut msg, state);
        msg.tool_calls[0].function.arguments = args.to_owned();
        msg
    }

    #[test]
    fn intact_reasoning_survives_runtime_transforms() {
        for args in [r#"{"token":"abc"}"#, r#"{"token":"[REDACTED]"}"#] {
            let msg = runtime_transform_turn(args);
            let history = vec![user_msg(), msg.clone(), result_msg("t1")];
            check_replayable_thinking("m", true, &history).unwrap();

            let blocks = convert_assistant_content(&msg, false);
            assert_eq!(blocks.len(), 2);
            let (_, sig) = reasoning_of(&blocks[0]);
            assert_eq!(sig, "s");
            assert!(
                matches!(
                    &blocks[1],
                    ContentBlock::ToolUse { name, .. } if name == "read"
                ),
                "the sanitized tool call is sent: {:?}",
                blocks[1]
            );
        }
    }

    // Go TestRecordedReasoningRecovery. `recorded` seals msg with blocks at
    // `version`, then applies the edit.
    fn recorded(
        blocks: Vec<NativeBlock>,
        version: i64,
        msg: Message,
        edit: Option<&dyn Fn(&mut Message)>,
    ) -> Message {
        let content = serde_json::to_value(&blocks).unwrap();
        let mut msg = msg;
        msg.role = MessageRole::Assistant;
        chat::attach_provider_state(
            &mut msg,
            Some(ProviderState {
                provider: PROVIDER_STATE_NAME.to_owned(),
                version,
                content,
                ..Default::default()
            }),
        );
        if let Some(edit) = edit {
            edit(&mut msg);
        }
        msg
    }

    fn sanitize(m: &mut Message) {
        for tc in &mut m.tool_calls {
            tc.function.name = "read".into();
        }
    }

    fn base_turn(reasoning_content: &str, signature: &str, calls: Vec<ToolCall>) -> Message {
        let mut msg = Message::assistant("");
        msg.reasoning_content = reasoning_content.into();
        msg.thinking_signature = signature.into();
        msg.tool_calls = calls;
        msg
    }

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall::function(id, name, "{}")
    }

    #[test]
    fn recorded_reasoning_split_signature_is_recovered() {
        let msg = recorded(
            vec![
                reasoning("t", "s1s2"),
                tool_use("t1", r#"read" x"#, json!({})),
            ],
            1,
            base_turn("t", "s2", vec![call("t1", r#"read" x"#)]),
            Some(&sanitize),
        );
        let history = vec![user_msg(), msg.clone(), result_msg("t1")];
        check_replayable_thinking("m", true, &history).unwrap();
        let blocks = convert_assistant_content(&msg, false);
        let (_, sig) = reasoning_of(&blocks[0]);
        assert_eq!(sig, "s1s2");
    }

    #[test]
    fn recorded_reasoning_interleaved_keeps_its_order() {
        let msg = recorded(
            vec![
                reasoning("a", "s1"),
                tool_use("t1", r#"read" x"#, json!({})),
                reasoning("b", "s2"),
                tool_use("t2", r#"read" y"#, json!({})),
            ],
            1,
            base_turn(
                "ab",
                "s2",
                vec![call("t1", r#"read" x"#), call("t2", r#"read" y"#)],
            ),
            Some(&sanitize),
        );
        let history = vec![user_msg(), msg.clone(), result_msg("t1"), result_msg("t2")];
        check_replayable_thinking("m", true, &history).unwrap();
        let blocks = convert_assistant_content(&msg, false);
        let kinds: Vec<&str> = blocks
            .iter()
            .map(|b| match b {
                ContentBlock::ReasoningText { .. } => "reasoning",
                ContentBlock::ToolUse { .. } => "tool_use",
                other => panic!("unexpected block {other:?}"),
            })
            .collect();
        assert_eq!(kinds, ["reasoning", "tool_use", "reasoning", "tool_use"]);
        assert!(
            matches!(&blocks[1], ContentBlock::ToolUse { name, .. } if name == "read"),
            "got {:?}",
            blocks[1]
        );
    }

    #[test]
    fn recorded_reasoning_redacted_only_is_refused_when_unrecoverable() {
        let msg = recorded(
            vec![redacted(vec![1]), tool_use("t1", "read", json!({}))],
            1,
            base_turn("", "", vec![call("t1", "read")]),
            Some(&|m: &mut Message| {
                m.tool_calls.push(call("t2", "read"));
            }),
        );
        let history = vec![user_msg(), msg, result_msg("t1"), result_msg("t2")];
        let err = check_replayable_thinking("m", true, &history)
            .expect_err("redacted-only reasoning that cannot be recovered is refused");
        assert!(err.to_string().contains("cannot be replayed"), "{err}");
    }

    #[test]
    fn recorded_reasoning_cleared_signature_with_intact_reasoning_is_recovered() {
        let msg = recorded(
            vec![reasoning("t", "s"), tool_use("t1", "read", json!({}))],
            1,
            base_turn("t", "s", vec![call("t1", "read")]),
            Some(&|m: &mut Message| m.thinking_signature = String::new()),
        );
        let history = vec![user_msg(), msg.clone(), result_msg("t1")];
        check_replayable_thinking("m", true, &history).unwrap();
        let blocks = convert_assistant_content(&msg, false);
        let (_, sig) = reasoning_of(&blocks[0]);
        assert_eq!(sig, "s");
    }

    #[test]
    fn recorded_reasoning_newer_state_version_is_refused_in_loop() {
        let msg = recorded(
            vec![reasoning("t", "s"), tool_use("t1", "read", json!({}))],
            PROVIDER_STATE_VERSION + 1,
            base_turn("t", "s", vec![call("t1", "read")]),
            None,
        );
        let history = vec![user_msg(), msg, result_msg("t1")];
        let err = check_replayable_thinking("m", true, &history)
            .expect_err("a newer state version in the active loop is refused");
        assert!(err.to_string().contains("cannot be replayed"), "{err}");
    }
}
