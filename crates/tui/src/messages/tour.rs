//! Port of `docker-agent/pkg/tui/messages/tour.go`.

/// Starts (or restarts) the interactive getting-started tour (`StartTourMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StartTourMsg;

/// Emitted by the tour component when the tour ends (`TourFinishedMsg`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TourFinishedMsg {
    pub completed: bool,
}
