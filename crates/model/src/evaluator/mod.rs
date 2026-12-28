//! Port of docker-agent `pkg/evaluator/provider` (see
//! `docs/port/INVENTORY.md` row `model::evaluator::provider`).
//!
//! Go keeps the provider package beside the `pkg/evaluator` core; the core
//! lives in `ruagent-platform` (already ported) and the provider here needs
//! the model provider `options`/`modelsgateway` plus the platform
//! `httpclient`, `environment` and `catalog`, which puts it in this crate.

pub mod provider;