//! Port of docker-agent `pkg/tour`: persists the getting-started tour state
//! next to the first-run marker in the user's config directory.

use std::path::PathBuf;

use crate::paths;

/// Go `tour.Status`: the persisted outcome of the first-run tour offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    /// Neither started nor declined permanently (Go `""`).
    #[default]
    Unanswered,
    /// Started at least once (Go `"done"`).
    Done,
    /// Never offer again (Go `"never"`).
    Never,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Unanswered => "",
            Status::Done => "done",
            Status::Never => "never",
        }
    }
}

/// Go `noTourEnvVars`.
const NO_TOUR_ENV_VARS: [&str; 2] = ["DOCKER_AGENT_NO_TOUR", "CAGENT_NO_TOUR"];

fn state_path() -> PathBuf {
    paths::get_config_dir().join(".cagent_tour")
}

/// Go `ReadStatus`: a missing file, read error or unknown content all read
/// as [`Status::Unanswered`].
pub fn read_status() -> Status {
    match std::fs::read_to_string(state_path()) {
        Ok(data) => match data.trim() {
            "done" => Status::Done,
            "never" => Status::Never,
            _ => Status::Unanswered,
        },
        Err(_) => Status::Unanswered,
    }
}

fn write_status(status: Status) -> std::io::Result<()> {
    let dir = paths::get_config_dir();
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(&dir)?;
    std::fs::write(state_path(), format!("{}\n", status.as_str()))
}

/// Go `MarkDone`: the tour was started, so the offer is not shown again.
pub fn mark_done() -> std::io::Result<()> {
    write_status(Status::Done)
}

/// Go `MarkNever`: the user never wants to see the offer again.
pub fn mark_never() -> std::io::Result<()> {
    write_status(Status::Never)
}

/// Go `DisabledByEnv`: `DOCKER_AGENT_NO_TOUR=1` or `CAGENT_NO_TOUR=1`.
pub fn disabled_by_env(getenv: impl Fn(&str) -> String) -> bool {
    NO_TOUR_ENV_VARS.iter().any(|name| getenv(name) == "1")
}

/// Go `ShouldOffer`: not taken, not opted out, not suppressed by env.
pub fn should_offer(getenv: impl Fn(&str) -> String) -> bool {
    !disabled_by_env(getenv) && read_status() == Status::Unanswered
}
