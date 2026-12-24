//! Port of docker-agent `pkg/fake` (VCR record/replay AI proxy) and
//! `pkg/recording`. See `docs/port/fake.md`.

pub mod environment;
pub mod matcher;
pub mod proxy;
pub mod recording;
pub mod streaming_recorder;
pub mod transport;
pub mod vcr;

pub use proxy::{remove_headers_hook, Proxy, ProxyOptions};
pub use transport::{ProxyRequest, ProxyResponse, RoundTripper};

#[derive(Debug, thiserror::Error)]
pub enum FakeError {
    #[error("requested cassette not found: {0}")]
    CassetteNotFound(String),
    #[error("unsupported cassette version format: {0}")]
    UnsupportedCassetteFormat(u32),
    #[error("requested interaction not found")]
    InteractionNotFound,
    #[error("cassette: {0}")]
    Cassette(String),
    #[error("invalid upstream gateway URL {0:?}")]
    InvalidGateway(String),
    #[error("{0}")]
    Http(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
