//! Port of `docker-agent/pkg/tui/components/sidebar/title_edit_test.go`.

use super::*;
use ruagent_runtime::runtime::event::Event;

fn title_event(session_id: &str, title: &str, version: i64, source: &str) -> Event {
    Event::SessionTitle {
        ctx: AgentContext::new(""),
        session_id: session_id.to_string(),
        title: title.to_string(),
        version,
        source: source.to_string(),
    }
}

fn sidebar_for(sess: &Session) -> Sidebar {
    Sidebar::new(AnimRuntime::new(), Arc::new(SessionState::new(Some(sess))))
}

#[test]
fn test_sidebar_title_edit_state_transitions() {
    let _guard = crate::styles::test_lock();
    let mut sb = new_test_sidebar();

    assert!(!sb.is_editing_title(), "should not be editing initially");
    sb.begin_title_edit();
    assert!(
        sb.is_editing_title(),
        "should be editing after BeginTitleEdit"
    );
    sb.cancel_title_edit();
    assert!(
        !sb.is_editing_title(),
        "should not be editing after CancelTitleEdit"
    );
    sb.begin_title_edit();
    assert!(
        sb.is_editing_title(),
        "should be editing after second BeginTitleEdit"
    );
    let title = sb.commit_title_edit();
    assert!(
        !sb.is_editing_title(),
        "should not be editing after CommitTitleEdit"
    );
    assert!(!title.is_empty(), "committed title should not be empty");
}

#[test]
fn test_sidebar_title_edit_preserves_input() {
    let _guard = crate::styles::test_lock();
    let mut sb = new_test_sidebar();
    sb.session_title = "Original Title".to_string();

    sb.begin_title_edit();
    assert_eq!("Original Title", sb.title_input.value());
    assert_eq!("Original Title", sb.commit_title_edit());
}

#[test]
fn test_sidebar_title_edit_cancel_restores_original() {
    let _guard = crate::styles::test_lock();
    let mut sb = new_test_sidebar();
    sb.session_title = "Original Title".to_string();

    sb.begin_title_edit();
    sb.title_input.set_value("New Title");
    sb.cancel_title_edit();
    assert_eq!(
        "Original Title", sb.session_title,
        "cancel should preserve original title"
    );
}

#[test]
fn test_sidebar_handle_click_type() {
    let _guard = crate::styles::test_lock();
    let mut sb = new_test_sidebar();
    sb.session_has_content = true;
    let pl = sb.layout_cfg.padding_left as i32;

    let (r, _) = sb.handle_click_type(pl + 1, VERTICAL_STAR_Y);
    assert_eq!(
        ClickResult::Star,
        r,
        "click on star area should return ClickStar"
    );

    sb.session_title = "Hi".to_string();
    sb.title_generated = true;

    let (r, _) = sb.handle_click_type(pl + 3, VERTICAL_STAR_Y);
    assert_eq!(
        ClickResult::Title,
        r,
        "click on title area should return ClickTitle"
    );
    let (r, _) = sb.handle_click_type(pl + 4, VERTICAL_STAR_Y);
    assert_eq!(
        ClickResult::Title,
        r,
        "click on pencil icon area should return ClickTitle"
    );
    let (r, _) = sb.handle_click_type(10, 0);
    assert_eq!(
        ClickResult::None,
        r,
        "click elsewhere should return ClickNone"
    );
}

#[test]
fn test_sidebar_title_regenerating() {
    let _guard = crate::styles::test_lock();
    let mut sb = new_test_sidebar();
    sb.session_title = "Original Title".to_string();

    assert!(
        !sb.title_regenerating,
        "should not be regenerating initially"
    );
    assert!(!sb.needs_spinner(), "should not need spinner initially");

    let _ = sb.set_title_regenerating(true);
    assert!(sb.title_regenerating);
    assert!(sb.needs_spinner(), "should need spinner when regenerating");
    assert!(sb.spinner_active, "should register the spinner");

    let cmd = sb.set_title_regenerating(false);
    assert!(!sb.title_regenerating);
    assert!(!sb.needs_spinner());
    assert!(cmd.is_none(), "should return nil command when stopping");
}

fn wrapped_title_sidebar(mode: Mode, width: usize, title: &str) -> TestSidebar {
    let mut sb = new_test_sidebar();
    sb.session_has_content = true;
    sb.title_generated = true;
    sb.mode = mode;
    sb.width = width;
    sb.session_title = title.to_string();
    sb
}

#[test]
fn test_sidebar_handle_click_type_wrapped_title_collapsed() {
    let _guard = crate::styles::test_lock();
    let mut sb = wrapped_title_sidebar(Mode::Collapsed, 10, "LongTitle");
    let pl = sb.layout_cfg.padding_left as i32;

    assert!(
        sb.title_line_count() > 1,
        "title should wrap to multiple lines"
    );
    assert_eq!(ClickResult::Title, sb.handle_click_type(pl + 3, 0).0);
    assert_eq!(ClickResult::Title, sb.handle_click_type(pl + 1, 1).0);
    assert_eq!(ClickResult::Star, sb.handle_click_type(pl + 1, 0).0);
}

#[test]
fn test_sidebar_handle_click_type_wrapped_title_vertical() {
    let _guard = crate::styles::test_lock();
    let mut sb = wrapped_title_sidebar(Mode::Vertical, 10, "LongTitle");
    let pl = sb.layout_cfg.padding_left as i32;

    assert!(
        sb.title_line_count() > 1,
        "title should wrap to multiple lines"
    );
    assert_eq!(
        ClickResult::Title,
        sb.handle_click_type(pl + 3, VERTICAL_STAR_Y).0
    );
    assert_eq!(
        ClickResult::Title,
        sb.handle_click_type(pl + 1, VERTICAL_STAR_Y + 1).0
    );
    assert_eq!(
        ClickResult::Star,
        sb.handle_click_type(pl + 1, VERTICAL_STAR_Y).0
    );
}

#[test]
fn test_sidebar_handle_click_type_no_wrap() {
    let _guard = crate::styles::test_lock();
    let mut sb = wrapped_title_sidebar(Mode::Vertical, 50, "Hi");
    let pl = sb.layout_cfg.padding_left as i32;

    assert_eq!(1, sb.title_line_count());
    assert_eq!(
        ClickResult::Title,
        sb.handle_click_type(pl + 3, VERTICAL_STAR_Y).0
    );
    assert_eq!(
        ClickResult::Star,
        sb.handle_click_type(pl + 1, VERTICAL_STAR_Y).0
    );
}

#[test]
fn test_sidebar_handle_click_type_working_dir_vertical() {
    let _guard = crate::styles::test_lock();
    let mut sb = wrapped_title_sidebar(Mode::Vertical, 50, "Hi");
    sb.working_directory = "~/projects/myapp".to_string();
    let pl = sb.layout_cfg.padding_left as i32;
    let title_lines = sb.title_line_count() as i32;
    let wd_y = VERTICAL_STAR_Y + title_lines + 1;

    assert_eq!(
        ClickResult::WorkingDir,
        sb.handle_click_type(pl + 3, wd_y).0
    );
    assert_eq!(
        ClickResult::Title,
        sb.handle_click_type(pl + 3, VERTICAL_STAR_Y).0
    );
    assert_eq!(
        ClickResult::None,
        sb.handle_click_type(pl + 3, VERTICAL_STAR_Y + title_lines)
            .0,
        "click on separator line should return ClickNone"
    );
}

#[test]
fn test_sidebar_handle_click_type_working_dir_collapsed() {
    let _guard = crate::styles::test_lock();
    let mut sb = wrapped_title_sidebar(Mode::Collapsed, 50, "Hi");
    sb.working_directory = "~/projects/myapp".to_string();
    let pl = sb.layout_cfg.padding_left as i32;
    let title_lines = sb.title_line_count() as i32;
    assert_eq!(1, title_lines);

    assert_eq!(
        ClickResult::WorkingDir,
        sb.handle_click_type(pl + 3, title_lines).0
    );
    assert_eq!(ClickResult::Title, sb.handle_click_type(pl + 3, 0).0);
}

#[test]
fn test_sidebar_handle_click_type_hidden_path_vertical() {
    let _guard = crate::styles::test_lock();
    let mut sb = wrapped_title_sidebar(Mode::Vertical, 50, "Hi");
    sb.working_directory = "~/projects/myapp".to_string();
    sb.set_section_visibility(SectionVisibility {
        hide_session_path: true,
        ..Default::default()
    });
    let pl = sb.layout_cfg.padding_left as i32;
    let wd_y = VERTICAL_STAR_Y + sb.title_line_count() as i32 + 1;

    assert_eq!(
        ClickResult::None,
        sb.handle_click_type(pl + 3, wd_y).0,
        "a hidden path must not be clickable"
    );
    assert_eq!(
        ClickResult::Title,
        sb.handle_click_type(pl + 3, VERTICAL_STAR_Y).0
    );
}

#[test]
fn test_sidebar_handle_click_type_hidden_path_collapsed() {
    let _guard = crate::styles::test_lock();
    let mut sb = wrapped_title_sidebar(Mode::Collapsed, 50, "Hi");
    sb.working_directory = "~/projects/myapp".to_string();
    sb.set_section_visibility(SectionVisibility {
        hide_session_path: true,
        ..Default::default()
    });
    let pl = sb.layout_cfg.padding_left as i32;
    let row = sb.title_line_count() as i32;

    assert_eq!(
        ClickResult::UsageContext,
        sb.handle_click_type(pl + 1, row).0,
        "the usage line's context segment takes the row"
    );
    assert_eq!(ClickResult::Title, sb.handle_click_type(pl + 3, 0).0);
}

#[test]
fn test_sidebar_working_directory() {
    let _guard = crate::styles::test_lock();
    let mut sb = new_test_sidebar();
    sb.working_directory = "~/projects/myapp".to_string();
    assert_eq!("~/projects/myapp", sb.model.working_directory());
}

#[test]
fn test_sidebar_title_edit_rollback_and_manual_protection() {
    let _guard = crate::styles::test_lock();

    // Restored version-0 legacy manual title.
    let mut sess = Session::new();
    sess.title = "Legacy Manual".to_string();
    let mut sb = sidebar_for(&sess);
    sb.load_from_session(&sess);
    sb.update(Box::new(title_event(&sess.id, "Auto Overwrite", 0, "")));
    assert_eq!("Legacy Manual", sb.session_title);

    let sess2 = Session::new();
    let mut sb2 = sidebar_for(&sess2);
    sb2.update(Box::new(title_event(&sess2.id, "Auto V1", 1, "auto")));
    sb2.begin_title_edit();
    sb2.title_input.set_value("User Typo");
    assert_eq!("User Typo", sb2.commit_title_edit());
    let edit_id = sb2.pending_title_edit_id();
    assert_ne!(0, edit_id);

    sb2.update(Box::new(title_event(&sess2.id, "Auto V2", 2, "auto")));
    assert_eq!("User Typo", sb2.session_title);

    sb2.rollback_title_edit(edit_id);
    assert_eq!("Auto V2", sb2.session_title);
    assert_eq!(0, sb2.pending_title_edit_id());

    sb2.update(Box::new(Event::stream_started("child", "worker")));
    assert!(!sb2.title_regenerating);
}
