//! Port of docker-agent `pkg/tui/animation/durations.go`: canonical
//! animation durations shared across the TUI.

use std::time::Duration;

/// `MediumDuration`: the canonical medium transition duration.
pub const MEDIUM_DURATION: Duration = Duration::from_millis(500);

/// `ShortDuration`: the canonical short transition duration.
pub const SHORT_DURATION: Duration = Duration::from_millis(350);

/// `FastDuration`: the canonical fast hover and fade transition duration.
pub const FAST_DURATION: Duration = Duration::from_millis(150);

/// `LoadingMinDuration`: the minimum on-screen time for a loading
/// placeholder before it can be replaced with real content.
pub const LOADING_MIN_DURATION: Duration = Duration::from_millis(250);

/// `DefaultSpinnerFrameDuration`: the fallback cadence for catalog
/// spinners that do not need a specialized speed.
pub const DEFAULT_SPINNER_FRAME_DURATION: Duration = Duration::from_millis(100);

/// `ChatSpinnerFrameDuration`: the default cadence for chat/tool activity
/// spinners.
pub const CHAT_SPINNER_FRAME_DURATION: Duration = Duration::from_millis(100);

/// `CardSpinnerFrameDuration`: the default cadence for compact activity
/// indicators.
pub const CARD_SPINNER_FRAME_DURATION: Duration = Duration::from_millis(125);

/// `WaitingSpinnerFrameDuration`: the default cadence for attention/waiting
/// indicators.
pub const WAITING_SPINNER_FRAME_DURATION: Duration = Duration::from_millis(100);

/// `BoardSpinnerFrameDuration`: the cadence for busy board cards.
pub const BOARD_SPINNER_FRAME_DURATION: Duration = Duration::from_millis(120);

/// `TransferRailStepDuration`: the dwell on each cell of the
/// agent-transfer rail (`2 * (time.Second / 14)`).
pub const TRANSFER_RAIL_STEP_DURATION: Duration = Duration::from_nanos(2 * (1_000_000_000 / 14));

/// `TranscriptSlackRowDuration`: the time to remove one blank row at the
/// tail (`time.Second / 14`).
pub const TRANSCRIPT_SLACK_ROW_DURATION: Duration = Duration::from_nanos(1_000_000_000 / 14);

/// `SpinnerLightStepDuration`: the default cadence for the loading text
/// highlight sweep in the reusable spinner component.
pub const SPINNER_LIGHT_STEP_DURATION: Duration = Duration::from_millis(100);

/// `SpinnerLightPauseDuration`: the default dwell before the loading text
/// highlight reverses direction.
pub const SPINNER_LIGHT_PAUSE_DURATION: Duration = Duration::from_millis(600);