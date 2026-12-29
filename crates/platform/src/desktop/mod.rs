//! Port of `docker-agent/pkg/desktop`. Only `socket` is ported so far; the
//! rest of the package (detection, login state, backend API) is pending.

pub mod socket;
