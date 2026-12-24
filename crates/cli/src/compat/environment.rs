//! Subset of docker-agent `pkg/environment` needed by the CLI pre-run
//! (shim until `ruagent_config::environment` lands).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::paths::clean;

pub trait Provider: Send + Sync {
    fn get(&self, name: &str) -> Option<String>;
}

/// Go `environment.NewMapEnvProvider`.
#[derive(Default, Clone)]
pub struct MapEnvProvider(HashMap<String, String>);

impl MapEnvProvider {
    pub fn new(vars: HashMap<String, String>) -> Self {
        Self(vars)
    }
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self(
            pairs
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }
}

impl Provider for MapEnvProvider {
    fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

pub struct OsEnvProvider;

impl Provider for OsEnvProvider {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// First provider with a value wins (Go `environment.NewChain`).
pub struct MultiProvider(pub Vec<Arc<dyn Provider>>);

impl Provider for MultiProvider {
    fn get(&self, name: &str) -> Option<String> {
        self.0.iter().find_map(|p| p.get(name))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyValuePair {
    pub key: String,
    pub value: String,
}

/// Go `environment.ReadEnvFile`: `KEY=VALUE` lines, `#` comments, BOM tolerant,
/// one layer of surrounding double quotes stripped.
pub fn read_env_file(path: &Path) -> Result<Vec<KeyValuePair>, String> {
    let buf =
        std::fs::read(path).map_err(|e| format!("open {}: {}", path.display(), io_msg(&e)))?;
    let buf = buf.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&buf);
    let text = String::from_utf8_lossy(buf);
    let mut out = Vec::new();
    for line in text.split('\n') {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!(
                "invalid line in env file {}: {:?} (expected KEY=VALUE)",
                path.display(),
                line
            ));
        };
        let mut v = v.trim();
        if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
            v = &v[1..v.len() - 1];
        }
        out.push(KeyValuePair {
            key: k.trim().to_string(),
            value: v.to_string(),
        });
    }
    Ok(out)
}

/// Go `environment.AbsolutePath`: tilde expansion, traversal rejection, and
/// relative paths resolved under `parent_dir` (or kept relative when empty).
pub fn absolute_path(parent_dir: &str, rel_or_abs: &str) -> Result<PathBuf, String> {
    let mut p = rel_or_abs.to_string();
    if p.starts_with('~') {
        let expanded = super::path::expand_home_dir(&p)?;
        if expanded == p && p != "~" {
            return Err(format!("unsupported tilde expansion format: {p}"));
        }
        p = expanded;
    }
    let has_parent = |s: &str| s.split(['/', '\\']).any(|seg| seg == "..");
    let pb = PathBuf::from(&p);
    if pb.is_absolute() {
        if rel_or_abs.contains("..") {
            return Err(
                "invalid environment file path: path contains directory traversal sequences".into(),
            );
        }
        return Ok(pb);
    }
    if p.is_empty() {
        return Err("invalid environment file path: empty path".into());
    }
    let cleaned = clean(&pb);
    if has_parent(&cleaned.to_string_lossy()) {
        return Err(
            "invalid environment file path: path contains directory traversal sequences".into(),
        );
    }
    if parent_dir.is_empty() {
        return Ok(cleaned);
    }
    let base =
        std::path::absolute(parent_dir).map_err(|e| format!("invalid allowed directory: {e}"))?;
    Ok(clean(base.join(cleaned)))
}

pub fn absolute_paths(parent_dir: &str, paths: &[String]) -> Result<Vec<PathBuf>, String> {
    paths
        .iter()
        .map(|p| {
            absolute_path(parent_dir, p).map_err(|e| format!("failed to resolve path {p}: {e}"))
        })
        .collect()
}

/// Provider over the concatenated pairs of several env files; later files win.
pub fn env_files_provider(paths: &[PathBuf]) -> Result<MapEnvProvider, String> {
    let mut vars = HashMap::new();
    for p in paths {
        for kv in read_env_file(p)? {
            vars.insert(kv.key, kv.value);
        }
    }
    Ok(MapEnvProvider(vars))
}

fn io_msg(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "no such file or directory".into(),
        std::io::ErrorKind::PermissionDenied => "permission denied".into(),
        _ => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn parses_pairs_comments_quotes_and_bom() {
        let d = tempfile::tempdir().unwrap();
        let p = write(
            d.path(),
            ".env",
            "\u{feff}A=1\n# c\n\n B = \"two words\" \nC=x=y\nD=\"\n",
        );
        let got = read_env_file(&p).unwrap();
        let kv: Vec<_> = got
            .iter()
            .map(|k| (k.key.as_str(), k.value.as_str()))
            .collect();
        assert_eq!(
            kv,
            vec![("A", "1"), ("B", "two words"), ("C", "x=y"), ("D", "\"")]
        );
    }

    #[test]
    fn malformed_line_errors_with_path() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "bad.env", "NOT_A_PAIR\n");
        let err = read_env_file(&p).unwrap_err();
        assert!(
            err.contains("bad.env") && err.contains("expected KEY=VALUE"),
            "{err}"
        );
    }

    #[test]
    fn missing_file_errors_with_path() {
        let err = read_env_file(Path::new("/nonexistent/missing.env")).unwrap_err();
        assert!(
            err.contains("missing.env") && err.contains("no such file"),
            "{err}"
        );
    }

    #[test]
    fn absolute_path_rules() {
        assert_eq!(
            absolute_path("", "/a/b.env").unwrap(),
            PathBuf::from("/a/b.env")
        );
        assert!(absolute_path("", "/a/../b.env").is_err());
        assert!(absolute_path("", "../b.env").is_err());
        assert_eq!(
            absolute_path("", "./x/.env").unwrap(),
            PathBuf::from("x/.env")
        );
        assert_eq!(
            absolute_path("/w", "x/.env").unwrap(),
            PathBuf::from("/w/x/.env")
        );
        assert!(absolute_path("", "~bob/.env")
            .unwrap_err()
            .contains("unsupported tilde"));
    }

    #[test]
    fn later_files_win_and_chain_order() {
        let d = tempfile::tempdir().unwrap();
        let a = write(d.path(), "a.env", "K=a\nONLY_A=1");
        let b = write(d.path(), "b.env", "K=b");
        let files = env_files_provider(&[a, b]).unwrap();
        assert_eq!(files.get("K").as_deref(), Some("b"));
        let chain = MultiProvider(vec![
            Arc::new(files),
            Arc::new(MapEnvProvider::from_pairs([("K", "os"), ("OS", "1")])),
        ]);
        assert_eq!(chain.get("K").as_deref(), Some("b"));
        assert_eq!(chain.get("OS").as_deref(), Some("1"));
        assert_eq!(chain.get("ONLY_A").as_deref(), Some("1"));
        assert_eq!(chain.get("NONE"), None);
    }
}
