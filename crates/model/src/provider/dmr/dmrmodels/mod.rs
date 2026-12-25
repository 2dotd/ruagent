//! Port of `pkg/model/provider/dmr/dmrmodels`: Docker Model Runner endpoint
//! discovery, endpoint resolution, and unload URL helpers.
//!
//! Go reaches Docker through `docker` CLI `exec.Command` calls (see
//! `docker.go`); RU replaces that with the injectable [`DockerCli`] seam so
//! tests and embedded hosts can drive (or block) the CLI without a shell.
//! The package is deliberately free of the provider client so runtime-only
//! embedders can use model discovery without linking the full DMR client
//! (Go package doc).

pub mod docker;
pub mod list;
pub mod resolve;
pub mod unload;

pub use docker::{
    context_with_docker_connection, docker_cli, docker_command_args, has_docker_connection,
    with_docker_cli, CliDockerRunner, DockerCli, DockerCliError, DockerConnection, DockerDial,
};
pub use list::{
    get_model, list_models, list_models_at, list_models_with_metadata,
    list_models_with_metadata_at, Metadata, Model,
};
pub use resolve::{
    default_container_url, default_host_url, default_url, docker_model_endpoint_and_engine,
    err_not_installed, is_not_installed_error, resolve_base_url, test_dmr_connectivity,
    DockerModelStatusError, DMR_DEFAULT_PORT, DMR_EXPERIMENTAL_ENDPOINTS_PREFIX,
    DMR_INFERENCE_PREFIX, NOT_INSTALLED_MESSAGE,
};
pub use unload::{unload_url, PROVIDER_TYPE};
