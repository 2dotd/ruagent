//! Port of `strategy/sqlite_vector_db.go`.

#[cfg(not(target_family = "wasm"))]
pub use imp::SqliteVectorDb;

#[cfg(not(target_family = "wasm"))]
mod imp {
    use std::sync::Mutex;

    use anyhow::anyhow;
    use async_trait::async_trait;
    use ruagent_core::Context;
    use ruagent_support::sqliteutil::{self, rusqlite};
    use rusqlite::{params, Connection, OptionalExtension};

    use super::super::bm25_database::{ensure_dir, sanitize_table_name};
    use super::super::memory_database::{check_embedding, check_replace_args};
    use super::super::vector_store::{VectorSearchResultData, VectorStoreDb};
    use crate::database::{cosine_similarity, Document, FileMetadata};
    use crate::errors::{ctx_err, Result};
    use crate::fusion::desc;
    use crate::wrapf;

    /// Stores chunks plus (for semantic-embeddings) the embedded text.
    pub struct SqliteVectorDb {
        conn: Mutex<Option<Connection>>,
        vector_dimensions: usize,
        files_table: String,
        pub(crate) chunks_table: String,
        keep_embedding_input: bool,
    }

    impl SqliteVectorDb {
        /// Go `newChunkedVectorDB`.
        pub fn chunked(db_path: &str, dims: usize, strategy_name: &str) -> Result<Self> {
            Self::open(db_path, dims, strategy_name, false)
        }

        /// Go `newSemanticVectorDB`.
        pub fn semantic(db_path: &str, dims: usize, strategy_name: &str) -> Result<Self> {
            Self::open(db_path, dims, strategy_name, true)
        }

        /// Go `newSQLiteVectorDB`.
        pub fn open(db_path: &str, dims: usize, strategy_name: &str, keep_embedding_input: bool) -> Result<Self> {
            ensure_dir(db_path).map_err(|e| wrapf!(e, "failed to create database directory"))?;
            let conn = sqliteutil::open_db(db_path).map_err(|e| wrapf!(e, "failed to open database"))?;
            let prefix = sanitize_table_name(strategy_name);
            let db = Self {
                conn: Mutex::new(Some(conn)),
                vector_dimensions: dims,
                files_table: format!("{prefix}_files"),
                chunks_table: format!("{prefix}_chunks"),
                keep_embedding_input,
            };
            db.create_schema(&prefix)
                .map_err(|e| wrapf!(e, "failed to create schema"))?;
            let label = if keep_embedding_input {
                "Semantic vector database initialized"
            } else {
                "Chunked vector database initialized"
            };
            tracing::info!(vector_dimensions = dims, path = db_path, table_prefix = %prefix, "{label}");
            Ok(db)
        }

        fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
            let mut g = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let conn = g.as_mut().ok_or_else(|| anyhow!("sql: database is closed"))?;
            f(conn)
        }

        fn create_schema(&self, prefix: &str) -> Result<()> {
            let input = if self.keep_embedding_input { "embedding_input TEXT," } else { "" };
            let (files, chunks) = (&self.files_table, &self.chunks_table);
            self.with(|c| {
                c.execute_batch(&format!(
                    "CREATE TABLE IF NOT EXISTS {files} (
                        source_path TEXT PRIMARY KEY,
                        file_hash TEXT NOT NULL,
                        indexed_at DATETIME DEFAULT CURRENT_TIMESTAMP
                    );
                    CREATE INDEX IF NOT EXISTS idx_{prefix}_file_hash ON {files}(file_hash);
                    CREATE TABLE IF NOT EXISTS {chunks} (
                        source_path TEXT NOT NULL,
                        chunk_index INTEGER NOT NULL,
                        content TEXT NOT NULL,
                        embedding BLOB NOT NULL,
                        {input}
                        PRIMARY KEY (source_path, chunk_index),
                        FOREIGN KEY (source_path) REFERENCES {files}(source_path) ON DELETE CASCADE
                    );"
                ))?;
                Ok(())
            })?;
            if !self.keep_embedding_input || self.has_embedding_input()? {
                return Ok(());
            }
            // Older semantic indexes predate embedding_input.
            self.add_embedding_input()
        }

        pub(crate) fn has_embedding_input(&self) -> Result<bool> {
            self.with(|c| {
                Ok(c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name = 'embedding_input')",
                    [&self.chunks_table],
                    |r| r.get(0),
                )?)
            })
        }

        pub(crate) fn add_embedding_input(&self) -> Result<()> {
            let res = self.with(|c| {
                c.execute(&format!("ALTER TABLE {} ADD COLUMN embedding_input TEXT", self.chunks_table), [])?;
                Ok(())
            });
            if res.is_err() && self.has_embedding_input().unwrap_or(false) {
                // Another process upgraded the same index.
                return Ok(());
            }
            res
        }

        #[cfg(test)]
        pub(crate) fn query_i64(&self, sql: &str) -> i64 {
            self.with(|c| Ok(c.query_row(sql, [&self.chunks_table], |r| r.get(0))?))
                .unwrap()
        }
    }

    fn meta_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<FileMetadata> {
        Ok(FileMetadata {
            source_path: r.get(0)?,
            file_hash: r.get(1)?,
            last_indexed: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            chunk_count: r.get(3)?,
        })
    }

    #[async_trait]
    impl VectorStoreDb for SqliteVectorDb {
        /// Atomically replaces a file: delete (cascading chunks), insert the
        /// files row with the final hash, insert every chunk; rolls back on
        /// any failure.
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
            self.with(|c| {
                let tx = c.transaction().map_err(|e| wrapf!(e, "failed to begin transaction"))?;
                tx.execute(&format!("DELETE FROM {} WHERE source_path = ?", self.files_table), [&meta.source_path])
                    .map_err(|e| wrapf!(e, "failed to delete old file row"))?;
                tx.execute(
                    &format!("INSERT INTO {} (source_path, file_hash, indexed_at) VALUES (?, ?, CURRENT_TIMESTAMP)", self.files_table),
                    params![meta.source_path, meta.file_hash],
                )
                .map_err(|e| wrapf!(e, "failed to insert file metadata"))?;
                {
                    let sql = if self.keep_embedding_input {
                        format!("INSERT INTO {} (source_path, chunk_index, content, embedding, embedding_input) VALUES (?, ?, ?, ?, ?)", self.chunks_table)
                    } else {
                        format!("INSERT INTO {} (source_path, chunk_index, content, embedding) VALUES (?, ?, ?, ?)", self.chunks_table)
                    };
                    let mut st = tx.prepare(&sql).map_err(|e| wrapf!(e, "failed to prepare chunk insert"))?;
                    for ((doc, emb), input) in docs.iter().zip(&embeddings).zip(&embedding_inputs) {
                        check_embedding(emb, self.vector_dimensions)?;
                        let json = serde_json::to_vec(emb).map_err(|e| wrapf!(e, "failed to marshal embedding"))?;
                        let r = if self.keep_embedding_input {
                            st.execute(params![doc.source_path, doc.chunk_index, doc.content, json, input])
                        } else {
                            st.execute(params![doc.source_path, doc.chunk_index, doc.content, json])
                        };
                        r.map_err(|e| wrapf!(e, "failed to insert chunk {}", doc.chunk_index))?;
                    }
                }
                tx.commit()?;
                Ok(())
            })
        }

        async fn search_similar_vectors(&self, ctx: &Context, query: &[f64], limit: usize) -> Result<Vec<VectorSearchResultData>> {
            ctx_err(ctx)?;
            let input = if self.keep_embedding_input { "c.embedding_input" } else { "NULL" };
            let mut out = self.with(|c| {
                let mut st = c
                    .prepare(&format!(
                        "SELECT c.source_path, c.chunk_index, c.content, c.embedding, {input}, f.file_hash, f.indexed_at
                         FROM {} c JOIN {} f ON c.source_path = f.source_path",
                        self.chunks_table, self.files_table
                    ))
                    .map_err(|e| wrapf!(e, "failed to query documents"))?;
                let mut rows = st.query([])?;
                let mut out = Vec::new();
                while let Some(r) = rows.next().map_err(|e| wrapf!(e, "error iterating rows"))? {
                    let source_path: String = r.get(0)?;
                    let chunk_index: i64 = r.get(1)?;
                    let blob: Vec<u8> = r.get(3)?;
                    let embedding: Vec<f64> =
                        serde_json::from_slice(&blob).map_err(|e| wrapf!(e, "failed to unmarshal embedding"))?;
                    out.push(VectorSearchResultData {
                        document: Document {
                            id: format!("{source_path}_{chunk_index}"),
                            source_path,
                            chunk_index,
                            content: r.get(2)?,
                            file_hash: r.get(5)?,
                            created_at: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                        },
                        embedding_input: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        similarity: cosine_similarity(query, &embedding),
                    });
                }
                Ok(out)
            })?;
            out.sort_by(|a, b| desc(a.similarity, b.similarity));
            out.truncate(limit);
            Ok(out)
        }

        async fn delete_documents_by_path(&self, ctx: &Context, source_path: &str) -> Result<()> {
            ctx_err(ctx)?;
            self.with(|c| {
                c.execute(&format!("DELETE FROM {} WHERE source_path = ?", self.files_table), [source_path])?;
                Ok(())
            })
        }

        async fn get_file_metadata(&self, ctx: &Context, source_path: &str) -> Result<Option<FileMetadata>> {
            ctx_err(ctx)?;
            self.with(|c| {
                c.query_row(
                    &format!(
                        "SELECT f.source_path, f.file_hash, f.indexed_at, COUNT(c.chunk_index) as chunk_count
                         FROM {} f LEFT JOIN {} c ON f.source_path = c.source_path
                         WHERE f.source_path = ?
                         GROUP BY f.source_path, f.file_hash, f.indexed_at",
                        self.files_table, self.chunks_table
                    ),
                    [source_path],
                    meta_row,
                )
                .optional()
                .map_err(|e| wrapf!(e, "failed to get file metadata"))
            })
        }

        async fn get_all_file_metadata(&self, ctx: &Context) -> Result<Vec<FileMetadata>> {
            ctx_err(ctx)?;
            self.with(|c| {
                let mut st = c
                    .prepare(&format!(
                        "SELECT f.source_path, f.file_hash, f.indexed_at, COUNT(c.chunk_index) as chunk_count
                         FROM {} f LEFT JOIN {} c ON f.source_path = c.source_path
                         GROUP BY f.source_path, f.file_hash, f.indexed_at",
                        self.files_table, self.chunks_table
                    ))
                    .map_err(|e| wrapf!(e, "failed to query file metadata"))?;
                let rows = st.query_map([], meta_row)?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r.map_err(|e| wrapf!(e, "failed to scan metadata row"))?);
                }
                Ok(out)
            })
        }

        fn close(&self) -> Result<()> {
            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner()).take();
            match conn {
                Some(c) => Ok(sqliteutil::checkpoint_and_close(c)?),
                None => Ok(()),
            }
        }
    }
}
