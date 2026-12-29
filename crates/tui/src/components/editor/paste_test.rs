//! Important-path subset of `docker-agent/pkg/tui/components/editor/paste_test.go`
//! and `editor_test.go`: paste buffering, drag-and-drop staging with
//! rollback, path security checks and the attachment size limit.

use std::fs;
use std::path::Path;

use crate::tea::{self, Msg};

use super::paste::{
    is_supported_file_type, parse_pasted_files, unix_parse_pasted_files, validate_file_path,
    windows_parse_pasted_files, windows_terminal_parse_pasted_files,
};
use super::pending_paste::create_paste_attachment_in;
use super::{new, Editor as _, EditorModel};

fn paste(content: &str) -> Msg {
    Box::new(tea::PasteMsg {
        content: content.to_string(),
    })
}

fn paste_editor(dir: &Path) -> EditorModel {
    let mut e = new(vec![]);
    e.pastes_dir = Some(dir.join("pastes"));
    e
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn paste_inline_limits() {
    let dir = tempfile::tempdir().unwrap();
    for text in [
        "line1\nline2\nline3".to_string(),
        format!("{}x", "x\n".repeat(4)),
        "x".repeat(500),
    ] {
        let mut e = paste_editor(dir.path());
        e.update(paste(&text));
        assert_eq!(text, e.value());
        assert!(e.attachments.is_empty());
    }
}

#[test]
fn paste_inserts_normalized_line_endings() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = paste_editor(dir.path());
    e.update(paste("line1\r\nline2\rline3"));
    assert_eq!("line1\nline2\nline3", e.value());
    assert!(e.attachments.is_empty(), "small paste should stay inline");
}

/// Go `TestUpdate_CRDelimitedPasteOverLineLimitBecomesAttachment`.
#[test]
fn cr_delimited_paste_over_line_limit_becomes_attachment() {
    let dir = tempfile::tempdir().unwrap();
    let records: Vec<String> = (0..6).map(|i| format!("#1 record {i}")).collect();
    let content = records.join("\r");
    assert!(content.len() <= 500);

    let mut e = paste_editor(dir.path());
    e.update(paste(&content));
    assert_eq!(
        e.attachments.len(),
        1,
        "over the line limit should be buffered"
    );
    assert_eq!(
        "@paste-1",
        e.value(),
        "only the placeholder should be inserted"
    );
    let data = fs::read_to_string(&e.attachments[0].path).unwrap();
    assert_eq!(content.replace('\r', "\n"), data);
    e.cleanup();
}

#[test]
fn oversized_paste_is_buffered_and_expanded_on_send() {
    let dir = tempfile::tempdir().unwrap();
    let big = "x".repeat(501);
    let mut e = paste_editor(dir.path());
    e.update(paste(&big));
    assert_eq!("@paste-1", e.value());
    let att = e.attachments[0].clone();
    assert!(att.is_temp);
    assert!(att.label.starts_with("paste-1 ("), "{}", att.label);

    e.set_value(&format!("see {} please", att.placeholder));
    let cmd = e.prepare_send(false, false, false);
    let msg = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(cmd.run())
        .unwrap();
    let send = msg.downcast_ref::<crate::messages::SendMsg>().unwrap();
    assert_eq!(
        format!("see {big} please"),
        send.content,
        "paste content is inlined"
    );
    assert!(
        send.attachments.is_empty(),
        "pastes are not sent as attachments"
    );
    assert!(
        !Path::new(&att.path).exists(),
        "temp file removed after send"
    );
}

#[test]
fn collect_attachments_reads_and_removes_pastes() {
    let dir = tempfile::tempdir().unwrap();
    let pastes = dir.path().join("pastes");
    let used = create_paste_attachment_in(&pastes, "This is the pasted content", 1).unwrap();
    let unused = create_paste_attachment_in(&pastes, "unused content", 2).unwrap();
    let mut e = new(vec![]);
    e.attachments = vec![used.clone(), unused.clone()];

    let result = e.collect_attachments(&format!("Hello {} world", used.placeholder));
    assert_eq!(result.len(), 1);
    assert_eq!("This is the pasted content", result[0].content);
    assert!(
        result[0].file_path.is_empty(),
        "paste attachments have no file path"
    );
    assert!(!Path::new(&used.path).exists());
    assert!(
        !Path::new(&unused.path).exists(),
        "unused paste file is removed"
    );
    assert!(e.attachments.is_empty());
}

#[test]
fn cleanup_removes_all_paste_files() {
    let dir = tempfile::tempdir().unwrap();
    let pastes = dir.path().join("pastes");
    let a = create_paste_attachment_in(&pastes, "content 1", 1).unwrap();
    let b = create_paste_attachment_in(&pastes, "content 2", 2).unwrap();
    let mut e = new(vec![]);
    e.attachments = vec![a.clone(), b.clone()];
    e.cleanup();
    assert!(!Path::new(&a.path).exists());
    assert!(!Path::new(&b.path).exists());
    assert!(e.attachments.is_empty());
    e.cleanup(); // empty cleanup is a no-op
}

#[test]
fn parse_pasted_files_formats() {
    assert_eq!(None, parse_pasted_files(""));
    assert_eq!(
        Some(s(&["/path/to/file.png"])),
        parse_pasted_files("/path/to/file.png")
    );
    assert_eq!(
        Some(s(&["/path/to/file1.png", "/path/to/file2.jpg"])),
        parse_pasted_files("/path/to/file1.png /path/to/file2.jpg")
    );
    assert_eq!(
        Some(s(&["/path/to/file1.png", "/path/to/file2.jpg"])),
        parse_pasted_files("/path/to/file1.png\n/path/to/file2.jpg")
    );
    assert_eq!(
        Some(s(&["/path/to/file.png"])),
        parse_pasted_files("/path/to/file\0.png")
    );

    assert_eq!(
        Some(s(&["/path/to/my file.png"])),
        unix_parse_pasted_files(r"/path/to/my\ file.png")
    );
    assert_eq!(
        Some(s(&["/path/to/file.png"])),
        unix_parse_pasted_files("/path/to/file.png\\")
    );

    assert_eq!(
        Some(s(&[r"C:\path\to\file.png"])),
        windows_parse_pasted_files(r"C:\path\to\file.png")
    );
    assert_eq!(
        Some(s(&[r"C:\path\my file.png", r"C:\path\other.jpg"])),
        windows_parse_pasted_files(r#""C:\path\my file.png" C:\path\other.jpg"#)
    );
    assert_eq!(
        None,
        windows_parse_pasted_files(r#""C:\path\to\file.png"#),
        "unclosed quote"
    );
    assert_eq!(
        Some(s(&[r"\\server\share\file.png"])),
        windows_parse_pasted_files(r"\\server\share\file.png")
    );

    assert_eq!(
        Some(s(&[r"C:\a.png", r"C:\b.jpg"])),
        windows_terminal_parse_pasted_files(r#""C:\a.png" "C:\b.jpg""#)
    );
    assert_eq!(
        None,
        windows_terminal_parse_pasted_files(r#""C:\a.png" extra"#),
        "text outside quotes"
    );
}

#[test]
fn supported_file_types() {
    for (path, want) in [
        ("/path/to/image.png", true),
        ("/path/to/image.jpg", true),
        ("/path/to/image.JPEG", true),
        ("/path/to/doc.pdf", true),
        ("/path/to/file.txt", false),
        ("/path/to/script.sh", false),
        ("/path/to/noext", false),
    ] {
        assert_eq!(want, is_supported_file_type(path), "{path}");
    }
}

#[test]
fn parse_pasted_files_with_real_files() {
    let dir = tempfile::tempdir().unwrap();
    let f1 = dir.path().join("test1.png").to_string_lossy().to_string();
    let f2 = dir.path().join("test2.jpg").to_string_lossy().to_string();
    fs::write(&f1, "fake png").unwrap();
    fs::write(&f2, "fake jpg").unwrap();
    assert_eq!(
        Some(vec![f1.clone(), f2.clone()]),
        parse_pasted_files(&format!("{f1}\n{f2}"))
    );
    assert_eq!(
        Some(vec![f1.clone(), f2.clone()]),
        parse_pasted_files(&format!("{f1} {f2}"))
    );
}

#[cfg(unix)]
#[test]
fn validate_file_path_security() {
    let dir = tempfile::tempdir().unwrap();
    let regular = dir.path().join("regular.txt");
    fs::write(&regular, "content").unwrap();
    let link = dir.path().join("symlink.txt");
    std::os::unix::fs::symlink(&regular, &link).unwrap();
    let p = |x: &Path| x.to_string_lossy().to_string();

    assert!(validate_file_path(&p(&regular)).is_ok());
    assert!(validate_file_path(&p(&link)).is_err(), "symlink rejected");
    assert!(validate_file_path(&p(&dir.path().join("..").join("etc").join("passwd"))).is_err());
    assert!(validate_file_path(&p(&dir.path().join("nonexistent.txt"))).is_err());
    assert!(
        validate_file_path(&p(dir.path())).is_ok(),
        "callers reject directories"
    );
    assert!(
        validate_file_path("/tmp/app/../../../etc/passwd").is_err(),
        "traversal is rejected before cleaning"
    );
}

#[test]
fn add_file_attachment_size_limit() {
    let dir = tempfile::tempdir().unwrap();
    let exact = dir.path().join("exact5mb.png");
    let under = dir.path().join("under5mb.png");
    fs::write(&exact, vec![0u8; 5 * 1024 * 1024]).unwrap();
    fs::write(&under, vec![0u8; 5 * 1024 * 1024 - 1]).unwrap();
    let mut e = new(vec![]);
    assert!(e
        .add_file_attachment(&format!("@{}", exact.display()))
        .is_err());
    assert!(e
        .add_file_attachment(&format!("@{}", under.display()))
        .is_ok());
}

#[test]
fn drag_drop_files_attach() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.png");
    let b = dir.path().join("b.jpg");
    fs::write(&a, "PNG").unwrap();
    fs::write(&b, "JPG").unwrap();

    let mut e = paste_editor(dir.path());
    e.update(paste(&format!("{} {}", a.display(), b.display())));
    assert_eq!(e.attachments.len(), 2);
    assert!(e.value().contains(&format!("@{}", a.display())));
    assert!(e.value().contains(&format!("@{}", b.display())));
}

#[test]
fn drag_drop_rolls_back_on_partial_failure() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("valid.png");
    let big = dir.path().join("huge.png");
    fs::write(&good, "PNG").unwrap();
    fs::write(&big, vec![0u8; 5 * 1024 * 1024]).unwrap();

    let mut e = paste_editor(dir.path());
    e.update(paste(&format!("{} {}", good.display(), big.display())));
    assert!(
        e.attachments.is_empty(),
        "partial attachments are rolled back"
    );
    assert!(!e.value().contains(&format!("@{}", good.display())));

    let sh = dir.path().join("script.sh");
    fs::write(&sh, "#!/bin/sh").unwrap();
    let text = format!("{} {}", good.display(), sh.display());
    let mut e = paste_editor(dir.path());
    e.update(paste(&text));
    assert!(e.attachments.is_empty(), "unsupported type rolls back");
    assert_eq!(text, e.value(), "the paste falls back to plain text");
}

#[test]
fn drag_drop_rejects_symlinks_and_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = paste_editor(dir.path());
    e.update(paste("../../etc/passwd"));
    assert!(e.attachments.is_empty());

    #[cfg(unix)]
    {
        let real = dir.path().join("real.png");
        let link = dir.path().join("link.png");
        fs::write(&real, "PNG").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut e = paste_editor(dir.path());
        e.update(paste(&link.to_string_lossy()));
        assert!(e.attachments.is_empty());
    }
}

#[test]
fn attach_file_dedupes_and_labels() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("labeled.png");
    fs::write(&file, vec![0u8; 1024]).unwrap();
    let path = file.to_string_lossy().to_string();

    let mut e = new(vec![]);
    e.try_attach_file(&path).unwrap();
    e.try_attach_file(&path).unwrap();
    assert_eq!(
        e.attachments.len(),
        1,
        "duplicate should not create a second attachment"
    );
    assert_eq!(
        format!("labeled.png ({})", crate::human_size::human_size(1024.0)),
        e.attachments[0].label
    );
}
