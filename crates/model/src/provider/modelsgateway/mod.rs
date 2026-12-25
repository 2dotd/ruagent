//! Port of `pkg/modelsgateway`: discovers the models served by an
//! OpenAI-compatible models gateway and normalizes their IDs into
//! provider/model references.
//!
//! Go `pkg/modelsgateway/relay` (a `net/http` handler) is deferred to
//! crates/serve or crates/server — see docs/port/model.md.

pub mod discovery;
pub mod gateway;
pub mod normalize;