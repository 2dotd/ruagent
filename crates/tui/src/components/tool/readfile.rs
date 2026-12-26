//! Port of `pkg/tui/components/tool/readfile`: shows the (home-
//! shortened) path plus a line-count or error summary after completion.

use std::sync::{Arc, Mutex};

use ruagent_support::path::shorten_home;
use ruagent_tools::builtin::filesystem::types::{ReadFileArgs, ReadFileMeta};
use ruagent_tools::result_meta::decode_result_meta;

use crate::animation::Runtime;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::Message;

/// Go's `readfile.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: toolcommon::Renderer = toolcommon::simple_renderer_with_result(
        toolcommon::extract_field::<ReadFileArgs, _>(|args: ReadFileArgs| {
            shorten_home(&args.path)
        }),
        extract_result,
    );
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `readfile.extractResult`.
pub(super) fn extract_result(msg: &Message) -> String {
    let Some(tool_result) = msg.tool_result.as_ref() else {
        return String::new();
    };
    let Some(meta) = decode_result_meta::<ReadFileMeta>(tool_result.meta.as_ref()) else {
        return String::new();
    };
    if !meta.error.is_empty() {
        return meta.error;
    }
    format!("{} lines", meta.line_count)
}
