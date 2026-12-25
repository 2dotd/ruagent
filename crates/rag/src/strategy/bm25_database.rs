//! Port of `strategy/bm25_database.go` (`bm25Database` + sqlite store).

use async_trait::async_trait;
use ruagent_core::Context;

use crate::database::{Document, FileMetadata};
use crate::errors::Result;

/// Go `bm25Database`.
#[async_trait]
pub trait Bm25Database: Send + Sync {
    async fn add_document(&self, ctx: &Context, doc: Document) -> Result<()>;
    async fn delete_documents_by_path(&self, ctx: &Context, source_path: &str) -> Result<()>;
    /// Empty when nothing is stored (Go returns a nil slice).
    async fn get_all_documents(&self, ctx: &Context) -> Result<Vec<Document>>;
    async fn get_file_metadata(&self, ctx: &Context, source_path: &str) -> Result<Option<FileMetadata>>;
    async fn set_file_metadata(&self, ctx: &Context, metadata: FileMetadata) -> Result<()>;
    async fn get_all_file_metadata(&self, ctx: &Context) -> Result<Vec<FileMetadata>>;
    async fn delete_file_metadata(&self, ctx: &Context, source_path: &str) -> Result<()>;
    fn close(&self) -> Result<()>;
}

/// Go `sanitizeTableName`.
pub(crate) fn sanitize_table_name(name: &str) -> String {
    let s: String = name
        .bytes()
        .filter_map(|c| match c {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' => Some(c as char),
            b'-' => Some('_'),
            _ => None,
        })
        .collect();
    if s.is_empty() {
        "default".into()
    } else {
        s
    }
}

/// Go `ensureDir`.
pub(crate) fn ensure_dir(file_path: &str) -> std::io::Result<()> {
    match std::path::Path::new(file_path).parent() {
        Some(d) if !d.as_os_str().is_empty() && d != std::path::Path::new(".") => {
            if !d.exists() {
                std::fs::create_dir_all(d)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(not(target_family = "wasm"))]
pub use sqlite::SqliteBm25Db;

#[cfg(not(target_family = "wasm"))]
mod sqlite {
    use std::sync::Mutex;

    use anyhow::anyhow;
    use async_trait::async_trait;
    use ruagent_core::Context;
    use ruagent_support::sqliteutil::{self, rusqlite};
    use rusqlite::{params, Connection, OptionalExtension};

    use super::{ensure_dir, sanitize_table_name, Bm25Database};
    use crate::database::{Document, FileMetadata};
    use crate::errors::{ctx_err, Result};
    use crate::wrapf;

    /// SQLite store for the BM25 strategy (no vectors). Tables are prefixed by
    /// strategy type so several strategies can share one file.
    pub struct SqliteBm25Db {
        conn: Mutex<Option<Connection>>,
        docs_table: String,
        metadata_table: String,
    }

    impl SqliteBm25Db {
        pub fn open(db_path: &str, strategy_name: &str) -> Result<Self> {
            ensure_dir(db_path).map_err(|e| wrapf!(e, "failed to create database directory"))?;
            let conn = sqliteutil::open_db(db_path).map_err(|e| wrapf!(e, "failed to open database"))?;
            let prefix = sanitize_table_name(strategy_name);
            let docs = format!("{prefix}_documents");
            let meta = format!("{prefix}_file_metadata");
            let schema = format!(
                "CREATE TABLE IF NOT EXISTS {docs} (
                    id TEXT PRIMARY KEY,
                    source_path TEXT NOT NULL,
                    chunk_index INTEGER NOT NULL,
                    content TEXT NOT NULL,
                    file_hash TEXT NOT NULL,
                    created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                    UNIQUE(source_path, chunk_index)
                );
                CREATE INDEX IF NOT EXISTS idx_{prefix}_source_path ON {docs}(source_path);
                CREATE INDEX IF NOT EXISTS idx_{prefix}_file_hash ON {docs}(file_hash);
                CREATE INDEX IF NOT EXISTS idx_{prefix}_content_fts ON {docs}(content);
                CREATE TABLE IF NOT EXISTS {meta} (
                    source_path TEXT PRIMARY KEY,
                    file_hash TEXT NOT NULL,
                    last_indexed DATETIME DEFAULT CURRENT_TIMESTAMP,
                    chunk_count INTEGER DEFAULT 0
                );
                CREATE INDEX IF NOT EXISTS idx_{prefix}_metadata_hash ON {meta}(file_hash);"
            );
            conn.execute_batch(&schema)
                .map_err(|e| wrapf!(e, "failed to create schema"))?;
            tracing::info!(path = db_path, table_prefix = %prefix, "BM25 database initialized");
            Ok(Self {
                conn: Mutex::new(Some(conn)),
                docs_table: docs,
                metadata_table: meta,
            })
        }

        fn with<T>(&self, ctx: &Context, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
            ctx_err(ctx)?;
            let mut g = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let conn = g.as_mut().ok_or_else(|| anyhow!("sql: database is closed"))?;
            f(conn)
        }
    }

    fn meta_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<FileMetadata> {
        Ok(FileMetadata {
            source_path: r.get(0)?,
            file_hash: r.get(1)?,
            last_indexed: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            chunk_count: r.get::<_, Option<i64>>(3)?.unwrap_or_default(),
        })
    }

    #[async_trait]
    impl Bm25Database for SqliteBm25Db {
        async fn add_document(&self, ctx: &Context, doc: Document) -> Result<()> {
            self.with(ctx, |c| {
                let tx = c.transaction().map_err(|e| wrapf!(e, "failed to begin transaction"))?;
                let exists = tx
                    .query_row(
                        &format!("SELECT 1 FROM {} WHERE source_path = ? AND chunk_index = ?", self.docs_table),
                        params![doc.source_path, doc.chunk_index],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(|e| wrapf!(e, "failed to check existing document"))?
                    .is_some();
                if exists {
                    tx.execute(
                        &format!(
                            "UPDATE {} SET content = ?, file_hash = ?, created_at = CURRENT_TIMESTAMP WHERE source_path = ? AND chunk_index = ?",
                            self.docs_table
                        ),
                        params![doc.content, doc.file_hash, doc.source_path, doc.chunk_index],
                    )
                    .map_err(|e| wrapf!(e, "failed to update document"))?;
                } else {
                    tx.execute(
                        &format!(
                            "INSERT INTO {} (id, source_path, chunk_index, content, file_hash) VALUES (?, ?, ?, ?, ?)",
                            self.docs_table
                        ),
                        params![doc.id, doc.source_path, doc.chunk_index, doc.content, doc.file_hash],
                    )
                    .map_err(|e| wrapf!(e, "failed to insert document"))?;
                }
                tx.commit()?;
                Ok(())
            })
        }

        async fn delete_documents_by_path(&self, ctx: &Context, source_path: &str) -> Result<()> {
            self.with(ctx, |c| {
                c.execute(&format!("DELETE FROM {} WHERE source_path = ?", self.docs_table), [source_path])?;
                Ok(())
            })
        }

        async fn get_all_documents(&self, ctx: &Context) -> Result<Vec<Document>> {
            self.with(ctx, |c| {
                let mut st = c
                    .prepare(&format!(
                        "SELECT id, source_path, chunk_index, content, file_hash, created_at FROM {}",
                        self.docs_table
                    ))
                    .map_err(|e| wrapf!(e, "failed to query documents"))?;
                let rows = st.query_map([], |r| {
                    Ok(Document {
                        id: r.get(0)?,
                        source_path: r.get(1)?,
                        chunk_index: r.get(2)?,
                        content: r.get(3)?,
                        file_hash: r.get(4)?,
                        created_at: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    })
                })?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r.map_err(|e| wrapf!(e, "failed to scan row"))?);
                }
                Ok(out)
            })
        }

        async fn get_file_metadata(&self, ctx: &Context, source_path: &str) -> Result<Option<FileMetadata>> {
            self.with(ctx, |c| {
                c.query_row(
                    &format!(
                        "SELECT source_path, file_hash, last_indexed, chunk_count FROM {} WHERE source_path = ?",
                        self.metadata_table
                    ),
                    [source_path],
                    meta_row,
                )
                .optional()
                .map_err(|e| wrapf!(e, "failed to get file metadata"))
            })
        }

        async fn set_file_metadata(&self, ctx: &Context, m: FileMetadata) -> Result<()> {
            self.with(ctx, |c| {
                c.execute(
                    &format!(
                        "INSERT INTO {} (source_path, file_hash, last_indexed, chunk_count)
                         VALUES (?, ?, CURRENT_TIMESTAMP, ?)
                         ON CONFLICT(source_path) DO UPDATE SET
                            file_hash = excluded.file_hash,
                            last_indexed = CURRENT_TIMESTAMP,
                            chunk_count = excluded.chunk_count",
                        self.metadata_table
                    ),
                    params![m.source_path, m.file_hash, m.chunk_count],
                )?;
                Ok(())
            })
        }

        async fn get_all_file_metadata(&self, ctx: &Context) -> Result<Vec<FileMetadata>> {
            self.with(ctx, |c| {
                let mut st = c
                    .prepare(&format!(
                        "SELECT source_path, file_hash, last_indexed, chunk_count FROM {}",
                        self.metadata_table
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

        async fn delete_file_metadata(&self, ctx: &Context, source_path: &str) -> Result<()> {
            self.with(ctx, |c| {
                c.execute(&format!("DELETE FROM {} WHERE source_path = ?", self.metadata_table), [source_path])?;
                Ok(())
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
