//! Port of docker-agent `pkg/tui/animation/subscription.go`: a
//! component's subscription to animation ticks, encapsulating the
//! registration/unregistration lifecycle.
//!
//! Go supports a zero-value `Subscription` that falls back to the package
//! legacy runtime; the legacy facade has no production users here, so a
//! Rust subscription is always bound to an explicit [`Runtime`].

use std::sync::Arc;

use super::coordinator::Runtime;
use crate::tea::Cmd;

/// `Subscription`: bind in `Init` with [`Subscription::start`], release in
/// cleanup with [`Subscription::stop`].
///
/// ```text
/// struct MyComponent { anim_sub: Subscription }
/// Init    → self.anim_sub.start()
/// Cleanup → self.anim_sub.stop()
/// ```
pub struct Subscription {
    active: bool,
    ar: Arc<Runtime>,
}

impl Subscription {
    /// `NewSubscription`: returns an inactive subscription owned by an
    /// animation runtime. Go panics on a nil runtime; the type system
    /// enforces the binding instead.
    pub fn new(ar: Arc<Runtime>) -> Self {
        Subscription { active: false, ar }
    }

    /// `Subscription.SetRuntime`: binds an inactive subscription to a
    /// program's animation runtime. Go panics on nil (type-enforced) or
    /// on rebinding an active subscription.
    pub fn set_runtime(&mut self, ar: Arc<Runtime>) {
        if self.active {
            panic!("animation: cannot rebind active subscription");
        }
        self.ar = ar;
    }

    /// `Subscription.Start`: activates the subscription if not already
    /// active. Returns a command to start the tick if this is the first
    /// subscription. Safe to call multiple times — only the first call
    /// registers.
    pub fn start(&mut self) -> Cmd {
        if self.active {
            return Cmd::none();
        }
        self.active = true;
        self.ar.start()
    }

    /// `Subscription.Stop`: deactivates the subscription if currently
    /// active. Safe to call multiple times — only the first call
    /// unregisters.
    pub fn stop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        self.ar.unregister();
    }

    /// `Subscription.IsActive`: whether the subscription is currently
    /// active.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// `Subscription.Reset`: returns a new inactive subscription bound to
    /// the same runtime. Useful when recreating a component that needs
    /// fresh animation state.
    pub fn reset(&mut self) -> Subscription {
        let ar = Arc::clone(&self.ar);
        self.stop();
        Subscription::new(ar)
    }
}