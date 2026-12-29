//! Port of `docker-agent/pkg/desktop`: Docker Desktop socket paths, the
//! backend API client, the running/version/UUID probes, the Docker Hub token
//! and account (secrets engine, Desktop, minted), and the secrets-engine
//! client subset docker-agent uses. `socket` and the `transport` detection
//! seam are below; the unix-socket proxy transport is still pending.

pub mod backend;
mod http1;
pub mod login;
mod proto;
pub mod secrets_client;
pub mod secrets_engine;
pub mod socket;
pub mod transport;

pub use backend::{
    client_backend, get_uuid, get_version, is_docker_desktop_running, is_wsl, paths,
    DockerDesktopPaths, RawClient,
};
pub use login::{
    get_token, get_token_with_source, get_user_info, invalidate_token, Desktop, DockerHubInfo,
    Source,
};
pub use secrets_engine::secrets_engine_error;

#[cfg(test)]
mod tests;
