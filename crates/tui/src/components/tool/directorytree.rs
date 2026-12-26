//! Port of `pkg/tui/components/tool/directorytree`: shows the traversed
//! path plus a file/dir count summary after completion.

use std::sync::{Arc, Mutex};

use ruagent_support::path::shorten_home;
use ruagent_tools::builtin::filesystem::types::{DirectoryTreeArgs, DirectoryTreeMeta};
use ruagent_tools::result_meta::decode_result_meta;

use crate::animation::Runtime;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::Message;

/// Go's `directorytree.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: toolcommon::Renderer = toolcommon::simple_renderer_with_result(
        toolcommon::extract_field::<DirectoryTreeArgs, _>(|args: DirectoryTreeArgs| {
            shorten_home(&args.path)
        }),
        extract_result,
    );
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `directorytree.extractResult`.
pub(super) fn extract_result(msg: &Message) -> String {
    let Some(tool_result) = msg.tool_result.as_ref() else {
        return String::new();
    };
    let Some(meta) = decode_result_meta::<DirectoryTreeMeta>(tool_result.meta.as_ref()) else {
        return String::new();
    };

    if meta.file_count + meta.dir_count == 0 {
        return "empty".to_string();
    }

    let mut parts: Vec<String> = Vec::new();
    if meta.file_count > 0 {
        parts.push(toolcommon::pluralize(
            meta.file_count as i64,
            "file",
            "files",
        ));
    }
    if meta.dir_count > 0 {
        parts.push(toolcommon::pluralize(meta.dir_count as i64, "dir", "dirs"));
    }

    let mut result = parts.join(", ");
    if meta.truncated {
        result.push_str(" (truncated)");
    }
    result
}
