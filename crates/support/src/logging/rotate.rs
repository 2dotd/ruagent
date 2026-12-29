//! Port of `docker-agent/pkg/logging/rotate.go`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 10MB (`DefaultMaxSize`).
pub const DEFAULT_MAX_SIZE: u64 = 10 * 1024 * 1024;
/// `DefaultMaxBackups`.
pub const DEFAULT_MAX_BACKUPS: usize = 3;

/// Writer that rotates log files when they exceed a size limit
/// (`RotatingFile`). `Write` is implemented for `&RotatingFile` too, so one
/// instance can be shared across threads like Go's mutex-guarded writer.
#[derive(Debug)]
pub struct RotatingFile {
    path: PathBuf,
    max_size: u64,
    max_backups: usize,
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    file: Option<File>,
    size: u64,
}

/// Configures a [`RotatingFile`] (`Option`).
pub type RotatingFileOption = Box<dyn FnOnce(&mut RotatingFile)>;

impl RotatingFile {
    /// Creates a new rotating file writer (`NewRotatingFile`), creating the
    /// parent directory with 0700 permissions.
    pub fn new(
        path: impl AsRef<Path>,
        opts: impl IntoIterator<Item = RotatingFileOption>,
    ) -> io::Result<Self> {
        let mut r = RotatingFile {
            path: path.as_ref().to_path_buf(),
            max_size: DEFAULT_MAX_SIZE,
            max_backups: DEFAULT_MAX_BACKUPS,
            state: Mutex::new(State {
                file: None,
                size: 0,
            }),
        };
        for opt in opts {
            opt(&mut r);
        }

        if let Some(dir) = r.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            create_dir_all_private(dir)?;
        }

        let (file, size) = open_file(&r.path)?;
        {
            let st = r.state.get_mut().unwrap_or_else(|e| e.into_inner());
            st.file = Some(file);
            st.size = size;
        }
        Ok(r)
    }

    fn write_locked(&self, p: &[u8]) -> io::Result<usize> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.size + p.len() as u64 > self.max_size {
            self.rotate(&mut st)?;
        }
        let file = st
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("rotating file is closed"))?;
        let n = file.write(p)?;
        st.size += n as u64;
        Ok(n)
    }

    /// Closes the current file (`Close`).
    pub fn close(&self) -> io::Result<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // Dropping the handle closes it; Go's Close does not fsync either.
        st.file = None;
        Ok(())
    }

    fn rotate(&self, st: &mut State) -> io::Result<()> {
        st.file = None;

        // Remove the oldest backup if it exists.
        let _ = fs::remove_file(self.backup(self.max_backups));

        // Shift existing backups: .2 -> .3, .1 -> .2, etc.
        for i in (1..self.max_backups).rev() {
            let _ = fs::rename(self.backup(i), self.backup(i + 1));
        }

        // Rename current log to .1.
        if let Err(e) = fs::rename(&self.path, self.backup(1)) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(e);
            }
        }

        st.size = 0;
        let (file, size) = open_file(&self.path)?;
        st.file = Some(file);
        st.size = size;
        Ok(())
    }

    fn backup(&self, n: usize) -> PathBuf {
        let mut s = self.path.clone().into_os_string();
        s.push(format!(".{n}"));
        PathBuf::from(s)
    }

    #[cfg(test)]
    pub(crate) fn with_max_size(size: u64) -> RotatingFileOption {
        Box::new(move |r| r.max_size = size)
    }

    #[cfg(test)]
    pub(crate) fn with_max_backups(count: usize) -> RotatingFileOption {
        Box::new(move |r| r.max_backups = count)
    }
}

fn open_file(path: &Path) -> io::Result<(File, u64)> {
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

fn create_dir_all_private(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

impl Write for &RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_locked(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Write for RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_locked(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "rotate_test.rs"]
mod rotate_test;
