//! Port of `pkg/concurrent`: generic concurrency-safe containers.

mod buffer;
mod map;
mod mapslice;
mod slice;

pub use buffer::Buffer;
pub use map::Map;
pub use mapslice::map_slice;
pub use slice::Slice;

/// Poison-tolerant locking: a panicking holder must not wedge other users.
pub(crate) fn unpoison<G>(r: std::sync::LockResult<G>) -> G {
    r.unwrap_or_else(|e| e.into_inner())
}
