//! Port of `docker-agent/pkg/leantui/side_query.go`.

/// Carries a finished `/btw` answer back to the main loop (`sideQueryDone`).
#[derive(Debug, Clone)]
pub struct SideQueryDone {
    pub generation: u64,
    pub answer: String,
    pub err: Option<String>,
}
