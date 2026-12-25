//! Port of `pkg/evaluation/eval.go`: the evaluation runner.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ruagent_config::latest;
use ruagent_core::Context;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::assertions::run_assertions;
use super::build::ImageKey;
use super::command::{Command, CommandError, CommandRunner};
use super::error::{Error, Result};
use super::judge::Judge;
use super::judge_factory::create_judge;
use super::progress::ProgressBar;
use super::runtime_config::{AgentSource, RuntimeConfig};
use super::save::session_from_events;
use super::scoring::{
    compute_repeat_metrics, compute_summary, get_response_size, print_summary, tool_call_f1_score,
};
use super::session_ext::EvalSession;
use super::singleflight::Group;
use super::structured_output::accepted_structured_outputs;
use super::termination::{termination_transcript_marker, TerminationTracker};
use super::types::{
    extract_tool_calls, get_user_messages, CaseResult, Config, EvalRun, Event, InputSession,
};
use super::writer::SharedWriter;

/// Go `Runner`: runs evaluations against an agent.
pub struct Runner {
    pub(crate) config: Config,
    pub(crate) agent_source: Option<Arc<dyn AgentSource>>,
    pub(crate) agent_config: Option<latest::Config>,
    pub(crate) judge: Mutex<Option<Arc<Judge>>>,
    pub(crate) run_config: RuntimeConfig,
    /// Built images by (working dir, image).
    pub(crate) image_cache: Mutex<HashMap<ImageKey, String>>,
    /// Deduplicates concurrent builds of the same key.
    pub(crate) image_build_group: Group<std::result::Result<String, Arc<Error>>>,
    pub(crate) commands: Arc<dyn CommandRunner>,
}

impl Runner {
    /// Go `newRunner`. A source-discovered encrypted config fills an empty
    /// `encrypted_config` on a copy of `run_config`.
    pub fn new(
        agent_source: Option<Arc<dyn AgentSource>>,
        run_config: Option<&RuntimeConfig>,
        config: Config,
    ) -> Self {
        let mut run_config = run_config.cloned().unwrap_or_default();
        if run_config.encrypted_config.is_empty() {
            if let Some(src) = &agent_source {
                let enc = src.encrypted_config();
                if !enc.is_empty() {
                    run_config.encrypted_config = enc;
                }
            }
        }
        let commands = run_config.command_runner();
        Self {
            config,
            agent_source,
            agent_config: None,
            judge: Mutex::new(None),
            run_config,
            image_cache: Mutex::new(HashMap::new()),
            image_build_group: Group::default(),
            commands,
        }
    }

    pub fn with_agent_config(mut self, cfg: latest::Config) -> Self {
        self.agent_config = Some(cfg);
        self
    }

    pub fn run_config(&self) -> &RuntimeConfig {
        &self.run_config
    }

    /// Go `Run`: runs every evaluation with the configured concurrency.
    /// Results are returned even when the run fails or is cancelled.
    pub async fn run(
        &self,
        ctx: &Context,
        tty_out: SharedWriter,
        out: SharedWriter,
        is_tty: bool,
    ) -> (Vec<CaseResult>, Result<()>) {
        out.write_str("Loading evaluation sessions...\n");
        let evals = match self.load_eval_sessions(ctx) {
            Ok(e) => e,
            Err(e) => return (Vec::new(), Err(e.wrap("loading evaluations"))),
        };

        // Fail fast on judge misconfiguration instead of silently scoring
        // zero relevance.
        if needs_judge(&evals) {
            let existing = self.judge.lock().unwrap().clone();
            let judge = match existing {
                Some(j) => j,
                None => {
                    let created = create_judge(
                        ctx,
                        &self.config,
                        &self.run_config,
                        self.agent_config.as_ref(),
                    )
                    .await;
                    match created {
                        Err(e) => return (Vec::new(), Err(e)),
                        Ok(None) => {
                            return (Vec::new(), Err(Error::msg(
                                "some evaluations have relevance criteria but no judge model is configured (use --judge-model)",
                            )))
                        }
                        Ok(Some(j)) => {
                            let j = Arc::new(j);
                            *self.judge.lock().unwrap() = Some(j.clone());
                            j
                        }
                    }
                }
            };
            out.write_str("Validating judge model...\n");
            if let Err(e) = judge.validate(ctx).await {
                return (Vec::new(), Err(e));
            }
        }

        if let Err(e) = self.pre_build_images(ctx, &*out, &evals).await {
            return (Vec::new(), Err(e.wrap("pre-building images")));
        }

        out.write_str(&format!(
            "Running {} evaluations with concurrency {}\n\n",
            evals.len(),
            self.config.concurrency
        ));

        let progress = ProgressBar::new(tty_out, out, self.config.tty_fd, evals.len(), is_tty);
        // Keep rendering until workers finish, even after cancellation.
        let stop = CancellationToken::new();
        let results = Mutex::new(vec![CaseResult::default(); evals.len()]);
        let work = Mutex::new(evals.into_iter().enumerate().collect::<VecDeque<_>>());

        let workers = async {
            let workers: Vec<_> = (0..self.config.concurrency)
                .map(|_| self.eval_worker(ctx, &work, &results, &progress))
                .collect();
            futures::future::join_all(workers).await;
            stop.cancel();
        };
        tokio::join!(progress.run(stop.clone()), workers);

        let results = results.into_inner().unwrap();
        if ctx.cancel.is_cancelled() {
            return (results, Err(Error::Canceled));
        }
        (results, Ok(()))
    }

    pub(crate) fn load_eval_sessions(&self, ctx: &Context) -> Result<Vec<InputSession>> {
        let mut entries: Vec<_> = std::fs::read_dir(&self.config.evals_dir)?
            .collect::<std::io::Result<_>>()?;
        entries.sort_by_key(|e| e.file_name());

        let mut evals = Vec::new();
        for entry in entries {
            if ctx.cancel.is_cancelled() {
                return Err(Error::Canceled);
            }
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if !self.config.only.is_empty() && !matches_any_pattern(&file_name, &self.config.only) {
                continue;
            }
            if entry.file_type()?.is_dir() || !file_name.ends_with(".json") {
                continue;
            }
            let path = Path::new(&self.config.evals_dir).join(&file_name);
            let data = std::fs::read(&path)?;
            let session: EvalSession = serde_json::from_slice(&data)?;
            let mut input = InputSession::new(session);
            input.source_path = path.to_string_lossy().into_owned();
            evals.push(input);
        }

        // Longest first to avoid a long tail.
        evals.sort_by_key(|e| std::cmp::Reverse(e.session.duration_nanos()));

        let repeat = self.config.repeat.max(1);
        if repeat > 1 {
            let original = evals;
            evals = Vec::with_capacity(original.len() * repeat);
            for i in 0..repeat {
                for e in &original {
                    evals.push(InputSession {
                        repeat_index: i + 1,
                        ..e.clone()
                    });
                }
            }
        }
        Ok(evals)
    }

    /// Go `preBuildImages`: builds every unique image before running evals.
    pub(crate) async fn pre_build_images(
        &self,
        ctx: &Context,
        out: &dyn super::writer::Writer,
        evals: &[InputSession],
    ) -> Result<()> {
        if evals.is_empty() {
            return Ok(());
        }
        let unique: HashSet<ImageKey> = evals.iter().map(|e| ImageKey::of(&e.criteria())).collect();
        out.write_str(&format!(
            "Pre-building {} container image(s)...\n",
            unique.len()
        ));

        let work = Mutex::new(evals.iter().collect::<VecDeque<_>>());
        let errs = Mutex::new(Vec::new());
        let workers: Vec<_> = (0..self.config.concurrency.min(evals.len()))
            .map(|_| self.build_worker(ctx, &work, &errs))
            .collect();
        futures::future::join_all(workers).await;

        let mut errs = errs.into_inner().unwrap();
        if errs.is_empty() {
            return Ok(());
        }
        let n = errs.len();
        Err(errs
            .swap_remove(0)
            .wrap(format!("failed to build {n} image(s)")))
    }

    async fn eval_worker(
        &self,
        ctx: &Context,
        work: &Mutex<VecDeque<(usize, InputSession)>>,
        results: &Mutex<Vec<CaseResult>>,
        progress: &ProgressBar,
    ) {
        loop {
            let Some((index, eval)) = work.lock().unwrap().pop_front() else {
                return;
            };
            if ctx.cancel.is_cancelled() {
                return;
            }
            progress.set_running(&eval.display_title());
            let (mut result, err) = self.run_single_eval(ctx, &eval).await;
            if let Err(e) = err {
                tracing::error!(title = %eval.display_title(), error = %e, "Evaluation failed");
                result.error = e.to_string();
            }
            let (_, failures) = result.check_results();
            progress.complete(&result.title, failures.is_empty());
            progress.print_result(&result);
            results.lock().unwrap()[index] = result;
        }
    }

    async fn build_worker(
        &self,
        ctx: &Context,
        work: &Mutex<VecDeque<&InputSession>>,
        errs: &Mutex<Vec<Error>>,
    ) {
        loop {
            let Some(eval) = work.lock().unwrap().pop_front() else {
                return;
            };
            let res = if ctx.cancel.is_cancelled() {
                Err(Error::Canceled)
            } else {
                self.get_or_build_image(ctx, &eval.criteria()).await.map(|_| ())
            };
            if let Err(e) = res {
                errs.lock()
                    .unwrap()
                    .push(e.wrap(format!("building image for {:?}", eval.session.title)));
            }
        }
    }

    pub(crate) async fn run_single_eval(
        &self,
        ctx: &Context,
        eval: &InputSession,
    ) -> (CaseResult, Result<()>) {
        let start = Instant::now();
        let title = eval.display_title();
        tracing::debug!(%title, "Starting evaluation");

        let evals = eval.criteria();
        let user_messages = get_user_messages(&eval.session);
        let mut result = CaseResult {
            input_path: eval.source_path.clone(),
            title: title.clone(),
            question: user_messages.join("\n"),
            size_expected: evals.size.clone(),
            relevance_expected: evals.relevance().len() as f64,
            assertions_total: evals.assertions.len(),
            ..Default::default()
        };

        let expected_tool_calls = extract_tool_calls(&eval.session.messages);
        if !expected_tool_calls.is_empty() {
            result.tool_calls_expected = 1.0;
        }

        let image_id = match self.get_or_build_image(ctx, &evals).await {
            Ok(id) => id,
            Err(e) => return (result, Err(e.wrap("building eval image"))),
        };
        let events = match self
            .run_docker_agent_in_container(ctx, &image_id, &user_messages, &evals.setup)
            .await
        {
            Ok(ev) => ev,
            Err(e) => return (result, Err(e.wrap("running docker agent in container"))),
        };

        let (response, cost, output_tokens, actual_tool_calls) = parse_container_events(&events);
        result.size = get_response_size(&response);
        result.response = response;
        result.cost = cost;
        result.output_tokens = output_tokens;

        let mut sess = session_from_events(&events, &title, &user_messages);
        sess.input_id = eval.session.input_id.clone();
        sess.evals = Some(evals.clone());
        // Keep the '#N' suffix even if a session_title event overrode it.
        sess.set_title(&title);
        result.session = Some(sess);

        if !expected_tool_calls.is_empty() || !actual_tool_calls.is_empty() {
            result.tool_calls_score = tool_call_f1_score(&expected_tool_calls, &actual_tool_calls);
        }

        let judge = self.judge.lock().unwrap().clone();
        if let Some(judge) = judge.filter(|_| !evals.relevance().is_empty()) {
            // The transcript keeps the temporal order of the run.
            let transcript = build_transcript(&events);
            let (results, err) = judge.check_relevance(ctx, &transcript, evals.relevance()).await;
            if let Err(e) = err {
                return (result, Err(e.wrap("relevance check failed")));
            }
            result.relevance_passed = results.iter().filter(|r| r.passed).count() as f64;
            result.relevance_results = results;
        }

        if !evals.assertions.is_empty() {
            let ar = run_assertions(&evals.assertions, &result.response, cost, &actual_tool_calls);
            result.assertions_passed = ar.iter().filter(|a| a.passed).count();
            result.assertion_results = ar;
        }

        tracing::debug!(%title, elapsed = ?start.elapsed(), "Evaluation complete");
        (result, Ok(()))
    }

    /// Go `runDockerAgentInContainer`: one `docker run` of the eval image,
    /// returning the JSON events printed on stdout.
    pub(crate) async fn run_docker_agent_in_container(
        &self,
        ctx: &Context,
        image_id: &str,
        questions: &[String],
        setup: &str,
    ) -> Result<Vec<Event>> {
        let source = self
            .agent_source
            .as_ref()
            .ok_or_else(|| Error::msg("no agent source configured"))?;
        let agent_dir = source.parent_dir();
        let agent_file = Path::new(&source.name())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        let mut args: Vec<String> = vec![
            "run".into(),
            "--name".into(),
            format!("docker-agent-eval-{}", random_u32()),
            "--privileged".into(),
            "--init".into(),
        ];
        if !self.config.keep_containers {
            args.push("--rm".into());
        }
        args.extend(["-i".into(), "-v".into(), format!("{agent_dir}:/configs:ro")]);

        let judge_dir = self.stage_judge_provider()?.map(RemoveOnDrop::dir);
        if let Some(dir) = &judge_dir {
            args.extend(["-v".into(), format!("{}:/judge-config:ro", dir.0.display())]);
        }

        // Forward only variables requested via -e (KEY or KEY=VALUE): "-e NAME"
        // makes the CLI pass NAME through from its own environment.
        let mut env = Vec::new();
        let env_provider = self.run_config.env_provider();
        for entry in &self.config.env_vars {
            let (name, value) = match entry.split_once('=') {
                Some((k, v)) if !k.is_empty() => (k.to_string(), v.to_string()),
                _ if entry.is_empty() => continue,
                _ => match env_provider.get(ctx, entry).await {
                    Some(v) => (entry.clone(), v),
                    None => continue,
                },
            };
            args.extend(["-e".into(), name.clone()]);
            env.push((name, value));
        }

        // A setup script runs before `docker-agent run --exec`.
        let mut setup_file = None;
        if !setup.is_empty() {
            let path = std::env::temp_dir().join(format!(
                "docker-agent-eval-setup-{}.sh",
                random_u32()
            ));
            write_private(&path, setup.as_bytes())
                .map_err(|e| Error::from(e).wrap("writing setup script"))?;
            args.extend([
                "-v".into(),
                format!("{}:/setup.sh:ro", path.display()),
                "--entrypoint".into(),
                "/run.sh".into(),
            ]);
            setup_file = Some(RemoveOnDrop::file(path));
        }

        args.push(image_id.to_string());
        if setup_file.is_some() {
            args.extend([
                "sh".into(),
                "-c".into(),
                "sh /setup.sh && exec /docker-agent run --exec --yolo --json \"$@\"".into(),
                "--".into(),
            ]);
        }
        if judge_dir.is_some() {
            args.extend(["--config-dir".into(), "/judge-config".into()]);
        }
        for flavor in &self.run_config.flavors {
            args.extend(["--flavor".into(), flavor.clone()]);
        }
        args.extend(["--".into(), format!("/configs/{agent_file}")]);
        args.extend(questions.iter().cloned());

        let runtime = self.config.container_runtime_or_default().to_string();
        let cmd = Command {
            program: runtime.clone(),
            args,
            env,
            ..Default::default()
        };
        let output = match self.commands.run(ctx, cmd).await {
            Ok(o) => o,
            Err(CommandError::Canceled) => {
                return Err(Error::Canceled.wrap(format!("starting {runtime} run")))
            }
            Err(CommandError::Start(e)) => {
                return Err(Error::from(e).wrap(format!("starting {runtime} run")))
            }
        };
        drop(setup_file);
        drop(judge_dir);

        let mut events = Vec::new();
        for line in output.stdout.split(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(line);
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<Event>(line) {
                Ok(ev) => events.push(ev),
                Err(e) => tracing::debug!(%line, error = %e, "Failed to parse JSON event"),
            }
        }

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let wait_err = output.wait_error();
        if let Some(e) = &wait_err {
            tracing::debug!(%stderr, error = %e, "Container exited with error");
        }
        if events.is_empty() {
            if let Some(e) = wait_err {
                let text = format!("container failed: {e} (stderr: {stderr})");
                let source = if output.canceled {
                    Error::Canceled
                } else {
                    Error::msg(e)
                };
                return Err(Error::Annotated {
                    text,
                    source: Box::new(source),
                });
            }
            if !stderr.is_empty() {
                return Err(Error::msg(format!(
                    "no events received from container (stderr: {stderr})"
                )));
            }
            return Err(Error::msg("no events received from container"));
        }
        Ok(events)
    }
}

/// Go `Evaluate`: loads the agent, runs every evaluation and prints the
/// summary. The run is returned whenever evaluations ran, even on error.
#[allow(clippy::too_many_arguments)]
pub async fn evaluate(
    ctx: &Context,
    tty_out: SharedWriter,
    out: SharedWriter,
    is_tty: bool,
    run_name: &str,
    run_config: &RuntimeConfig,
    mut cfg: Config,
) -> (Option<EvalRun>, Result<()>) {
    let loader = run_config.config_loader();
    let source = match loader.resolve(&cfg.agent_filename).await {
        Ok(s) => s,
        Err(e) => return (None, Err(e.wrap("resolving agent"))),
    };
    let agent_config = match loader.load(ctx, &*source, &run_config.flavors).await {
        Ok(c) => c,
        Err(e) => return (None, Err(e.wrap("loading agent"))),
    };
    let runner = Runner::new(Some(source), Some(run_config), cfg.clone()).with_agent_config(agent_config);

    out.write_str(&format!("Evaluation run: {run_name}\n"));
    let timestamp = chrono::Utc::now();
    let start = Instant::now();
    let (results, err) = runner.run(ctx, tty_out, out.clone(), is_tty).await;
    let duration = start.elapsed();
    cfg.flavors = run_config.flavors.clone();

    let mut summary = compute_summary(&results);
    summary.repeat_metrics = compute_repeat_metrics(&results, cfg.repeat);
    print_summary(&*out, &summary, duration);

    let run = EvalRun {
        name: run_name.to_string(),
        timestamp,
        duration,
        config: cfg,
        results,
        summary,
    };
    (Some(run), err.map_err(|e| e.wrap("running evaluations")))
}

/// Go `parseContainerEvents`: (response, cost, output tokens, tool calls).
pub(crate) fn parse_container_events(events: &[Event]) -> (String, f64, i64, Vec<String>) {
    let mut response = String::new();
    let mut cost = 0.0;
    let mut output_tokens = 0i64;
    let mut tool_calls = Vec::new();
    let outputs = accepted_structured_outputs(events);
    for event in events {
        match event.get("type").and_then(Value::as_str) {
            Some("agent_choice") => {
                if let Some(c) = event.get("content").and_then(Value::as_str) {
                    response.push_str(c);
                }
            }
            Some("tool_call") => {
                if let Some(name) = event
                    .get("tool_call")
                    .and_then(|tc| tc.get("function"))
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                {
                    tool_calls.push(name.to_string());
                }
            }
            Some("token_usage") => {
                if let Some(usage) = event.get("usage").and_then(Value::as_object) {
                    if let Some(c) = usage.get("cost").and_then(Value::as_f64) {
                        cost = c;
                    }
                    let snapshot_only = usage
                        .get("snapshot_only")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !snapshot_only {
                        if let Some(t) = usage.get("output_tokens").and_then(Value::as_f64) {
                            output_tokens += t as i64;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if !outputs.is_empty() {
        // Structured results are terminal messages, not streamed text: use the
        // last answer, including a later handoff or conversational turn.
        response = session_from_events(events, "", &[]).get_last_assistant_message_content();
    }
    (response, cost, output_tokens, tool_calls)
}

fn or_unknown(s: &str) -> &str {
    if s.is_empty() {
        "unknown"
    } else {
        s
    }
}

/// Go `buildTranscript`: a chronological transcript of the run, preserving
/// ordering so criteria like "explains before executing" can be judged.
pub(crate) fn build_transcript(events: &[Event]) -> String {
    let mut transcript = String::new();
    let mut pending = String::new();
    let mut current_agent = String::new();
    let mut terminations = TerminationTracker::default();

    fn flush(transcript: &mut String, pending: &mut String, agent: &str) {
        if pending.is_empty() {
            return;
        }
        transcript.push_str(&format!("[Agent {} says]:\n{pending}\n\n", or_unknown(agent)));
        pending.clear();
    }

    let outputs = accepted_structured_outputs(events);
    let str_of = |e: &Event, k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    for (index, event) in events.iter().enumerate() {
        match event.get("type").and_then(Value::as_str) {
            Some("agent_choice") => {
                let agent = str_of(event, "agent_name");
                if !agent.is_empty() {
                    current_agent = agent;
                }
                pending.push_str(&str_of(event, "content"));
            }
            Some("tool_call") => {
                flush(&mut transcript, &mut pending, &current_agent);
                let (name, args) = get_tool_call_info(event);
                let agent = str_of(event, "agent_name");
                if !agent.is_empty() {
                    current_agent = agent;
                }
                transcript.push_str(&format!(
                    "[Agent {} calls tool {name:?} with arguments: {args}]\n\n",
                    or_unknown(&current_agent)
                ));
            }
            Some("tool_call_response") => {
                let name = event
                    .get("tool_definition")
                    .and_then(|d| d.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                // Keep the full evidence; truncation can turn correct answers into failures.
                transcript.push_str(&format!(
                    "[Tool {name:?} returns: {}]\n\n",
                    str_of(event, "response")
                ));
                if let Some(output) = outputs.get(&index) {
                    transcript.push_str(&format!(
                        "[Agent {} final answer]:\n{output}\n\n",
                        or_unknown(&str_of(event, "agent_name"))
                    ));
                }
            }
            Some("budget_exceeded") => {
                // A structured termination, never an error; message_added
                // events are ignored (no JSON payload).
                flush(&mut transcript, &mut pending, &current_agent);
                let (term, stop) = terminations.observe_budget_exceeded(event);
                if let Some(t) = term {
                    transcript.push_str(&format!("{}\n\n", termination_transcript_marker(&t)));
                }
                if let Some(stop) = stop {
                    let agent = if stop.agent_name.is_empty() {
                        or_unknown(&current_agent)
                    } else {
                        &stop.agent_name
                    };
                    transcript.push_str(&format!(
                        "[Agent {agent} says]:\n{}\n\n",
                        stop.message.content
                    ));
                }
            }
            _ => {}
        }
    }
    flush(&mut transcript, &mut pending, &current_agent);
    transcript
}

/// Go `getToolCallInfo`.
fn get_tool_call_info(event: &Event) -> (String, String) {
    let f = event.get("tool_call").and_then(|tc| tc.get("function"));
    let get = |k: &str| {
        f.and_then(|f| f.get(k))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    (get("name"), get("arguments"))
}

/// Go `matchesAnyPattern`: case-insensitive substring match.
pub(crate) fn matches_any_pattern(name: &str, patterns: &[String]) -> bool {
    let name = name.to_lowercase();
    patterns.iter().any(|p| name.contains(&p.to_lowercase()))
}

/// Go `needsJudge`: whether any eval has relevance criteria.
pub(crate) fn needs_judge(evals: &[InputSession]) -> bool {
    evals.iter().any(|s| {
        s.session
            .evals
            .as_ref()
            .is_some_and(|e| !e.relevance().is_empty())
    })
}

/// First four bytes of a v4 UUID, big-endian (Go `binary.BigEndian.Uint32`).
fn random_u32() -> u32 {
    let id = uuid::Uuid::new_v4();
    let b = id.as_bytes();
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    super::save::write_private(path, data)
}

/// Removes a staged file or directory when dropped (Go `defer os.Remove*`).
struct RemoveOnDrop(PathBuf, bool);

impl RemoveOnDrop {
    fn dir(p: PathBuf) -> Self {
        Self(p, true)
    }
    fn file(p: PathBuf) -> Self {
        Self(p, false)
    }
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = if self.1 {
            std::fs::remove_dir_all(&self.0)
        } else {
            std::fs::remove_file(&self.0)
        };
    }
}
