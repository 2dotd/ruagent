//! Port of `pkg/toolinstall` (aqua registry client, version constraints,
//! archive & checksums, installer, resolver, package hosts).

pub mod archive;
pub mod checksum;
pub mod error;
pub mod expr;
pub mod gotemplate;
pub mod hosts;
pub mod installer;
pub mod mastersemver;
pub mod paths;
pub mod platform;
pub mod publish;
pub mod registry;
pub mod resolver;
pub mod versionoverride;
