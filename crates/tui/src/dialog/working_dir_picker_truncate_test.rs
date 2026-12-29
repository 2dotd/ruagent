//! Port of `docker-agent/pkg/tui/dialog/working_dir_picker_truncate_test.go`.

use super::truncate_path;
use crate::lipgloss;
use crate::styles;

#[test]
fn truncate_path_keeps_valid_utf8() {
    let path = "/home/user/项目/文档与资料/长期保存的归档目录";
    let cases = [
        (10, "…归档目录"),
        (13, "…存的归档目录"),
        (16, "…保存的归档目录"),
        (19, "…长期保存的归档目录"),
        (20, "…/长期保存的归档目录"),
        (22, "…料/长期保存的归档目录"),
        (25, "…资料/长期保存的归档目录"),
        (28, "…档与资料/长期保存的归档目录"),
    ];
    for (max_width, want) in cases {
        let got = truncate_path(path, max_width);
        assert_eq!(got, want, "maxWidth {max_width}");
    }
}

#[test]
fn truncate_path_measures_display_width() {
    assert_eq!(
        truncate_path("/srv/équipe/données", 19),
        "/srv/équipe/données"
    );
    assert_eq!(
        truncate_path("/home/user/projects/docker-agent", 20),
        "…ojects/docker-agent"
    );
}

#[test]
fn truncate_path_keeps_one_line() {
    for separator in ["\n", "\r"] {
        let path = format!("/home/user/{separator}abcdefghijklmnopqrstuvwxyzAB");
        assert_eq!(truncate_path(&path, 28), "…bcdefghijklmnopqrstuvwxyzAB");
    }
}

#[test]
fn truncate_path_fits_after_tab_expansion() {
    let _guard = styles::test_lock();
    let tail = "a".repeat(27);
    let got = truncate_path(&format!("/\t{tail}"), 28);

    assert!(lipgloss::width(&styles::current().base_style.render(&got)) <= 28);
    assert!(got.ends_with(&tail));
}
