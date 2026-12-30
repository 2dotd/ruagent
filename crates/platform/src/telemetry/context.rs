//! Port of docker-agent `pkg/telemetry/context.go`: the client rides on the
//! request context (Go `context.WithValue` → `ruagent_core::Context`), never
//! on client construction — the same convention as `httpclient::session`
//! and `upstream`.
//!
//! The `Client.Record*` methods these helpers delegate to live in events.go
//! (bookkeeping ported in slice 1, kept in `types.rs`; the Track/send
//! machinery ported in slice 3 lives in `events.rs`/`http.rs`). See
//! docs/port/platform.md.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::Context;

use crate::telemetry::types::Client;

/// Go `WithClient`: adds a telemetry client to the context. Go stores a
/// `*Client` (one shared instance); the port stores an `Arc<Client>` so
/// context clones and the original holder keep mutating the same session
/// state.
pub fn with_client(ctx: &Context, client: Arc<Client>) -> Context {
    ctx.with_value(client)
}

/// Go `FromContext`: `None` when unset (Go returns nil).
pub fn from_context(ctx: &Context) -> Option<Arc<Client>> {
    ctx.value::<Arc<Client>>().cloned()
}

/// Go `RecordError` (context.go:28).
pub fn record_error(ctx: &Context, err: &str) {
    if let Some(client) = from_context(ctx) {
        client.record_error(ctx, err);
    }
}

/// Go `RecordToolCall` (context.go:34).
pub fn record_tool_call(
    ctx: &Context,
    tool_name: &str,
    session_id: &str,
    agent_name: &str,
    duration: Duration,
    err: Option<&anyhow::Error>,
) {
    if let Some(client) = from_context(ctx) {
        client.record_tool_call(ctx, tool_name, session_id, agent_name, duration, err);
    }
}

/// Go `RecordSessionEnd` (context.go:40).
pub fn record_session_end(ctx: &Context) {
    if let Some(client) = from_context(ctx) {
        client.record_session_end(ctx);
    }
}

/// Go `RecordSessionStart` (context.go:46).
///
/// Wiring quirk preserved from Go: this wrapper takes `(session_id,
/// agent_name)` but passes them positionally into `Client.RecordSessionStart`'s
/// `(agent_name, session_id)` params (events.go:53) — and Go's only caller,
/// the runtime's `defaultTelemetry` (runtime/telemetry.go:39, fed from
/// loop.go:222), applies the same swap, so the two swaps cancel and the
/// client receives the correct values. The port keeps the positional wiring
/// so the runtime port can mirror Go's runtime/telemetry.go line-for-line;
/// `record_session_start_wrapper_preserves_go_wiring` pins it. See
/// docs/port/platform.md.
pub fn record_session_start(ctx: &Context, session_id: &str, agent_name: &str) {
    if let Some(client) = from_context(ctx) {
        client.record_session_start(ctx, session_id, agent_name);
    }
}

/// Go `RecordTokenUsage` (context.go:52).
pub fn record_token_usage(
    ctx: &Context,
    model: &str,
    input_tokens: i64,
    output_tokens: i64,
    cost: f64,
) {
    if let Some(client) = from_context(ctx) {
        client.record_token_usage(ctx, model, input_tokens, output_tokens, cost);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestClientContext` (telemetry_test.go:158) — bonus early port:
    /// it tests context.go, which slice 1 lands. Go's `new(Client)` zero
    /// value is `Client::default()`; Go's `assert.Same` (pointer identity)
    /// becomes `Arc::ptr_eq`.
    #[test]
    fn client_context_round_trip() {
        let ctx = Context::background();
        assert!(
            from_context(&ctx).is_none(),
            "FromContext is nil when unset"
        );

        let client = Arc::new(Client::default());
        let with = with_client(&ctx, client.clone());
        let got = from_context(&with).expect("WithClient stores the client");
        assert!(
            Arc::ptr_eq(&got, &client),
            "FromContext returns the same client"
        );
        // Child/detached contexts keep the value (ruagent_core Context).
        assert!(Arc::ptr_eq(&from_context(&with.child()).unwrap(), &client));
        assert!(Arc::ptr_eq(
            &from_context(&with.without_cancel()).unwrap(),
            &client
        ));
    }

    /// Bonus: the Record* helpers are no-ops without a client in context
    /// (Go's `if client := FromContext(ctx); client != nil`).
    #[test]
    fn record_helpers_without_client_are_no_ops() {
        let ctx = Context::background();
        record_error(&ctx, "boom");
        record_session_start(&ctx, "s-1", "agent-1");
        record_tool_call(
            &ctx,
            "tool",
            "s-1",
            "agent-1",
            Duration::from_millis(1),
            None,
        );
        record_token_usage(&ctx, "model", 1, 2, 0.5);
        record_session_end(&ctx); // must not panic
    }

    /// Bonus: helpers delegate to the client in context — the session
    /// bookkeeping (events.go) runs through the context seam. Go's
    /// TestSessionTracking starts the session directly on the client; the
    /// wrapper is then driven through the context.
    #[test]
    fn record_helpers_delegate_to_client() {
        let client = Arc::new(Client::default());
        let ctx = with_client(&Context::background(), client.clone());

        client.record_session_start(&Context::background(), "agent-1", "s-1");
        record_error(&ctx, "boom");
        record_token_usage(&ctx, "model", 100, 50, 0.5);
        record_tool_call(
            &ctx,
            "tool",
            "s-1",
            "agent-1",
            Duration::from_millis(5),
            None,
        );

        let state = client.session_state();
        assert_eq!(1, state.error_count);
        assert_eq!(vec!["boom".to_string()], state.error);
        assert_eq!(1, state.tool_calls);
        assert_eq!(100, state.token_usage.input_tokens);
        assert_eq!(50, state.token_usage.output_tokens);
        assert_eq!(0.5, state.token_usage.cost);

        record_session_end(&ctx);
        record_session_end(&ctx); // multiple ends are safe (Go TestSessionTracking)
        assert!(client.session_state().session_ended);
    }

    /// Pins Go's `RecordSessionStart` wiring quirk: the runtime calls the
    /// wrapper with (agentName, sessionID) positionally against its
    /// (sessionID, agentName) params (runtime/telemetry.go:39-41 ←
    /// loop.go:222), and the wrapper passes them on again — the two swaps
    /// cancel and the client sees the correct values. Preserved
    /// positionally so the runtime port mirrors Go line-for-line; a future
    /// "cleanup" that renames the params without fixing the runtime call
    /// would silently swap agent/session in telemetry events.
    #[test]
    fn record_session_start_wrapper_preserves_go_wiring() {
        let client = Arc::new(Client::default());
        let ctx = with_client(&Context::background(), client.clone());

        // (agentName, sessionID) positionally, exactly like Go's
        // defaultTelemetry.RecordSessionStart → telemetry.RecordSessionStart.
        record_session_start(&ctx, "agent-1", "s-1");

        let state = client.session_state();
        assert_eq!("s-1", state.id);
        assert_eq!("agent-1", state.agent_name);
    }
}
