//! Port of `docker-agent/pkg/tui/dialog/working_dir_picker_test.go`.

use std::path::Path;

use super::{new_working_dir_picker_dialog, WorkingDirPickerDialog};

#[test]
fn working_dir_picker_root_has_no_parent_dir_entry() {
    let cwd = std::env::current_dir().unwrap();
    let root = cwd.ancestors().last().unwrap_or(Path::new("/"));

    let mut d =
        new_working_dir_picker_dialog(Vec::new(), Vec::new(), None, &root.to_string_lossy());
    let wd = d
        .as_any_mut()
        .downcast_mut::<WorkingDirPickerDialog>()
        .unwrap();

    for e in &wd.browse_entries {
        assert_ne!(
            e.name, "..",
            "root directory should not have a parent dir entry, but got '..'"
        );
    }
}

#[test]
fn working_dir_picker_empty_initial_dir_uses_getwd() {
    let mut d = new_working_dir_picker_dialog(Vec::new(), Vec::new(), None, "");
    let wd = d
        .as_any_mut()
        .downcast_mut::<WorkingDirPickerDialog>()
        .unwrap();

    let cwd = std::env::current_dir().unwrap();
    assert_eq!(
        wd.current_dir,
        cwd.to_string_lossy(),
        "empty initial directory should fall back to current working directory"
    );
}
