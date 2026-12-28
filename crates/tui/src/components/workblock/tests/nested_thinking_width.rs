use super::*;
use crate::components::reasoningblock::ReasoningBlock;
use crate::components::tool::{defaults, shell};
use crate::service::{SessionStateReader, StaticSessionState};

#[test]
fn test_expanded_thinking_shell_matches_work_side_margins() {
    let _guard = styles::test_lock();
    let ar = Runtime::new();
    let direct: ChildView = Arc::new(Mutex::new(shell::new(
        Arc::clone(&ar),
        Arc::new(Mutex::new(expanded_shell_message("direct"))),
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    )));

    // Production transcripts build reasoning blocks with the default tool registry;
    // without it a nested shell falls back to the generic tool view.
    let mut thinking = ReasoningBlock::new(
        Arc::clone(&ar),
        "thinking",
        "root",
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    )
    .with_tool_renderers(Arc::new(defaults::new_registry()));
    let _ = thinking.add_tool_call(expanded_shell_message("nested"));
    let thinking = ChildHandle::new(thinking);

    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.set_size(60, 20);
    let items = vec![
        Item {
            source_index: 1,
            view: direct,
        },
        thinking.item(2),
    ];
    model.set_items(items);
    model.set_expanded_immediately(true);

    let view = model.view();
    let headers = shell_header_rows(&view);
    assert_eq!(
        2,
        headers.len(),
        "direct and nested shell headers are both visible: {:?}",
        ansi::strip(&view)
    );
    let plain = ansi::strip(&view);
    let plain_lines: Vec<&str> = plain.split('\n').collect();
    let left = |line: &str| line.len() - line.trim_start_matches(' ').len();

    // Painted bounds: every Work row spans the full composite width, and the
    // two margin cells on each side stay blank so no card paints outside the body.
    for row in plain_lines.iter().skip(headers[0]) {
        let row = *row;
        if row.is_empty() {
            continue; // blank spacer between children paints nothing
        }
        assert_eq!(
            60,
            ansi::string_width(row),
            "Work row keeps its full width: {row:?}"
        );
        assert_eq!(
            "  ",
            ansi::cut(row, 0, 2).as_str(),
            "left Work margin stays blank: {row:?}"
        );
        assert_eq!(
            "  ",
            ansi::cut(row, 58, 60).as_str(),
            "right Work margin stays blank: {row:?}"
        );
    }

    let direct0 = plain_lines[headers[0]];
    let nested = plain_lines[headers[1]];
    assert_eq!(
        left(direct0),
        left(nested),
        "nested shell starts at the same Work inset as a direct card"
    );
    assert!(
        left(nested) >= 2,
        "the nested shell header starts inside the two-column Work margin"
    );
    model.stop_animation();
    thinking.lock().stop_animation();
    ar.stop();
}
