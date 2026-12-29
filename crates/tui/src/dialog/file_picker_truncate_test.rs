//! Port of `docker-agent/pkg/tui/dialog/file_picker_truncate_test.go`.

use super::truncate_dir;
use crate::lipgloss;

#[test]
fn truncate_dir_keeps_valid_utf8() {
    let dir = "/home/user/项目/文档与资料/长期保存的归档目录";
    for content_width in [14, 17, 20, 21, 23, 26, 29] {
        let got = truncate_dir(dir, content_width);
        assert!(
            lipgloss::width(&got) as i32 <= content_width - 4,
            "contentWidth {content_width}: result must fit the content budget"
        );
    }
}

#[test]
fn truncate_dir_short_path_unchanged() {
    assert_eq!(truncate_dir("/tmp/x", 20), "/tmp/x");
}

#[test]
fn truncate_dir_escapes_newlines() {
    let dir = format!("a\n{}", "b".repeat(48));
    let got = truncate_dir(&dir, 52);
    assert!(!got.contains('\n'), "the header must stay on one row");
    assert!(
        lipgloss::width(&got) as i32 <= 48,
        "result must fit the content budget"
    );
}
