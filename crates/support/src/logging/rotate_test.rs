//! Port of `docker-agent/pkg/logging/rotate_test.go`.

use std::fs;
use std::io::Write;

use super::RotatingFile;

fn with_max_size(size: u64) -> super::RotatingFileOption {
    RotatingFile::with_max_size(size)
}

fn with_max_backups(count: usize) -> super::RotatingFileOption {
    RotatingFile::with_max_backups(count)
}

#[test]
fn test_rotating_file_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.log");

    let mut rf = RotatingFile::new(&path, [with_max_size(100), with_max_backups(2)]).unwrap();

    let data = b"hello world\n";
    let n = rf.write(data).unwrap();
    assert_eq!(n, data.len());

    let content = fs::read(&path).unwrap();
    assert_eq!(content, data);
    rf.close().unwrap();
}

#[test]
fn test_rotating_file_rotate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.log");

    let mut rf = RotatingFile::new(&path, [with_max_size(50), with_max_backups(2)]).unwrap();

    // Write enough data to trigger rotation.
    let data = [b'a'; 30];
    rf.write_all(&data).unwrap();
    // This write should trigger rotation.
    rf.write_all(&data).unwrap();

    // Check that backup file was created.
    let backup_path = format!("{}.1", path.display());
    assert!(
        fs::metadata(&backup_path).is_ok(),
        "backup file should exist"
    );

    // Original file should have new content.
    assert_eq!(fs::read(&path).unwrap(), data);
    // Backup should have old content.
    assert_eq!(fs::read(&backup_path).unwrap(), data);
    rf.close().unwrap();
}

#[test]
fn test_rotating_file_max_backups() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.log");
    let p = path.display().to_string();

    let mut rf = RotatingFile::new(&path, [with_max_size(20), with_max_backups(2)]).unwrap();

    // Write 4 times to trigger multiple rotations.
    for i in 0..4u8 {
        let data = [b'a' + i; 15];
        rf.write_all(&data).unwrap();
    }

    // Should have current file + 2 backups (max_backups=2).
    assert!(fs::metadata(&path).is_ok(), "current file should exist");
    assert!(
        fs::metadata(format!("{p}.1")).is_ok(),
        "backup .1 should exist"
    );
    assert!(
        fs::metadata(format!("{p}.2")).is_ok(),
        "backup .2 should exist"
    );
    // .3 should NOT exist because max_backups=2.
    assert_eq!(
        fs::metadata(format!("{p}.3")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound,
        "backup .3 should not exist"
    );
    rf.close().unwrap();
}

#[test]
fn test_rotating_file_appends_to_existing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.log");

    // Create a file with existing content.
    fs::write(&path, "existing\n").unwrap();

    let mut rf = RotatingFile::new(&path, [with_max_size(1000), with_max_backups(2)]).unwrap();
    rf.write_all(b"new\n").unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "existing\nnew\n");
    rf.close().unwrap();
}

#[test]
fn test_rotating_file_creates_directory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("subdir").join("nested").join("test.log");

    let mut rf = RotatingFile::new(&path, []).unwrap();
    rf.write_all(b"test").unwrap();

    assert!(fs::metadata(&path).is_ok());
    rf.close().unwrap();
}

#[test]
fn test_rotating_file_configured_backups() {
    for count in [1usize, 2, 3] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.log");
        let p = path.display().to_string();
        let mut rf = RotatingFile::new(&path, [with_max_size(1), with_max_backups(count)]).unwrap();
        for _ in 0..count + 2 {
            rf.write_all(b"x").unwrap();
        }
        for i in 1..=count {
            assert!(
                fs::metadata(format!("{p}.{i}")).is_ok(),
                "count {count}: {p}.{i} should exist"
            );
        }
        assert!(
            fs::metadata(format!("{p}.{}", count + 1)).is_err(),
            "count {count}: {p}.{} should not exist",
            count + 1
        );
        rf.close().unwrap();
    }
}
