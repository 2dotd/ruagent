//! Port of `httpclient.ContextWithSessionID` / `SessionIDFromContext`: the
//! session ID rides on the request context, never on client construction.

use ruagent_core::Context;

#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionIdKey(String);

/// Go `ContextWithSessionID`.
pub fn context_with_session_id(ctx: &Context, id: impl Into<String>) -> Context {
    ctx.with_value(SessionIdKey(id.into()))
}

/// Go `SessionIDFromContext`: empty when unset.
pub fn session_id_from_context(ctx: &Context) -> &str {
    ctx.value::<SessionIdKey>().map_or("", |k| k.0.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_default() {
        let ctx = Context::background();
        assert_eq!(session_id_from_context(&ctx), "");
        let with = context_with_session_id(&ctx, "s-1");
        assert_eq!(session_id_from_context(&with), "s-1");
        assert_eq!(session_id_from_context(&with.child()), "s-1");
    }
}
