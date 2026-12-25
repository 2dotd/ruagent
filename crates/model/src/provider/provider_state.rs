//! Provider-state helpers now live in `ruagent_core::chat` (Go `pkg/chat/provider_message.go`);
//! re-exported here so provider code keeps its import path.

pub use ruagent_core::chat::{
    active_tool_loop_start, attach_provider_state, has_own_raw_content, replayable_provider_state,
    visible_content_hash,
};
