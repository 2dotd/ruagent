//! Port of `pkg/model/provider/bedrock`: the Bedrock Converse/Converse-Stream
//! client over the AWS event-stream wire format. See docs/port/model.md for
//! what is pending (client wiring, transport wrapper).

pub mod adapter;
pub mod attachments;
pub mod awsconfig;
pub mod convert;
pub mod eventstream;
pub mod native_blocks;
pub mod types;
pub mod wrap;

/// Go `providerName`: recorded raw provider state is namespaced under this.
pub const PROVIDER_STATE_NAME: &str = "amazon-bedrock";
