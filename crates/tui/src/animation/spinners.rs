//! Port of docker-agent `pkg/tui/animation/spinners.go`: duration-aware
//! spinner animation with a default wall-clock cadence.

use std::sync::LazyLock;
use std::time::Duration;

use super::durations::{
    CARD_SPINNER_FRAME_DURATION, CHAT_SPINNER_FRAME_DURATION, DEFAULT_SPINNER_FRAME_DURATION,
};

/// `Frames`: an ordered set of spinner characters.
#[derive(Debug, Clone, Default)]
pub struct Frames(Vec<String>);

impl Frames {
    pub fn new(frames: Vec<String>) -> Self {
        Frames(frames)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `Frames.TimedFrame`: the frame at elapsed time; empty when there
    /// are no frames.
    pub fn timed_frame(&self, elapsed: Duration, frame_duration: Duration) -> &str {
        if self.0.is_empty() {
            return "";
        }
        let index = self.timed_frame_index(elapsed, frame_duration);
        self.0[index].as_str()
    }

    /// `Frames.TimedFrameIndex`.
    pub fn timed_frame_index(&self, elapsed: Duration, frame_duration: Duration) -> usize {
        if self.0.is_empty() {
            return 0;
        }
        timed_step(elapsed, frame_duration) % self.0.len()
    }

    /// Element access for consumers that pre-render frames (the
    /// `spinner` component's styled-frame cache). Go slices `Frames`
    /// internally; this exposes the same indexing.
    pub fn get(&self, index: usize) -> Option<&str> {
        self.0.get(index).map(String::as_str)
    }
}

impl From<Vec<String>> for Frames {
    fn from(frames: Vec<String>) -> Self {
        Frames(frames)
    }
}

impl<const N: usize> From<[&str; N]> for Frames {
    fn from(frames: [&str; N]) -> Self {
        Frames(frames.into_iter().map(String::from).collect())
    }
}

impl IntoIterator for Frames {
    type Item = String;
    type IntoIter = std::vec::IntoIter<String>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// `TimedStep`: the zero-based discrete step at elapsed time.
pub fn timed_step(elapsed: Duration, frame_duration: Duration) -> usize {
    let frame_duration = if frame_duration.is_zero() {
        DEFAULT_SPINNER_FRAME_DURATION
    } else {
        frame_duration
    };
    (elapsed.as_nanos() / frame_duration.as_nanos()) as usize
}

/// `Spinner`: an ordered animation with a default wall-clock cadence.
#[derive(Debug, Clone)]
pub struct Spinner {
    frames: Frames,
    frame_duration: Duration,
}

impl Spinner {
    /// `NewSpinner`: creates a duration-aware spinner from raw frames.
    pub fn new(frames: Frames, frame_duration: Duration) -> Self {
        let frame_duration = if frame_duration.is_zero() {
            DEFAULT_SPINNER_FRAME_DURATION
        } else {
            frame_duration
        };
        Spinner {
            frames,
            frame_duration,
        }
    }

    /// `Spinner.FrameAt`.
    pub fn frame_at(&self, elapsed: Duration) -> &str {
        self.frames.timed_frame(elapsed, self.frame_duration)
    }

    /// `Spinner.FrameEveryAt`.
    pub fn frame_every_at(&self, elapsed: Duration, frame_duration: Duration) -> &str {
        self.frames.timed_frame(elapsed, frame_duration)
    }

    /// `Spinner.FrameIndexAt`.
    pub fn frame_index_at(&self, elapsed: Duration) -> usize {
        self.frames.timed_frame_index(elapsed, self.frame_duration)
    }

    /// `Spinner.FrameIndexEveryAt`.
    pub fn frame_index_every_at(&self, elapsed: Duration, frame_duration: Duration) -> usize {
        self.frames.timed_frame_index(elapsed, frame_duration)
    }

    /// `Spinner.StepAt`.
    pub fn step_at(&self, elapsed: Duration) -> usize {
        timed_step(elapsed, self.frame_duration)
    }

    /// `Spinner.StepEveryAt`.
    pub fn step_every_at(&self, elapsed: Duration, frame_duration: Duration) -> usize {
        timed_step(elapsed, frame_duration)
    }

    /// `Spinner.Frames`: a clone of the spinner's frames.
    pub fn frames(&self) -> Frames {
        self.frames.clone()
    }

    /// `Spinner.DefaultFrameDuration`.
    pub fn default_frame_duration(&self) -> Duration {
        self.frame_duration
    }

    /// `Spinner.Len`.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

const BRAILLE: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// `Chat`: the default chat/tool activity spinner.
pub static CHAT: LazyLock<Spinner> = LazyLock::new(|| {
    Spinner::new(Frames::from(BRAILLE), CHAT_SPINNER_FRAME_DURATION)
});

/// `TabBusy`: the compact tab-busy spinner (one-cell braille, card cadence).
pub static TAB_BUSY: LazyLock<Spinner> = LazyLock::new(|| {
    Spinner::new(Frames::from(BRAILLE), CARD_SPINNER_FRAME_DURATION)
});

/// `Card`: the compact activity indicator spinner.
pub static CARD: LazyLock<Spinner> = LazyLock::new(|| {
    Spinner::new(
        Frames::from(["◓", "◑", "◒", "◐"]),
        CARD_SPINNER_FRAME_DURATION,
    )
});