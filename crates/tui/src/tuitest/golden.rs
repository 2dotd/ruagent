//! Port of `tuitest/golden.go`. Go's `-tuitest.update` flag is the
//! `RUAGENT_TUITEST_UPDATE` environment variable.

use std::path::Path;

use super::Driver;

impl Driver {
    /// Compares the latest frame with `<golden_dir>/<name>.golden`.
    pub fn assert_golden(&self, name: &str) -> &Self {
        assert_golden(&self.golden_dir, name, &self.frame());
        self
    }
}

/// Compares `actual` with `<dir>/<name>.golden`, or rewrites it when
/// `RUAGENT_TUITEST_UPDATE` is set.
pub fn assert_golden(dir: &Path, name: &str, actual: &str) {
    let path = dir.join(format!("{name}.golden"));
    if std::env::var_os("RUAGENT_TUITEST_UPDATE").is_some() {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).expect("tuitest: creating golden dir");
        }
        std::fs::write(&path, actual).expect("tuitest: writing golden");
        eprintln!("tuitest: wrote golden {}", path.display());
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "tuitest: reading golden {}: {e}\nrun with RUAGENT_TUITEST_UPDATE=1 to create it",
            path.display()
        )
    });
    assert!(
        want == actual,
        "tuitest: frame does not match golden {}\nrun with RUAGENT_TUITEST_UPDATE=1 to accept the change\n--- want ---\n{want}\n--- got ---\n{actual}",
        path.display()
    );
}
