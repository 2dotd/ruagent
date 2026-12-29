//! Port of docker-agent `pkg/model/**` (see docs/port/model.md).
//!
//! Platform services (`httpclient`, `modelsdev`, `modelinfo`, `catalog`) live in
//! `ruagent-platform` and are re-exported here so provider code reads like Go.

pub mod config;
pub mod effort;
pub mod evaluator;
pub mod modelerrors;
pub mod provider;
pub mod rag;

pub use ruagent_platform::{httpclient, modelinfo, modelsdev};
