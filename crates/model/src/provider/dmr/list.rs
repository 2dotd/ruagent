//! Port of `dmr/list.go`: returns the IDs of the models available to Docker
//! Model Runner. Go's `ListModels` is a thin wrapper around
//! `dmrmodels.ListModels`, kept here for convenience of callers that already
//! import the full DMR provider; callers that only need model discovery
//! should use the lighter `dmrmodels` module instead.

pub use super::dmrmodels::list_models;
