//! Port of `docker-agent/pkg/profiling` (`profiling.go`, `pprof_server.go`):
//! helpers for CPU and memory profiling.
//!
//! Deviation: Go's profiles come from the Go runtime (`runtime/pprof`,
//! `net/http/pprof`), which has no Rust counterpart without a new profiler
//! dependency. The API, file handling and listener semantics are kept so the
//! `--cpuprofile`/`--memprofile`/`--pprof-addr` flags fail the same way on bad
//! paths or addresses, but no profile data is collected: the files are created
//! empty and the server answers every request with 501.

mod pprof_server;

pub use pprof_server::start_pprof_server;

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// Stops profiling and flushes any buffered data (`Stop`). It must be called
/// when the profiled section of code completes.
pub type Stop = Box<dyn FnOnce() -> io::Result<()> + Send>;

/// Begins CPU and/or memory profiling based on the provided file paths
/// (`Start`). Pass an empty string to skip the corresponding profile. The
/// returned [`Stop`] must be called to finalise the profiles.
pub fn start(cpu_profile: &str, mem_profile: &str) -> io::Result<Stop> {
    let mut closers: Vec<Box<dyn FnOnce() -> io::Result<()> + Send>> = Vec::new();

    if !cpu_profile.is_empty() {
        let f = create_profile(cpu_profile)
            .map_err(|e| wrap(e, "failed to create CPU profile"))?;
        tracing::warn!(path = cpu_profile, "CPU profiling is not supported; the profile will be empty");
        closers.push(Box::new(move || f.sync_all().or(Ok(()))));
    }

    if !mem_profile.is_empty() {
        let path = mem_profile.to_string();
        closers.push(Box::new(move || {
            create_profile(&path).map_err(|e| wrap(e, "failed to create memory profile"))?;
            tracing::warn!(path = %path, "memory profiling is not supported; the profile will be empty");
            Ok(())
        }));
    }

    Ok(Box::new(move || {
        // Run in reverse order so the CPU profile is stopped before the
        // memory profile is written.
        let mut errs = Vec::new();
        for close in closers.into_iter().rev() {
            if let Err(e) = close() {
                errs.push(e.to_string());
            }
        }
        if errs.is_empty() {
            Ok(())
        } else {
            // Go errors.Join: newline-separated.
            Err(io::Error::other(errs.join("\n")))
        }
    }))
}

fn create_profile(path: impl AsRef<Path>) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn wrap(e: io::Error, msg: &str) -> io::Error {
    io::Error::new(e.kind(), format!("{msg}: {e}"))
}

#[cfg(test)]
#[path = "profiling_test.rs"]
mod profiling_test;
