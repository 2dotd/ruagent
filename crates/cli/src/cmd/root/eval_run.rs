//! Port of `runEvalCommand` / `checkBaseline` (`cmd/root/eval.go`) over
//! `ruagent_eval::evaluation`.
//!
//! Deviations: Go swaps the global slog logger for a debug text handler on
//! the run log; tracing's global subscriber cannot be swapped per command,
//! so the log file gets the run header and the tee'd report only. The
//! console writer is the process stdout (the eval report streams from
//! worker tasks, which need a `'static` sink).

use std::fs::File;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_config::latest;
use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_configload::config::{load, LoadOptions, Source};
use ruagent_core::Context;
use ruagent_eval::evaluation::{
    self as evaluation, AgentSource, ConfigLoader, EvalRun, SharedWriter, Writer,
};
use ruagent_platform::environment::DynProvider;

use super::doctor::typed_providers;
use super::eval::EvalCmd;
use super::flags::RuntimeConfig;
use crate::error::{CliError, Result};

/// Go `io.MultiWriter(consoleOut, logFile)`.
struct Tee {
    console: SharedWriter,
    log: Mutex<File>,
}

impl Writer for Tee {
    fn write_str(&self, s: &str) {
        self.console.write_str(s);
        let _ = self.log.lock().unwrap().write_all(s.as_bytes());
    }
}

/// `pkg/config` source wrapper so the evaluation runner can re-read it.
struct EvalSource(Arc<dyn Source>);

#[async_trait]
impl AgentSource for EvalSource {
    fn name(&self) -> String {
        self.0.name()
    }
    fn parent_dir(&self) -> String {
        self.0.parent_dir()
    }
    async fn read(&self, ctx: &Context) -> evaluation::Result<Vec<u8>> {
        self.0
            .read(ctx)
            .await
            .map_err(|e| evaluation::Error::msg(e.to_string()))
    }
    fn encrypted_config(&self) -> String {
        self.0
            .as_encrypted_config_source()
            .map(|e| e.encrypted_config())
            .unwrap_or_default()
    }
}

/// The evaluation's view of an [`AgentSource`] as a `pkg/config` source.
struct BorrowedSource<'a>(&'a dyn AgentSource);

#[async_trait]
impl Source for BorrowedSource<'_> {
    fn name(&self) -> String {
        self.0.name()
    }
    fn parent_dir(&self) -> String {
        self.0.parent_dir()
    }
    async fn read(&self, ctx: &Context) -> ruagent_configload::error::Result<Vec<u8>> {
        self.0
            .read(ctx)
            .await
            .map_err(|e| ruagent_configload::error::Error::msg(e.to_string()))
    }
}

/// Go `sources.Resolve` + `config.Load(…, WithFlavors, WithVersions(legacy))`.
struct CliConfigLoader {
    env: DynProvider,
}

#[async_trait]
impl ConfigLoader for CliConfigLoader {
    async fn resolve(&self, agent_filename: &str) -> evaluation::Result<Arc<dyn AgentSource>> {
        let source = resolve(
            agent_filename,
            Some(self.env.clone()),
            &ResolveOptions::default(),
        )
        .map_err(|e| evaluation::Error::msg(e.to_string()))?;
        Ok(Arc::new(EvalSource(source)))
    }

    async fn load(
        &self,
        ctx: &Context,
        source: &dyn AgentSource,
        flavors: &[String],
    ) -> evaluation::Result<latest::Config> {
        let opts = LoadOptions::new()
            .with_flavors(flavors.iter().cloned())
            .with_versions(Some(ruagent_config::legacy::register));
        load(ctx, &BorrowedSource(source), opts)
            .await
            .map_err(|e| evaluation::Error::msg(e.to_string()))
    }
}

/// Go `evalFlags.runConfig` as the evaluation package sees it.
fn eval_runtime_config(rc: &RuntimeConfig) -> Result<evaluation::RuntimeConfig> {
    let env: DynProvider = Arc::new(super::debug_oauth::EnvBridge(
        rc.env_provider().map_err(CliError::Runtime)?,
    ));
    Ok(evaluation::RuntimeConfig {
        flavors: rc.flavors.clone(),
        providers: typed_providers(rc.providers.as_ref()),
        models_gateway: rc.models_gateway.clone(),
        env_provider: Some(env.clone()),
        provider_registry: Some(ruagent_model::provider::providers::new_default_registry()),
        config_loader: Some(Arc::new(CliConfigLoader { env })),
        evaluator_factory: Some(Arc::new(evaluation::ProviderEvaluatorFactory)),
        ..Default::default()
    })
}

/// Go `runEvalCommand` after flag validation.
pub fn run_eval(ctx: &Context, cmd: &EvalCmd, rc: &RuntimeConfig) -> Result<()> {
    let evals_dir = cmd.eval_dir.clone().unwrap_or_else(|| "./evals".into());
    let output_dir = if cmd.output.is_empty() {
        Path::new(&evals_dir).join("results")
    } else {
        PathBuf::from(&cmd.output)
    };
    create_private_dir(&output_dir)
        .map_err(|e| CliError::Runtime(format!("creating output directory: {e}")))?;

    let run_name = evaluation::generate_run_name();
    let log_path = output_dir.join(format!("{run_name}.log"));
    let mut log_file = open_private(&log_path)
        .map_err(|e| CliError::Runtime(format!("creating log file: {e}")))?;

    let cfg = evaluation::Config {
        agent_filename: cmd.agent_file.clone(),
        flavors: rc.flavors.clone(),
        evals_dir: evals_dir.clone(),
        judge_model: cmd.judge_model.clone(),
        judge_type: cmd.judge_type.clone(),
        concurrency: cmd.concurrency.max(1) as usize,
        tty_fd: 1,
        only: cmd.only.clone(),
        base_image: cmd.base_image.clone(),
        agent_image: cmd.agent_image.clone(),
        keep_containers: cmd.keep_containers,
        env_vars: cmd.env.clone(),
        repeat: cmd.repeat.max(1) as usize,
        container_runtime: cmd.container_runtime.clone(),
    };
    write_log_header(&mut log_file, &run_name, &cfg)?;

    let console: SharedWriter = Arc::new(evaluation::Stdout);
    let tee: Arc<Tee> = Arc::new(Tee {
        console: console.clone(),
        log: Mutex::new(log_file),
    });
    let tee_out: SharedWriter = tee.clone();
    let is_tty = std::io::stdout().is_terminal();
    let run_config = eval_runtime_config(rc)?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let (run, eval_err) = evaluation::evaluate(
            ctx,
            console,
            tee_out.clone(),
            is_tty,
            &run_name,
            &run_config,
            cfg,
        )
        .await;
        let Some(mut run) = run else {
            return eval_err.map_err(|e| CliError::Runtime(e.to_string()));
        };
        match evaluation::save_run_sessions(&run, &output_dir).await {
            Ok(p) => tee_out.write_str(&format!("\nSessions DB: {}\n", p.display())),
            Err(e) => tracing::error!(error = %e, "Failed to save sessions database"),
        }
        match evaluation::save_run_sessions_json(&mut run, &output_dir) {
            Ok(p) => tee_out.write_str(&format!("Sessions JSON: {}\n", p.display())),
            Err(e) => tracing::error!(error = %e, "Failed to save sessions JSON"),
        }
        tee_out.write_str(&format!("Log: {}\n", log_path.display()));

        if let Err(e) = eval_err {
            if !cmd.baseline.is_empty() {
                tee_out.write_str("\nSkipping baseline comparison: the run did not complete.\n");
            }
            return Err(CliError::Runtime(e.to_string()));
        }
        check_baseline(&*tee_out, &cmd.baseline, cmd.regression_tolerance, &run)
    })
}

/// Go `checkBaseline`: a regression is a non-zero exit.
pub fn check_baseline(
    out: &dyn Writer,
    baseline: &str,
    tolerance: f64,
    run: &EvalRun,
) -> Result<()> {
    if baseline.is_empty() {
        return Ok(());
    }
    let base = evaluation::load_baseline(baseline).map_err(|e| CliError::Runtime(e.to_string()))?;
    let comparison = evaluation::compare(Some(&base), Some(run), tolerance)
        .map_err(|e| CliError::Runtime(e.to_string()))?;
    evaluation::print_comparison(out, &comparison);
    if comparison.regressed {
        return Err(CliError::Runtime(
            "evaluation regressed against baseline".into(),
        ));
    }
    Ok(())
}

fn write_log_header(f: &mut File, run_name: &str, cfg: &evaluation::Config) -> Result<()> {
    writeln!(f, "=== Evaluation Run: {run_name} ===")?;
    writeln!(
        f,
        "Started: {}",
        chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    )?;
    writeln!(f, "Agent: {}", cfg.agent_filename)?;
    writeln!(f, "Evals dir: {}", cfg.evals_dir)?;
    writeln!(f, "Judge model: {}", cfg.judge_model)?;
    writeln!(f, "Judge type: {}", cfg.judge_type)?;
    writeln!(f, "Concurrency: {}", cfg.concurrency)?;
    writeln!(f, "Container runtime: {}", cfg.container_runtime)?;
    let image = evaluation::resolved_agent_image(cfg);
    if image.is_empty() {
        writeln!(f, "Agent image: (none, trusting base image binary)")?;
    } else {
        writeln!(f, "Agent image: {image}")?;
    }
    writeln!(f)?;
    Ok(())
}

/// Go `os.MkdirAll(dir, 0o700)`.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Go `os.OpenFile(path, O_CREATE|O_WRONLY|O_TRUNC, 0o600)`.
fn open_private(path: &Path) -> std::io::Result<File> {
    let mut o = std::fs::OpenOptions::new();
    o.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestCheckBaseline_*` key path: no baseline is a no-op; a missing
    /// baseline file is an error.
    #[test]
    fn check_baseline_paths() {
        let out = Mutex::new(String::new());
        let run = EvalRun::default();
        assert!(check_baseline(&out, "", 0.0, &run).is_ok());
        let err = check_baseline(&out, "/nonexistent/baseline.json", 0.0, &run).unwrap_err();
        assert!(!err.to_string().is_empty());
    }

    /// The run log is private and starts with the run header.
    #[test]
    fn log_header_and_private_files() {
        let dir = tempfile::TempDir::new().unwrap();
        let out = dir.path().join("a").join("results");
        create_private_dir(&out).unwrap();
        let log = out.join("run.log");
        let mut f = open_private(&log).unwrap();
        let cfg = evaluation::Config {
            agent_filename: "agent.yaml".into(),
            evals_dir: "./evals".into(),
            judge_model: "openai/x".into(),
            judge_type: "llm".into(),
            concurrency: 2,
            container_runtime: "docker".into(),
            agent_image: evaluation::NO_AGENT_IMAGE.into(),
            ..Default::default()
        };
        write_log_header(&mut f, "run-1", &cfg).unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(
            text.starts_with("=== Evaluation Run: run-1 ===\nStarted: "),
            "{text}"
        );
        assert!(text.contains("Agent: agent.yaml\nEvals dir: ./evals\nJudge model: openai/x\nJudge type: llm\nConcurrency: 2\nContainer runtime: docker\n"));
        assert!(text.contains("Agent image: (none, trusting base image binary)"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&log).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&out).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }
}
