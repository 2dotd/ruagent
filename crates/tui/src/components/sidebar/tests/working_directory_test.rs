use super::*;

#[test]
fn test_new_ignores_process_git_state() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);

    assert_eq!(
        std::path::PathBuf::from("/work/app").to_string_lossy().to_string(),
        m.working_directory
    );
    assert!(m.git_branch_name.is_empty());
    assert!(m.init().is_none());
}
