//! Port of `clipboard_test.go`.

use crate::components::markdown;
use crate::types;

use super::super::clipboard::{clean_selected_lines, is_ui_affordance_line};
use super::super::Model;
use super::new_model;

fn new_selection_model(lines: Vec<&str>) -> Model {
    let mut m = new_model(80, 24);
    m.rendered_lines = lines.into_iter().map(String::from).collect();
    m.total_height = m.rendered_lines.len();
    m.render_dirty = false;
    m
}

fn select_range(
    m: &mut Model,
    start_line: usize,
    start_col: usize,
    end_line: usize,
    end_col: usize,
) {
    m.selection.active = true;
    m.selection.start_line = start_line;
    m.selection.start_col = start_col;
    m.selection.end_line = end_line;
    m.selection.end_col = end_col;
}

#[test]
fn extract_selected_text_strips_padding_and_affordances() {
    let copy_line = format!(
        "                                       {}",
        types::MESSAGE_COPY_LABEL
    );
    let code_copy_line = format!(
        "                          {}",
        markdown::CODE_BLOCK_COPY_ICON
    );
    let mut m = new_selection_model(vec![
        &copy_line,
        "  Here is the code:                    ",
        "",
        &code_copy_line,
        "    func main() {                      ",
        "        fmt.Println()                  ",
        "    }                                  ",
        "",
    ]);
    select_range(&mut m, 0, 0, 7, 79);

    let got = m.extract_selected_text();
    let want = "Here is the code:\n\n  func main() {\n      fmt.Println()\n  }";
    assert_eq!(got, want);
}

#[test]
fn extract_selected_text_preserves_relative_indentation() {
    let mut m = new_selection_model(vec![
        "  Some intro text                      ",
        "    if ok {                            ",
        "        return nil                     ",
        "    }                                  ",
    ]);
    select_range(&mut m, 1, 0, 3, 79);

    let got = m.extract_selected_text();
    let want = "if ok {\n    return nil\n}";
    assert_eq!(got, want);
}

#[test]
fn extract_selected_text_single_line() {
    let mut m = new_selection_model(vec!["  hello world                          "]);
    select_range(&mut m, 0, 1, 0, 79);

    assert_eq!(m.extract_selected_text(), "hello world");
}

#[test]
fn extract_selected_text_past_end_of_line_keeps_last_char() {
    let mut m = new_selection_model(vec!["hello world"]);
    select_range(&mut m, 0, 0, 0, 42);

    assert_eq!(m.extract_selected_text(), "hello world");
}

#[test]
fn extract_selected_text_drops_user_edit_affordance() {
    let edit_line = format!(
        "┃                             {}",
        types::USER_MESSAGE_EDIT_LABEL
    );
    let mut m = new_selection_model(vec![&edit_line, "┃ do the thing                 "]);
    select_range(&mut m, 0, 0, 1, 79);

    assert_eq!(m.extract_selected_text(), "do the thing");
}

#[test]
fn extract_selected_text_on_affordance_only_selection_is_empty() {
    let copy_line = format!(
        "                                       {}",
        types::MESSAGE_COPY_LABEL
    );
    let mut m = new_selection_model(vec![&copy_line]);
    select_range(&mut m, 0, 0, 0, 79);

    assert!(m.extract_selected_text().is_empty());
    assert!(m.copy_selection_to_clipboard().is_none());
}

#[test]
fn extract_selected_text_keeps_interior_blank_lines() {
    let mut m = new_selection_model(vec![
        "  first paragraph                      ",
        "",
        "  second paragraph                     ",
    ]);
    select_range(&mut m, 0, 0, 2, 79);

    assert_eq!(
        m.extract_selected_text(),
        "first paragraph\n\nsecond paragraph"
    );
}

#[test]
fn test_is_ui_affordance_line() {
    let edit_copy = format!(
        "{}{}{}",
        types::USER_MESSAGE_EDIT_LABEL,
        types::MESSAGE_ACTION_SEPARATOR,
        types::MESSAGE_COPY_LABEL
    );
    let cases = [
        (types::MESSAGE_COPY_LABEL, true),
        (markdown::CODE_BLOCK_COPY_ICON, true),
        (types::USER_MESSAGE_EDIT_LABEL, true),
        (edit_copy.as_str(), true),
        (types::ERROR_RETRY_LABEL, true),
        ("[-] collapse", true),
        ("[+] expand 12 more lines", true),
        ("", false),
        ("copy", false),
        ("[+] expand stuff", false),
        ("regular content line", false),
    ];
    for (line, want) in cases {
        assert_eq!(is_ui_affordance_line(line), want, "line {line:?}");
    }
}

#[test]
fn test_clean_selected_lines() {
    let cases: &[(&str, &[&str], &str)] = &[
        ("empty input", &[], ""),
        ("only blank lines", &["", "", ""], ""),
        ("boundary blanks dropped", &["", "text", ""], "text"),
        (
            "common indent removed",
            &["  a", "    b", "  c"],
            "a\n  b\nc",
        ),
        (
            "blank lines ignored for indent",
            &["  a", "", "  b"],
            "a\n\nb",
        ),
        ("no indent left untouched", &["a", "  b"], "a\n  b"),
    ];
    for (name, lines, want) in cases {
        let owned: Vec<String> = lines.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(clean_selected_lines(&owned), *want, "{name}");
    }
}

#[test]
fn extract_selected_text_grapheme_columns() {
    let cases = [
        ("empty wide selection", "界 next", 1, 1, ""),
        ("wide first cell", "界 next", 0, 1, "界"),
        ("wide second cell", "界 next", 1, 2, "界"),
        ("emoji", "👩\u{200d}💻 next", 0, 2, "👩\u{200d}💻"),
        ("after emoji", "👩\u{200d}💻 next", 3, 7, "next"),
        ("variation selector", "☀️ next", 0, 2, "☀️"),
        ("combining mark", "cafe\u{0301} next", 0, 4, "cafe\u{0301}"),
        ("after combining mark", "cafe\u{0301} next", 5, 9, "next"),
        ("border after emoji", "│👩\u{200d}💻│next│", 4, 8, "next"),
    ];
    for (name, line, start, end, want) in cases {
        let mut m = new_selection_model(vec![line]);
        select_range(&mut m, 0, start, 0, end);
        assert_eq!(m.extract_selected_text(), want, "{name}");
    }
}
