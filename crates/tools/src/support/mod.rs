//! Local subsets of leaf utilities owned by `crates/support`.
//! `shellpath` re-exports `ruagent_support::shellpath`. `path` stays a local
//! copy: it cleans paths lexically with `/` on every OS, while
//! `ruagent_support::path` follows Go `filepath` (native separators), so a
//! switch changes tool output and test expectations on Windows.

pub mod fsx;
pub mod glob;
pub mod ignore;
pub mod path;
pub mod safety;
pub mod shellpath;
