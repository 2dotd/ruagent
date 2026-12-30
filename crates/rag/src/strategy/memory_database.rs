//! Port of `strategy/memory_database.go`: in-memory backends used on wasm
//! (Go `database_js.go`) and in tests. They mirror the sqlite stores'
//! observable behaviour; nothing is persisted.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, RwLock};

use anyhow::anyhow;
use async_trait::async_trait;
use ruagent_core::Context;

use super::bm25_database::Bm25Database;
use super::vector_store::{VectorSearchResultData, VectorStoreDb};
use crate::database::{cosine_similarity, Document, FileMetadata};
use crate::errors::{ctx_err, Result};
use crate::fusion::desc;

/// UTC `YYYY-MM-DD HH:MM:SS`, sqlite's `CURRENT_TIMESTAMP` format.
pub(crate) fn memory_timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default();
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[derive(Default)]
struct Bm25Inner {
    docs: Vec<Document>,
    metadata: HashMap<String, FileMetadata>,
}

/// Go `memoryBM25DB`.
#[derive(Default)]
pub struct MemoryBm25Db {
    inner: RwLock<Bm25Inner>,
}

impl MemoryBm25Db {
    /// Go `newMemoryBM25DB`.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl Bm25Database for MemoryBm25Db {
    /// Upserts by `(source_path, chunk_index)` keeping the original ID.
    async fn add_document(&self, ctx: &Context, mut doc: Document) -> Result<()> {
        ctx_err(ctx)?;
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        doc.created_at = memory_timestamp();
        match g
            .docs
            .iter()
            .position(|d| d.source_path == doc.source_path && d.chunk_index == doc.chunk_index)
        {
            Some(i) => {
                doc.id = g.docs[i].id.clone();
                g.docs[i] = doc;
            }
            None => g.docs.push(doc),
        }
        Ok(())
    }

    async fn delete_documents_by_path(&self, ctx: &Context, source_path: &str) -> Result<()> {
        ctx_err(ctx)?;
        self.inner
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .docs
            .retain(|d| d.source_path != source_path);
        Ok(())
    }

    async fn get_all_documents(&self, ctx: &Context) -> Result<Vec<Document>> {
        ctx_err(ctx)?;
        Ok(self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .docs
            .clone())
    }

    async fn get_file_metadata(
        &self,
        ctx: &Context,
        source_path: &str,
    ) -> Result<Option<FileMetadata>> {
        ctx_err(ctx)?;
        Ok(self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .metadata
            .get(source_path)
            .cloned())
    }

    async fn set_file_metadata(&self, ctx: &Context, mut m: FileMetadata) -> Result<()> {
        ctx_err(ctx)?;
        m.last_indexed = memory_timestamp();
        self.inner
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .metadata
            .insert(m.source_path.clone(), m);
        Ok(())
    }

    async fn get_all_file_metadata(&self, ctx: &Context) -> Result<Vec<FileMetadata>> {
        ctx_err(ctx)?;
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let mut all: Vec<_> = g.metadata.values().cloned().collect();
        all.sort_by(|a, b| a.source_path.cmp(&b.source_path));
        Ok(all)
    }

    async fn delete_file_metadata(&self, ctx: &Context, source_path: &str) -> Result<()> {
        ctx_err(ctx)?;
        self.inner
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .metadata
            .remove(source_path);
        Ok(())
    }

    fn close(&self) -> Result<()> {
        Ok(())
    }
}

struct MemoryChunk {
    index: i64,
    content: String,
    embedding: Vec<f64>,
    embedding_input: String,
}

struct MemoryFile {
    hash: String,
    indexed_at: String,
    chunks: Vec<MemoryChunk>,
}

/// Go `memoryVectorDB`.
pub struct MemoryVectorDb {
    vector_dimensions: usize,
    keep_embedding_input: bool,
    files: Mutex<BTreeMap<String, MemoryFile>>,
}

impl MemoryVectorDb {
    /// Go `newMemoryVectorDB`.
    pub fn new(vector_dimensions: usize, keep_embedding_input: bool) -> Self {
        Self {
            vector_dimensions,
            keep_embedding_input,
            files: Mutex::new(BTreeMap::new()),
        }
    }

    fn meta(path: &str, f: &MemoryFile) -> FileMetadata {
        FileMetadata {
            source_path: path.into(),
            file_hash: f.hash.clone(),
            last_indexed: f.indexed_at.clone(),
            chunk_count: f.chunks.len() as i64,
        }
    }
}

/// Shared argument checks of both vector stores.
pub(crate) fn check_replace_args(
    docs: &[Document],
    embeddings: &[Vec<f64>],
    inputs: &[String],
) -> Result<()> {
    if docs.is_empty() {
        return Err(anyhow!("replace file documents: at least one document is required; use DeleteDocumentsByPath for an empty file"));
    }
    if docs.len() != embeddings.len() || docs.len() != inputs.len() {
        return Err(anyhow!(
            "replace file documents: got {} docs, {} embeddings, {} embedding inputs",
            docs.len(),
            embeddings.len(),
            inputs.len()
        ));
    }
    Ok(())
}

pub(crate) fn check_embedding(e: &[f64], dims: usize) -> Result<()> {
    if e.is_empty() {
        return Err(anyhow!("embedding is required for vector database"));
    }
    if e.len() != dims {
        return Err(anyhow!(
            "embedding dimension mismatch: got {}, expected {}",
            e.len(),
            dims
        ));
    }
    Ok(())
}

#[async_trait]
impl VectorStoreDb for MemoryVectorDb {
    async fn replace_file_documents(
        &self,
        ctx: &Context,
        meta: FileMetadata,
        docs: Vec<Document>,
        embeddings: Vec<Vec<f64>>,
        embedding_inputs: Vec<String>,
    ) -> Result<()> {
        check_replace_args(&docs, &embeddings, &embedding_inputs)?;
        ctx_err(ctx)?;
        let mut chunks = Vec::with_capacity(docs.len());
        for ((doc, emb), input) in docs.into_iter().zip(embeddings).zip(embedding_inputs) {
            check_embedding(&emb, self.vector_dimensions)?;
            chunks.push(MemoryChunk {
                index: doc.chunk_index,
                content: doc.content,
                embedding: emb,
                embedding_input: if self.keep_embedding_input {
                    input
                } else {
                    String::new()
                },
            });
        }
        self.files.lock().unwrap_or_else(|e| e.into_inner()).insert(
            meta.source_path,
            MemoryFile {
                hash: meta.file_hash,
                indexed_at: memory_timestamp(),
                chunks,
            },
        );
        Ok(())
    }

    async fn search_similar_vectors(
        &self,
        ctx: &Context,
        query: &[f64],
        limit: usize,
    ) -> Result<Vec<VectorSearchResultData>> {
        ctx_err(ctx)?;
        let files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (path, f) in files.iter() {
            for c in &f.chunks {
                out.push(VectorSearchResultData {
                    document: Document {
                        id: format!("{path}_{}", c.index),
                        source_path: path.clone(),
                        chunk_index: c.index,
                        content: c.content.clone(),
                        file_hash: f.hash.clone(),
                        created_at: f.indexed_at.clone(),
                    },
                    embedding_input: c.embedding_input.clone(),
                    similarity: cosine_similarity(query, &c.embedding),
                });
            }
        }
        out.sort_by(|a, b| {
            desc(a.similarity, b.similarity)
                .then_with(|| a.document.source_path.cmp(&b.document.source_path))
                .then_with(|| a.document.chunk_index.cmp(&b.document.chunk_index))
        });
        out.truncate(limit);
        Ok(out)
    }

    async fn delete_documents_by_path(&self, ctx: &Context, source_path: &str) -> Result<()> {
        ctx_err(ctx)?;
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(source_path);
        Ok(())
    }

    async fn get_file_metadata(
        &self,
        ctx: &Context,
        source_path: &str,
    ) -> Result<Option<FileMetadata>> {
        ctx_err(ctx)?;
        let files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        Ok(files.get(source_path).map(|f| Self::meta(source_path, f)))
    }

    async fn get_all_file_metadata(&self, ctx: &Context) -> Result<Vec<FileMetadata>> {
        ctx_err(ctx)?;
        let files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        Ok(files.iter().map(|(p, f)| Self::meta(p, f)).collect())
    }

    fn close(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_format() {
        let t = memory_timestamp();
        assert_eq!(t.len(), 19);
        assert_eq!(&t[4..5], "-");
        assert_eq!(&t[10..11], " ");
        assert!(t.starts_with("20"));
    }
}
