//! Port of `pkg/environment/env_files.go`.

use std::io;
use std::path::{Path, PathBuf};

use super::path_util::{expand_home_dir, validate_path_in_directory};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyValuePair {
    pub key: String,
    pub value: String,
}

/// Go `AbsolutePaths`.
pub fn absolute_paths(parent_dir: &Path, paths: &[String]) -> Result<Vec<PathBuf>, String> {
    paths
        .iter()
        .map(|p| {
            absolute_path(parent_dir, p).map_err(|e| format!("failed to resolve path {p}: {e}"))
        })
        .collect()
}

/// Go `AbsolutePath`: expands `~`, keeps absolute paths (minus traversal),
/// and confines relative paths to `parent_dir`.
pub fn absolute_path(parent_dir: &Path, rel_or_abs: &str) -> Result<PathBuf, String> {
    let mut p = rel_or_abs.to_string();
    if p.starts_with('~') {
        let expanded = expand_home_dir(&p)?;
        if expanded == p && p != "~" {
            return Err(format!("unsupported tilde expansion format: {p}"));
        }
        p = expanded;
    }
    if Path::new(&p).is_absolute() {
        if rel_or_abs.contains("..") {
            return Err(
                "invalid environment file path: path contains directory traversal sequences".into(),
            );
        }
        return Ok(PathBuf::from(p));
    }
    validate_path_in_directory(&p, &parent_dir.to_string_lossy())
        .map_err(|e| format!("invalid environment file path: {e}"))
}

/// Go `ReadEnvFiles`: concatenation, in file order.
pub fn read_env_files(paths: &[PathBuf]) -> io::Result<Vec<KeyValuePair>> {
    let mut all = Vec::new();
    for p in paths {
        all.extend(read_env_file(p)?);
    }
    Ok(all)
}

/// Go `ReadEnvFile`: `KEY=VALUE` lines, `#` comments, optional surrounding
/// double quotes, UTF-8 BOM tolerated.
pub fn read_env_file(path: &Path) -> io::Result<Vec<KeyValuePair>> {
    let buf = std::fs::read(path)?;
    let buf = buf.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&buf);
    let text = String::from_utf8_lossy(buf);
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "invalid line in env file {}: {line:?} (expected KEY=VALUE)",
                    path.display()
                ),
            ));
        };
        let mut v = v.trim();
        if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
            v = &v[1..v.len() - 1];
        } else if v == "\"" {
            // Go's TrimPrefix+TrimSuffix on a lone quote yields "".
            v = "";
        }
        lines.push(KeyValuePair {
            key: k.trim().to_string(),
            value: v.to_string(),
        });
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, content: &str) {
        std::fs::write(p, content).unwrap();
    }

    #[test]
    fn absolute_path_cases() {
        let home = ruagent_support::paths::user_home_dir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let absd = tempfile::tempdir().unwrap();
        let absolute = absd.path().join("absolute").join("path");
        let r = root.path();
        assert_eq!(
            absolute_path(r, absolute.to_str().unwrap()).unwrap(),
            absolute
        );
        assert_eq!(
            absolute_path(r, "relative/path").unwrap(),
            r.join("relative").join("path")
        );
        assert_eq!(absolute_path(r, "~").unwrap(), home);
        assert_eq!(
            absolute_path(r, "~/env/slack.env").unwrap(),
            home.join("env").join("slack.env")
        );
        assert_eq!(
            absolute_path(r, "~/config/app/settings.env").unwrap(),
            home.join("config/app/settings.env")
        );
        assert!(absolute_path(r, "~user/path")
            .unwrap_err()
            .contains("unsupported tilde expansion format"));
    }

    #[test]
    fn absolute_path_traversal() {
        // Volume-qualified so the absolute case is absolute on Windows too.
        let root = std::env::temp_dir()
            .ancestors()
            .last()
            .unwrap()
            .to_path_buf();
        let base = root.join("base");
        let r = base.as_path();
        let sep = std::path::MAIN_SEPARATOR;
        let trav = format!("{}etc{sep}..{sep}passwd", root.display());
        assert!(absolute_path(r, &trav)
            .unwrap_err()
            .contains("directory traversal"));
        assert!(absolute_path(r, "../escape.env")
            .unwrap_err()
            .contains("path outside allowed directory"));
        assert!(absolute_paths(r, &["ok.env".into(), "../x".into()])
            .unwrap_err()
            .starts_with("failed to resolve path ../x: "));
    }

    #[test]
    fn read_env_files_empty() {
        assert!(read_env_files(&[]).unwrap().is_empty());
    }

    #[test]
    fn read_env_files_multi() {
        let t = tempfile::tempdir().unwrap();
        write(
            &t.path().join(".env1"),
            "KEY1=VALUE1\n# Comment\nKEY2=VALUE2\n",
        );
        write(&t.path().join(".env2"), "\n\nKEY3=\"VALUE3\"\n");
        write(&t.path().join(".env3"), "KEY4 = VALUE4");
        let lines = read_env_files(&[
            t.path().join(".env1"),
            t.path().join(".env2"),
            t.path().join(".env3"),
        ])
        .unwrap();
        let kv: Vec<(&str, &str)> = lines
            .iter()
            .map(|l| (l.key.as_str(), l.value.as_str()))
            .collect();
        assert_eq!(
            kv,
            vec![
                ("KEY1", "VALUE1"),
                ("KEY2", "VALUE2"),
                ("KEY3", "VALUE3"),
                ("KEY4", "VALUE4")
            ]
        );
    }

    #[test]
    fn read_env_file_utf8_bom() {
        let t = tempfile::tempdir().unwrap();
        write(
            &t.path().join(".env"),
            "\u{feff}OPENAI_API_KEY=sk-test\r\nOTHER=1\r\n",
        );
        write(
            &t.path().join(".env-comment"),
            "\u{feff}# keys\nOPENAI_API_KEY=sk-test\n",
        );
        let lines = read_env_file(&t.path().join(".env")).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            (lines[0].key.as_str(), lines[0].value.as_str()),
            ("OPENAI_API_KEY", "sk-test")
        );
        let lines = read_env_file(&t.path().join(".env-comment")).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].key, "OPENAI_API_KEY");
    }

    #[test]
    fn read_env_file_not_found() {
        let t = tempfile::tempdir().unwrap();
        assert!(read_env_file(&t.path().join(".notfound")).is_err());
    }

    #[test]
    fn read_env_file_invalid() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join(".invalid");
        write(&p, "The is not a valid env file");
        let msg = read_env_file(&p).unwrap_err().to_string();
        assert!(msg.contains(&p.display().to_string()));
        assert!(msg.contains("KEY=VALUE"));
    }

    #[test]
    fn read_env_file_unicode_and_edge_values() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join(".env");
        write(&p, "GREETING=\"xin chào 🌏\"\nEQ=a=b\nQ=\"\nEMPTY=\n");
        let lines = read_env_file(&p).unwrap();
        let kv: Vec<(&str, &str)> = lines
            .iter()
            .map(|l| (l.key.as_str(), l.value.as_str()))
            .collect();
        assert_eq!(
            kv,
            vec![
                ("GREETING", "xin chào 🌏"),
                ("EQ", "a=b"),
                ("Q", ""),
                ("EMPTY", "")
            ]
        );
    }
}
