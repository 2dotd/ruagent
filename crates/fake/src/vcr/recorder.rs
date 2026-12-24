//! Port of `gopkg.in/dnaeon/go-vcr.v4/pkg/recorder` (modes, matcher, hooks,
//! non-replayable interactions, skip-latency) as a [`RoundTripper`].

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};

use super::cassette::{Cassette, Headers, Interaction, MatcherFn, Request, Response};
use crate::transport::{
    full_body, HttpTransport, ProxyRequest, ProxyResponse, RoundTripper, SharedTransport,
};
use crate::FakeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    RecordOnly,
    ReplayOnly,
    ReplayWithNewEpisodes,
    RecordOnce,
    Passthrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    AfterCapture,
    BeforeSave,
    BeforeResponseReplay,
}

pub type HookFn = Arc<dyn Fn(&mut Interaction) -> Result<(), FakeError> + Send + Sync>;

/// Rust-only diagnostics: what a replay miss looked like (Go only returns
/// `ErrInteractionNotFound`). Lets tests fail loudly with the offending body.
#[derive(Debug, Clone)]
pub struct Miss {
    pub method: String,
    pub url: String,
    pub body: String,
}

pub struct RecorderBuilder {
    name: String,
    mode: Mode,
    matcher: Option<MatcherFn>,
    real_transport: Option<SharedTransport>,
    hooks: Vec<(HookFn, HookKind)>,
    replayable_interactions: bool,
}

impl RecorderBuilder {
    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }
    pub fn with_matcher(mut self, m: MatcherFn) -> Self {
        self.matcher = Some(m);
        self
    }
    pub fn with_real_transport(mut self, t: SharedTransport) -> Self {
        self.real_transport = Some(t);
        self
    }
    pub fn with_hook(mut self, h: HookFn, kind: HookKind) -> Self {
        self.hooks.push((h, kind));
        self
    }
    pub fn with_replayable_interactions(mut self, v: bool) -> Self {
        self.replayable_interactions = v;
        self
    }
    /// Latency is never simulated (`WithSkipRequestLatency(true)` is the only
    /// setting docker-agent uses); kept for option parity.
    pub fn with_skip_request_latency(self, _skip: bool) -> Self {
        self
    }

    pub fn build(self) -> Result<Recorder, FakeError> {
        let exists = Cassette::exists(&self.name);
        let mut cassette = match self.mode {
            Mode::ReplayOnly if !exists => {
                return Err(FakeError::CassetteNotFound(format!("{}.yaml", self.name)))
            }
            Mode::ReplayOnly | Mode::ReplayWithNewEpisodes | Mode::RecordOnce if exists => {
                Cassette::load(&self.name)?
            }
            _ => Cassette::new(&self.name),
        };
        cassette.replayable_interactions = self.replayable_interactions;
        Ok(Recorder {
            mode: self.mode,
            cassette,
            matcher: self.matcher.unwrap_or_else(default_vcr_matcher),
            real: self
                .real_transport
                .unwrap_or_else(|| Arc::new(HttpTransport::default())),
            hooks: self.hooks,
            misses: Mutex::new(Vec::new()),
            recorded: Mutex::new(0),
        })
    }
}

/// go-vcr `cassette.DefaultMatcher` reduced to what can differ once headers are
/// stripped from recordings: method, URL and body.
pub fn default_vcr_matcher() -> MatcherFn {
    Arc::new(|r: &ProxyRequest, i: &Request| {
        r.method.as_str() == i.method && r.url == i.url && r.body.as_ref() == i.body.as_bytes()
    })
}

pub struct Recorder {
    mode: Mode,
    cassette: Cassette,
    matcher: MatcherFn,
    real: SharedTransport,
    hooks: Vec<(HookFn, HookKind)>,
    misses: Mutex<Vec<Miss>>,
    recorded: Mutex<usize>,
}

impl Recorder {
    /// `recorder.New(name, opts…)`; defaults to `ModeRecordOnce`.
    pub fn builder(name: impl Into<String>) -> RecorderBuilder {
        RecorderBuilder {
            name: name.into(),
            mode: Mode::RecordOnce,
            matcher: None,
            real_transport: None,
            hooks: Vec::new(),
            replayable_interactions: false,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn cassette(&self) -> &Cassette {
        &self.cassette
    }

    pub fn misses(&self) -> Vec<Miss> {
        self.misses.lock().unwrap().clone()
    }

    /// `Stop`: persists recordings (record modes only).
    pub fn stop(&self) -> Result<(), FakeError> {
        let save = match self.mode {
            Mode::ReplayOnly | Mode::Passthrough => false,
            Mode::RecordOnce => self.cassette.is_new,
            Mode::RecordOnly | Mode::ReplayWithNewEpisodes => {
                self.cassette.is_new || *self.recorded.lock().unwrap() > 0
            }
        };
        if !save {
            return Ok(());
        }
        // BeforeSave hooks run on the stored interactions.
        if self.hooks.iter().any(|(_, k)| *k == HookKind::BeforeSave) {
            let mut list = self.cassette.interactions();
            for i in &mut list {
                self.run_hooks(HookKind::BeforeSave, i)?;
            }
            let fresh = Cassette::new(&self.cassette.name);
            for i in list {
                fresh.add_interaction(i);
            }
            return fresh.save();
        }
        self.cassette.save()
    }

    fn run_hooks(&self, kind: HookKind, i: &mut Interaction) -> Result<(), FakeError> {
        for (h, k) in &self.hooks {
            if *k == kind {
                h(i)?;
            }
        }
        Ok(())
    }

    async fn record(&self, req: ProxyRequest) -> Result<ProxyResponse, FakeError> {
        let recorded_url = req.record_url.clone().unwrap_or_else(|| req.url.clone());
        let host = url::Url::parse(&req.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        let mut i = Interaction {
            request: Request {
                proto: "HTTP/1.1".into(),
                proto_major: 1,
                proto_minor: 1,
                content_length: req.body.len() as i64,
                host,
                body: String::from_utf8_lossy(&req.body).into_owned(),
                headers: Some(to_headers(&req.headers)),
                url: recorded_url,
                method: req.method.to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let resp = self.real.round_trip(req).await?;
        let (status, headers) = (resp.status, resp.headers.clone());
        let body = resp
            .collect()
            .await
            .map_err(|e| FakeError::Http(e.to_string()))?;
        i.response = Response {
            proto: "HTTP/1.1".into(),
            proto_major: 1,
            proto_minor: 1,
            content_length: body.len() as i64,
            body: String::from_utf8_lossy(&body).into_owned(),
            headers: Some(to_headers(&headers)),
            status: format!(
                "{} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            ),
            code: status.as_u16(),
            ..Default::default()
        };
        self.run_hooks(HookKind::AfterCapture, &mut i)?;
        self.cassette.add_interaction(i);
        *self.recorded.lock().unwrap() += 1;
        Ok(ProxyResponse {
            status,
            headers,
            body: full_body(body),
        })
    }

    fn replay(&self, req: &ProxyRequest) -> Result<ProxyResponse, FakeError> {
        let mut i = match self.cassette.get_interaction(req, &self.matcher) {
            Ok(i) => i,
            Err(e) => {
                self.misses.lock().unwrap().push(Miss {
                    method: req.method.to_string(),
                    url: req.url.clone(),
                    body: String::from_utf8_lossy(&req.body).into_owned(),
                });
                return Err(e);
            }
        };
        self.run_hooks(HookKind::BeforeResponseReplay, &mut i)?;
        Ok(interaction_response(&i))
    }
}

pub fn interaction_response(i: &Interaction) -> ProxyResponse {
    let mut headers = HeaderMap::new();
    for (k, vs) in i.response.headers.iter().flatten() {
        let Ok(name) = HeaderName::try_from(k.as_str()) else {
            continue;
        };
        for v in vs {
            if let Ok(v) = HeaderValue::try_from(v.as_str()) {
                headers.append(name.clone(), v);
            }
        }
    }
    ProxyResponse {
        status: StatusCode::from_u16(i.response.code).unwrap_or(StatusCode::OK),
        headers,
        body: full_body(i.response.body.clone().into_bytes()),
    }
}

fn to_headers(h: &HeaderMap) -> Headers {
    let mut out = Headers::new();
    for (k, v) in h {
        out.entry(canonical_header_key(k.as_str()))
            .or_default()
            .push(v.to_str().unwrap_or("").to_owned());
    }
    out
}

/// `textproto.CanonicalMIMEHeaderKey`.
pub fn canonical_header_key(k: &str) -> String {
    k.split('-')
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + &c.as_str().to_ascii_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

#[async_trait]
impl RoundTripper for Recorder {
    async fn round_trip(&self, req: ProxyRequest) -> Result<ProxyResponse, FakeError> {
        match self.mode {
            Mode::Passthrough => self.real.round_trip(req).await,
            Mode::RecordOnly => self.record(req).await,
            Mode::RecordOnce if self.cassette.is_new => self.record(req).await,
            Mode::RecordOnce | Mode::ReplayOnly => self.replay(&req),
            Mode::ReplayWithNewEpisodes => match self.replay(&req) {
                Err(FakeError::InteractionNotFound) => {
                    self.misses.lock().unwrap().pop();
                    self.record(req).await
                }
                r => r,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Method;

    struct Echo;
    #[async_trait]
    impl RoundTripper for Echo {
        async fn round_trip(&self, req: ProxyRequest) -> Result<ProxyResponse, FakeError> {
            let mut headers = HeaderMap::new();
            headers.insert("x-secret", "s".parse().unwrap());
            Ok(ProxyResponse {
                status: StatusCode::OK,
                headers,
                body: full_body(req.body),
            })
        }
    }

    fn req(body: &str) -> ProxyRequest {
        ProxyRequest::new(Method::POST, "https://api.openai.com/v1/chat/completions")
            .with_body(body.to_owned())
            .with_header("authorization", "Bearer k")
    }

    #[tokio::test]
    async fn record_once_then_replay_once() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("c").display().to_string();
        let rec = Recorder::builder(&name)
            .with_real_transport(Arc::new(Echo))
            .with_hook(Arc::new(crate::remove_headers_hook), HookKind::AfterCapture)
            .build()
            .unwrap();
        let body = rec
            .round_trip(req("hello"))
            .await
            .unwrap()
            .collect()
            .await
            .unwrap();
        assert_eq!(&body[..], b"hello");
        rec.stop().unwrap();
        let raw = std::fs::read_to_string(format!("{name}.yaml")).unwrap();
        assert!(
            !raw.contains("Bearer k") && !raw.contains("x-secret"),
            "{raw}"
        );

        let replay = Recorder::builder(&name)
            .with_mode(Mode::ReplayOnly)
            .build()
            .unwrap();
        let r = replay.round_trip(req("hello")).await.unwrap();
        assert_eq!(&r.collect().await.unwrap()[..], b"hello");
        assert!(matches!(
            replay.round_trip(req("hello")).await,
            Err(FakeError::InteractionNotFound)
        ));
        assert_eq!(replay.misses().len(), 1);
    }

    #[tokio::test]
    async fn replayable_interactions_can_repeat() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("c").display().to_string();
        let rec = Recorder::builder(&name)
            .with_mode(Mode::RecordOnly)
            .with_real_transport(Arc::new(Echo))
            .build()
            .unwrap();
        rec.round_trip(req("a")).await.unwrap();
        rec.stop().unwrap();
        let r = Recorder::builder(&name)
            .with_mode(Mode::ReplayOnly)
            .with_replayable_interactions(true)
            .build()
            .unwrap();
        for _ in 0..3 {
            r.round_trip(req("a")).await.unwrap();
        }
    }

    #[tokio::test]
    async fn replay_only_requires_cassette() {
        assert!(matches!(
            Recorder::builder("/nonexistent/x")
                .with_mode(Mode::ReplayOnly)
                .build(),
            Err(FakeError::CassetteNotFound(_))
        ));
    }

    #[tokio::test]
    async fn replay_with_new_episodes_records_misses() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("c").display().to_string();
        let r = Recorder::builder(&name)
            .with_mode(Mode::ReplayWithNewEpisodes)
            .with_real_transport(Arc::new(Echo))
            .build()
            .unwrap();
        r.round_trip(req("new")).await.unwrap();
        assert!(r.misses().is_empty());
        assert_eq!(r.cassette().interactions().len(), 1);
    }

    #[test]
    fn canonical_keys() {
        assert_eq!(canonical_header_key("x-cagent-forward"), "X-Cagent-Forward");
        assert_eq!(canonical_header_key("content-type"), "Content-Type");
    }
}
