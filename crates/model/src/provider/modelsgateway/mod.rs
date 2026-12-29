//! Port of `pkg/modelsgateway`: discovers the models served by an
//! OpenAI-compatible models gateway and normalizes their IDs into
//! provider/model references. [`relay`] securely forwards validated model API
//! requests to trusted gateways.

pub mod discovery;
pub mod gateway;
pub mod normalize;
pub mod relay;