//! Port of `docker-agent/pkg/tui/recorder/write.go`: writes a draft test next
//! to the cassette without overwriting an existing test.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};

use super::{GenerateOptions, Recorder};

impl Recorder {
    /// Writes a draft test next to the cassette without overwriting an
    /// existing test (`WriteTest`). Like `generate_test`, it must be called
    /// after the program stops.
    pub fn write_test(&mut self, opts: GenerateOptions) -> io::Result<String> {
        let base = opts
            .cassette_path
            .strip_suffix(".yaml")
            .unwrap_or(&opts.cassette_path)
            .to_string();
        let src = self.generate_test(opts);
        write_unique_file(&base, src.as_bytes())
    }
}

/// Writes `content` to `<base>_test.go`, or `<base>_N_test.go` when that
/// already exists, and never overwrites (`writeUniqueFile`): `--record` paths
/// are user-controlled, so silently clobbering an unrelated `*_test.go` would
/// be destructive.
fn write_unique_file(base: &str, content: &[u8]) -> io::Result<String> {
    for n in 1..=100 {
        let path = if n == 1 {
            format!("{base}_test.go")
        } else {
            format!("{base}_{n}_test.go")
        };
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = match options.open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        // Remove on failure: a leftover empty file would permanently occupy
        // this O_EXCL slot on every subsequent --record run.
        if let Err(e) = f.write_all(content) {
            drop(f);
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        if let Err(e) = f.flush() {
            drop(f);
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        drop(f);
        return Ok(path);
    }
    Err(io::Error::other(format!(
        "no available file name for {base}_test.go"
    )))
}

#[cfg(test)]
#[path = "write_test.rs"]
mod write_test;
