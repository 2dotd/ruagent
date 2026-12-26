//! Port of `pkg/tui/components/tool/listdirectory`: shows the listed
//! path plus a file/directory count summary after completion.

use std::sync::{Arc, Mutex};

use ruagent_support::path::shorten_home;
use ruagent_tools::builtin::filesystem::types::{ListDirectoryArgs, ListDirectoryMeta};
use ruagent_tools::result_meta::decode_result_meta;

use crate::animation::Runtime;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::Message;

/// Go's `listdirectory.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: toolcommon::Renderer = toolcommon::simple_renderer_with_result(
        toolcommon::extract_field::<ListDirectoryArgs, _>(|args: ListDirectoryArgs| {
            shorten_home(&args.path)
        }),
        extract_result,
    );
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `listdirectory.extractResult`.
pub(super) fn extract_result(msg: &Message) -> String {
    let Some(tool_result) = msg.tool_result.as_ref() else {
        return "empty directory".to_string();
    };
    let Some(meta) = decode_result_meta::<ListDirectoryMeta>(tool_result.meta.as_ref()) else {
        return "empty directory".to_string();
    };

    let file_count = meta.files.as_ref().map_or(0, Vec::len);
    let dir_count = meta.dirs.as_ref().map_or(0, Vec::len);
    if file_count + dir_count == 0 {
        return "empty directory".to_string();
    }

    let mut parts: Vec<String> = Vec::new();
    if file_count > 0 {
        parts.push(toolcommon::pluralize(file_count as i64, "file", "files"));
    }
    if dir_count > 0 {
        parts.push(toolcommon::pluralize(
            dir_count as i64,
            "directory",
            "directories",
        ));
    }

    let mut result = parts.join(" and ");
    if meta.truncated {
        result.push_str(" (truncated)");
    }
    result
}
