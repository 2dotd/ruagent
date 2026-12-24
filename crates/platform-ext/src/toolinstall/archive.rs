//! Extraction bounds for release archives (port of `pkg/toolinstall/archive.go`).

/// Conservative bounds that defend against zip-bomb / tar-bomb attacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_archive_compressed: u64,
    pub max_archive_uncompressed: u64,
    pub max_file_uncompressed: u64,
    pub max_archive_entries: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_archive_compressed: 1 << 30,   // 1 GiB
            max_archive_uncompressed: 2 << 30, // 2 GiB
            max_file_uncompressed: 500 << 20,  // 500 MiB
            max_archive_entries: 100_000,
        }
    }
}
