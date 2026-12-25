//! Port of `strategy/source.go` and the `memorySource` of `documents.go`.

use std::collections::BTreeMap;

use anyhow::anyhow;
use ruagent_core::Context;
use ruagent_support::fsx;

use super::ShouldIgnoreFn;
use crate::chunk;
use crate::errors::Result;
use crate::wrapf;

/// Where a strategy's documents come from.
pub trait DocumentSource: Send + Sync {
    fn list(&self, ctx: &Context) -> Result<Vec<String>>;
    fn hash(&self, path: &str) -> Result<String>;
    fn read(&self, path: &str) -> Result<Vec<u8>>;
}

/// Files resolved from paths, directories and globs.
#[derive(Clone, Default)]
pub struct FileSource {
    pub paths: Vec<String>,
    pub should_ignore: Option<ShouldIgnoreFn>,
}

/// Go `fsx.CollectFiles` with cancellation mapped to the core error.
pub(crate) fn collect_files(ctx: &Context, paths: &[String], ignore: &Option<ShouldIgnoreFn>) -> Result<Vec<String>> {
    let f = ignore.as_deref().map(|f| f as &(dyn Fn(&str) -> bool + Send + Sync));
    fsx::collect_files(&ctx.cancel, paths, f).map_err(|e| match e {
        fsx::Error::Cancelled => crate::errors::ctx_err(ctx)
            .err()
            .unwrap_or_else(|| ruagent_core::Error::Cancelled.into()),
        e => e.into(),
    })
}

impl DocumentSource for FileSource {
    fn list(&self, ctx: &Context) -> Result<Vec<String>> {
        collect_files(ctx, &self.paths, &self.should_ignore)
    }

    fn hash(&self, path: &str) -> Result<String> {
        chunk::file_hash(path)
    }

    fn read(&self, path: &str) -> Result<Vec<u8>> {
        std::fs::read(path).map_err(|e| wrapf!(e, "failed to read file"))
    }
}

/// Documents supplied in memory, keyed by logical path; listing is sorted.
#[derive(Clone, Default)]
pub struct MemorySource(pub BTreeMap<String, Vec<u8>>);

impl DocumentSource for MemorySource {
    fn list(&self, _: &Context) -> Result<Vec<String>> {
        Ok(self.0.keys().cloned().collect())
    }

    fn hash(&self, path: &str) -> Result<String> {
        Ok(chunk::bytes_hash(&self.read(path)?))
    }

    fn read(&self, path: &str) -> Result<Vec<u8>> {
        self.0
            .get(path)
            .cloned()
            .ok_or_else(|| anyhow!("document {path:?} was not supplied"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TestMemorySource
    #[test]
    fn memory_source() {
        let src = MemorySource(BTreeMap::from([
            ("b.md".to_string(), b"bee".to_vec()),
            ("a.md".to_string(), b"ant".to_vec()),
        ]));
        assert_eq!(src.list(&Context::background()).unwrap(), ["a.md", "b.md"]);
        assert_eq!(src.read("a.md").unwrap(), b"ant");
        assert_eq!(src.hash("a.md").unwrap(), chunk::bytes_hash(b"ant"));
        assert!(src.read("missing.md").unwrap_err().to_string().contains("\"missing.md\" was not supplied"));
        assert!(src.hash("missing.md").is_err());
    }
}
