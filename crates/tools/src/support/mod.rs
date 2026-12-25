//! Local subsets of leaf utilities owned by `crates/support`.
//! `shellpath` and `path` re-export `ruagent_support::{shellpath, path}`;
//! see `path.rs` for the one documented `expand_env` deviation from Go
//! `os.ExpandEnv` (shell special variables stay literal).

pub mod fsx;
pub mod glob;
pub mod ignore;
pub mod path;
pub mod safety;
pub mod shellpath;
