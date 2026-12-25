//! Port of `pkg/evaluation/build.go`.

use std::path::Path;
use std::sync::Arc;

use ruagent_core::Context;

use super::agent_image::resolved_agent_image;
use super::command::{Command, CommandError};
use super::error::{Error, Result};
use super::eval::Runner;
use super::reference::{parse_digest, parse_reference_repository};
use super::session_ext::EvalCriteria;

pub(crate) const DOCKERFILE_TEMPLATE: &str = include_str!("Dockerfile.template");
pub(crate) const DOCKERFILE_CUSTOM_TEMPLATE: &str = include_str!("Dockerfile.custom.template");

/// Uniquely identifies an image build configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct ImageKey {
    pub(crate) working_dir: String,
    pub(crate) image: String,
}

impl ImageKey {
    pub(crate) fn of(evals: &EvalCriteria) -> Self {
        Self {
            working_dir: evals.working_dir.clone(),
            image: evals.image.clone(),
        }
    }

    /// Stable singleflight key.
    fn key(&self) -> String {
        format!("{}\x00{}", self.working_dir, self.image)
    }
}

/// Fields the Dockerfile templates read (Go template data struct).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DockerfileData {
    pub(crate) copy_working_dir: bool,
    pub(crate) base_image: String,
    pub(crate) agent_image: String,
}

/// Renders the subset of Go `text/template` the Dockerfile templates use:
/// `{{.Field}}` and non-nested `{{if .Field}}…{{end}}`.
pub(crate) fn render_dockerfile(tmpl: &str, data: &DockerfileData) -> String {
    let value = |field: &str| -> String {
        match field {
            ".BaseImage" => data.base_image.clone(),
            ".AgentImage" => data.agent_image.clone(),
            ".CopyWorkingDir" => data.copy_working_dir.to_string(),
            _ => String::new(),
        }
    };
    let truthy = |field: &str| match field {
        ".CopyWorkingDir" => data.copy_working_dir,
        f => !value(f).is_empty(),
    };
    let mut out = String::new();
    let mut rest = tmpl;
    let mut skipping = false;
    while let Some(start) = rest.find("{{") {
        if !skipping {
            out.push_str(&rest[..start]);
        }
        let Some(end) = rest[start..].find("}}") else {
            break;
        };
        let action = rest[start + 2..start + end].trim();
        rest = &rest[start + end + 2..];
        if let Some(cond) = action.strip_prefix("if ") {
            skipping = !truthy(cond.trim());
        } else if action == "end" {
            skipping = false;
        } else if !skipping {
            out.push_str(&value(action));
        }
    }
    if !skipping {
        out.push_str(rest);
    }
    out
}

impl Runner {
    /// Go `getOrBuildImage`: a cached image ID, or one build per key shared
    /// by concurrent callers.
    pub(crate) async fn get_or_build_image(&self, ctx: &Context, evals: &EvalCriteria) -> Result<String> {
        let key = ImageKey::of(evals);
        if let Some(id) = self.image_cache.lock().unwrap().get(&key) {
            return Ok(id.clone());
        }
        let result = self
            .image_build_group
            .run(&key.key(), || async {
                let id = self.build_eval_image(ctx, evals).await.map_err(Arc::new)?;
                self.image_cache
                    .lock()
                    .unwrap()
                    .insert(key.clone(), id.clone());
                Ok::<_, Arc<Error>>(id)
            })
            .await;
        result.map_err(Error::Shared)
    }

    /// Go `resolveBaseImage`: the per-eval image wins over `--base-image`.
    pub(crate) fn resolve_base_image(&self, evals: &EvalCriteria) -> String {
        if evals.image.is_empty() {
            self.config.base_image.clone()
        } else {
            evals.image.clone()
        }
    }

    /// Go `buildEvalImage`: `<runtime> build -q -f- .` with the rendered
    /// Dockerfile on stdin.
    pub(crate) async fn build_eval_image(&self, ctx: &Context, evals: &EvalCriteria) -> Result<String> {
        let mut data = DockerfileData::default();
        let build_context = if evals.working_dir.is_empty() {
            Path::new(&self.config.evals_dir).to_path_buf()
        } else {
            let dir = Path::new(&self.config.evals_dir)
                .join("working_dirs")
                .join(&evals.working_dir);
            if !dir.exists() {
                return Err(Error::msg(format!(
                    "working directory not found: {}",
                    dir.display()
                )));
            }
            data.copy_working_dir = true;
            dir
        };

        data.agent_image = self
            .local_agent_image(ctx, &resolved_agent_image(&self.config))
            .await;

        let mut tmpl = DOCKERFILE_TEMPLATE;
        let base_image = self.resolve_base_image(evals);
        if !base_image.is_empty() {
            tmpl = DOCKERFILE_CUSTOM_TEMPLATE;
            data.base_image = base_image;
        }
        let dockerfile = render_dockerfile(tmpl, &data);

        let runtime = self.config.container_runtime_or_default().to_string();
        let mut cmd = Command::new(&runtime, ["build", "-q", "-f-", "."]);
        cmd.dir = Some(build_context);
        cmd.stdin = Some(dockerfile.into_bytes());
        match self.commands.run(ctx, cmd).await {
            Ok(out) if out.success() => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
            Ok(out) if !out.canceled => Err(Error::msg(format!(
                "{runtime} build failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ))),
            Ok(_) | Err(CommandError::Canceled) => {
                Err(Error::Canceled.wrap(format!("{runtime} build failed")))
            }
            Err(CommandError::Start(e)) => {
                Err(Error::from(e).wrap(format!("{runtime} build failed")))
            }
        }
    }

    /// Pins a locally available manifest so BuildKit cannot resolve a rebuilt
    /// tag to an older registry image.
    pub(crate) async fn local_agent_image(&self, ctx: &Context, image: &str) -> String {
        if image.is_empty() || image.contains('@') {
            return image.to_string();
        }
        let Some(repo) = parse_reference_repository(image) else {
            return image.to_string();
        };
        let cmd = Command::new(
            self.config.container_runtime_or_default(),
            ["image", "inspect", "--format", "{{json .RepoDigests}}", image],
        );
        let out = match self.commands.run(ctx, cmd).await {
            Ok(out) if out.success() => out,
            _ => return image.to_string(),
        };
        let Ok(digests) = serde_json::from_slice::<Option<Vec<String>>>(&out.stdout) else {
            return image.to_string();
        };
        for candidate in digests.unwrap_or_default() {
            if parse_digest(&candidate).is_some_and(|r| r == repo) {
                tracing::debug!(image, digest = %candidate, "Pinning local eval agent image");
                return candidate;
            }
        }
        image.to_string()
    }
}
