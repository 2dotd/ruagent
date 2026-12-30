//! Port of docker-agent `pkg/telemetry/global.go`: the process-wide
//! convenience layer — a lazily-initialized global client plus the
//! `TrackCommand`/`TrackCommandError` entry points the root command calls.
//!
//! The global client's `Track`/`TrackSynchronous` bodies live in
//! `events.rs` (slice 3). No test here can reach the network:
//! `telemetry_enabled()` is false under `cargo test` (utils.rs), so the
//! global client is built disabled.

use std::sync::{Arc, LazyLock, Mutex, RwLock};

use ruagent_core::Context;
use serde_json::json;

use crate::telemetry::client::{new_client, TelemetryLogger, TracingSink};
use crate::telemetry::types::{Client, CommandEvent};
use crate::telemetry::utils::telemetry_enabled;

/// Go `globalToolTelemetryClient` (global.go:45): the lazily-initialized
/// process-wide client. Go stores a bare pointer (unsynchronized reads of
/// it race the `Once` write in theory); the port wraps it in an
/// `RwLock<Option<Arc<Client>>>` — same observable behavior, no
/// unsynchronized pointer reads.
static GLOBAL_CLIENT: RwLock<Option<Arc<Client>>> = RwLock::new(None);

/// Go `globalTelemetryOnce` (global.go:46): a `sync.Once`. std's `Once`
/// cannot be reset (Go tests reset theirs to re-run initialization), so the
/// port keeps a `Mutex<bool>` with the same blocking semantics: the first
/// caller initializes under the lock, later callers return immediately.
/// The flag is set *before* the body runs — a panic mid-init never
/// retries, matching `sync.Once`.
static GLOBAL_ONCE: Mutex<bool> = Mutex::new(false);

/// Go `globalMu` + the two values it protects (global.go:47-49): one lock,
/// because Go's `SetGlobalTelemetryVersion` holds it across both the
/// client's `setVersion` call and the version store, and
/// `EnsureGlobalTelemetryInitialized` reads the pair atomically.
struct GlobalSettings {
    version: String, // Go default: "unknown"
    debug_mode: bool,
}

static GLOBAL_SETTINGS: LazyLock<Mutex<GlobalSettings>> = LazyLock::new(|| {
    Mutex::new(GlobalSettings {
        version: "unknown".to_string(),
        debug_mode: false,
    })
});

/// Go reads `globalToolTelemetryClient` bare; the port clones the `Arc`
/// under the read lock.
fn global_client() -> Option<Arc<Client>> {
    GLOBAL_CLIENT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Go `TrackCommand` (global.go:10): records a command event using
/// automatic telemetry initialization.
pub fn track_command(ctx: &Context, action: &str, args: &[String]) {
    // Automatically initialize telemetry if not already done
    ensure_global_telemetry_initialized(ctx);

    if let Some(client) = global_client() {
        let command_event = CommandEvent {
            action: action.to_string(),
            args: args.to_vec(),
            success: true, // We're tracking user intent, not outcome
            error: String::new(),
        };
        client.track(ctx, &command_event);
    }
}

/// Go `TrackCommandError` (global.go:26): send telemetry synchronously to
/// ensure it reaches the backend before the process exits after an error.
/// Does nothing when `err` is `None` (Go: `err == nil`).
pub fn track_command_error(
    ctx: &Context,
    action: &str,
    args: &[String],
    err: Option<&anyhow::Error>,
) {
    let Some(err) = err else {
        return;
    };
    // Automatically initialize telemetry if not already done
    ensure_global_telemetry_initialized(ctx);

    if let Some(client) = global_client() {
        let command_event = CommandEvent {
            action: action.to_string(),
            args: args.to_vec(),
            error: err.to_string(),
            success: false,
        };
        client.track_synchronous(ctx, &command_event);
    }
}

/// Go `GetGlobalTelemetryClient` (global.go:53): returns the global
/// telemetry client for adding to context. Go's return type is nilable;
/// after the `Once` completes the client always exists, so this is `Some`
/// for every caller that goes through initialization (as every public
/// entry point here does).
pub fn get_global_telemetry_client(ctx: &Context) -> Option<Arc<Client>> {
    ensure_global_telemetry_initialized(ctx);
    global_client()
}

/// Go `SetGlobalTelemetryVersion` (global.go:60): sets the version for
/// automatic telemetry initialization. The root package calls this to
/// provide the correct version.
pub fn set_global_telemetry_version(version: &str) {
    let mut settings = GLOBAL_SETTINGS.lock().unwrap_or_else(|e| e.into_inner());

    // If telemetry is already initialized, update the version
    if let Some(client) = global_client() {
        client.set_version(version);
    }
    // Store the version for future automatic initialization
    settings.version = version.to_string();
}

/// Go `SetGlobalTelemetryDebugMode` (global.go:74): sets the debug mode
/// for automatic telemetry initialization. The root package calls this to
/// pass the `--debug` flag state.
pub fn set_global_telemetry_debug_mode(debug: bool) {
    GLOBAL_SETTINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .debug_mode = debug;
}

/// Go `EnsureGlobalTelemetryInitialized` (global.go:82): ensures telemetry
/// is initialized exactly once. This handles all the setup automatically —
/// no explicit initialization needed.
pub fn ensure_global_telemetry_initialized(ctx: &Context) {
    let mut once = GLOBAL_ONCE.lock().unwrap_or_else(|e| e.into_inner());
    if *once {
        return;
    }
    *once = true; // once semantics: never retry, even if init panics

    // Read global settings under the lock
    let (debug_mode, version) = {
        let settings = GLOBAL_SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
        (settings.debug_mode, settings.version.clone())
    };

    // Use the global default logger configured by the root command
    // (Go: `slog.Default()`; ruagent logs through tracing's global
    // subscriber, so TracingSink is the equivalent).
    let sink = Arc::new(TracingSink);

    // Get telemetry enabled setting
    let enabled = telemetry_enabled();

    let client = new_client(ctx, sink.clone(), enabled, debug_mode, &version, None);

    *GLOBAL_CLIENT.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(client));

    if debug_mode {
        // Use the telemetry logger wrapper for consistency
        TelemetryLogger::new(sink).info(
            "Auto-initialized telemetry",
            vec![
                json!("enabled"),
                json!(enabled),
                json!("debug"),
                json!(debug_mode),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saves the global state, resets it for testing, and restores it on
    /// drop — mirrors the Go test's save/defer block (telemetry_test.go:431-440),
    /// except Go resets the `Once` to a fresh instance on the way out, not
    /// to its original fired state.
    struct GlobalsGuard {
        client: Option<Arc<Client>>,
        version: String,
        debug_mode: bool,
    }

    impl GlobalsGuard {
        fn reset() -> Self {
            let saved = Self {
                client: global_client(),
                version: {
                    let settings = GLOBAL_SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
                    settings.version.clone()
                },
                debug_mode: GLOBAL_SETTINGS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .debug_mode,
            };

            // Reset global state for testing
            *GLOBAL_CLIENT.write().unwrap_or_else(|e| e.into_inner()) = None;
            *GLOBAL_ONCE.lock().unwrap_or_else(|e| e.into_inner()) = false;

            saved
        }
    }

    impl Drop for GlobalsGuard {
        fn drop(&mut self) {
            *GLOBAL_CLIENT.write().unwrap_or_else(|e| e.into_inner()) = self.client.take();
            *GLOBAL_ONCE.lock().unwrap_or_else(|e| e.into_inner()) = false;
            let mut settings = GLOBAL_SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
            settings.version = std::mem::take(&mut self.version);
            settings.debug_mode = self.debug_mode;
        }
    }

    /// Go `TestGlobalTelemetryFunctions` (telemetry_test.go:429): the
    /// global convenience functions initialize and expose the client.
    ///
    /// Deviation: Go runs this `t.Parallel()` while resetting unsynchronized
    /// package globals — a race in Go too. The port serializes under the
    /// crate-wide test lock and restores via the guard. Under `cargo test`
    /// `telemetry_enabled()` is false, so the initialized client is
    /// disabled and nothing here can send.
    #[test]
    fn test_global_telemetry_functions() {
        let _lock = crate::test_lock::lock_blocking();
        let _guard = GlobalsGuard::reset();
        let ctx = Context::background();

        set_global_telemetry_version("test-version");
        set_global_telemetry_debug_mode(true);

        track_command(&ctx, "test-command", &["arg1".to_string()]);

        assert!(
            global_client().is_some(),
            "TrackCommand initializes the global client"
        );

        ensure_global_telemetry_initialized(&ctx);
        let client = get_global_telemetry_client(&ctx);
        assert!(client.is_some());
    }

    /// Bonus: Go's `SetGlobalTelemetryVersion` updates an already
    /// initialized client's version (global.go:65-67); no Go test covers
    /// that branch directly.
    #[test]
    fn set_global_telemetry_version_updates_initialized_client() {
        let _lock = crate::test_lock::lock_blocking();
        let _guard = GlobalsGuard::reset();
        let ctx = Context::background();

        ensure_global_telemetry_initialized(&ctx);
        set_global_telemetry_version("v-after-init");

        let client = get_global_telemetry_client(&ctx).expect("initialized");
        assert_eq!("v-after-init", client.get_version());
    }

    /// Bonus: Go's `TrackCommandError` returns before initialization when
    /// `err == nil` (global.go:27-29) — a `None` error must not spin up the
    /// global client or fire the Once.
    #[test]
    fn track_command_error_without_error_is_no_op() {
        let _lock = crate::test_lock::lock_blocking();
        let _guard = GlobalsGuard::reset();
        let ctx = Context::background();

        track_command_error(&ctx, "test-command", &["arg1".to_string()], None);

        assert!(global_client().is_none(), "no client without an error");
        assert!(
            !*GLOBAL_ONCE.lock().unwrap_or_else(|e| e.into_inner()),
            "Once must stay unfired"
        );
    }
}
