//! Port of docker-agent `pkg/tui/animation/hover.go`: independent
//! fade-in/fade-out hover transitions keyed by `K` behind a single shared
//! runtime subscription.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use super::coordinator::Runtime;
use super::subscription::Subscription;
use super::transition::{linear, progress_at, EasingFunc};
use crate::tea::Cmd;

struct HoverItem {
    started_at: Duration,
    from: f64,
    to: f64,
    running: bool,
}

impl Default for HoverItem {
    fn default() -> Self {
        HoverItem {
            started_at: Duration::ZERO,
            from: 0.0,
            to: 0.0,
            running: false,
        }
    }
}

/// `HoverFade[K]`: tracks independent fade-in/fade-out hover transitions
/// keyed by `K` behind a single shared Runtime subscription. A missing
/// runtime (`None`, Go's nil) makes all operations safe no-ops.
///
/// Go skips zero-valued target keys; the Rust port requires
/// `K: Default` and skips `K::default()` the same way. Go's variadic
/// `Set(targets ...K)` maps to a slice.
pub struct HoverFade<K> {
    ar: Option<Arc<Runtime>>,
    sub: Option<Subscription>,
    duration: Duration,
    easing: EasingFunc,
    items: HashMap<K, HoverItem>,
}

impl<K> HoverFade<K>
where
    K: std::hash::Hash + Eq + Clone + Default,
{
    /// `NewHoverFade`: creates a HoverFade bound to `ar` with the given
    /// duration and easing. A nonpositive duration clamps to one
    /// nanosecond and a missing easing defaults to [`linear`], as in Go.
    pub fn new(ar: Option<Arc<Runtime>>, duration: Duration, easing: Option<EasingFunc>) -> Self {
        let duration = if duration.is_zero() {
            Duration::from_nanos(1)
        } else {
            duration
        };
        let easing = easing.unwrap_or(linear);
        let sub = ar
            .as_ref()
            .map(|ar| Subscription::new(Arc::clone(ar)));
        HoverFade {
            ar,
            sub,
            duration,
            easing,
            items: HashMap::new(),
        }
    }

    fn item_fraction(&self, item: &HoverItem, now: Duration) -> f64 {
        if !item.running {
            return item.to;
        }
        item.from
            + (item.to - item.from)
                * progress_at(
                    now.saturating_sub(item.started_at),
                    self.duration,
                    Some(self.easing),
                )
    }

    /// `HoverFade.Set`: fades the given target keys toward 1 and all other
    /// tracked keys toward 0. Default-valued keys in `targets` are ignored.
    pub fn set(&mut self, targets: &[K]) -> Cmd {
        let Some(ar) = &self.ar else {
            return Cmd::none();
        };
        let now = ar.now();
        let mut started = false;

        // Keys not in the targets fade toward 0.
        let keys: Vec<K> = self.items.keys().cloned().collect();
        for key in keys {
            if targets.contains(&key) {
                continue;
            }
            let from = self
                .items
                .get(&key)
                .map_or(0.0, |item| self.item_fraction(item, now));
            if let Some(item) = self.items.get_mut(&key) {
                if item.to != 0.0 {
                    item.from = from;
                    item.to = 0.0;
                    item.started_at = now;
                    item.running = true;
                    started = true;
                }
            }
        }

        // Target keys fade toward 1.
        for key in targets {
            if *key == K::default() {
                continue;
            }
            let from = self
                .items
                .get(key)
                .map_or(0.0, |item| self.item_fraction(item, now));
            let item = self.items.entry(key.clone()).or_default();
            if item.to != 1.0 {
                item.from = from;
                item.to = 1.0;
                item.started_at = now;
                item.running = true;
                started = true;
            }
        }

        if started {
            self.sub
                .as_mut()
                .expect("hover subscription without runtime")
                .start()
        } else {
            Cmd::none()
        }
    }

    /// `HoverFade.Fraction`: the current interpolated hover value in
    /// [0, 1] for key.
    pub fn fraction(&self, key: &K) -> f64 {
        match self.items.get(key) {
            Some(item) => {
                let now = self
                    .ar
                    .as_ref()
                    .expect("hover item without runtime")
                    .now();
                self.item_fraction(item, now)
            }
            None => 0.0,
        }
    }

    /// `HoverFade.Len`: how many keys are currently hovered or fading out.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// `HoverFade.Tick`: advances all running hover transitions, prunes
    /// keys that finished fading to 0, and stops the shared subscription
    /// once all fades settle. Returns true if any transition was active
    /// on this tick.
    pub fn tick(&mut self) -> bool {
        if self.ar.is_none() || self.items.is_empty() {
            if let Some(sub) = &mut self.sub {
                sub.stop();
            }
            return false;
        }
        let now = self
            .ar
            .as_ref()
            .expect("hover items without runtime")
            .now();
        let mut changed = false;
        let mut any_running = false;
        let mut pruned = Vec::new();
        for (key, item) in &mut self.items {
            if item.running {
                changed = true;
                if now.saturating_sub(item.started_at) >= self.duration {
                    item.running = false;
                } else {
                    any_running = true;
                }
            }
            if !item.running && item.to == 0.0 {
                pruned.push(key.clone());
            }
        }
        for key in pruned {
            self.items.remove(&key);
        }
        if !any_running {
            if let Some(sub) = &mut self.sub {
                sub.stop();
            }
        }
        changed
    }

    /// `HoverFade.Clear`: immediately cancels all hover transitions,
    /// stops the shared subscription, and resets tracked keys. Returns
    /// true if any keys were present.
    pub fn clear(&mut self) -> bool {
        let had = !self.items.is_empty();
        self.items.clear();
        if let Some(sub) = &mut self.sub {
            sub.stop();
        }
        had
    }
}