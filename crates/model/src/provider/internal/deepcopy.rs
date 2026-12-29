//! Port of `pkg/model/provider/internal/deepcopy`: a bounded deep copy of a
//! dynamic configuration value.
//!
//! Go walks arbitrary values by reflection; the dynamic configuration values
//! in Rust (`provider_opts`, structured-output schemas) are
//! [`serde_json::Value`] trees, which is what this copies. Go's
//! `ErrUnsupported` (funcs, channels, unsafe pointers, unexported reference
//! fields) and `ErrCycle` cannot occur for an owned JSON tree, so only
//! `ErrLimit` is kept. The depth (128) and node (100 000) bounds, the
//! breadth pre-checks and the `$[key]` error paths are Go's.
//!
//! The importers (`clone.go`, `options.go`, `vertexai/modelgarden.go`) were
//! ported with infallible `Clone` (docs/port/model.md); this is the bounded
//! variant for callers that need Go's limit errors.

use std::fmt;

use serde_json::Value;

const MAX_DEPTH: usize = 128;
const MAX_NODES: usize = 100_000;

/// Go `ErrLimit`, with the path at which the limit was hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitError {
    pub path: String,
}

impl fmt::Display for LimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "configuration copy limit exceeded at {}", self.path)
    }
}

impl std::error::Error for LimitError {}

/// Go `Value`: copies `source`, preserving number representations
/// (`i64`/`u64`/`f64`, including the sign of zero).
pub fn value(source: &Value) -> Result<Value, LimitError> {
    Walker { nodes: 0 }.copy(source, "$", 0)
}

struct Walker {
    nodes: usize,
}

impl Walker {
    fn copy(&mut self, v: &Value, path: &str, depth: usize) -> Result<Value, LimitError> {
        self.nodes += 1;
        let limit = || LimitError {
            path: path.to_string(),
        };
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return Err(limit());
        }
        match v {
            Value::Object(map) => {
                // Go counts the key and the value of each entry.
                if map.len() > MAX_NODES.saturating_sub(self.nodes) / 2 {
                    return Err(limit());
                }
                let mut out = serde_json::Map::new();
                for (k, child) in map {
                    // Go copies the key as its own node.
                    self.nodes += 1;
                    if self.nodes > MAX_NODES {
                        return Err(LimitError {
                            path: format!("{path}[key]"),
                        });
                    }
                    let child = self.copy(child, &format!("{path}[{k}]"), depth + 1)?;
                    out.insert(k.clone(), child);
                }
                Ok(Value::Object(out))
            }
            Value::Array(items) => {
                if items.len() > MAX_NODES.saturating_sub(self.nodes) {
                    return Err(limit());
                }
                let mut out = Vec::with_capacity(items.len());
                for (i, child) in items.iter().enumerate() {
                    out.push(self.copy(child, &format!("{path}[{i}]"), depth + 1)?);
                }
                Ok(Value::Array(out))
            }
            scalar => Ok(scalar.clone()),
        }
    }
}

#[cfg(test)]
#[path = "deepcopy/tests.rs"]
mod tests;
