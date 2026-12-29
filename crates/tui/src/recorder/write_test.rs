//! Port of `docker-agent/pkg/tui/recorder/write_test.go`.

use crate::recorder::new;
use crate::recorder::recorder_test::FakeModel;
use crate::recorder::GenerateOptions;

use super::write_unique_file;

#[test]
fn test_write_unique_file_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("rec");
    let base_str = base.to_str().unwrap();

    let existing = format!("{base_str}_test.go");
    std::fs::write(&existing, "precious").unwrap();

    let path = write_unique_file(base_str, b"generated").unwrap();

    assert_eq!(path, format!("{base_str}_2_test.go"));
    let got = std::fs::read_to_string(&existing).unwrap();
    assert_eq!(got, "precious", "pre-existing file must not be clobbered");
}

#[test]
fn test_write_test_writes_next_to_cassette() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("rec");
    let base_str = base.to_str().unwrap();

    let mut r = new(Box::new(FakeModel::default()));
    let opts = GenerateOptions {
        agent_file: "basic.yaml".into(),
        cassette_path: format!("{base_str}.yaml"),
        test_name: String::new(),
    };
    let path = r.write_test(opts.clone()).unwrap();

    assert_eq!(path, format!("{base_str}_test.go"));
    let got = std::fs::read_to_string(&path).unwrap();
    assert_eq!(got, r.generate_test(opts));
}
