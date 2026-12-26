//! Port of `pkg/tui/components/tool/readmultiplefiles`: pending/running
//! renders the (home-shortened) path list; completed/error renders one
//! "✓ Read <path>  N lines" line per file from the result metadata.

use std::sync::{Arc, Mutex};

use ruagent_support::path::shorten_home;
use ruagent_tools::builtin::filesystem::types::{ReadMultipleFilesArgs, ReadMultipleFilesMeta};
use ruagent_tools::result_meta::decode_result_meta;

use crate::animation::Runtime;
use crate::components::spinner::Spinner;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::styles;
use crate::types::{Message, ToolStatus};

/// Go's `readmultiplefiles.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let extract_paths = toolcommon::stable_extractor(extract_args);
    let render: toolcommon::Renderer = Arc::new(
        move |msg, s, session_state, width, _height| {
            render(msg, s, session_state, width, &extract_paths)
        },
    );
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}

/// Go's `readmultiplefiles.render`.
fn render(
    msg: &Message,
    s: &mut Spinner,
    session_state: &dyn SessionStateReader,
    width: isize,
    extract_paths: &dyn Fn(&str) -> String,
) -> String {
    // For pending/running state, show files being read.
    if msg.tool_status == ToolStatus::Pending || msg.tool_status == ToolStatus::Running {
        let paths = extract_paths(&msg.tool_call.function.arguments);
        return toolcommon::render_tool(
            msg,
            s,
            &paths,
            "",
            width,
            session_state.hide_tool_results(),
        );
    }

    // For completed/error state, render each file line.
    let meta = msg.tool_result.as_ref().and_then(|tool_result| {
        decode_result_meta::<ReadMultipleFilesMeta>(tool_result.meta.as_ref())
    });

    // Each file on its own line with checkmark.
    let mut content = String::new();
    for summary in format_summary_lines(meta.as_ref()) {
        if !content.is_empty() {
            content.push('\n');
        }

        // Icon / Tool name / File path.
        let st = styles::current();
        let mut name_style = st.tool_name.clone();
        let mut icon = toolcommon::icon(msg, s);
        if summary.is_error {
            name_style = st.tool_name_error.clone();
            icon = toolcommon::icon(
                &Message {
                    tool_status: ToolStatus::Error,
                    ..Default::default()
                },
                s,
            );
        }
        let mut read_call = format!("{icon}{}", name_style.render("Read"));
        if !summary.path.is_empty() {
            read_call.push(' ');
            read_call.push_str(&summary.path);
        }

        // Output aligned to the right using lipgloss.
        let output_style = if summary.is_error {
            st.tool_error_message_style.clone()
        } else {
            st.tool_message_style.clone()
        };
        let remaining_width = std::cmp::max(
            width - crate::lipgloss::width(&read_call) as isize - 1,
            1,
        );
        let mut rendered_output = output_style.render(&summary.output);
        if crate::lipgloss::width(&rendered_output) > remaining_width.max(0) as usize {
            // Truncate output to fit.
            rendered_output = output_style.render(&toolcommon::truncate_text(
                &summary.output,
                remaining_width,
            ));
        }

        content.push_str(&read_call);
        content.push(' ');
        content.push_str(&rendered_output);
    }

    styles::render_composite(
        &styles::current()
            .tool_message_style
            .clone()
            .width(width.max(0) as usize),
        &content,
    )
}

/// Go's `readmultiplefiles.fileSummary`.
struct FileSummary {
    path: String,
    output: String,
    is_error: bool,
}

/// Go's `readmultiplefiles.formatSummaryLines`: creates a summary for
/// each file from metadata.
fn format_summary_lines(meta: Option<&ReadMultipleFilesMeta>) -> Vec<FileSummary> {
    let Some(meta) = meta.filter(|meta| !meta.files.is_empty()) else {
        return Vec::new();
    };

    let mut summaries = Vec::new();
    for file in &meta.files {
        let path = shorten_home(&file.path);
        let output = if !file.error.is_empty() {
            format!(" {}", file.error)
        } else {
            format!(" {} lines", file.line_count)
        };

        summaries.push(FileSummary {
            path,
            output,
            is_error: !file.error.is_empty(),
        });
    }

    summaries
}

/// Go's `readmultiplefiles.extractArgs`.
pub(super) fn extract_args(args: &str) -> String {
    let Ok(parsed) = toolcommon::parse_args::<ReadMultipleFilesArgs>(args) else {
        return String::new();
    };
    format_files_list(&parsed.paths)
}

/// Go's `readmultiplefiles.formatFilesList`: formats a list of file
/// paths for display.
pub(super) fn format_files_list(file_paths: &[String]) -> String {
    if file_paths.is_empty() {
        return String::new();
    }

    let shortened: Vec<String> = file_paths.iter().map(|p| shorten_home(p)).collect();

    if shortened.len() == 1 {
        return shortened[0].clone();
    }

    shortened.join(", ")
}
