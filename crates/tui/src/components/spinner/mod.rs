//! Port of `pkg/tui/components/spinner`: a theme-aware animated
//! spinner with an optional sweeping light over the message text.
//!
//! Go returns the unexported `*spinner` behind the `Spinner` interface;
//! this port exposes the concrete type as [`Spinner`]. Go's
//! `animation.Spinner` is imported as [`AnimSpinner`] to avoid the name
//! collision. Go's `newSpinner` panics on a nil runtime; the type
//! system makes that unreachable here (the runtime is always
//! `Arc`-bound, like `animation::Subscription`).
//!
//! Go copies a `*spinner` by pointer, so copies share one
//! `animation.Subscription`. Rust clones share it through
//! `Arc<Mutex<Subscription>>` to preserve the same lifecycle
//! semantics (stopping any copy stops the shared subscription).

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rand::Rng;

use crate::animation::{
    progress_at, Frames, Runtime, Subscription, TickMsg, CHAT, CHAT_SPINNER_FRAME_DURATION,
    SPINNER_LIGHT_PAUSE_DURATION, SPINNER_LIGHT_STEP_DURATION,
};
use crate::animation::Spinner as AnimSpinner;
use crate::core::layout::{Model, Sizeable};
use crate::lipgloss::Style;
use crate::styles;
use crate::tea::{Cmd, Msg};

/// Go's `spinner.Mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// `ModeBoth`: spinner dots plus a light sweep across the message.
    #[default]
    Both,
    /// `ModeSpinnerOnly`: dots only, no message.
    SpinnerOnly,
}

/// Go's `spinnerFrameDuration`.
const SPINNER_FRAME_DURATION: Duration = CHAT_SPINNER_FRAME_DURATION;

/// Go's `defaultMessages`.
const DEFAULT_MESSAGES: [&str; 27] = [
    "Working",
    "Reticulating splines",
    "Computing",
    "Thinking",
    "Processing",
    "Analyzing",
    "Calibrating",
    "Initializing",
    "Generating",
    "Evaluating",
    "Synthesizing",
    "Optimizing",
    "Consulting the oracle",
    "Summoning electrons",
    "Warming up the flux capacitor",
    "Reversing the polarity",
    "Spinning up the hamster wheels",
    "Herding cats",
    "Untangling yarn",
    "Aligning the cosmos",
    "Brewing digital coffee",
    "Wrangling bits and bytes",
    "Charging the crystals",
    "Consulting the rubber duck",
    "Feeding the gremlins",
    "Polishing the pixels",
    "Calibrating the thrusters",
];

/// Go's `math.Nextafter(x, math.Inf(1))` for the finite non-negative
/// values used here: bumping the bit pattern by one yields the next
/// representable f64 above `x` (the light sweep uses it so products
/// that land a ulp below an integer boundary still floor to it).
fn next_up(x: f64) -> f64 {
    f64::from_bits(x.to_bits() + 1)
}

/// Go's `spinner` struct behind the `Spinner` interface.
#[derive(Clone)]
pub struct Spinner {
    ar: Arc<Runtime>,
    /// Shared across clones (see module docs).
    anim_sub: Arc<Mutex<Subscription>>,
    dots_style: Arc<dyn Fn() -> Style + Send + Sync>,
    themed: bool,
    frame_theme: Option<[Style; 4]>,
    spinner_anim: AnimSpinner,
    spinner_frames: Frames,
    styled_spinner_frames: Vec<String>,
    mode: Mode,
    current_message: String,
    light_started_at: Duration,
}

impl Spinner {
    /// Go's `New`.
    pub fn new(ar: Arc<Runtime>, mode: Mode, dots_style: Style) -> Spinner {
        Spinner::new_with_animation(ar, mode, dots_style, AnimSpinner::clone(&CHAT))
    }

    /// Go's `NewThemed`: re-renders the styled frames whenever the
    /// current spinner palette changes.
    pub fn new_themed(
        ar: Arc<Runtime>,
        mode: Mode,
        dots_style: impl Fn() -> Style + Send + Sync + 'static,
    ) -> Spinner {
        new_spinner(ar, mode, Arc::new(dots_style), AnimSpinner::clone(&CHAT), true)
    }

    /// Go's `NewWithFrames`: creates a spinner that animates using the
    /// provided frame set. If `frames` is empty, `CHAT` is used.
    pub fn new_with_frames(
        ar: Arc<Runtime>,
        mode: Mode,
        dots_style: Style,
        frames: Frames,
    ) -> Spinner {
        if frames.is_empty() {
            return Spinner::new_with_animation(ar, mode, dots_style, AnimSpinner::clone(&CHAT));
        }
        Spinner::new_with_animation(
            ar,
            mode,
            dots_style,
            AnimSpinner::new(frames, SPINNER_FRAME_DURATION),
        )
    }

    /// Go's `NewWithAnimation`: uses the provided duration-aware
    /// animation. If `anim` has no frames, `CHAT` is used.
    pub fn new_with_animation(
        ar: Arc<Runtime>,
        mode: Mode,
        dots_style: Style,
        anim: AnimSpinner,
    ) -> Spinner {
        new_spinner(ar, mode, Arc::new(move || dots_style.clone()), anim, false)
    }

    /// Go's `Reset`: a fresh spinner on the same runtime, mode, dots
    /// style and animation (new, inactive subscription).
    pub fn reset(&self) -> Spinner {
        new_spinner(
            Arc::clone(&self.ar),
            self.mode,
            Arc::clone(&self.dots_style),
            self.spinner_anim.clone(),
            self.themed,
        )
    }

    /// Go's `SetMessage`: replaces the current spinner text and resets
    /// the light sweep baseline.
    pub fn set_message(&mut self, msg: String) {
        self.current_message = msg;
        self.light_started_at = self.ar.now();
    }

    /// Go's `Stop`: unregisters the spinner from the animation
    /// coordinator. Call when the spinner is no longer active/visible.
    pub fn stop(&self) {
        self.anim_sub.lock().unwrap().stop();
    }

    /// Go's `RawFrame`: the unstyled frame at the current elapsed time.
    pub fn raw_frame(&self) -> &str {
        let index = self.spinner_anim.frame_index_at(self.ar.now());
        self.spinner_frames.get(index).unwrap_or("")
    }

    /// Go's `UpdateTick`: reports whether this tick changed visible
    /// output, marking the tick dirty when it did.
    pub fn update_tick(&self, tick: &TickMsg) -> bool {
        let (before, after) = tick.elapsed_bounds();
        let mut changed =
            self.spinner_anim.frame_index_at(before) != self.spinner_anim.frame_index_at(after);
        if self.mode == Mode::Both
            && self.light_position_at(before) != self.light_position_at(after)
        {
            changed = true;
        }
        if changed {
            tick.mark_dirty();
        }
        changed
    }

    /// Go's `lightPositionAt`: the sweep head position (negative =
    /// before the message) at `elapsed`.
    fn light_position_at(&self, elapsed: Duration) -> isize {
        const LEFT: isize = -3;
        const TURN: isize = LEFT - 1;
        let right = self.current_message.chars().count() as isize + 3;
        let outbound = SPINNER_LIGHT_STEP_DURATION * (right - LEFT) as u32;
        let back = SPINNER_LIGHT_STEP_DURATION * (right - TURN) as u32;
        let cycle = outbound + SPINNER_LIGHT_PAUSE_DURATION + back + SPINNER_LIGHT_STEP_DURATION;
        // Go's `phase := max(0, elapsed-s.lightStartedAt) % cycle` is
        // nanos arithmetic on `time.Duration`; std's Duration has no
        // `Rem`, so reduce in nanos (cycle is far below u64::MAX ns).
        let phase = Duration::from_nanos(
            (elapsed.saturating_sub(self.light_started_at).as_nanos() % cycle.as_nanos()) as u64,
        );
        if phase < outbound {
            let progress = progress_at(phase, outbound, None);
            LEFT + next_up(progress * (right - LEFT) as f64).floor() as isize
        } else if phase < outbound + SPINNER_LIGHT_PAUSE_DURATION {
            right
        } else {
            let progress =
                progress_at(phase - outbound - SPINNER_LIGHT_PAUSE_DURATION, back, None);
            right - next_up(progress * (right - TURN) as f64).floor() as isize
        }
    }

    /// Go's `renderFrames`: pre-renders every frame with the current
    /// dots style and remembers the palette they were built from.
    fn render_frames(&mut self, theme: &[Style; 4]) {
        let style = (self.dots_style)();
        for i in 0..self.spinner_frames.len() {
            let frame = self.spinner_frames.get(i).unwrap_or("");
            self.styled_spinner_frames[i] = style.render(frame);
        }
        self.frame_theme = Some(theme.clone());
    }

    /// Go's `renderMessage`: the message with the light sweep applied,
    /// brightness falling off with distance from the sweep head.
    fn render_message(&self, light_styles: &[Style; 4]) -> String {
        let mut out = String::new();
        let position = self.light_position_at(self.ar.now());
        let max_dist = (light_styles.len() - 1) as isize;
        for (i, ch) in self.current_message.char_indices() {
            let i = i as isize;
            let dist = (i - position).max(position - i).min(max_dist) as usize;
            out.push_str(&light_styles[dist].render(&ch.to_string()));
        }
        out
    }
}

/// Go's `newSpinner`.
fn new_spinner(
    ar: Arc<Runtime>,
    mode: Mode,
    dots_style: Arc<dyn Fn() -> Style + Send + Sync>,
    anim: AnimSpinner,
    themed: bool,
) -> Spinner {
    let anim = if anim.frames().is_empty() {
        AnimSpinner::clone(&CHAT)
    } else {
        anim
    };
    let spinner_frames = anim.frames();
    let frame_count = spinner_frames.len();
    let mut s = Spinner {
        ar: Arc::clone(&ar),
        anim_sub: Arc::new(Mutex::new(Subscription::new(ar))),
        dots_style,
        themed,
        frame_theme: None,
        spinner_anim: anim,
        spinner_frames,
        styled_spinner_frames: vec![String::new(); frame_count],
        mode,
        current_message: DEFAULT_MESSAGES[rand::thread_rng().gen_range(0..DEFAULT_MESSAGES.len())]
            .to_string(),
        light_started_at: Duration::ZERO,
    };
    s.render_frames(&styles::current_spinner_palette());
    s
}

impl Model for Spinner {
    /// Go's `Init`: registers with the animation coordinator; starts
    /// the global tick when this is the first active animation.
    fn init(&mut self) -> Cmd {
        let active = self.anim_sub.lock().unwrap().is_active();
        if !active {
            self.light_started_at = self.ar.now();
        }
        self.anim_sub.lock().unwrap().start()
    }

    /// Go's `Update`: consumes animation ticks; everything else is a
    /// no-op (Go returns the model plus a nil command).
    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(tick) = msg.downcast_ref::<TickMsg>() {
            self.update_tick(tick);
        }
        Cmd::none()
    }

    /// Go's `View`.
    fn view(&mut self) -> String {
        let theme = styles::current_spinner_palette();
        // Value comparison instead of Go's pointer comparison: the
        // styled frames depend only on palette values, so identical
        // values skip the rebuild with identical output.
        if self.themed && self.frame_theme.as_ref() != Some(&theme) {
            self.render_frames(&theme);
        }
        let index = self.spinner_anim.frame_index_at(self.ar.now());
        let dots = self
            .styled_spinner_frames
            .get(index)
            .map(String::as_str)
            .unwrap_or("");
        if self.mode == Mode::SpinnerOnly {
            return dots.to_string();
        }
        format!("{dots} {}", self.render_message(&theme))
    }
}

impl Sizeable for Spinner {
    /// Go's `SetSize(_, _)` ignores sizing.
    fn set_size(&mut self, _width: usize, _height: usize) -> Cmd {
        Cmd::none()
    }
}