//! Port of docker-agent `pkg/model/provider/anthropic/anthropictest`: serves
//! scripted Anthropic Messages API streams for tests that drive a real
//! Anthropic client. Compiled for this crate's tests and, behind the
//! `anthropictest` feature, for other crates' tests (Go: only tests import it).
//!
//! Deviation: Go's `httptest.Server` becomes a minimal HTTP/1.1 server on a
//! tokio listener (one request per connection, `Content-Length` bodies, which
//! is what reqwest sends), so the helper needs no dev-only dependency. The
//! server stops when [`Server`] is dropped (Go `t.Cleanup(srv.Close)`).

mod billing;
mod recovery;
mod server;
mod sticky;

pub use billing::{fallback_billing_reply, BillingHop};
pub use recovery::recovery_tool_reply;
pub use server::{
    compaction_reply, fallback_before_output_reply, fallback_chain_reply,
    fallback_mid_output_reply, sticky_reply, text_reply, thinking_text_reply, Request, Server,
};
pub use sticky::{sticky_message_usage_reply, sticky_truncated_reply, truncate};

#[cfg(test)]
mod server_test;
#[cfg(test)]
mod sticky_test;
