//! Port of docker-agent `pkg/tui/animation/stopper.go`: the lifecycle
//! hook views implement so the UI can unregister their animation
//! subscriptions when they are removed.

/// `Stopper` is implemented by views that register with the animation
/// coordinator. When such a view is removed from the UI,
/// [`Stopper::stop_animation`] must be called to unregister its
/// subscription; a leaked subscription keeps the tick stream alive
/// forever.
pub trait Stopper {
    fn stop_animation(&mut self);
}

/// `StopView`: stops the animation subscription of a view being removed,
/// when it has one. Go's `StopView(view any)` is safe on any value; the
/// Rust equivalent passes `None` for a view without an animation
/// lifecycle. Callers holding a concrete `Stopper` call
/// [`Stopper::stop_animation`] directly.
///
/// NOTE: when the `messages`/`transcript` waves port heterogeneous view
/// collections, either extend `core::layout::View` with a default-noop
/// stopper hook or downcast concrete views; `Option<&mut dyn Stopper>`
/// keeps this wave's boundary honest.
pub fn stop_view(view: Option<&mut dyn Stopper>) {
    if let Some(view) = view {
        view.stop_animation();
    }
}