//! Temporary stand-ins and adapters for APIs owned by other crates. Each
//! module is deleted once its real counterpart is exported (see
//! docs/port/cli.md "Deviations").

pub mod environment;
pub mod path;
pub mod paths;
pub mod references;
pub mod safety;
