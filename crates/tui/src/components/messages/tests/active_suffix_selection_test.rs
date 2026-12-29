//! Port of `active_suffix_selection_test.go`.

use crate::ansi;
use crate::core::layout::Model as LayoutModel;
use crate::types;

use super::super::common::shared_message;
use super::super::Model;
use super::hover_stream_regression_test::active_hover_stream;

fn active_suffix_selection_fixture() -> Model {
    let mut m = active_hover_stream(120);
    let history = shared_message(types::user("flattened boundary marker"));
    let view = m.create_message_view(&history);
    m.messages.insert(0, history);
    m.views.insert(0, view);
    m.invalidate_all_items();
    let _ = m.view();
    m.scroll_to_bottom_now();
    let seg = m.active_segments.as_ref().expect("active_segments");
    assert!(seg.start > 0);
    assert_eq!(m.rendered_lines.len(), seg.start);
    m
}

fn find_canonical_line(m: &Model, needle: &str, start: usize, end: usize) -> usize {
    for line in start..end {
        if ansi::strip(&m.rendered_line(line as isize)).contains(needle) {
            return line;
        }
    }
    panic!("canonical line containing {needle:?} not found in [{start}, {end})");
}

#[test]
fn active_virtual_suffix_word_and_line_selection() {
    let mut m = active_suffix_selection_fixture();
    let start = m.active_segments.as_ref().unwrap().start;
    let total = m.total_height;
    let line = find_canonical_line(&m, "fmt.Println(\"tail\")", start, total);
    let plain = ansi::strip(&m.rendered_line(line as isize));
    let col = plain.find("Println").expect("Println") + 2;

    assert!(m.select_word_at(line as isize, col));
    assert_eq!(m.extract_selected_text(), "Println");

    assert!(m.select_line_at(line as isize));
    assert!(m.extract_selected_text().contains("fmt.Println(\"tail\")"));
}

#[test]
fn active_virtual_suffix_drag_copy_and_flattened_boundary_range() {
    let mut m = active_suffix_selection_fixture();
    let start = m.active_segments.as_ref().unwrap().start;
    let total = m.total_height;
    let active_line = find_canonical_line(&m, "paragraph", start, total);
    m.selection.active = true;
    m.selection.start_line = active_line;
    m.selection.start_col = 0;
    m.selection.end_line = (active_line + 2).min(total - 1);
    m.selection.end_col = m.width;
    assert!(m.extract_selected_text().contains("paragraph"));

    let mut flattened_line: isize = -1;
    for line in (0..start).rev() {
        if !ansi::strip(&m.rendered_line(line as isize))
            .trim()
            .is_empty()
        {
            flattened_line = line as isize;
            break;
        }
    }
    assert!(flattened_line >= 0);
    m.selection.active = true;
    m.selection.start_line = flattened_line as usize;
    m.selection.start_col = 0;
    m.selection.end_line = active_line;
    m.selection.end_col = m.width;
    let copied = m.extract_selected_text();
    assert!(!copied.is_empty());
    assert!(copied.contains("paragraph"));
}
