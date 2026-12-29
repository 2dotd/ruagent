//! Shared reducer helpers: timestamp arithmetic and the `SessionStatus`
//! bitset helpers (Go `reducers.go` "ReduceOutcome" + "Status helpers").

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};

use crate::ahphost::types::{SessionInputRequest, SessionStatus};

/// Go `addMillisecondsToTimestamp`. Panics on an invalid timestamp or an
/// overflowing duration, exactly like the Go reducer.
pub(super) fn add_milliseconds_to_timestamp(timestamp: &str, duration: i64) -> String {
    let start = DateTime::parse_from_rfc3339(timestamp)
        .unwrap_or_else(|_| panic!("invalid ISO 8601 timestamp: {timestamp}"));
    // Go multiplies into a nanosecond `time.Duration` (int64) and panics on overflow.
    if duration.checked_mul(1_000_000).is_none() {
        panic!("timestamp duration overflows time.Duration");
    }
    let end = start
        .checked_add_signed(TimeDelta::milliseconds(duration))
        .unwrap_or_else(|| panic!("timestamp duration overflows time.Duration"));
    end.with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Go `statusActivityMask`: the mutually-exclusive activity bits (0–4).
pub(super) const STATUS_ACTIVITY_MASK: u32 = (1 << 5) - 1;

/// Go `status &^ mask`.
pub(super) fn and_not(status: SessionStatus, mask: u32) -> SessionStatus {
    SessionStatus(status.0 & !mask)
}

/// Go `withStatusFlag`.
pub(super) fn with_status_flag(
    status: SessionStatus,
    flag: SessionStatus,
    set: bool,
) -> SessionStatus {
    if set {
        status.or(flag)
    } else {
        and_not(status, flag.0)
    }
}

/// Go `awaitsUser`: client-executed tool calls are delegated work, not a
/// prompt, so they never mark the session as awaiting the user.
pub(super) fn awaits_user(request: &SessionInputRequest) -> bool {
    !matches!(request, SessionInputRequest::ToolClientExecution(_))
}

/// Go `withInputNeededStatus`: reflects the session input queue into the
/// activity bits. InputNeeded implies InProgress, so draining the queue
/// clears only the input-needed-specific bit.
pub(super) fn with_input_needed_status(
    status: SessionStatus,
    input_needed: &[SessionInputRequest],
) -> SessionStatus {
    if input_needed.iter().any(awaits_user) {
        return and_not(status, STATUS_ACTIVITY_MASK).or(SessionStatus::INPUT_NEEDED);
    }
    and_not(
        status,
        SessionStatus::INPUT_NEEDED.0 & !SessionStatus::IN_PROGRESS.0,
    )
}
