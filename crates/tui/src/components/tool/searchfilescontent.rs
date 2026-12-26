//! Port of `pkg/tui/components/tool/searchfilescontent`: shows the
//! (home-shortened) search path with the query — marked as regex when
//! `is_regex` — plus a match/file count summary after completion.

use std::sync::{Arc, Mutex};

use ruagent_support::path::shorten_home;
use ruagent_tools::builtin::filesystem::types::{SearchFilesContentArgs, SearchFilesContentMeta};
use ruagent_tools::result_meta::decode_result_meta;

use crate::animation::Runtime;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::Message;

/// Go's `searchfilescontent.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: toolcommon::Renderer = toolcommon::simple_renderer_with_result(
        toolcommon::stable_extractor(extract_args),
        extract_result,
    );
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `searchfilescontent.extractArgs`. Queries longer than 30 runes
/// are truncated to 27 runes plus an ellipsis.
pub(super) fn extract_args(args: &str) -> String {
    let Ok(parsed) = toolcommon::parse_args::<SearchFilesContentArgs>(args) else {
        return String::new();
    };

    let path = shorten_home(&parsed.path);
    let mut query = parsed.query;
    if query.chars().count() > 30 {
        let truncated: String = query.chars().take(27).collect();
        query = format!("{truncated}...");
    }

    if parsed.is_regex {
        format!("{path} (regex: {query})")
    } else {
        format!("{path} ({query})")
    }
}

/// Go's `searchfilescontent.extractResult`.
pub(super) fn extract_result(msg: &Message) -> String {
    let Some(tool_result) = msg.tool_result.as_ref() else {
        return "no matches".to_string();
    };
    let Some(meta) = decode_result_meta::<SearchFilesContentMeta>(tool_result.meta.as_ref())
    else {
        return "no matches".to_string();
    };

    if meta.match_count == 0 {
        return "no matches".to_string();
    }

    format!(
        "{} in {}",
        toolcommon::pluralize(meta.match_count as i64, "match", "matches"),
        toolcommon::pluralize(meta.file_count as i64, "file", "files"),
    )
}
