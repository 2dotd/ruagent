//! Port of `rootFlags.setupLogging` (`cmd/root/root.go`): with `--debug`,
//! debug records go to `--log-file` (default `<data-dir>/cagent.debug.log`)
//! through the rotating writer; without it nothing is logged.
//!
//! Deviation: tracing's global subscriber can be installed once per
//! process, so a second `setup_logging` call keeps the first sink.

use std::path::PathBuf;
use std::sync::Arc;

use ruagent_support::logging::RotatingFile;

use crate::compat::paths;

/// Shares one rotating file across the subscriber's writer handles.
#[derive(Clone)]
struct SharedLog(Arc<RotatingFile>);

impl std::io::Write for SharedLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        (&*self.0).write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        (&*self.0).flush()
    }
}

/// Go `cmp.Or(strings.TrimSpace(logFilePath), <data-dir>/cagent.debug.log)`.
pub fn debug_log_path(log_file: &str) -> PathBuf {
    let trimmed = log_file.trim();
    if trimmed.is_empty() {
        paths::data_dir().join("cagent.debug.log")
    } else {
        PathBuf::from(trimmed)
    }
}

/// Go `setupLogging`. An unopenable log file is an error; the caller warns
/// and keeps logging disabled (debug records never stream to stderr).
pub fn setup_logging(debug: bool, log_file: &str) -> std::io::Result<()> {
    if !debug {
        return Ok(());
    }
    let path = debug_log_path(log_file);
    let file = RotatingFile::new(&path, [])
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    let log = SharedLog(Arc::new(file));
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(move || log.clone())
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestUnwritableDebugLogDoesNotStreamToStderr`: opening a
    /// directory as the log fails with an error naming the path.
    #[test]
    fn unwritable_debug_log_reports_path() {
        let dir = tempfile::TempDir::new().unwrap();
        let err = setup_logging(true, dir.path().to_str().unwrap()).unwrap_err();
        assert!(
            err.to_string().contains(dir.path().to_str().unwrap()),
            "{err}"
        );
        assert!(setup_logging(false, dir.path().to_str().unwrap()).is_ok());
    }

    #[test]
    fn debug_log_path_defaults_to_data_dir() {
        assert_eq!(debug_log_path("  /tmp/x.log "), PathBuf::from("/tmp/x.log"));
        assert!(debug_log_path("").ends_with("cagent.debug.log"));
    }
}
