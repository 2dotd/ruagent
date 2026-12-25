//! Port of `strategy/helpers.go`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::anyhow;
use ruagent_config::latest::{RAGDatabaseConfig, RAGStrategyConfig};
use ruagent_model::config::ModelConfig;
use ruagent_support::fsx::{self, VcsMatcher};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{BuildContext, ChunkingConfig, EventSender, ShouldIgnoreFn};
use crate::errors::Result;
use crate::types::Event;

pub type Params = BTreeMap<String, Value>;

/// Go `MergeDocPaths`: shared docs then strategy docs, absolute, deduplicated.
pub fn merge_doc_paths(shared: &[String], strategy: &[String], parent_dir: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for d in shared.iter().chain(strategy) {
        let abs = make_absolute(d, parent_dir);
        if seen.insert(abs.clone()) {
            out.push(abs);
        }
    }
    out
}

/// Go `filepath.EvalSymlinks` (no `\\?\` prefix on Windows).
pub(crate) fn eval_symlinks(p: &Path) -> Option<PathBuf> {
    let r = std::fs::canonicalize(p).ok()?;
    let s = r.to_string_lossy();
    Some(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => r,
    })
}

pub(crate) fn abs_path(p: &str) -> String {
    fsx::normalize_path(p)
}

/// Go `ResolveDatabasePath`. Without a configured database the index lives
/// under the data dir, keyed by the workspace so checkouts never share rows.
pub fn resolve_database_path(db: &RAGDatabaseConfig, parent_dir: &str, default_name: &str) -> Result<String> {
    if db.is_empty() {
        let mut root = ruagent_support::paths::get_data_dir();
        if !parent_dir.is_empty() {
            let mut dir = PathBuf::from(abs_path(parent_dir));
            if let Some(r) = eval_symlinks(&dir) {
                dir = r;
            }
            let sum = Sha256::digest(dir.to_string_lossy().as_bytes());
            root = root.join("rag").join(hex::encode(sum));
        }
        return Ok(root.join(default_name).to_string_lossy().into_owned());
    }
    let s = db.as_string();
    if s.contains("://") {
        return Ok(s.to_string());
    }
    if !Path::new(s).is_absolute() {
        if parent_dir.is_empty() {
            tracing::debug!(path = s, "Resolving relative database path with empty parentDir, using working directory");
            return Ok(abs_path(s));
        }
        return Ok(clean_join(parent_dir, s));
    }
    Ok(s.to_string())
}

/// Go `filepath.Clean` (lexical).
pub fn clean_path(p: &str) -> String {
    let c = clean_join("", p);
    if c.is_empty() {
        ".".into()
    } else {
        c
    }
}

/// Go `filepath.Join` (joins then cleans).
pub(crate) fn clean_join(base: &str, rel: &str) -> String {
    let joined = Path::new(base).join(rel);
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}

/// Typed parameter reads with Go's numeric coercion (`GetParam[T]`).
pub trait Param: Sized {
    fn from_value(v: &Value) -> Option<Self>;
}

impl Param for i64 {
    fn from_value(v: &Value) -> Option<Self> {
        let n = v.as_number()?;
        n.as_i64()
            .or_else(|| n.as_u64().map(|u| u as i64))
            .or_else(|| n.as_f64().map(|f| f as i64))
    }
}

impl Param for f64 {
    fn from_value(v: &Value) -> Option<Self> {
        v.as_number()?.as_f64()
    }
}

impl Param for String {
    fn from_value(v: &Value) -> Option<Self> {
        v.as_str().map(str::to_string)
    }
}

impl Param for bool {
    fn from_value(v: &Value) -> Option<Self> {
        v.as_bool()
    }
}

/// Go `GetParam`.
pub fn get_param<T: Param>(params: &Params, key: &str, default: T) -> T {
    get_param_ptr(params, key).unwrap_or(default)
}

/// Go `GetParamPtr`: `None` when absent or of an incompatible type.
pub fn get_param_ptr<T: Param>(params: &Params, key: &str) -> Option<T> {
    params.get(key).and_then(T::from_value)
}

/// Go `makeAbsolute`.
pub fn make_absolute(p: &str, parent_dir: &str) -> String {
    if Path::new(p).is_absolute() {
        return p.to_string();
    }
    if parent_dir.is_empty() {
        tracing::debug!(path = p, "Resolving relative path with empty parentDir, using working directory");
        return abs_path(p);
    }
    clean_join(parent_dir, p)
}

/// Go `EmitEvent`: non-blocking send that drops when the channel is full.
pub fn emit_event(events: &Option<EventSender>, mut event: Event, strategy_name: &str) {
    if let Some(tx) = events {
        event.strategy_name = strategy_name.to_string();
        let t = event.r#type;
        if tx.try_send(event).is_err() {
            tracing::warn!(strategy = strategy_name, event_type = t.as_str(), "RAG event channel full, dropping event");
        }
    }
}

/// Go `ResolveModelConfig`: inline `provider/model` or a named model.
pub fn resolve_model_config(r: &str, models: &BTreeMap<String, ModelConfig>) -> Result<ModelConfig> {
    if let Some((p, m)) = r.split_once('/') {
        return Ok(ModelConfig {
            provider: p.into(),
            model: m.into(),
            ..Default::default()
        });
    }
    models
        .get(r)
        .cloned()
        .ok_or_else(|| anyhow!("model {r:?} not found"))
}

/// Go `ParseChunkingConfig`: 4000 (code-aware) / 1500 default size, 75 overlap.
pub fn parse_chunking_config(cfg: &RAGStrategyConfig) -> ChunkingConfig {
    let size = match cfg.chunking.size {
        0 if cfg.chunking.code_aware => 4000,
        0 => 1500,
        s => s,
    };
    ChunkingConfig {
        size,
        overlap: if cfg.chunking.overlap == 0 { 75 } else { cfg.chunking.overlap },
        respect_word_boundaries: cfg.chunking.respect_word_boundaries,
        code_aware: cfg.chunking.code_aware,
    }
}

/// Go `BuildShouldIgnore`: strategy `respect_vcs` overrides the RAG level.
pub fn build_should_ignore(build_ctx: &BuildContext, params: &Params) -> Option<ShouldIgnoreFn> {
    let respect = params
        .get("respect_vcs")
        .and_then(Value::as_bool)
        .unwrap_or(build_ctx.respect_vcs);
    if !respect {
        return None;
    }
    match VcsMatcher::new(&build_ctx.parent_dir) {
        Ok(Some(m)) => {
            tracing::debug!(repo_root = %m.repo_root().display(), "VCS ignore filtering enabled");
            Some(Arc::new(move |p: &str| m.should_ignore(p)))
        }
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(error = %e, "Failed to initialize VCS matcher");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn db(v: &str) -> RAGDatabaseConfig {
        RAGDatabaseConfig::new(v)
    }

    // TestGetParamPtrNumericConversions
    #[test]
    fn get_param_ptr_numeric_conversions() {
        for (name, v, want_i, want_f) in [
            ("int", json!(42), 42, 42.0),
            ("int64", json!(-42), -42, -42.0),
            ("uint64", json!(42u64), 42, 42.0),
            ("float64", json!(-42.75), -42, -42.75),
            ("zero", json!(0), 0, 0.0),
        ] {
            let p = Params::from([("value".to_string(), v.clone())]);
            assert_eq!(get_param_ptr::<i64>(&p, "value"), Some(want_i), "{name}");
            assert_eq!(get_param_ptr::<f64>(&p, "value"), Some(want_f), "{name}");
            assert_eq!(p["value"], v, "{name}: params untouched");
        }
    }

    // TestGetParamPtrMissingAndIncompatibleValues (int32/float32 rows have no JSON equivalent)
    #[test]
    fn get_param_ptr_missing_and_incompatible() {
        for p in [
            Params::new(),
            Params::from([("other".into(), json!(42))]),
            Params::from([("value".into(), Value::Null)]),
            Params::from([("value".into(), json!("42"))]),
            Params::from([("value".into(), json!(true))]),
        ] {
            assert_eq!(get_param_ptr::<i64>(&p, "value"), None);
            assert_eq!(get_param_ptr::<f64>(&p, "value"), None);
        }
    }

    // TestGetParamPtrTypedFallback (adapted: string/bool typed reads)
    #[test]
    fn get_param_ptr_typed_fallback() {
        let p = Params::from([("text".into(), json!("hello")), ("plain".into(), json!(42))]);
        assert_eq!(get_param_ptr::<String>(&p, "text").as_deref(), Some("hello"));
        assert_eq!(get_param_ptr::<String>(&p, "plain"), None);
        assert_eq!(get_param(&p, "missing", 7i64), 7);
        assert!(get_param(&p, "nope", true));
    }

    #[test]
    fn make_absolute_with_parent_dir() {
        let parent = tempfile::tempdir().unwrap();
        let parent = parent.path().to_string_lossy().into_owned();
        let abs = tempfile::tempdir().unwrap().path().join("absolute").join("file.go");
        let abs = abs.to_string_lossy().into_owned();
        assert_eq!(make_absolute("relative.go", &parent), clean_join(&parent, "relative.go"));
        assert_eq!(make_absolute(&abs, &parent), abs);
    }

    #[test]
    fn make_absolute_empty_parent_dir() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(make_absolute("relative.go", ""), cwd.join("relative.go").to_string_lossy());
    }

    #[test]
    fn resolve_database_path_cases() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(resolve_database_path(&db("./my.db"), "", "default").unwrap(), cwd.join("my.db").to_string_lossy());

        let abs = tempfile::tempdir().unwrap().path().join("absolute").join("my.db");
        let abs = abs.to_string_lossy().into_owned();
        assert_eq!(resolve_database_path(&db(&abs), "/elsewhere", "default").unwrap(), abs);

        let parent = tempfile::tempdir().unwrap();
        let ps = parent.path().to_string_lossy().into_owned();
        assert_eq!(resolve_database_path(&db("./my.db"), &ps, "default").unwrap(), parent.path().join("my.db").to_string_lossy());

        assert_eq!(resolve_database_path(&db("postgres://x"), &ps, "d").unwrap(), "postgres://x");
    }

    #[test]
    fn default_database_path_is_keyed_by_workspace() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let empty = RAGDatabaseConfig::default();
        let pa = resolve_database_path(&empty, &a.path().to_string_lossy(), "x.db").unwrap();
        let pb = resolve_database_path(&empty, &b.path().to_string_lossy(), "x.db").unwrap();
        assert_ne!(pa, pb);
        assert!(pa.ends_with("x.db") && pa.contains("rag"));
    }

    #[test]
    fn merge_doc_paths_empty_parent_dir() {
        let cwd = std::env::current_dir().unwrap();
        let got = merge_doc_paths(&["shared.go".into()], &["extra.go".into(), "shared.go".into()], "");
        assert_eq!(
            got,
            vec![
                cwd.join("shared.go").to_string_lossy().into_owned(),
                cwd.join("extra.go").to_string_lossy().into_owned()
            ]
        );
    }

    #[test]
    fn resolve_model_config_cases() {
        let m = resolve_model_config("openai/gpt", &BTreeMap::new()).unwrap();
        assert_eq!((m.provider.as_str(), m.model.as_str()), ("openai", "gpt"));
        let named = BTreeMap::from([(
            "fast".to_string(),
            ModelConfig {
                provider: "p".into(),
                model: "m".into(),
                ..Default::default()
            },
        )]);
        assert_eq!(resolve_model_config("fast", &named).unwrap().model, "m");
        assert_eq!(resolve_model_config("nope", &named).unwrap_err().to_string(), "model \"nope\" not found");
    }

    #[test]
    fn chunking_defaults() {
        let mut cfg = RAGStrategyConfig::default();
        assert_eq!(parse_chunking_config(&cfg).size, 1500);
        assert_eq!(parse_chunking_config(&cfg).overlap, 75);
        cfg.chunking.code_aware = true;
        assert_eq!(parse_chunking_config(&cfg).size, 4000);
    }
}
