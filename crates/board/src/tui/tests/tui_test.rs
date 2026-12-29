//! Port of `pkg/board/tui/tui_test.go`.

use std::collections::HashMap;

use ruagent_tui::lipgloss;
use ruagent_tui::tea::MouseButton;

use super::super::*;
use super::*;

#[test]
fn group_cards_falls_back_to_first_column() {
    let columns = vec![column("dev", ""), column("done", "")];
    let cards = vec![
        card("a", "dev"),
        card("b", "removed"), // column dropped from the config
        card("c", "done"),
    ];
    let grouped = group_cards(&columns, cards);
    assert_eq!(
        grouped["dev"].len(),
        2,
        "orphaned card should land in the first column"
    );
    assert_eq!(grouped["done"].len(), 1);
}

#[test]
fn column_window_follows_selection() {
    let mut m = BoardModel {
        width: 50, // fits 2 columns of MIN_COLUMN_WIDTH
        height: 40,
        columns: ["a", "b", "c", "d"]
            .iter()
            .map(|id| column(id, ""))
            .collect(),
        ..Default::default()
    };

    assert_eq!(m.column_window(), (0, 2));

    // Selecting the last column slides the window right…
    m.sel_col = 3;
    assert_eq!(m.column_window().0, 2);

    // …and hit-testing accounts for the offset: x=0 is now column c.
    assert_eq!(m.column_at(0, BOARD_TOP + 1), Some(2));

    // Selecting the first column slides back.
    m.sel_col = 0;
    assert_eq!(m.column_window().0, 0);

    // A wide terminal shows everything.
    m.width = 200;
    assert_eq!(m.column_window(), (0, 4));
}

#[test]
fn card_at_mirrors_layout() {
    let mut m = BoardModel {
        width: 120,
        height: 40,
        columns: vec![column("dev", ""), column("done", "")],
        ..Default::default()
    };
    m.cards
        .insert("dev".into(), vec![card("a", ""), card("b", "")]);
    m.cards.insert("done".into(), vec![card("c", "")]);
    // colWidth = (120-1)/2 = 59; cards start at row BOARD_TOP+3 = 5.

    assert_eq!(m.card_at(5, 5), Some((0, 0))); // first card, first column
    assert_eq!(m.card_at(5, 5 + CARD_HEIGHT), Some((0, 1))); // second card slot
    assert_eq!(m.card_at(65, 5), Some((1, 0))); // first card, second column
    assert_eq!(m.card_at(65, 5 + CARD_HEIGHT), None); // slot exists, column has 1 card
    assert_eq!(m.card_at(5, 4), None); // header/rule rows
    assert_eq!(m.card_at(59, 5), None); // gap between columns
}

#[test]
fn drag_and_drop_moves_card() {
    let mut m = drag_test_model();

    // Pressing a card selects it and arms a drag candidate.
    assert!(m.handle_click(&click(5, 5)).is_none());
    assert_eq!(m.drag_card_id, "a");
    assert!(!m.dragging);

    // Motion while pressed turns the click into a drag targeting the
    // column under the pointer.
    m.handle_motion(&motion(65, 5));
    assert!(m.dragging);
    assert_eq!(m.drag_col, 1);

    // Releasing over the other column moves the card there.
    let cmd = m.handle_release(&release(65, 5));
    assert!(
        !cmd.is_none(),
        "drop on another column should move the card"
    );
    assert!(!m.dragging);
    assert!(m.drag_card_id.is_empty());
    assert!(
        m.last_click_card.is_empty(),
        "a drag must not arm double-click attach"
    );
}

#[test]
fn dragged_card_renders_faded() {
    let mut m = drag_test_model();
    let c = m.cards["dev"][0].clone();

    let idle = m.render_card(&c, 30, true);
    m.drag_card_id = c.id.clone();
    m.dragging = true;
    assert_ne!(
        idle,
        m.render_card(&c, 30, true),
        "the dragged card must be visually distinct"
    );

    // Other cards keep their normal look while a drag is in progress.
    let other = m.cards["dev"][1].clone();
    let during = m.render_card(&other, 30, false);
    m.reset_drag();
    assert_eq!(during, m.render_card(&other, 30, false));
}

fn render_col(m: &mut BoardModel, idx: usize) -> String {
    let (board_height, col_width) = m.board_size();
    let col = m.columns[idx].clone();
    m.render_column(idx as i32, &col, col_width, board_height)
}

fn start_drag(m: &mut BoardModel) {
    let _ = m.handle_click(&click(5, 5));
    m.handle_motion(&motion(65, 5));
}

#[test]
fn drop_target_previews_ghost_card() {
    let mut m = drag_test_model();
    m.cards.get_mut("dev").unwrap()[0].title = "Fix the flaky test".into();

    // Before the drag, the destination column shows only its own card.
    assert!(!render_col(&mut m, 1).contains("Fix the flaky"));

    // Mid-drag, the drop target previews the dragged card at its
    // insertion point: after the column's last card.
    start_drag(&mut m);
    assert!(render_col(&mut m, 1).contains("Fix the flaky"));

    // The source column shows no ghost — a drop there is a no-op.
    assert_eq!(
        render_col(&mut m, 0).matches("Fix the flaky").count(),
        1,
        "the source column must only show the card itself"
    );

    // The ghost vanishes when the pointer leaves the column…
    m.handle_motion(&motion(59, 5));
    assert!(!render_col(&mut m, 1).contains("Fix the flaky"));

    // …and the preview never persists a scroll change on the target.
    assert_eq!(m.scroll["done"], 0);
}

#[test]
fn drop_target_ghost_slides_to_column_tail() {
    // An overfull target column (7 cards, 5 slots at height 40) slides to
    // its tail so the ghost sits at the real insertion point.
    let mut m = drag_test_model();
    m.cards.get_mut("dev").unwrap()[0].title = "Dragged card".into();
    let done = (0..7)
        .map(|i| Card {
            id: format!("d{i}"),
            column: "done".into(),
            title: format!("Done task {i}"),
            ..Default::default()
        })
        .collect();
    m.cards.insert("done".into(), done);

    start_drag(&mut m);
    let target = render_col(&mut m, 1);
    assert!(
        target.contains("Done task 6"),
        "the column tail must be visible"
    );
    assert!(
        target.contains("Dragged card"),
        "the ghost follows the last card"
    );
    assert!(!target.contains("Done task 0"));
    assert!(
        target.contains("… 3 more"),
        "cards hidden above the window are counted"
    );
    assert_eq!(m.scroll["done"], 0, "the tail scroll must not persist");
}

#[test]
fn drop_target_ghost_on_tiny_terminal() {
    // With a single visible slot the ghost takes it, and the column's own
    // cards collapse into the hidden-count line instead of vanishing.
    let mut m = drag_test_model();
    m.height = 12; // board_size floor: one card slot
    m.cards.get_mut("dev").unwrap()[0].title = "Dragged card".into();
    m.cards.get_mut("done").unwrap()[0].title = "Done task".into();

    start_drag(&mut m);
    let target = render_col(&mut m, 1);
    assert!(target.contains("Dragged card"));
    assert!(target.contains("… 1 more"));
    assert!(!target.contains("Done task"));
}

#[test]
fn no_ghost_when_target_already_holds_card() {
    // A refresh can move the dragged card under the drag; the column that
    // now holds it must not render it twice.
    let mut m = drag_test_model();
    m.cards.get_mut("dev").unwrap()[0].title = "Dragged card".into();
    start_drag(&mut m);

    // Simulate an external move of the dragged card into the target column.
    let moved = m.cards.get_mut("dev").unwrap().remove(0);
    m.cards.get_mut("done").unwrap().push(moved);

    assert_eq!(
        render_col(&mut m, 1).matches("Dragged card").count(),
        1,
        "the card must not render twice in its own column"
    );
}

#[test]
fn drag_back_to_origin_is_a_noop() {
    let mut m = drag_test_model();
    start_drag(&mut m);

    // Dropping the card back on its own column moves nothing.
    assert!(m.handle_release(&release(5, 5)).is_none());
    assert!(!m.dragging);
}

#[test]
fn drag_jitter_within_card_stays_a_click() {
    let mut m = drag_test_model();
    let _ = m.handle_click(&click(5, 5));

    // Motion within the pressed card starts the drag right away…
    m.handle_motion(&motion(6, 6));
    assert!(m.dragging);

    // …but releasing back on the same card is a plain click and
    // double-click stays armed.
    assert!(m.handle_release(&release(6, 6)).is_none());
    assert!(!m.dragging);
    assert_eq!(m.last_click_card, "a");
}

#[test]
fn non_left_release_does_not_drop() {
    let mut m = drag_test_model();
    start_drag(&mut m);

    // A stray non-left release mid-drag neither drops nor cancels.
    let right = MouseReleaseMsg(Mouse::at(65, 5, MouseButton::Right));
    assert!(m.handle_release(&right).is_none());
    assert!(m.dragging);
}

#[test]
fn drag_cancelled_by_dialog_and_keys() {
    // A dialog opening mid-drag captures the release: the drag must not
    // survive, or the next click would silently move a card.
    let mut m = drag_test_model();
    start_drag(&mut m);
    let _ = m.open_dialog(Box::new(HelpDialog));
    assert!(!m.dragging);
    assert!(m.drag_card_id.is_empty());

    // A key press cancels a drag too (esc cancels).
    let mut m = drag_test_model();
    start_drag(&mut m);
    let _ = m.handle_key(&key_press("esc"));
    assert!(!m.dragging);
}

#[test]
fn stale_drag_does_not_leak_into_next_gesture() {
    // A drag whose release was lost (exec leaves mouse mode) must not turn
    // the next click into a card move.
    let mut m = drag_test_model();
    start_drag(&mut m);

    // Next gesture: click on empty column space…
    assert!(m.handle_click(&click(65, 5 + 2 * CARD_HEIGHT)).is_none());
    assert!(!m.dragging);
    assert!(
        m.handle_release(&release(65, 5 + 2 * CARD_HEIGHT))
            .is_none(),
        "a stale drag must not move a card on a plain click"
    );

    // …or on another card: the press rearms a clean candidate.
    let mut m = drag_test_model();
    start_drag(&mut m);
    let _ = m.handle_click(&click(65, 5));
    assert!(!m.dragging);
    assert_eq!(m.drag_card_id, "c");
    assert!(m.handle_release(&release(65, 5)).is_none());
}

#[test]
fn wheel_ignored_while_card_pressed() {
    let mut m = drag_test_model();
    start_drag(&mut m);

    // A wheel event mid-drag must not move the selection.
    m.handle_wheel(&wheel(65, 5, MouseButton::WheelDown));
    assert_eq!(m.sel_col, 0);
    assert_eq!(m.sel_row, 0);
}

#[test]
fn move_card_resolves_by_id() {
    let m = drag_test_model();

    // Moving a card to the column it already occupies is a no-op, wherever
    // the selection points (the drop path resolves the card by ID).
    assert!(
        m.move_card("c", 1).is_none(),
        "card c already sits in column done"
    );
    assert!(!m.move_card("c", 0).is_none());
    assert!(m.move_card("a", -1).is_none());
    assert!(m.move_card("a", 2).is_none());
}

#[test]
fn release_without_motion_is_a_click() {
    let mut m = drag_test_model();
    let _ = m.handle_click(&click(5, 5));

    assert!(m.handle_release(&release(5, 5)).is_none());
    assert_eq!(
        m.last_click_card, "a",
        "a plain click still arms double-click attach"
    );
}

#[test]
fn digit_keys_move_card_to_column() {
    let mut m = drag_test_model();

    // 2 moves the selected card (first column) to the second column.
    assert!(!m.handle_key(&key_press("2")).is_none());

    // The card's own column and out-of-range columns are no-ops.
    assert!(m.handle_key(&key_press("1")).is_none());
    assert!(m.handle_key(&key_press("9")).is_none());

    // No selected card: nothing to move.
    m.cards = HashMap::new();
    assert!(m.handle_key(&key_press("2")).is_none());
}

#[test]
fn plus_button_at() {
    let mut m = BoardModel {
        width: 120,
        height: 40,
        columns: vec![column("dev", ""), column("done", "")],
        ..Default::default()
    };
    // colWidth = (120-1)/2 = 59; the header ends with "+ (0) ": the + sits
    // at x = colWidth-3-4 = 52 on the header row (BOARD_TOP+1 = 3).
    assert!(m.plus_button_at(52, 3));
    assert!(m.plus_button_at(51, 3)); // one cell of slack
    assert!(!m.plus_button_at(52, 4)); // rule row
    assert!(!m.plus_button_at(30, 3)); // middle of the title row
    assert!(!m.plus_button_at(52 + 59, 3)); // second column has no +

    // The + belongs to the first column: hidden when it is scrolled out.
    m.width = 50; // fits 2 of 4 columns
    m.columns = ["a", "b", "c", "d"]
        .iter()
        .map(|id| column(id, ""))
        .collect();
    m.sel_col = 3;
    assert!(!m.plus_button_at(20, 3));
}

#[test]
fn diff_dialog_clamps_restored_offset() {
    // A restored offset can exceed the reloaded diff's length; rendering
    // must clamp it once the real viewport dimensions are known.
    let mut d = DiffDialog::new("card", "title", "+a\n+b\n+c", 100);
    let _ = Dialog::view(&mut d, 120, 30);
    assert!(d.view.y_offset() <= d.view.total_line_count());
    let _ = Dialog::view(&mut d, 120, 30); // stable on re-render
    assert!(d.view.y_offset() >= 0);
}

#[test]
fn place_overlay_composites_over_base() {
    let base = "ABCDEFGH\n".repeat(8);
    let base = base.trim_end_matches('\n');
    let out = place_overlay(base, "XX\nXX", 8, 8);

    // The dialog is centered…
    assert!(out.contains("ABCXXFGH"), "{out}");
    // …and the board stays visible around it.
    assert!(out.contains("ABCDEFGH"));
}

#[test]
fn sanitize_strips_controls() {
    // ANSI/OSC sequences and control characters are stripped.
    assert_eq!(sanitize("\x1b[31mti\x1b]2;pwned\x07tle\x00"), "title");
    // Newlines survive, tabs become spaces.
    assert_eq!(sanitize("a\n\tb"), "a\n    b");
}

#[test]
fn split_title_cases() {
    let (l1, l2) = split_title("Short", 20);
    assert_eq!(l1, "Short");
    assert!(l2.is_empty());

    let (l1, l2) = split_title("A somewhat longer card title", 10);
    assert_eq!(l1, "A somewhat");
    assert!(!l2.is_empty());

    let (l1, l2) = split_title(&format!("{} tail", "x".repeat(30)), 10);
    assert!(lipgloss::width(&l1) <= 10);
    assert!(lipgloss::width(&l2) <= 10);
}

#[test]
fn colorize_diff_keeps_line_count() {
    let diff = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-old\n+new\n context";
    let colored = colorize_diff(diff);
    assert_eq!(colored.split('\n').count(), diff.split('\n').count());
    assert!(colored.contains("old"));
    assert!(colored.contains("new"));
}

#[test]
fn dialog_width_cases() {
    assert_eq!(dialog_width(80, 200), 80);
    assert_eq!(dialog_width(80, 60), 56); // clamped to terminal
    assert_eq!(dialog_width(80, 10), 24); // floor
}

#[test]
fn plural_cases() {
    assert_eq!(plural(1, "card"), "1 card");
    assert_eq!(plural(2, "card"), "2 cards");
    assert_eq!(plural(0, "project"), "0 projects");
}
