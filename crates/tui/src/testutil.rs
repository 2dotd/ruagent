//! Golden-file helper mirroring `gotest.tools/v3/golden.Assert`: compares
//! byte for byte against the Go-generated file. Goldens are never rewritten
//! by the Rust suite because the Go output is the target.

use std::path::PathBuf;

pub fn assert_golden(dir: &str, name: &str, actual: &str) {
    let path: PathBuf = [env!("CARGO_MANIFEST_DIR"), dir, &format!("{name}.golden")]
        .iter()
        .collect();
    let expected = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let expected = String::from_utf8(expected).expect("golden is UTF-8");
    pretty_assertions::assert_eq!(actual, expected, "golden mismatch: {name}");
}
