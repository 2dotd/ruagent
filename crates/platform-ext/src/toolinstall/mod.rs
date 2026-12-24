//! Port of `pkg/toolinstall` (aqua registry client, version constraints, archive & checksums).
// Allow dead_code while remaining modules (hosts, installer, resolver) are ported.
#![allow(dead_code)]

pub mod archive;
pub mod checksum;
pub mod error;
pub mod expr;
pub mod gotemplate;
pub mod mastersemver;
pub mod paths;
pub mod platform;
pub mod registry;
pub mod versionoverride;
