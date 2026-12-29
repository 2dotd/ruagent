//! Port of docker-agent `pkg/workspacemedia`: writes model-generated media
//! into the user's workspace as ordinary, visible files, the same way
//! generated code or text lands there. A pure naming/collision layer: the
//! caller hands it a workspace root, a requested relative path (or a
//! generic fallback name such as "generated"), the bytes, and the MIME
//! type; it returns the exact workspace-relative path it wrote.
//!
//! Guarantees (see `writer.rs` for the rooted-I/O deviation):
//! - Never overwrites: a completed sibling temp file is hard-linked to the
//!   final name, making name selection and publication one atomic
//!   no-replace operation. Any existing entry (including a symlink) means
//!   "taken", so the writer retries with a dash suffix (name-1.ext, ...).
//! - Atomic publish: readers see no final entry or the full content.
//! - Workspace containment: absolute paths, ".." traversal, invalid or
//!   Windows-reserved segments, and symlink escapes are rejected with
//!   [`Error::PathEscape`] rather than followed.
//! - The final extension agrees with the MIME type when the type is known;
//!   a conflicting requested extension is corrected and reported.

mod classify;
mod writer;

pub use classify::{classify_requested_path, requested_basename, PathClass};
pub use writer::{write, Error, WriteResult, ERR_NAME_EXHAUSTED, ERR_PATH_ESCAPE};

#[cfg(test)]
mod classify_test;
#[cfg(test)]
mod writer_test;
