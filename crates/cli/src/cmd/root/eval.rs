//! Port of `cmd/root/eval.go`: flags + judge/tolerance validation. Running
//! evaluations needs `pkg/evaluation` (later wave).

use clap::Args;

use super::flags::{gateway_pre_run, RuntimeConfig, RuntimeConfigFlags};
use super::Ctx;
use crate::error::{CliError, Result};
use crate::userconfig;

pub const DEFAULT_JUDGE_MODEL: &str = "openai/gpt-5.6-terra";
pub const DEFAULT_EVALUATOR_JUDGE_MODEL: &str = "typesafe/jev-latest";
pub const JUDGE_TYPE_LLM: &str = "llm";
pub const JUDGE_TYPE_EVALUATOR: &str = "evaluator";
pub const DEFAULT_CONTAINER_RUNTIME: &str = "docker";
/// Go `evaluation.MaxTolerance`.
pub const MAX_TOLERANCE: f64 = 1.0;

fn num_cpu() -> String {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .to_string()
}

#[derive(Args, Debug, Clone)]
#[command(about = "Run evaluations for an agent")]
pub struct EvalCmd {
    #[arg(value_name = "agent-file|registry-ref")]
    pub agent_file: String,
    #[arg(value_name = "eval-dir|./evals")]
    pub eval_dir: Option<String>,
    /// Number of concurrent evaluation runs
    #[arg(short = 'c', long, value_name = "int", default_value_t = num_cpu().parse::<i64>().unwrap_or(1))]
    pub concurrency: i64,
    /// Model for relevance checking (provider/model, or a named evaluator with --judge-type evaluator)
    #[arg(long = "judge-model", value_name = "string", default_value = DEFAULT_JUDGE_MODEL)]
    pub judge_model: String,
    /// Judge model type: llm or evaluator
    #[arg(long = "judge-type", value_name = "string", default_value = JUDGE_TYPE_LLM)]
    pub judge_type: String,
    /// Directory for results and logs (default: <eval-dir>/results)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub output: String,
    /// Only run evaluations with file names matching these patterns (can be specified multiple times)
    #[arg(long, value_name = "strings", value_delimiter = ',', action = clap::ArgAction::Append)]
    pub only: Vec<String>,
    /// Custom base image for running evaluations
    #[arg(
        long = "base-image",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub base_image: String,
    /// docker-agent image to inject into eval containers (default: pinned to this CLI's own release version, e.g. docker/docker-agent:1.2.3; falls back to docker/docker-agent:edge for dev builds); pass "none" to skip injection and trust the base image's own binary
    #[arg(
        long = "agent-image",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub agent_image: String,
    /// Container runtime executable for building and running evaluations
    #[arg(long = "container-runtime", value_name = "string", default_value = DEFAULT_CONTAINER_RUNTIME)]
    pub container_runtime: String,
    /// Keep containers after evaluation (don't use --rm)
    #[arg(long = "keep-containers")]
    pub keep_containers: bool,
    /// Environment variables to pass to container (KEY or KEY=VALUE; none forwarded automatically)
    #[arg(short = 'e', long = "env", value_name = "strings", value_delimiter = ',', action = clap::ArgAction::Append)]
    pub env: Vec<String>,
    /// Number of times to repeat each evaluation (useful for computing baselines)
    #[arg(long, value_name = "int", default_value_t = 1)]
    pub repeat: i64,
    /// Compare against a previously saved run JSON (<output>/<run>.json) and exit non-zero on regression
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub baseline: String,
    /// How far an aggregate quality rate may fall before --baseline reports a regression (0-1)
    #[arg(
        long = "regression-tolerance",
        value_name = "float",
        default_value_t = 0.0
    )]
    pub regression_tolerance: f64,
    #[command(flatten)]
    pub runtime: RuntimeConfigFlags,
}

impl EvalCmd {
    /// Go `runEvalCommand` tolerance check + `resolveJudgeFlags`.
    pub fn resolve(&mut self, judge_model_changed: bool) -> Result<()> {
        if self.regression_tolerance > MAX_TOLERANCE {
            return Err(CliError::usage(format!(
                "--regression-tolerance must be between 0 and {MAX_TOLERANCE}; {} would disable the aggregate gate",
                self.regression_tolerance
            )));
        }
        match self.judge_type.as_str() {
            JUDGE_TYPE_LLM => {}
            JUDGE_TYPE_EVALUATOR => {
                if !judge_model_changed {
                    self.judge_model = DEFAULT_EVALUATOR_JUDGE_MODEL.into();
                }
            }
            other => {
                return Err(CliError::usage(format!(
                    "invalid --judge-type {other:?}: expected llm or evaluator"
                )));
            }
        }
        Ok(())
    }

    pub fn run(mut self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let mut rc = RuntimeConfig::from(&self.runtime);
        gateway_pre_run(&mut rc, &userconfig::load)?;
        self.resolve(ctx.changed.get("judge_model"))?;
        Err(CliError::not_implemented(
            "eval",
            "evaluations require pkg/evaluation (later wave)",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::root::build_command;
    use clap::FromArgMatches;

    fn parse(args: &[&str]) -> std::result::Result<(EvalCmd, bool), clap::Error> {
        let m = build_command().try_get_matches_from(["ruagent", "eval"].iter().chain(args))?;
        let sub = m.subcommand_matches("eval").unwrap();
        let changed =
            sub.value_source("judge_model") == Some(clap::parser::ValueSource::CommandLine);
        Ok((EvalCmd::from_arg_matches(sub)?, changed))
    }

    #[test]
    fn range_args() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["a.yaml"]).is_ok());
        assert!(parse(&["a.yaml", "./evals"]).is_ok());
        assert!(parse(&["a.yaml", "./evals", "x"]).is_err());
    }

    #[test]
    fn defaults() {
        let (c, _) = parse(&["a.yaml"]).unwrap();
        assert_eq!(c.judge_model, DEFAULT_JUDGE_MODEL);
        assert_eq!(c.judge_type, JUDGE_TYPE_LLM);
        assert_eq!(c.container_runtime, "docker");
        assert_eq!(c.repeat, 1);
        assert!(c.concurrency >= 1);
    }

    #[test]
    fn judge_type_evaluator_defaults_model_unless_changed() {
        let (mut c, changed) = parse(&["a.yaml", "--judge-type", "evaluator"]).unwrap();
        c.resolve(changed).unwrap();
        assert_eq!(c.judge_model, DEFAULT_EVALUATOR_JUDGE_MODEL);
        let (mut c, changed) = parse(&[
            "a.yaml",
            "--judge-type",
            "evaluator",
            "--judge-model",
            "relevance",
        ])
        .unwrap();
        c.resolve(changed).unwrap();
        assert_eq!(c.judge_model, "relevance");
        let (mut c, changed) = parse(&[
            "a.yaml",
            "--judge-type",
            "llm",
            "--judge-model",
            DEFAULT_JUDGE_MODEL,
        ])
        .unwrap();
        c.resolve(changed).unwrap();
        assert_eq!(c.judge_model, DEFAULT_JUDGE_MODEL);
    }

    #[test]
    fn invalid_judge_type_and_tolerance() {
        let (mut c, ch) = parse(&["a.yaml", "--judge-type", "human"]).unwrap();
        assert_eq!(
            c.resolve(ch).unwrap_err().to_string(),
            r#"invalid --judge-type "human": expected llm or evaluator"#
        );
        let (mut c, ch) = parse(&["a.yaml", "--regression-tolerance", "1.5"]).unwrap();
        assert!(c
            .resolve(ch)
            .unwrap_err()
            .to_string()
            .contains("--regression-tolerance must be between 0 and 1"));
        let (mut c, ch) = parse(&["a.yaml", "--regression-tolerance", "1"]).unwrap();
        assert!(c.resolve(ch).is_ok());
    }

    #[test]
    fn slice_flags() {
        let (c, _) = parse(&["a.yaml", "-e", "A=1,B", "--env", "C", "--only", "x*,y*"]).unwrap();
        assert_eq!(c.env, vec!["A=1", "B", "C"]);
        assert_eq!(c.only, vec!["x*", "y*"]);
    }
}
