//! Port of `docker-agent/pkg/tui/dialog/file_picker_test.go`.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::{default_file_picker_key_map, FileEntry, FilePickerDialog, FILE_PICKER_LAYOUT};
use crate::core::layout::{Model, Sizeable};
use crate::dialog::picker::PickerCore;
use crate::tea::{Key, KeyMod, KeyPressMsg};

fn new_test_file_picker_dialog(dir: &Path) -> FilePickerDialog {
    let mut d = FilePickerDialog {
        core: PickerCore::new(FILE_PICKER_LAYOUT, "Type to filter files…"),
        fp_key_map: default_file_picker_key_map(),
        current_dir: dir.to_path_buf(),
        entries: Vec::new(),
        filtered: Vec::new(),
        err: None,
        show_hidden: false,
        show_ignored: false,
    };
    d.load_directory();
    d
}

fn setup_test_dir() -> TempDir {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("visible_dir")).unwrap();
    fs::create_dir(dir.path().join(".hidden_dir")).unwrap();
    fs::write(dir.path().join("visible_file.txt"), "hi").unwrap();
    fs::write(dir.path().join(".hidden_file"), "secret").unwrap();
    dir
}

fn entry_names(entries: &[FileEntry]) -> Vec<String> {
    entries.iter().map(|e| e.name.clone()).collect()
}

#[test]
fn file_picker_hidden_files_filtered_by_default() {
    let dir = setup_test_dir();
    let d = new_test_file_picker_dialog(dir.path());
    let names = entry_names(&d.entries);
    assert!(names.contains(&"visible_dir/".to_string()));
    assert!(names.contains(&"visible_file.txt".to_string()));
    assert!(!names.contains(&".hidden_dir/".to_string()));
    assert!(!names.contains(&".hidden_file".to_string()));
}

#[test]
fn file_picker_show_hidden_files() {
    let dir = setup_test_dir();
    let mut d = new_test_file_picker_dialog(dir.path());
    d.show_hidden = true;
    d.load_directory();

    let names = entry_names(&d.entries);
    assert!(names.contains(&"visible_dir/".to_string()));
    assert!(names.contains(&"visible_file.txt".to_string()));
    assert!(names.contains(&".hidden_dir/".to_string()));
    assert!(names.contains(&".hidden_file".to_string()));
}

#[test]
fn file_picker_toggle_hidden_via_alt_h() {
    let dir = setup_test_dir();
    let mut d = new_test_file_picker_dialog(dir.path());
    let _ = d.set_size(100, 50);

    assert!(!d.show_hidden);
    assert!(!entry_names(&d.filtered).contains(&".hidden_file".to_string()));

    let alt_h = KeyPressMsg(Key::new('h' as u32, KeyMod::ALT));
    let _ = d.update(Box::new(alt_h.clone()));

    assert!(d.show_hidden);
    let names = entry_names(&d.filtered);
    assert!(names.contains(&".hidden_dir/".to_string()));
    assert!(names.contains(&".hidden_file".to_string()));

    let _ = d.update(Box::new(alt_h));
    assert!(!d.show_hidden);
    let names = entry_names(&d.filtered);
    assert!(!names.contains(&".hidden_dir/".to_string()));
    assert!(!names.contains(&".hidden_file".to_string()));
}

#[test]
fn file_picker_toggle_ignored_via_alt_i() {
    let dir = setup_test_dir();
    let mut d = new_test_file_picker_dialog(dir.path());
    let _ = d.set_size(100, 50);

    assert!(!d.show_ignored);
    let alt_i = KeyPressMsg(Key::new('i' as u32, KeyMod::ALT));
    let _ = d.update(Box::new(alt_i.clone()));
    assert!(d.show_ignored);

    let _ = d.update(Box::new(alt_i));
    assert!(!d.show_ignored);
}

#[test]
fn file_picker_toggle_hidden_via_macos_option_char() {
    let dir = setup_test_dir();
    let mut d = new_test_file_picker_dialog(dir.path());
    let _ = d.set_size(100, 50);

    assert!(!d.show_hidden);
    assert!(!entry_names(&d.filtered).contains(&".hidden_file".to_string()));

    let option_h = KeyPressMsg(Key::rune('˙'));
    let _ = d.update(Box::new(option_h.clone()));

    assert!(d.show_hidden);
    let names = entry_names(&d.filtered);
    assert!(names.contains(&".hidden_dir/".to_string()));
    assert!(names.contains(&".hidden_file".to_string()));

    let _ = d.update(Box::new(option_h));
    assert!(!d.show_hidden);
    assert!(!entry_names(&d.filtered).contains(&".hidden_file".to_string()));
}

#[test]
fn file_picker_toggle_ignored_via_macos_option_char() {
    let cases = [
        ("standalone circumflex", KeyPressMsg(Key::rune('ˆ'))),
        (
            "escaped circumflex dead key",
            KeyPressMsg(Key::new('ˆ' as u32, KeyMod::ALT)),
        ),
        (
            "combining circumflex dead key",
            KeyPressMsg(Key::rune('\u{0302}')),
        ),
        (
            "escaped combining circumflex dead key",
            KeyPressMsg(Key::new('\u{0302}' as u32, KeyMod::ALT)),
        ),
    ];

    for (name, msg) in cases {
        let dir = setup_test_dir();
        let mut d = new_test_file_picker_dialog(dir.path());
        let _ = d.set_size(100, 50);

        assert!(!d.show_ignored, "{name}");
        let _ = d.update(Box::new(msg.clone()));
        assert!(d.show_ignored, "{name}");
        let _ = d.update(Box::new(msg));
        assert!(!d.show_ignored, "{name}");
    }
}

#[test]
fn file_picker_show_ignored_in_git_repo() {
    let dir = TempDir::new().unwrap();
    let git_dir = dir.path().join(".git");
    fs::create_dir(&git_dir).unwrap();
    fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::create_dir(git_dir.join("objects")).unwrap();
    fs::create_dir(git_dir.join("refs")).unwrap();

    fs::write(dir.path().join(".gitignore"), "*.log\nbuild/\n").unwrap();
    fs::write(dir.path().join("readme.txt"), "hello").unwrap();
    fs::write(dir.path().join("debug.log"), "log data").unwrap();
    fs::create_dir(dir.path().join("build")).unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();

    let mut d = new_test_file_picker_dialog(dir.path());
    d.show_hidden = true;
    d.load_directory();

    let names = entry_names(&d.entries);
    assert!(names.contains(&"readme.txt".to_string()));
    assert!(names.contains(&"src/".to_string()));
    assert!(
        !names.contains(&"debug.log".to_string()),
        "gitignored file should be hidden by default"
    );
    assert!(
        !names.contains(&"build/".to_string()),
        "gitignored dir should be hidden by default"
    );

    d.show_ignored = true;
    d.load_directory();

    let names = entry_names(&d.entries);
    assert!(names.contains(&"debug.log".to_string()));
    assert!(names.contains(&"build/".to_string()));
    assert!(names.contains(&"readme.txt".to_string()));
}

#[test]
fn file_picker_help_keys_rows() {
    let mut d = new_test_file_picker_dialog(Path::new("."));

    let (row1, row2) = d.file_picker_help_keys_rows(20);
    assert_eq!(
        row1,
        vec![
            "↑/↓",
            "navigate",
            "enter",
            "select",
            "esc",
            "close",
            "alt+h",
            "show hidden",
        ]
    );
    assert_eq!(row2, vec!["alt+i", "show ignored"]);

    let (row1, row2) = d.file_picker_help_keys_rows(200);
    assert_eq!(
        row1,
        vec![
            "↑/↓",
            "navigate",
            "enter",
            "select",
            "esc",
            "close",
            "alt+h",
            "show hidden",
            "alt+i",
            "show ignored",
        ]
    );
    assert!(row2.is_empty());

    d.show_hidden = true;
    let (row1, _) = d.file_picker_help_keys_rows(20);
    assert!(row1.iter().any(|s| s == "hide hidden"));

    d.show_ignored = true;
    let (_, row2) = d.file_picker_help_keys_rows(20);
    assert!(row2.iter().any(|s| s == "hide ignored"));

    d.show_hidden = false;
    d.show_ignored = false;
    let (row1, row2) = d.file_picker_help_keys_rows(20);
    assert!(row1.iter().any(|s| s == "show hidden"));
    assert!(row2.iter().any(|s| s == "show ignored"));
}

#[test]
fn file_picker_directories_listed_before_files() {
    let dir = setup_test_dir();
    let d = new_test_file_picker_dialog(dir.path());

    let mut found_file = false;
    for e in &d.entries {
        if e.name == ".." {
            continue;
        }
        if !e.is_dir {
            found_file = true;
        }
        assert!(
            !(found_file && e.is_dir),
            "directory {:?} listed after file entries",
            e.name
        );
    }
}

#[test]
fn file_picker_parent_dir_entry() {
    let dir = setup_test_dir();
    let d = new_test_file_picker_dialog(dir.path());

    assert!(!d.entries.is_empty());
    assert_eq!(d.entries[0].name, "..");
    assert!(d.entries[0].is_dir);
    assert_eq!(d.entries[0].path, dir.path().parent().unwrap());
}

#[test]
fn file_picker_root_has_no_parent_dir_entry() {
    let cwd = std::env::current_dir().unwrap();
    let root = cwd.ancestors().last().unwrap_or(Path::new("/"));
    let d = new_test_file_picker_dialog(root);
    assert!(!entry_names(&d.entries).contains(&"..".to_string()));
}

#[test]
fn file_picker_filter_preserves_parent_dir() {
    let dir = setup_test_dir();
    let mut d = new_test_file_picker_dialog(dir.path());
    d.core.text_input.set_value("visible");
    d.filter_entries();

    let names = entry_names(&d.filtered);
    assert!(names.contains(&"..".to_string()));
}

#[test]
fn file_picker_hidden_dirs_and_files_separately() {
    let dir = setup_test_dir();
    let mut d = new_test_file_picker_dialog(dir.path());
    let names = entry_names(&d.entries);
    assert!(!names.contains(&".hidden_dir/".to_string()));
    assert!(!names.contains(&".hidden_file".to_string()));

    d.show_hidden = true;
    d.load_directory();
    let names = entry_names(&d.entries);
    assert!(names.contains(&".hidden_dir/".to_string()));
    assert!(names.contains(&".hidden_file".to_string()));
    let _ = PathBuf::new();
}
