//! Port of `docker-agent/pkg/logging`: rotating log file writer.

mod rotate;

pub use rotate::{RotatingFile, RotatingFileOption, DEFAULT_MAX_BACKUPS, DEFAULT_MAX_SIZE};
