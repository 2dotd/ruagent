//! Port of `gopkg.in/dnaeon/go-vcr.v4/pkg/cassette` (the parts docker-agent
//! uses): on-disk format v2, load/save, interaction lookup with a matcher.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::FakeError;

/// `cassette.CassetteFormatVersion`.
pub const FORMAT_VERSION: u32 = 2;

/// `http.Header` / `url.Values`.
pub type Headers = BTreeMap<String, Vec<String>>;

fn is_zero(v: &bool) -> bool {
    !*v
}

fn zero_duration() -> String {
    "0s".into()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub proto: String,
    #[serde(default)]
    pub proto_major: i32,
    #[serde(default)]
    pub proto_minor: i32,
    #[serde(default)]
    pub content_length: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfer_encoding: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailer: Option<Headers>,
    #[serde(default)]
    pub host: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub remote_addr: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request_uri: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<Headers>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<Headers>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    #[serde(default)]
    pub proto: String,
    #[serde(default)]
    pub proto_major: i32,
    #[serde(default)]
    pub proto_minor: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfer_encoding: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailer: Option<Headers>,
    #[serde(default)]
    pub content_length: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub uncompressed: bool,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub headers: Option<Headers>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub code: u16,
    /// Go `time.Duration` text (`1.5s`); replay ignores it (SkipRequestLatency).
    #[serde(default = "zero_duration", deserialize_with = "de_duration")]
    pub duration: String,
}

impl Default for Response {
    fn default() -> Self {
        Self {
            proto: String::new(),
            proto_major: 0,
            proto_minor: 0,
            transfer_encoding: Vec::new(),
            trailer: None,
            content_length: 0,
            uncompressed: false,
            body: String::new(),
            headers: None,
            status: String::new(),
            code: 0,
            duration: zero_duration(),
        }
    }
}

/// Older cassettes store the duration as integer nanoseconds.
fn de_duration<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = serde_yaml::Value::deserialize(d)?;
    Ok(match v {
        serde_yaml::Value::String(s) => s,
        serde_yaml::Value::Number(n) => format!("{n}ns"),
        _ => zero_duration(),
    })
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Interaction {
    #[serde(default)]
    pub id: u64,
    pub request: Request,
    pub response: Response,
    /// `DiscardOnSave`.
    #[serde(skip)]
    pub discard_on_save: bool,
    #[serde(skip)]
    pub(crate) replayed: bool,
}

#[derive(Serialize, Deserialize)]
struct OnDisk {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    interactions: Vec<Interaction>,
}

/// Matcher signature (`cassette.MatcherFunc`): actual request vs recorded one.
pub type MatcherFn = std::sync::Arc<dyn Fn(&crate::ProxyRequest, &Request) -> bool + Send + Sync>;

pub struct Cassette {
    /// Name without `.yaml`; `file` is `<name>.yaml`.
    pub name: String,
    pub file: PathBuf,
    pub replayable_interactions: bool,
    pub is_new: bool,
    inner: Mutex<Vec<Interaction>>,
}

impl Cassette {
    /// `cassette.New`.
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            file: PathBuf::from(format!("{name}.yaml")),
            name,
            replayable_interactions: false,
            is_new: true,
            inner: Mutex::new(Vec::new()),
        }
    }

    /// `cassette.Load(name)` — reads `<name>.yaml`.
    pub fn load(name: impl Into<String>) -> Result<Self, FakeError> {
        let mut c = Self::new(name);
        let raw = match std::fs::read_to_string(&c.file) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(FakeError::CassetteNotFound(c.file.display().to_string()))
            }
            Err(e) => return Err(e.into()),
        };
        let disk = parse(&raw)?;
        c.is_new = false;
        *c.inner.get_mut().unwrap() = disk;
        Ok(c)
    }

    pub fn exists(name: &str) -> bool {
        Path::new(&format!("{name}.yaml")).exists()
    }

    pub fn interactions(&self) -> Vec<Interaction> {
        self.inner.lock().unwrap().clone()
    }

    /// `AddInteraction`: assigns the next sequential id.
    pub fn add_interaction(&self, mut i: Interaction) {
        let mut list = self.inner.lock().unwrap();
        i.id = list.len() as u64;
        list.push(i);
    }

    /// `GetInteraction`: first eligible interaction the matcher accepts; marks
    /// it replayed unless interactions are replayable.
    pub fn get_interaction(
        &self,
        req: &crate::ProxyRequest,
        matcher: &MatcherFn,
    ) -> Result<Interaction, FakeError> {
        let mut list = self.inner.lock().unwrap();
        for i in list.iter_mut() {
            let eligible = self.replayable_interactions || !i.replayed;
            if eligible && matcher(req, &i.request) {
                i.replayed = true;
                return Ok(i.clone());
            }
        }
        Err(FakeError::InteractionNotFound)
    }

    /// `Save`: writes `---\n` + YAML, creating parent dirs; drops discarded interactions.
    pub fn save(&self) -> Result<(), FakeError> {
        let list: Vec<Interaction> = self
            .inner
            .lock()
            .unwrap()
            .iter()
            .filter(|i| !i.discard_on_save)
            .cloned()
            .collect();
        if let Some(dir) = self.file.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let yaml = serde_yaml::to_string(&OnDisk {
            version: FORMAT_VERSION,
            interactions: list,
        })
        .map_err(|e| FakeError::Cassette(e.to_string()))?;
        std::fs::write(&self.file, format!("---\n{yaml}"))?;
        Ok(())
    }
}

pub fn parse(raw: &str) -> Result<Vec<Interaction>, FakeError> {
    let disk: OnDisk = serde_yaml::from_str(raw).map_err(|e| FakeError::Cassette(e.to_string()))?;
    if disk.version != FORMAT_VERSION {
        return Err(FakeError::UnsupportedCassetteFormat(disk.version));
    }
    Ok(disk.interactions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_save_load() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("nested/rec").display().to_string();
        let c = Cassette::new(&name);
        c.add_interaction(Interaction {
            request: Request {
                method: "POST".into(),
                url: "https://x/v1".into(),
                body: "{}".into(),
                ..Default::default()
            },
            response: Response {
                code: 200,
                body: "data: a\n\n".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        c.add_interaction(Interaction {
            discard_on_save: true,
            ..Default::default()
        });
        c.save().unwrap();
        let raw = std::fs::read_to_string(format!("{name}.yaml")).unwrap();
        assert!(raw.starts_with("---\nversion: 2\n"), "{raw}");
        let back = Cassette::load(&name).unwrap();
        assert!(!back.is_new);
        let list = back.interactions();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].response.body, "data: a\n\n");
        assert_eq!(list[0].response.duration, "0s");
    }

    #[test]
    fn load_missing_is_not_found() {
        assert!(matches!(
            Cassette::load("/nonexistent/x"),
            Err(FakeError::CassetteNotFound(_))
        ));
    }

    #[test]
    fn rejects_unsupported_version() {
        assert!(matches!(
            parse("version: 1\ninteractions: []"),
            Err(FakeError::UnsupportedCassetteFormat(1))
        ));
    }

    #[test]
    fn rejects_malformed_yaml() {
        assert!(matches!(parse("version: [\n"), Err(FakeError::Cassette(_))));
    }

    #[test]
    fn integer_duration_is_accepted() {
        let l = parse("version: 2\ninteractions:\n- request: {method: GET, url: u}\n  response: {code: 200, duration: 1500}\n").unwrap();
        assert_eq!(l[0].response.duration, "1500ns");
    }
}
