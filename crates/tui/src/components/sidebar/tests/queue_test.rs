use super::*;

#[test]
fn test_queue_section_single_message() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.set_queued_messages(vec!["Hello world".to_string()]);

    let result = m.queue_section(40);
    assert!(result.contains("Queue (1)"));
    assert!(result.contains("Hello world"));
    assert!(result.contains("Ctrl+X to clear"));
    assert!(result.contains("└"));
}

#[test]
fn test_queue_section_multiple_messages() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.set_queued_messages(vec![
        "First".to_string(),
        "Second".to_string(),
        "Third".to_string(),
    ]);

    let result = m.queue_section(40);
    assert!(result.contains("Queue (3)"));
    assert!(result.contains("First"));
    assert!(result.contains("Second"));
    assert!(result.contains("Third"));
    assert!(result.contains("Ctrl+X to clear"));
    assert!(result.contains("├"));
    assert!(result.contains("└"));
}

#[test]
fn test_queue_section_long_message_truncation() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    let long_message = "x".repeat(100);
    m.set_queued_messages(vec![long_message.clone()]);

    let result = m.queue_section(30);
    assert!(!result.is_empty());
    assert!(!result.contains(&long_message));
}

#[test]
fn test_queue_section_in_render_sections() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.set_size(40, 100);

    let lines_without = m.render_sections(35);
    assert!(!lines_without.join("\n").contains("Queue"));

    m.set_queued_messages(vec!["Pending task".to_string()]);
    let lines_with = m.render_sections(35);
    let out_with = lines_with.join("\n");
    assert!(out_with.contains("Queue (1)"));
    assert!(out_with.contains("Pending task"));
}
