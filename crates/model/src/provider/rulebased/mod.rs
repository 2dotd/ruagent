//! Port of `pkg/model/provider/rulebased`: rule-based model routing that
//! picks a model by text similarity (BM25) over configured example phrases.

pub mod client;
pub mod matcher;
