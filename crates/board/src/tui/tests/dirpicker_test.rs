//! Port of `pkg/board/tui/dirpicker_test.go`.

use super::super::*;
use super::*;

/// Go `press`: feeds one key to the picker, ignoring its outputs.
fn press(p: &mut DirPicker, k: &str) {
    let _ = p.update(&key(k));
}

fn labels(entries: &[PickerEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.label.as_str()).collect()
}

#[test]
fn dir_picker_lists_directories_only() {
    let (_tmp, root) = picker_dirs();
    let p = DirPicker::new(&root);

    // Hidden dirs and files are excluded; "use this directory" and ".."
    // always lead.
    assert_eq!(
        labels(&p.filtered),
        ["use this directory", "..", "alpha", "beta"]
    );
    assert!(p.filtered[2].git, "alpha is a git repo");
    assert!(!p.filtered[3].git, "beta is not");
}

#[test]
fn dir_picker_navigation() {
    let (_tmp, root) = picker_dirs();
    let mut p = DirPicker::new(&root);

    // Descend into alpha (down twice: use-dir -> .. -> alpha).
    press(&mut p, "down");
    press(&mut p, "down");
    let (chosen, done, _) = p.update(&key("enter"));
    assert!(chosen.is_empty());
    assert!(!done);
    assert_eq!(p.dir, join(&root, "alpha"));

    // Backspace with an empty filter walks back up.
    press(&mut p, "backspace");
    assert_eq!(p.dir, root);

    // Enter on "use this directory" picks it.
    let (chosen, done, _) = p.update(&key("enter"));
    assert_eq!(chosen, root);
    assert!(done);
}

#[test]
fn dir_picker_filter_and_cancel() {
    let (_tmp, root) = picker_dirs();
    let mut p = DirPicker::new(&root);

    // Typing filters subdirectories but keeps the fixed rows.
    for r in ["b", "e", "t"] {
        press(&mut p, r);
    }
    assert_eq!(labels(&p.filtered), ["use this directory", "..", "beta"]);

    // Esc cancels without choosing.
    let (chosen, done, _) = p.update(&key("esc"));
    assert!(chosen.is_empty());
    assert!(done);
}

#[test]
fn picker_start_dir_cases() {
    let (_tmp, root) = picker_dirs();
    assert_eq!(picker_start_dir(&root), root);
    // Missing or file hints fall back to a usable directory.
    assert_ne!(picker_start_dir(&join(&root, "gone")), join(&root, "gone"));
    assert_ne!(
        picker_start_dir(&join(&root, "file.txt")),
        join(&root, "file.txt")
    );
}
