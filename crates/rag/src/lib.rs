//! Port of docker-agent `pkg/rag/**` and `pkg/tools/builtin/rag`
//! (see docs/port/rag.md).

pub mod builder;
pub mod chunk;
pub mod database;
pub mod documents;
pub mod embed;
pub mod errors;
pub mod fusion;
pub mod manager;
pub mod rerank;
pub mod seams;
pub mod strategy;
pub mod treesitter;
pub mod types;
pub mod tools;

