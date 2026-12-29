//! Port of `cmd/root/mock_script_test.go`.

#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;

fn mock_cli_launcher() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cmd/root/testdata/cli")
}

fn sidecar_path(path: &Path) -> PathBuf {
    let mut sidecar: OsString = path.as_os_str().to_owned();
    sidecar.push(".script");
    sidecar.into()
}

fn write_mock_cli(path: &Path, script: &str) {
    fs::write(sidecar_path(path), script).unwrap();
    symlink(mock_cli_launcher(), path).unwrap();
}

#[test]
fn mock_cli() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("space ' $dir");
    fs::create_dir(&dir).unwrap();

    let first = dir.join("docker");
    let second = dir.join("sbx");
    write_mock_cli(
        &first,
        r#"printf '<%s>\n' "$@"; printf diagnostic >&2; exit 7"#,
    );
    write_mock_cli(&second, r#"exec /bin/sh -c 'printf alternate; exit 9'"#);

    let a = fs::metadata(&first).unwrap();
    let b = fs::metadata(&second).unwrap();
    assert_eq!((a.dev(), a.ino()), (b.dev(), b.ino()));

    let output = Command::new(&first)
        .args(["", "two words", "$(echo literal)"])
        .env_clear()
        .env("PATH", &dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    let mut combined = output.stdout;
    combined.extend(output.stderr);
    assert_eq!(
        String::from_utf8(combined).unwrap(),
        "<>\n<two words>\n<$(echo literal)>\ndiagnostic"
    );

    let output = Command::new(&second)
        .env_clear()
        .env("PATH", &dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(9));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "alternate");
}
