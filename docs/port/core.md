LOGIC: 55/55 Go funcs = 100% (pkg/chat 46/46 in `crates/core/src/chat*`; pkg/harness 3/3 lives in `crates/runtime/src/runtime/harness`; pkg/promptattach 6/6 lives in `crates/platform/src/promptattach`). N/A: none. pkg/tools root, pkg/tools/lifecycle and pkg/rag/{types,prompts} are counted in tools.md / model.md.

# `ruagent-core` port notes

Crate: `crates/core`. Holds the chat message model (`pkg/chat`) and the minimal tool/provider contracts the rest of the workspace builds on.

## Go → Rust mapping (pkg/chat)

| Go file | Rust |
|---|---|
| `chat.go`, `document.go`, `media.go`, `openai.go` | `chat` (`Message`, `MessagePart`, `Document`, `Usage`, `FinishReason`, stream types) |
| `compaction.go` | `chat::CompactionResult`, `SUMMARY_MESSAGE_PREFIX`; `summary_message_content`, `Message::replayable_compaction` in `chat/tool_result.rs` |
| `tool_result.go` | `chat::build_tool_result_multi_content`, `chat::tool_document_part` |
| `visible_content.go` | `chat::visible_assistant_content` |
| `attach.go` | `chat/attach.rs` |
| `base64_bounded.go` | `chat/base64_bounded.rs` |
| `data_uri.go` | `chat/data_uri.rs` |
| `display_name.go` | `chat/display_name.rs` |
| `image.go`, `image_metadata.go` | `chat/image.rs`, `chat/image_metadata.rs` |
| `provider_message.go` | `chat/provider_message.rs` |

## Deviations

- `CompactionResult.Block` is `Option<serde_json::Value>`; Go's `len(Block) == 0` maps to `None` or JSON `null`.
- `CompactionResult.Clone` is the derived `Clone`.
- `visible_assistant_content` returns a borrowed `&str` slice instead of a new string.
