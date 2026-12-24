//! go-vcr v4 cassette model (`gopkg.in/dnaeon/go-vcr.v4/pkg/cassette`), read-only.
//! Only the fields the replay proxy needs are kept; unknown fields are ignored.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// go-vcr `cassette.CassetteFormatVersion`; other versions are rejected like Go does.
pub const FORMAT_VERSION: u32 = 2;

pub type Headers = BTreeMap<String, Vec<String>>;

#[derive(Debug, Deserialize)]
pub struct Cassette {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub interactions: Vec<Interaction>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Interaction {
    #[serde(default)]
    pub id: u64,
    pub request: Request,
    pub response: Response,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Response {
    #[serde(default)]
    pub code: u16,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub headers: Option<Headers>,
}

/// `testdata/cassettes/<name>.yaml`, where `name` is the Go `t.Name()`
/// (subtests keep the `/`, e.g. `TestDebug_Title/OpenAI`).
pub fn path_for(name: &str) -> PathBuf {
    super::tests_dir()
        .join("testdata")
        .join("cassettes")
        .join(format!("{name}.yaml"))
}

pub fn load(path: &Path) -> Result<Cassette, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| {
        format!(
            "cassette {}: {e} (recording is not supported in the Rust harness; \
             record it with docker-agent and copy it here)",
            path.display()
        )
    })?;
    parse(&raw).map_err(|e| format!("cassette {}: {e}", path.display()))
}

pub fn parse(raw: &str) -> Result<Cassette, String> {
    let cassette: Cassette = serde_yaml::from_str(raw).map_err(|e| e.to_string())?;
    if cassette.version != FORMAT_VERSION {
        return Err(format!(
            "unsupported cassette version {} (want {FORMAT_VERSION})",
            cassette.version
        ));
    }
    Ok(cassette)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_copied_cassette_parses() {
        let root = super::super::tests_dir().join("testdata/cassettes");
        let mut stack = vec![root];
        let mut count = 0;
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "yaml") {
                    let c = load(&path).unwrap();
                    for i in &c.interactions {
                        assert!(!i.request.method.is_empty(), "{}", path.display());
                        assert!(i.request.url.starts_with("https://"), "{}", path.display());
                    }
                    count += 1;
                }
            }
        }
        assert_eq!(count, 33, "26 top-level + 7 TestDebug_Title cassettes");
    }

    #[test]
    fn empty_interactions() {
        let c = parse("---\nversion: 2\ninteractions: []\n").unwrap();
        assert!(c.interactions.is_empty());
    }

    #[test]
    fn rejects_other_versions() {
        assert!(parse("version: 1\ninteractions: []\n")
            .unwrap_err()
            .contains("unsupported cassette version 1"));
    }

    #[test]
    fn rejects_malformed_yaml() {
        assert!(parse("version: [\n").is_err());
    }

    #[test]
    fn literal_block_keeps_trailing_newlines() {
        let c = parse(
            "version: 2\ninteractions:\n- id: 0\n  request: {method: POST, url: 'https://x', body: ''}\n  response:\n    code: 200\n    body: |+\n      data: a\n\n      data: b\n\n",
        )
        .unwrap();
        assert_eq!(c.interactions[0].response.body, "data: a\n\ndata: b\n\n");
    }

    #[test]
    fn missing_file_explains_recording() {
        let err = load(Path::new("/nonexistent/TestX.yaml")).unwrap_err();
        assert!(err.contains("recording is not supported"), "{err}");
    }
}
