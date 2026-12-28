use super::*;

#[test]
fn test_sidebar_handle_click_type_usage_vertical() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.session_title = "Test".to_string();
    m.width = 40;
    m.height = 50;

    let _ = m.view();
    assert!(m.usage_reading_line >= 0);
    assert!(m.usage_reading_line < m.usage_section_end);

    let reading_line = m.usage_reading_line as usize;
    let title_line = reading_line - 2;
    assert!(ansi_strip(&m.cached_lines[title_line]).contains("Token Usage"));

    let padding_left = m.layout_cfg.padding_left as i32;
    let (result, _) = m.handle_click_type(padding_left + 2, title_line as i32);
    assert_eq!(ClickResult::None, result);

    let (result, _) = m.handle_click_type(padding_left + 2, m.usage_reading_line);
    assert_eq!(ClickResult::UsageContext, result);

    let dollar_x = dollar_offset(&m.cached_lines[reading_line]) as i32;
    let (result, _) = m.handle_click_type(padding_left + dollar_x, m.usage_reading_line);
    assert_eq!(ClickResult::Usage, result);
}

#[test]
fn test_sidebar_handle_click_type_usage_vertical_compacting() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.session_title = "Test".to_string();
    m.width = 40;
    m.height = 50;
    m.compacting = true;

    let _ = m.view();
    assert!(m.usage_reading_line >= 0);
    let reading_line = m.usage_reading_line as usize;
    assert!(ansi_strip(&m.cached_lines[reading_line]).contains("compacting"));

    let padding_left = m.layout_cfg.padding_left as i32;
    let (result, _) = m.handle_click_type(padding_left + 2, m.usage_reading_line);
    assert_eq!(ClickResult::UsageContext, result);
}

#[test]
fn test_sidebar_handle_click_type_usage_vertical_capped() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.session_title = "Test".to_string();
    m.width = 40;
    m.height = 50;
    m.agent_compaction_model = "some/model".to_string();

    let _ = m.view();
    assert!(m.usage_reading_line >= 0);
    let reading_line = m.usage_reading_line as usize;
    let line = ansi_strip(&m.cached_lines[reading_line]);
    assert!(line.contains("⚠ capped"));

    let padding_left = m.layout_cfg.padding_left as i32;
    let capped_x = line[..line.find('⚠').unwrap()].chars().count() as i32;
    let (result, _) = m.handle_click_type(padding_left + capped_x, m.usage_reading_line);
    assert_eq!(ClickResult::UsageContext, result);

    let dollar_x = dollar_offset(&m.cached_lines[reading_line]) as i32;
    let (result, _) = m.handle_click_type(padding_left + dollar_x, m.usage_reading_line);
    assert_eq!(ClickResult::Usage, result);
}

#[test]
fn test_sidebar_handle_click_type_usage_vertical_hidden() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.width = 40;
    m.height = 50;
    m.set_section_visibility(SectionVisibility {
        hide_usage: true,
        ..Default::default()
    });

    let _ = m.view();
    let padding_left = m.layout_cfg.padding_left as i32;
    for y in 0..m.cached_lines.len() as i32 {
        let (result, _) = m.handle_click_type(padding_left + 2, y);
        assert_ne!(ClickResult::Usage, result);
    }
}

#[test]
fn test_sidebar_handle_click_type_usage_vertical_scrollbar_not_usage() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.session_title = "Test".to_string();
    m.width = 40;
    m.height = 4;

    let _ = m.view();
    assert!(m.cached_needs_scrollbar);
    assert!(m.usage_reading_line >= 0);

    let padding_left = m.layout_cfg.padding_left as i32;
    let scrollbar_x = padding_left + m.content_width(true) as i32;
    for y in m.usage_reading_line..m.usage_section_end {
        let (result, _) = m.handle_click_type(scrollbar_x, y);
        assert_eq!(ClickResult::None, result);
    }
}

#[test]
fn test_sidebar_handle_click_type_usage_collapsed_shared_line() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.mode = Mode::Collapsed;
    m.width = 80;
    m.session_title = "Hi".to_string();
    m.working_directory = "~/projects/myapp".to_string();

    let cw = m.content_width(false);
    let vm = m.compute_collapsed_view_model(cw);
    assert!(vm.wd_and_usage_on_one_line);
    assert!(!vm.usage_summary.is_empty());

    let padding_left = m.layout_cfg.padding_left as i32;
    let row_y = vm.title_section_lines() as i32;
    let usage_x = (vm.content_width - ansi_width(&vm.usage_summary)) as i32;

    let (result, _) = m.handle_click_type(padding_left + usage_x + 1, row_y);
    assert_eq!(ClickResult::UsageContext, result);

    let dollar_x = dollar_offset(&vm.usage_summary) as i32;
    let (result, _) = m.handle_click_type(padding_left + usage_x + dollar_x, row_y);
    assert_eq!(ClickResult::Usage, result);

    let (result, _) = m.handle_click_type(padding_left + 3, row_y);
    assert_eq!(ClickResult::WorkingDir, result);
}

#[test]
fn test_sidebar_handle_click_type_usage_collapsed_own_line() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.mode = Mode::Collapsed;
    m.width = 50;
    m.session_title = "Hi".to_string();
    m.working_directory.clear();

    let cw = m.content_width(false);
    let vm = m.compute_collapsed_view_model(cw);
    assert!(!vm.usage_summary.is_empty());

    let padding_left = m.layout_cfg.padding_left as i32;
    let row_y = vm.title_section_lines() as i32;

    let (result, _) = m.handle_click_type(padding_left + 1, row_y);
    assert_eq!(ClickResult::UsageContext, result);

    let dollar_x = dollar_offset(&vm.usage_summary) as i32;
    let (result, _) = m.handle_click_type(padding_left + dollar_x, row_y);
    assert_eq!(ClickResult::Usage, result);
}

#[test]
fn test_sidebar_handle_click_type_usage_collapsed_capped() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.mode = Mode::Collapsed;
    m.width = 50;
    m.session_title = "Hi".to_string();
    m.working_directory.clear();
    m.agent_compaction_model = "some/model".to_string();

    let cw = m.content_width(false);
    let vm = m.compute_collapsed_view_model(cw);
    assert!(!vm.usage_summary.is_empty());
    assert!(vm.usage_summary.contains("⚠ capped"));

    let padding_left = m.layout_cfg.padding_left as i32;
    let row_y = vm.title_section_lines() as i32;

    let stripped = ansi_strip(&vm.usage_summary);
    let capped_x = stripped[..stripped.find('⚠').unwrap()].chars().count() as i32;
    let (result, _) = m.handle_click_type(padding_left + capped_x, row_y);
    assert_eq!(ClickResult::UsageContext, result);

    let dollar_x = dollar_offset(&vm.usage_summary) as i32;
    let (result, _) = m.handle_click_type(padding_left + dollar_x, row_y);
    assert_eq!(ClickResult::Usage, result);
}

#[test]
fn test_sidebar_handle_click_type_usage_collapsed_hidden() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.mode = Mode::Collapsed;
    m.width = 50;
    m.session_title = "Hi".to_string();
    m.set_section_visibility(SectionVisibility {
        hide_usage: true,
        ..Default::default()
    });

    let padding_left = m.layout_cfg.padding_left as i32;
    for y in 0..6 {
        let (result, _) = m.handle_click_type(padding_left + 3, y);
        assert_ne!(ClickResult::Usage, result);
    }
}
