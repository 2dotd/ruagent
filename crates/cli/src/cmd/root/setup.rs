//! Port of `cmd/root/setup.go`: the interactive model setup wizard, plus the
//! run-path setup-offer helpers (`shouldOfferSetup`, `completeOfferedSetup`)
//! whose run invocation hook is not ported yet.
//!
//! Deviations from the Go reference:
//! - Go's `bufio.Reader`/`io.Writer` fields become generics (`R: BufRead`,
//!   `W: Write`) so tests drive the wizard from scripted answers and buffers.
//! - Go's bare `func` seams become `Arc<dyn Fn .. + Send + Sync>` fields;
//!   the Claude probe reuses doctor's [`ClaudeProbe`] alias.
//! - Go's `chatgpt.Login(ctx, out) (*LoginResult, error)` becomes a
//!   `core::Result<LoginResult>` seam: the wizard writes to its own `W`, and
//!   production wiring passes `stdout` (the same terminal Go uses).
//! - Go's `term.ReadPassword` becomes a libc termios echo-off read (fd 0).
//! - Go's `url.Parse` lenience becomes `reqwest::Url::parse` strictness.
//! - Cancellation cannot interrupt a blocking line read (same limitation Go
//!   documents in `input.ReadLine`); cancelled contexts are observed at
//!   prompt-loop boundaries and before each read.
//! - `errorIndicatesNoUsableModel` matches the DMR-not-installed failure by
//!   message content (no sentinel identity in the Rust `Error` enum), the
//!   same approach doctor's report uses.

use std::collections::BTreeMap;
use std::future::Future;
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use clap::Args;
use ruagent_config::latest::ProviderConfig;
use ruagent_configload::config::{
    cloud_provider_env_vars, default_models, pick_dmr_model, AutoModelFallbackError,
    DmrModelLister,
};
use ruagent_core::Context;
use ruagent_model::provider::dmr::dmrmodels::{list_models as dmr_list_models, NOT_INSTALLED_MESSAGE};
use ruagent_model::provider::dmr::pull::pull_to;
use ruagent_platform::catalog;
use ruagent_platform::chatgpt::{self, LoginResult};
use ruagent_platform::environment::{secret_stores, RequiredEnvError, SecretStore};

use super::doctor::{
    probe_claude_cli as probe_claude_cli_prod, ClaudeCliStatus, ClaudeProbe,
    CLAUDE_INSTALL_DOCS_URL, CLAUDE_LOGIN_COMMAND, CLAUDE_STATE_AUTH_CHECK_FAILED, DMR_DOCS_URL,
};
use super::flags::RuntimeConfig;
use super::Ctx;
use crate::error::{CliError, Result};
use crate::userconfig;

/// Go `errSetupCancelled`: returned when the user aborts the wizard (EOF or
/// an explicit quit) rather than a step failing.
///
/// The offer-path sentinels ([`WizardError::NoUsableModel`],
/// [`WizardError::ClaudeHarnessConfigured`]) belong to the same enum: the
/// wizard never returns them, the run-path offer helpers do.
#[derive(Debug, thiserror::Error)]
pub enum WizardError {
    /// Go `errSetupCancelled`.
    #[error("setup cancelled")]
    Cancelled,
    /// Go `errNoUsableModel`: the concise error returned when the setup
    /// offer is declined or cancelled; the full failure was already printed
    /// just above the offer.
    #[error("no usable model is configured; run `ruagent setup` or see `ruagent doctor`")]
    NoUsableModel,
    /// Go `errClaudeHarnessConfigured`: ends an offered setup that took the
    /// Claude Code harness path. The original run never happened and must
    /// not exit as a success.
    #[error("this run was not retried: setup configured a Claude Code harness agent; start it with the `ruagent run <file>` command shown above")]
    ClaudeHarnessConfigured,
    /// Any Go `fmt.Errorf` failure.
    #[error("{0}")]
    Message(String),
}

impl WizardError {
    fn from_core(e: ruagent_core::Error) -> Self {
        WizardError::Message(e.to_string())
    }
}

/// Go `setupResult`: reports what the wizard configured, so the caller that
/// offered setup after a failed run can retry with the new credential in
/// place.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetupResult {
    /// `env_var` and `value` are set when the cloud path stored an API key.
    pub env_var: String,
    pub value: String,
    /// `model` is set when the local path selected or pulled a DMR model, or
    /// a custom path discovered one.
    pub model: String,
    /// `provider_name` and `provider` are set when the custom path registered
    /// an OpenAI-compatible provider in the user config.
    pub provider_name: String,
    pub provider: Option<ProviderConfig>,
    /// `claude_harness` marks the Claude Code harness path, which configures
    /// an external CLI instead of a model provider. `agent_file` is the local
    /// agent configuration it wrote; it is empty when the user declined to
    /// overwrite an existing file and the config was printed instead.
    pub claude_harness: bool,
    pub agent_file: String,
}

/// Go `customAPITypes`: maps the wizard's API-format menu entries to the
/// api_type values understood by the providers section.
const CUSTOM_API_TYPES: [&str; 2] = ["openai_chatcompletions", "openai_responses"];

/// Go `maxModelsShown`: caps the endpoint's discovered-model listing so a
/// provider serving hundreds of models does not flood the wizard.
const MAX_MODELS_SHOWN: usize = 10;

/// Go `claudeAgentFileName`.
const CLAUDE_AGENT_FILE_NAME: &str = "claude-code-agent.yaml";

/// Go `claudeEffortLevels`: the values the Claude Code CLI accepts for
/// --effort.
const CLAUDE_EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Go `defaultClaudeEffort`.
const DEFAULT_CLAUDE_EFFORT: &str = "medium";

/// Go `codingharness.TypeClaudeCode`.
const CLAUDE_HARNESS_TYPE: &str = "claude-code";

/// Go `models.go` `listTimeout`.
const LIST_TIMEOUT: Duration = Duration::from_secs(5);

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Non-`Send` variant of [`BoxFuture`] for the ChatGPT login seam:
/// `chatgpt::login` borrows its writer as `&mut dyn Write`, so its future can
/// never be `Send`. The wizard awaits it on the calling task, which never
/// crosses threads.
type LocalBoxFuture<T> = Pin<Box<dyn Future<Output = T>>>;

// Seam aliases: keeps the [`SetupWizard`] fields readable (and clippy's
// type-complexity lint quiet), the way doctor's `ClaudeProbe` does.
type ReadSecret = Arc<dyn Fn(&str) -> std::result::Result<String, WizardError> + Send + Sync>;
type DmrLister = Arc<dyn Fn(&Context) -> BoxFuture<ruagent_core::Result<Vec<String>>> + Send + Sync>;
type PullModel = Arc<dyn Fn(&Context, &str) -> BoxFuture<ruagent_core::Result<()>> + Send + Sync>;
type ChatGptLogin =
    Arc<dyn Fn(&Context) -> LocalBoxFuture<ruagent_core::Result<LoginResult>> + Send + Sync>;
type SaveProvider =
    Arc<dyn Fn(&str, ProviderConfig) -> std::result::Result<(), String> + Send + Sync>;
type ListModels = Arc<dyn Fn(&Context, &str, &str) -> BoxFuture<Vec<String>> + Send + Sync>;
type ClaudeLogin = Arc<dyn Fn(&Context) -> BoxFuture<ruagent_core::Result<()>> + Send + Sync>;

/// Go `setupWizard`: drives the interactive model setup. The `Arc`'d fields
/// are seams: production wiring talks to the terminal, the secret stores, and
/// Docker Model Runner, while tests inject scripted answers and fakes.
///
/// `input` is buffered once at construction: a fresh reader per prompt would
/// drop the read-ahead it buffered beyond the first line.
pub struct SetupWizard<R: BufRead, W: Write> {
    input: R,
    out: W,

    read_secret: ReadSecret,
    stores: Vec<Arc<dyn SecretStore>>,
    dmr_lister: DmrLister,
    pull_model: PullModel,
    chatgpt_login: ChatGptLogin,
    save_provider: SaveProvider,
    list_models: ListModels,
    probe_claude_cli: ClaudeProbe,
    claude_login: ClaudeLogin,

    /// `agent_file_dir` is where generated agent files are written: the
    /// current directory in production, a temp dir in tests.
    agent_file_dir: PathBuf,
}

impl<R: BufRead, W: Write> SetupWizard<R, W> {
    // Go `fmt.Fprint*` ignores write errors; neither do these.
    fn say(&mut self, s: &str) {
        let _ = self.out.write_all(s.as_bytes());
    }

    fn sayln(&mut self, s: &str) {
        let _ = writeln!(self.out, "{s}");
    }

    /// Go `readLine`: reads one line of user input, mapping EOF (Ctrl+D,
    /// closed stdin) to a cancellation. DEVIATION: a blocking read cannot be
    /// interrupted mid-line, so an already-cancelled context is checked up
    /// front (Go's `select` on `ctx.Done()`).
    fn read_line(&mut self, ctx: &Context) -> std::result::Result<String, WizardError> {
        if ctx.is_cancelled() {
            return Err(WizardError::Cancelled);
        }
        let mut line = String::new();
        match self.input.read_line(&mut line) {
            Ok(0) => Err(WizardError::Cancelled),
            Ok(_) => Ok(line),
            Err(e) => Err(WizardError::Message(format!("reading input: {e}"))),
        }
    }

    /// Go `promptChoice`: reads a 1-based menu choice, re-asking on invalid
    /// input. An empty answer selects `def`; EOF cancels the wizard.
    fn prompt_choice(
        &mut self,
        ctx: &Context,
        n: usize,
        def: usize,
    ) -> std::result::Result<usize, WizardError> {
        loop {
            self.say(&format!("Choice [{def}]: "));
            let answer = self.read_line(ctx)?;
            let answer = answer.trim();
            if answer.is_empty() {
                return Ok(def);
            }
            if let Ok(choice) = answer.parse::<i64>() {
                if choice >= 1 && (choice as usize) <= n {
                    return Ok(choice as usize);
                }
            }
            self.sayln(&format!("Enter a number between 1 and {n}."));
        }
    }

    /// Go `run`: choose cloud, local, custom, or Claude Code, configure it,
    /// and print the command to start chatting.
    pub async fn run(&mut self, ctx: &Context) -> std::result::Result<SetupResult, WizardError> {
        self.sayln("Let's set up a model for ruagent.");
        self.sayln("");
        self.sayln("How do you want to run models?");
        self.sayln("  1. Built-in cloud provider (Anthropic, OpenAI, Groq, Hugging Face, ...)");
        self.sayln("  2. Local model via Docker Model Runner (no API key)");
        self.sayln("  3. Custom OpenAI-compatible endpoint (your own base URL, e.g. vLLM, LiteLLM)");
        self.sayln("  4. Claude Code harness (Claude subscription via the official `claude` CLI)");

        let choice = self.prompt_choice(ctx, 4, 1)?;

        let result = match choice {
            1 => self.setup_cloud_provider(ctx).await?,
            2 => self.setup_local_model(ctx).await?,
            3 => self.setup_custom_provider(ctx).await?,
            _ => self.setup_claude_harness(ctx).await?,
        };

        self.print_next_steps(&result);
        Ok(result)
    }

    /// Go `setupCloudProvider`: pick a provider, paste its key, and persist
    /// it in a secret store.
    async fn setup_cloud_provider(
        &mut self,
        ctx: &Context,
    ) -> std::result::Result<SetupResult, WizardError> {
        let providers = cloud_provider_env_vars();

        self.sayln("");
        self.sayln("Pick a provider:");
        for (i, p) in providers.iter().enumerate() {
            let mut credential = p.env_vars.first().cloned().unwrap_or_default();
            if p.provider == chatgpt::PROVIDER_NAME {
                credential = "ChatGPT account sign-in, no API key".to_string();
            }
            self.say(&format!("  {:>2}. {:<15} ({credential})\n", i + 1, p.provider));
        }

        let choice = self.prompt_choice(ctx, providers.len(), 1)?;
        let selected = &providers[choice - 1];
        let (provider_name, env_var) = (
            selected.provider.clone(),
            selected.env_vars.first().cloned().unwrap_or_default(),
        );

        // The chatgpt provider signs in with a browser flow instead of a
        // pasted API key; the credential is stored by the login itself.
        if provider_name == chatgpt::PROVIDER_NAME {
            self.sayln("");
            let result = (self.chatgpt_login)(ctx)
                .await
                .map_err(WizardError::from_core)?;
            if !result.email.is_empty() {
                self.say(&format!("Signed in as {}.\n", result.email));
            } else {
                self.sayln("Signed in with your ChatGPT account.");
            }
            return Ok(SetupResult {
                model: format!("{provider_name}/{}", default_model_of(&provider_name)),
                ..Default::default()
            });
        }

        let key = self.prompt_secret(
            ctx,
            &format!("\nPaste your {provider_name} credential ({env_var}, input hidden): "),
        )?;

        self.store_secret(ctx, &env_var, &key).await?;

        Ok(SetupResult {
            env_var,
            value: key.clone(),
            model: format!("{provider_name}/{}", default_model_of(&provider_name)),
            ..Default::default()
        })
    }

    /// Go `promptSecret`: asks for the secret until a non-empty value is
    /// entered.
    fn prompt_secret(
        &mut self,
        ctx: &Context,
        prompt: &str,
    ) -> std::result::Result<String, WizardError> {
        loop {
            // Go checks `ctx.Err()` here; DEVIATION: a cancelled context maps
            // to the cancellation sentinel instead of the raw context error.
            if ctx.is_cancelled() {
                return Err(WizardError::Cancelled);
            }
            let key = (self.read_secret)(prompt)?;
            let key = key.trim();
            if !key.is_empty() {
                return Ok(key.to_string());
            }
            self.sayln("The key is empty; paste it or press Ctrl+C to cancel.");
        }
    }

    /// Go `storeSecret`: persists the key in a secret store. When several
    /// stores are available it asks which one to use, re-asking when a store
    /// fails so the pasted key is not lost to a storage hiccup.
    async fn store_secret(
        &mut self,
        ctx: &Context,
        env_var: &str,
        key: &str,
    ) -> std::result::Result<(), WizardError> {
        let stores = self.stores.clone();
        if stores.is_empty() {
            return Err(WizardError::Message(
                "no secret store is available to save the key".into(),
            ));
        }
        loop {
            let mut store = Arc::clone(&stores[0]);
            if stores.len() > 1 {
                self.sayln("");
                self.say(&format!("Where should {env_var} be stored?\n"));
                for (i, s) in stores.iter().enumerate() {
                    self.say(&format!("  {}. {}\n", i + 1, s.description()));
                }

                let choice = self.prompt_choice(ctx, stores.len(), 1)?;
                store = Arc::clone(&stores[choice - 1]);
            }

            match store.store(ctx, env_var, key).await {
                Ok(()) => {}
                Err(e) => {
                    if stores.len() == 1 {
                        return Err(WizardError::Message(format!("storing the key: {e}")));
                    }
                    self.say(&format!(
                        "Could not store the key: {e}\nPick another location, or press Ctrl+C to cancel.\n"
                    ));
                    continue;
                }
            }

            self.say(&format!("\nStored {env_var} in the {}.\n", store.description()));
            return Ok(());
        }
    }

    /// Go `setupLocalModel`: check Docker Model Runner and make sure at
    /// least one model is pulled.
    async fn setup_local_model(
        &mut self,
        ctx: &Context,
    ) -> std::result::Result<SetupResult, WizardError> {
        self.sayln("");
        self.sayln("Checking Docker Model Runner...");

        let models = match (self.dmr_lister)(ctx).await {
            Ok(models) => models,
            Err(e) => {
                // Go checks `errors.Is(err, dmr.ErrNotInstalled)`; the Rust
                // error enum has no sentinel identity, so match on content
                // like doctor's report does.
                if e.to_string().contains(NOT_INSTALLED_MESSAGE) {
                    return Err(WizardError::Message(format!(
                        "cannot use a local model: Docker Model Runner is not installed.\n\
                         Install it ({DMR_DOCS_URL}), then run `ruagent setup` again"
                    )));
                }
                return Err(WizardError::Message(format!(
                    "cannot use a local model: Docker Model Runner is not reachable: {e}\n\
                     Start it (or install it: {DMR_DOCS_URL}), then run `ruagent setup` again"
                )));
            }
        };

        if !models.is_empty() {
            self.say(&format!(
                "Docker Model Runner is ready with {} model(s) pulled:\n",
                models.len()
            ));
            for m in &models {
                self.say(&format!("  - {m}\n"));
            }
            let lister = PreloadedDmrLister { models };
            let (model, _) =
                pick_dmr_model(ctx, &default_model_of("dmr"), Some(&lister)).await;
            return Ok(SetupResult {
                model: format!("dmr/{model}"),
                ..Default::default()
            });
        }

        let default_model = default_model_of("dmr");
        self.sayln("Docker Model Runner is reachable but no model is pulled yet.");
        self.say(&format!("Model to pull [{default_model}]: "));

        let model = self.read_line(ctx)?;
        let model = model.trim();
        let model = if model.is_empty() {
            default_model
        } else {
            model.to_string()
        };

        (self.pull_model)(ctx, &model)
            .await
            .map_err(WizardError::from_core)?;

        Ok(SetupResult {
            model: format!("dmr/{model}"),
            ..Default::default()
        })
    }

    /// Go `setupCustomProvider`: name an OpenAI-compatible provider, point
    /// it at an endpoint, pick the API format, optionally wire an API key,
    /// and save the provider to the user config.
    async fn setup_custom_provider(
        &mut self,
        ctx: &Context,
    ) -> std::result::Result<SetupResult, WizardError> {
        let name = self.prompt_provider_name(ctx)?;

        let base_url = self.prompt_base_url(ctx)?;

        self.sayln("");
        self.sayln("Which API format does the endpoint use?");
        self.sayln("  1. Chat Completions (/chat/completions, most common)");
        self.sayln("  2. Responses (/responses)");
        let format_choice = self.prompt_choice(ctx, CUSTOM_API_TYPES.len(), 1)?;

        let (env_var, key) = self.prompt_custom_provider_key(ctx, &name).await?;

        let provider_cfg = ProviderConfig {
            base_url: base_url.clone(),
            api_type: CUSTOM_API_TYPES[format_choice - 1].to_string(),
            token_key: env_var.clone(),
            ..Default::default()
        };

        let model = self
            .prompt_custom_provider_model(ctx, &base_url, &key)
            .await?;

        (self.save_provider)(&name, provider_cfg.clone()).map_err(|e| {
            WizardError::Message(format!("saving provider {name:?} to the user config: {e}"))
        })?;
        self.say(&format!(
            "\nSaved provider {name:?} ({base_url}) to {}.\n",
            userconfig::path().display()
        ));

        let mut result = SetupResult {
            env_var,
            value: key,
            provider_name: name.clone(),
            provider: Some(provider_cfg),
            ..Default::default()
        };
        if !model.is_empty() {
            result.model = format!("{name}/{model}");
        }
        Ok(result)
    }

    /// Go `promptProviderName`: asks for the custom provider's name until a
    /// valid, non-conflicting one is entered. Built-in provider names are
    /// rejected so a custom definition never silently shadows them.
    fn prompt_provider_name(&mut self, ctx: &Context) -> std::result::Result<String, WizardError> {
        loop {
            self.say("\nProvider name (e.g. myprovider): ");
            let name = self.read_line(ctx)?.trim().to_string();
            if name.is_empty() {
                self.sayln("The name is empty; enter one or press Ctrl+C to cancel.");
            } else if name.contains('/') || name.contains(' ') || name.contains('\t') {
                self.sayln("The name cannot contain '/' or whitespace.");
            } else if name == "auto" || catalog::is_known_provider(&name) {
                self.say(&format!(
                    "{name:?} is a built-in provider name; pick another one.\n"
                ));
            } else {
                return Ok(name);
            }
        }
    }

    /// Go `promptBaseURL`: asks for the endpoint's base URL until an absolute
    /// http(s) URL is entered. DEVIATION: `reqwest::Url::parse` is stricter
    /// than Go's lenient `url.Parse` (a relative or malformed URL is simply
    /// rejected, which the loop re-asks the same way).
    fn prompt_base_url(&mut self, ctx: &Context) -> std::result::Result<String, WizardError> {
        loop {
            self.say("Base URL of the API endpoint (e.g. https://api.example.com/v1): ");
            let base_url = self.read_line(ctx)?.trim().to_string();
            if !is_valid_base_url(&base_url) {
                self.sayln("Enter an absolute http(s) URL, e.g. https://api.example.com/v1.");
                continue;
            }
            return Ok(base_url);
        }
    }

    /// Go `promptCustomProviderKey`: asks which environment variable holds
    /// the API key (empty for an unauthenticated endpoint) and, when one is
    /// named, collects and stores the key like the cloud path does. The raw
    /// key is also returned so the wizard can authenticate its model-
    /// discovery request.
    async fn prompt_custom_provider_key(
        &mut self,
        ctx: &Context,
        name: &str,
    ) -> std::result::Result<(String, String), WizardError> {
        let env_var;
        loop {
            self.say("Environment variable that holds the API key (empty if none is needed): ");
            let answer = self.read_line(ctx)?.trim().to_string();
            if answer.is_empty() {
                env_var = String::new();
                break;
            }
            if !is_valid_env_var_name(&answer) {
                self.sayln("Enter a valid environment variable name (letters, digits and underscores, e.g. MYPROVIDER_API_KEY), or leave it empty.");
                continue;
            }
            env_var = answer;
            break;
        }

        if env_var.is_empty() {
            return Ok((String::new(), String::new()));
        }

        let key = self.prompt_secret(
            ctx,
            &format!("\nPaste your {name} API key ({env_var}, input hidden): "),
        )?;
        self.store_secret(ctx, &env_var, &key).await?;
        Ok((env_var, key))
    }

    /// Go `promptCustomProviderModel`: queries the endpoint for its models
    /// to validate the configuration and suggest a default, then asks which
    /// model to use. Discovery failures are not fatal.
    async fn prompt_custom_provider_model(
        &mut self,
        ctx: &Context,
        base_url: &str,
        key: &str,
    ) -> std::result::Result<String, WizardError> {
        self.sayln("");
        self.sayln("Checking the endpoint for available models...");

        let models = (self.list_models)(ctx, base_url, key).await;
        let mut default_model = String::new();
        if !models.is_empty() {
            self.say(&format!("The endpoint lists {} model(s):\n", models.len()));
            for (i, m) in models.iter().enumerate() {
                if i == MAX_MODELS_SHOWN {
                    self.say(&format!(
                        "  ... and {} more (see `ruagent models`)\n",
                        models.len() - MAX_MODELS_SHOWN
                    ));
                    break;
                }
                self.say(&format!("  - {m}\n"));
            }
            default_model = models[0].clone();
        } else {
            self.sayln("Could not list models from the endpoint; you can enter one manually.");
        }

        if !default_model.is_empty() {
            self.say(&format!("Model to use [{default_model}]: "));
        } else {
            self.say("Model to use (leave empty to pick one later): ");
        }
        let mut model = self.read_line(ctx)?.trim().to_string();
        if model.is_empty() {
            model = default_model;
        }
        Ok(model)
    }

    /// Go `setupClaudeHarness`: verify the official `claude` CLI is
    /// installed and logged in (offering the official login, never running
    /// it without confirmation), pick a model override and effort, and write
    /// a ready-to-run agent file. No API key and no token handling.
    async fn setup_claude_harness(
        &mut self,
        ctx: &Context,
    ) -> std::result::Result<SetupResult, WizardError> {
        self.sayln("");
        self.sayln("Checking the Claude Code CLI...");

        let status = (self.probe_claude_cli)(ctx).await;
        if !status.installed() {
            return Err(WizardError::Message(format!(
                "cannot use the Claude Code harness: the `claude` CLI was not found in PATH.\n\
                 Install Claude Code ({CLAUDE_INSTALL_DOCS_URL}) and log in with `{CLAUDE_LOGIN_COMMAND}`, then run `ruagent setup` again"
            )));
        }

        if status.authenticated() {
            self.say(&format!(
                "Claude Code{} is installed and logged in ({}).\n",
                claude_version_suffix(&status),
                status.auth_summary()
            ));
        } else {
            self.claude_login_flow(ctx, status).await?;
        }

        let model = self.prompt_claude_model(ctx)?;
        let effort = self.prompt_claude_effort(ctx)?;

        let content = claude_agent_yaml(&model, &effort)
            .map_err(|e| WizardError::Message(format!("generating the agent configuration: {e}")))?;

        self.sayln("");
        self.sayln("Heads-up: the harness runs the official `claude` CLI non-interactively with");
        self.sayln("its own tools and skips Claude Code's permission prompts");
        self.sayln("(--dangerously-skip-permissions). Use it in a repository you trust, and prefer");
        self.sayln("`ruagent run --worktree` to isolate its changes in a git worktree.");
        self.sayln("`--sandbox` does not carry the `claude` CLI or its login into the sandbox;");
        self.sayln("use it only with a sandbox image that ships and authenticates the CLI.");

        let path = self.write_claude_agent_file(ctx, &content).await?;
        if path.is_empty() {
            // Declined overwrite: the copyable config and the run command
            // were already printed by write_claude_agent_file.
            return Ok(SetupResult {
                claude_harness: true,
                ..Default::default()
            });
        }

        self.say(&format!("\nWrote {path}.\n"));
        Ok(SetupResult {
            claude_harness: true,
            agent_file: path,
            ..Default::default()
        })
    }

    /// Go `claudeLoginFlow`: offers the official interactive login for a CLI
    /// that is installed but not (verifiably) logged in. The login only runs
    /// after an explicit yes, and the state is re-probed afterwards.
    async fn claude_login_flow(
        &mut self,
        ctx: &Context,
        status: ClaudeCliStatus,
    ) -> std::result::Result<(), WizardError> {
        if status.state == CLAUDE_STATE_AUTH_CHECK_FAILED {
            self.say(&format!(
                "Claude Code{} is installed but the login check failed: {}.\n",
                claude_version_suffix(&status),
                status.detail
            ));
        } else {
            self.say(&format!(
                "Claude Code{} is installed but not logged in.\n",
                claude_version_suffix(&status)
            ));
        }
        self.sayln("Log in with your Claude subscription using the official command, run as the");
        self.sayln("same OS user and environment as ruagent:");
        self.sayln("");
        self.say(&format!("  {CLAUDE_LOGIN_COMMAND}\n"));
        self.sayln("");
        self.say("Run it now? ([y]es/[n]o): ");

        let answer = self.read_line(ctx)?;
        let answer = answer.trim().to_lowercase();
        if answer != "y" && answer != "yes" {
            return Err(WizardError::Message(format!(
                "the Claude Code CLI is not logged in.\n\
                 Run `{CLAUDE_LOGIN_COMMAND}` yourself, then run `ruagent setup` again"
            )));
        }

        self.sayln("");
        (self.claude_login)(ctx)
            .await
            .map_err(|e| {
                WizardError::Message(format!("`{CLAUDE_LOGIN_COMMAND}` failed: {e}"))
            })?;

        let status = (self.probe_claude_cli)(ctx).await;
        if !status.authenticated() {
            return Err(WizardError::Message(
                "the `claude` CLI still reports it is not logged in after the login attempt.\n\
                 Check `claude auth status` as the same OS user and environment that run ruagent,\n\
                 then run `ruagent setup` again"
                    .into(),
            ));
        }

        self.say(&format!("Logged in ({}).\n", status.auth_summary()));
        Ok(())
    }

    /// Go `promptClaudeModel`: asks for the optional model override
    /// forwarded to the CLI; empty keeps Claude Code's own default model.
    fn prompt_claude_model(&mut self, ctx: &Context) -> std::result::Result<String, WizardError> {
        self.sayln("");
        self.say("Claude model override, an alias like sonnet/opus/haiku or a full model ID\n(leave empty for the Claude Code default): ");
        Ok(self.read_line(ctx)?.trim().to_string())
    }

    /// Go `promptClaudeEffort`: asks for the effort level forwarded as
    /// --effort, re-asking until the answer is one of the levels the CLI
    /// accepts.
    fn prompt_claude_effort(&mut self, ctx: &Context) -> std::result::Result<String, WizardError> {
        let levels = CLAUDE_EFFORT_LEVELS.join(", ");
        loop {
            self.say(&format!(
                "Effort level ({levels}) [{DEFAULT_CLAUDE_EFFORT}]: "
            ));
            let answer = self.read_line(ctx)?;
            let answer = answer.trim().to_lowercase();
            if answer.is_empty() {
                return Ok(DEFAULT_CLAUDE_EFFORT.to_string());
            }
            if CLAUDE_EFFORT_LEVELS.contains(&answer.as_str()) {
                return Ok(answer);
            }
            self.say(&format!(
                "Enter one of {levels}, or leave it empty for {DEFAULT_CLAUDE_EFFORT}.\n"
            ));
        }
    }

    /// Go `writeClaudeAgentFile`: writes the generated configuration to
    /// claude-code-agent.yaml in the wizard's agent-file directory. An
    /// existing file is only replaced after explicit confirmation; on
    /// decline the complete config is printed instead. Returns the written
    /// path, or "" when the user declined to overwrite.
    async fn write_claude_agent_file(
        &mut self,
        ctx: &Context,
        content: &str,
    ) -> std::result::Result<String, WizardError> {
        let path = self.agent_file_dir.join(CLAUDE_AGENT_FILE_NAME);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                self.say(&format!(
                    "\n{} already exists. Overwrite it? ([y]es/[n]o): ",
                    path.display()
                ));
                let answer = self.read_line(ctx)?;
                let answer = answer.trim().to_lowercase();
                if answer != "y" && answer != "yes" {
                    self.say(&format!(
                        "\nKeeping {}. Save this configuration to a file of your choice:\n\n{content}\n",
                        path.display()
                    ));
                    self.sayln("Then start it with `ruagent run <file>`.");
                    return Ok(String::new());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(WizardError::Message(format!(
                    "checking {}: {e}",
                    path.display()
                )))
            }
        }

        // Go `atomicWriteFile`: temp file in the same directory plus a
        // rename, so an interrupted write never leaves a truncated config.
        // 0o644 like a hand-written config: the file carries no secret.
        ruagent_support::atomicfile::write(&path, content.as_bytes(), 0o644).map_err(|e| {
            WizardError::Message(format!("writing {}: {e}", path.display()))
        })?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// Go `printNextSteps`: ends the wizard with ready-to-copy commands.
    fn print_next_steps(&mut self, result: &SetupResult) {
        self.sayln("");

        // The harness runs through a generated agent file, not a --model
        // flag: the harness model belongs to the external CLI, not to a
        // ruagent model provider.
        if result.claude_harness {
            if !result.agent_file.is_empty() {
                self.sayln("You're all set. Start the Claude Code agent with:");
                self.sayln("");
                self.say(&format!("  ruagent run {}\n", result.agent_file));
                self.sayln("");
                self.say(&format!(
                    "Check the harness anytime with `ruagent doctor {}`.\n",
                    result.agent_file
                ));
            } else {
                self.sayln("Check your setup anytime with `ruagent doctor <file>`.");
            }
            return;
        }

        // Auto-selection never picks a custom provider, so its next steps
        // must carry the explicit --model reference (or how to find one)
        // instead of the bare `ruagent run`.
        if !result.provider_name.is_empty() {
            if !result.model.is_empty() {
                self.sayln("You're all set. Start chatting with:");
                self.sayln("");
                self.say(&format!("  ruagent run --model {}\n", result.model));
            } else {
                self.say(&format!(
                    "Provider {:?} is set up. List its models with:\n",
                    result.provider_name
                ));
                self.sayln("");
                self.say(&format!(
                    "  ruagent models --provider {}\n",
                    result.provider_name
                ));
                self.sayln("");
                self.sayln("Then start chatting with:");
                self.sayln("");
                self.say(&format!(
                    "  ruagent run --model {}/<model>\n",
                    result.provider_name
                ));
            }
            self.sayln("");
            self.sayln("Check your setup anytime with `ruagent doctor`.");
            return;
        }

        self.sayln("You're all set. Start chatting with:");
        self.sayln("");
        self.sayln("  ruagent run");
        self.sayln("");
        if !result.model.is_empty() {
            self.say(&format!(
                "Or pin the model explicitly: ruagent run --model {}\n",
                result.model
            ));
        }
        self.sayln("Check your setup anytime with `ruagent doctor`.");
    }
}

/// Go `config.DefaultModels[provider]` (a missing key yields the empty
/// string in Go too).
fn default_model_of(provider: &str) -> String {
    default_models().get(provider).cloned().unwrap_or_default()
}

/// Go `claudeVersionSuffix`: renders the probed version for a sentence that
/// already starts with "Claude Code": `claude --version` reports e.g.
/// "2.1.210 (Claude Code)", so the product-name suffix is dropped to avoid
/// printing "Claude Code 2.1.210 (Claude Code)".
fn claude_version_suffix(status: &ClaudeCliStatus) -> String {
    let version = status.version.trim();
    let version = version
        .strip_suffix("(Claude Code)")
        .unwrap_or(version)
        .trim();
    if version.is_empty() {
        return String::new();
    }
    format!(" {version}")
}

/// Go `claudeAgentYAML`: renders the generated agent configuration: a single
/// root agent that delegates to the claude-code harness. It never contains a
/// credential; the harness uses the CLI's own login at run time.
///
/// DEVIATION: Go's `yaml.MapSlice` becomes declaration-ordered serde structs,
/// which `serde_yaml` renders with the same key order.
fn claude_agent_yaml(model: &str, effort: &str) -> std::result::Result<String, serde_yaml::Error> {
    #[derive(serde::Serialize)]
    struct HarnessYaml {
        #[serde(rename = "type")]
        kind: String,
        #[serde(skip_serializing_if = "String::is_empty")]
        model: String,
        effort: String,
    }

    // Go's yaml.MapSlice document: an `agents:` mapping holding one `root`
    // agent whose harness delegates to the claude-code CLI.
    #[derive(serde::Serialize)]
    struct AgentsYaml {
        agents: AgentsMap,
    }

    #[derive(serde::Serialize)]
    struct AgentsMap {
        root: RootAgentYaml,
    }

    #[derive(serde::Serialize)]
    struct RootAgentYaml {
        description: String,
        harness: HarnessYaml,
    }

    let doc = AgentsYaml {
        agents: AgentsMap {
            root: RootAgentYaml {
                description: "Claude Code running on your Claude subscription".to_string(),
                harness: HarnessYaml {
                    kind: CLAUDE_HARNESS_TYPE.to_string(),
                    model: model.to_string(),
                    effort: effort.to_string(),
                },
            },
        },
    };
    serde_yaml::to_string(&doc)
}

/// Go `isValidEnvVarName`: `envVarNameRe` matches portable environment
/// variable names.
fn is_valid_env_var_name(name: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("valid regex")
    });
    re.is_match(name)
}

/// Go `promptBaseURL`'s validation: an absolute http(s) URL with a non-empty
/// host.
fn is_valid_base_url(s: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(s) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|h| !h.is_empty())
}

/// Go `fetchOpenAICompatibleModels` (cmd/root/models.go): fetches the model
/// list from an OpenAI-compatible endpoint's /models route, sending Bearer
/// auth when token is non-empty. Bounded by the list timeout; returns an
/// empty list on any failure so the wizard degrades gracefully.
pub(crate) async fn fetch_openai_compatible_models(
    ctx: &Context,
    base_url: &str,
    token: &str,
) -> Vec<String> {
    let models_url = format!("{}models", base_url.trim_end_matches('/'));

    let Ok(client) = reqwest::Client::builder().build() else {
        tracing::warn!(url = %models_url, "failed to build the HTTP client");
        return Vec::new();
    };
    let mut request = client.get(&models_url);
    if !token.is_empty() {
        request = request.bearer_auth(token);
    }

    let send_result = tokio::select! {
        r = tokio::time::timeout(LIST_TIMEOUT, request.send()) => r,
        _ = ctx.cancelled() => {
            tracing::warn!(url = %models_url, "provider models request cancelled");
            return Vec::new();
        }
    };
    let response = match send_result {
        Err(_) => {
            tracing::warn!(url = %models_url, "provider models request timed out");
            return Vec::new();
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, url = %models_url, "failed to fetch provider models");
            return Vec::new();
        }
        Ok(Ok(resp)) => resp,
    };

    if response.status() != reqwest::StatusCode::OK {
        tracing::warn!(
            url = %models_url,
            status = %response.status(),
            "provider models endpoint returned non-200"
        );
        return Vec::new();
    }

    let body = match response.text().await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, url = %models_url, "failed to read provider models response");
            return Vec::new();
        }
    };

    #[derive(serde::Deserialize)]
    struct ModelsResponse {
        #[serde(default)]
        data: Vec<ModelEntry>,
    }

    #[derive(serde::Deserialize)]
    struct ModelEntry {
        #[serde(default)]
        id: String,
    }

    let parsed: ModelsResponse = match serde_json::from_str(&body) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, url = %models_url, "failed to parse provider models response");
            return Vec::new();
        }
    };

    // Empty IDs are skipped; duplicates are preserved (the caller already
    // deduplicates by ref).
    parsed
        .data
        .into_iter()
        .filter_map(|m| if m.id.is_empty() { None } else { Some(m.id) })
        .collect()
}

/// Go `setupLocalModel`'s inline lister: replays the already-fetched model
/// list instead of querying DMR again.
struct PreloadedDmrLister {
    models: Vec<String>,
}

#[async_trait]
impl DmrModelLister for PreloadedDmrLister {
    async fn list(&self, _ctx: &Context) -> ruagent_core::Result<Vec<String>> {
        Ok(self.models.clone())
    }
}

/// Go `noSetupOfferEnvVars`: suppress the automatic setup offer for scripted
/// environments driving a real terminal (mirrors the tour's NO_TOUR escape).
#[allow(dead_code)] // The run-path offer hook is not ported yet.
const NO_SETUP_OFFER_ENV_VARS: [&str; 2] = ["DOCKER_AGENT_NO_SETUP", "CAGENT_NO_SETUP"];

#[allow(dead_code)] // The run-path offer hook is not ported yet.
fn setup_offer_disabled_by_env(getenv: impl Fn(&str) -> String) -> bool {
    NO_SETUP_OFFER_ENV_VARS
        .iter()
        .any(|name| getenv(name) == "1")
}

/// Go `errorIndicatesNoUsableModel`: reports whether err means "no usable
/// model or missing model credentials", the failures the setup wizard fixes.
/// Errors that already name their own exact remediation (a failed or declined
/// pull of a specific model) are excluded.
///
/// DEVIATION: Go's `errors.Is(err, dmr.ErrNotInstalled)` becomes a content
/// match on [`NOT_INSTALLED_MESSAGE`], the same approach doctor uses; the
/// `MissingModelCredentials()` interface becomes downcasts to the two Rust
/// types that carry the signal.
#[allow(dead_code)] // The run-path offer hook is not ported yet.
fn error_indicates_no_usable_model(err: Option<&(dyn std::error::Error + 'static)>) -> bool {
    let Some(err) = err else { return false };
    if err.downcast_ref::<AutoModelFallbackError>().is_some() {
        return true;
    }
    if err.to_string().contains(NOT_INSTALLED_MESSAGE) {
        return true;
    }
    if let Some(req_err) = err.downcast_ref::<RequiredEnvError>() {
        return req_err.missing_model_credentials;
    }
    if let Some(cfg_err) = err.downcast_ref::<ruagent_configload::Error>() {
        return cfg_err.missing_model_credentials();
    }
    false
}

/// Go `shouldOfferSetup`: reports whether a failed run should offer the
/// setup wizard: interactive terminal on both ends, not exec mode, not
/// suppressed via environment, and a failure the wizard can actually fix.
#[allow(dead_code)] // The run-path offer hook is not ported yet.
fn should_offer_setup(
    run_err: Option<&(dyn std::error::Error + 'static)>,
    exec_mode: bool,
    getenv: impl Fn(&str) -> String,
) -> bool {
    run_err.is_some() && setup_offer_available(exec_mode, &getenv) && error_indicates_no_usable_model(run_err)
}

#[allow(dead_code)] // The run-path offer hook is not ported yet.
fn setup_offer_available(exec_mode: bool, getenv: &impl Fn(&str) -> String) -> bool {
    !exec_mode
        && !setup_offer_disabled_by_env(getenv)
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
}

/// Go `completeOfferedSetup`: finishes a setup that was offered after a
/// failed run: it bridges what the wizard configured into the retry's
/// environment and run config, then retries the original invocation once.
/// The Claude Code harness path is the exception: it configured an external
/// CLI agent file the failed invocation cannot use, so nothing is retried
/// and the sentinel keeps the exit status non-zero.
///
/// DEVIATION: a free function over [`RuntimeConfig`] instead of a method on
/// the unported run flags; the retry closure replaces `f.runOrExec`.
#[allow(dead_code)] // The run-path offer hook is not ported yet.
fn complete_offered_setup(
    result: &SetupResult,
    run_config: &mut RuntimeConfig,
    out: &mut dyn Write,
    retry: impl FnOnce() -> std::result::Result<(), WizardError>,
) -> std::result::Result<(), WizardError> {
    if result.claude_harness {
        return Err(WizardError::ClaudeHarnessConfigured);
    }

    // The run's env provider chain was built before the wizard stored the
    // key, so bridge it into the process environment for the retry: the
    // config env file is not live when it did not exist at chain construction.
    if !result.env_var.is_empty() {
        // edition 2021: `set_var` is safe and returns `()`.
        std::env::set_var(&result.env_var, &result.value);
    }

    // A provider registered by the wizard was saved after the run config was
    // seeded from the user config, so bridge it in for the retry too. Auto
    // model selection never picks a custom provider, so pin the model chosen
    // in the wizard unless a default model is already configured.
    if !result.provider_name.is_empty() {
        if let Some(provider) = &result.provider {
            let value = serde_yaml::to_value(provider)
                .map_err(|e| WizardError::Message(format!("serializing provider: {e}")))?;
            run_config
                .providers
                .get_or_insert_with(BTreeMap::new)
                .insert(result.provider_name.clone(), value);
            if !result.model.is_empty() && run_config.default_model.is_none() {
                if let Some(parsed) = userconfig::parse_model_shorthand(&result.model) {
                    run_config.default_model = Some(parsed);
                }
            }
        }
    }

    let _ = writeln!(out, "Retrying with the new configuration...");
    retry()
}

/// Go `newTerminalSetupWizard`: wires a wizard to the real terminal, secret
/// stores, and Docker Model Runner.
fn new_terminal_setup_wizard() -> SetupWizard<std::io::BufReader<std::io::Stdin>, std::io::Stdout> {
    SetupWizard {
        input: std::io::BufReader::new(std::io::stdin()),
        out: std::io::stdout(),
        read_secret: Arc::new(|prompt| {
            // DEVIATION: the prompt goes to the process stdout rather than
            // the wizard's writer; in production both are the terminal.
            terminal_read_secret(prompt)
        }),
        stores: secret_stores().into_iter().map(Arc::from).collect(),
        // The seams hand back 'static boxed futures (doctor's `BoxFuture`
        // pattern), so each production closure clones the context instead of
        // borrowing it.
        dmr_lister: Arc::new(|ctx: &Context| -> BoxFuture<ruagent_core::Result<Vec<String>>> {
            let ctx = ctx.clone();
            Box::pin(async move { dmr_list_models(&ctx).await })
        }),
        pull_model:
            Arc::new(|ctx: &Context, model: &str| -> BoxFuture<ruagent_core::Result<()>> {
                let ctx = ctx.clone();
                let model = model.to_string();
                Box::pin(async move {
                    // Go passes the same terminal writer for both streams; two
                    // Stdout handles write to the same fd.
                    let mut stdout = std::io::stdout();
                    let mut stderr = std::io::stdout();
                    pull_to(&ctx, &model, &mut stdout, &mut stderr).await
                })
            }),
        chatgpt_login:
            Arc::new(|ctx: &Context| -> LocalBoxFuture<ruagent_core::Result<LoginResult>> {
                let ctx = ctx.clone();
                Box::pin(async move {
                    let mut out = std::io::stdout();
                    let (result, flow_err) = chatgpt::login(&ctx, &mut out)
                        .await
                        .map_err(|e| ruagent_core::Error::Other(anyhow::Error::new(e)))?;
                    match result {
                        Some(r) => Ok(r),
                        None => Err(flow_err
                            .map(|e| ruagent_core::Error::Other(anyhow::Error::new(e)))
                            .unwrap_or_else(|| {
                                ruagent_core::Error::Other(anyhow::Error::msg(
                                    "ChatGPT sign-in did not complete",
                                ))
                            })),
                    }
                })
            }),
        save_provider: Arc::new(|name: &str, provider: ProviderConfig| {
            let value =
                serde_yaml::to_value(&provider).map_err(|e| format!("serializing provider: {e}"))?;
            userconfig::update(|cfg| cfg.set_provider(name, value))
        }),
        list_models: Arc::new(
            |ctx: &Context, base_url: &str, token: &str| -> BoxFuture<Vec<String>> {
                let ctx = ctx.clone();
                let base_url = base_url.to_string();
                let token = token.to_string();
                Box::pin(async move {
                    fetch_openai_compatible_models(&ctx, &base_url, &token).await
                })
            },
        ),
        probe_claude_cli: Arc::new(|ctx: &Context| -> BoxFuture<ClaudeCliStatus> {
            let ctx = ctx.clone();
            Box::pin(async move { probe_claude_cli_prod(&ctx).await })
        }),
        claude_login: Arc::new(|_ctx: &Context| -> BoxFuture<ruagent_core::Result<()>> {
            Box::pin(async { run_claude_login().await })
        }),
        agent_file_dir: PathBuf::from("."),
    }
}

/// Go's `readSecret` wiring: prompt on stdout, read the credential from the
/// terminal fd without echo, then newline.
fn terminal_read_secret(prompt: &str) -> std::result::Result<String, WizardError> {
    let mut out = std::io::stdout();
    let _ = out.write_all(prompt.as_bytes());
    let _ = out.flush();
    let value = read_secret_no_echo();
    let _ = writeln!(out);
    value.map_err(|e| WizardError::Message(format!("reading the credential: {e}")))
}

/// Go `term.ReadPassword`: disables echo on fd 0 for the duration of the
/// read and restores the saved state on every path.
#[cfg(unix)]
fn read_secret_no_echo() -> std::io::Result<String> {
    unsafe {
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut termios) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let saved = termios;
        termios.c_lflag &= !libc::ECHO;
        if libc::tcsetattr(0, libc::TCSADRAIN, &termios) != 0 {
            return Err(std::io::Error::last_os_error());
        }

        let result = read_secret_line();

        let _ = libc::tcsetattr(0, libc::TCSADRAIN, &saved);
        result
    }
}

/// Reads one line from stdin; the caller guarantees echo is off.
#[cfg(unix)]
fn read_secret_line() -> std::io::Result<String> {
    let mut line = String::new();
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
    match lock.read_line(&mut line) {
        Ok(0) => Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "EOF while reading the credential",
        )),
        Ok(_) => {
            // x/term strips the trailing newline; the credential is
            // never echoed.
            if line.ends_with('\n') {
                line.pop();
            }
            Ok(line)
        }
        Err(e) => Err(e),
    }
}

/// Non-unix fallback: read the credential with echo left on (no termios).
#[cfg(not(unix))]
fn read_secret_no_echo() -> std::io::Result<String> {
    let mut line = String::new();
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
    match lock.read_line(&mut line) {
        Ok(0) => Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "EOF while reading the credential",
        )),
        Ok(_) => {
            if line.ends_with('\n') {
                line.pop();
            }
            Ok(line)
        }
        Err(e) => Err(e),
    }
}

/// Go `codingharness.RunClaudeLogin` (claudecli.go): runs the official
/// interactive login with the terminal's stdio, so the CLI can prompt and
/// open its browser flow.
///
/// DEVIATION: Go wires context cancellation to kill the child; here the
/// child inherits stdio and is killed on drop, and Ctrl+C reaches the whole
/// process group anyway.
async fn run_claude_login() -> ruagent_core::Result<()> {
    let status = tokio::process::Command::new("claude")
        .arg("auth")
        .arg("login")
        .arg("--claudeai")
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|e| ruagent_core::Error::Other(anyhow::Error::new(e)))?;
    if !status.success() {
        return Err(ruagent_core::Error::Other(anyhow::Error::msg(format!(
            "exit status {}",
            status.code().unwrap_or(-1)
        ))));
    }
    Ok(())
}

/// Go `environment.SecretsDocsURL`.
pub const SECRETS_DOCS_URL: &str = "https://docs.docker.com/ai/docker-agent/guides/secrets/";

#[derive(Args, Debug, Clone)]
#[command(
    about = "Interactively set up a model (built-in provider, local, custom endpoint, or Claude Code)",
    long_about = "Set up a model for ruagent, interactively.\n\nFour paths:\n  - Built-in cloud provider: pick a provider ruagent already knows\n    (Anthropic, OpenAI, Google, Groq, Hugging Face, ...) and connect it.\n    Credentials vary by provider: most paste an API key or token, stored in\n    the ruagent env file (~/.config/cagent/.env), while chatgpt signs\n    in with your ChatGPT account in the browser instead.\n  - Local model: check Docker Model Runner and pull a model. No API key needed.\n  - Custom OpenAI-compatible endpoint: for endpoints that are not built in\n    (vLLM, LiteLLM, a corporate gateway, ...). Register the endpoint with\n    its base URL, API format, and API key variable; the provider is saved\n    to your user configuration and its models become usable everywhere via\n    --model <name>/<model>.\n  - Claude Code harness: use your Claude subscription through the official\n    'claude' CLI. Checks that the CLI is installed and logged in (offering\n    'claude auth login --claudeai'), then writes a ready-to-run agent file.\n    No API key needed; ruagent never reads or copies the CLI's\n    credentials.\n\nEnds with the exact command to start chatting. Secret values are never\nprinted. Check the result anytime with 'ruagent doctor'.",
    after_help = "Examples:\n  ruagent setup"
)]
pub struct SetupCmd {}

pub fn needs_terminal_error() -> CliError {
    CliError::Runtime(format!(
        "ruagent setup is interactive and needs a terminal\n\
         Without one, set a provider API key directly (e.g. export ANTHROPIC_API_KEY=<value>)\n\
         or pull a local model with `docker model pull ai/qwen3`.\n\
         See {SECRETS_DOCS_URL} for every secret source"
    ))
}

impl SetupCmd {
    pub fn run(self, _ctx: &mut Ctx<'_, '_>) -> Result<()> {
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            return Err(needs_terminal_error());
        }
        let mut wizard = new_terminal_setup_wizard();
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(CliError::Io)?;
        let result = tokio_rt.block_on(async {
            let ctx = Context::background();
            wizard.run(&ctx).await
        });
        match result {
            Ok(_) => Ok(()),
            Err(WizardError::Cancelled) => {
                let _ = writeln!(std::io::stdout(), "Setup cancelled.");
                Ok(())
            }
            Err(e) => Err(CliError::Runtime(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_config::latest::{AgentConfig, Config as LatestConfig, ModelConfig};
    use ruagent_configload::config::{
        load, new_file_source, resolve_first_available_models, LoadOptions,
    };
    use ruagent_model::provider::dmr::pull::PullFailedError;
    use ruagent_platform::environment::{DynProvider, NoEnvProvider};
    use std::io::BufReader;
    use std::sync::Mutex;

    use super::super::doctor::{
        CLAUDE_STATE_AUTHENTICATED, CLAUDE_STATE_NOT_INSTALLED, CLAUDE_STATE_UNAUTHENTICATED,
    };

    /// Go `fakeSecretStore`: records stored secrets in memory and can be
    /// made to fail.
    struct FakeSecretStore {
        name: String,
        stored: Mutex<BTreeMap<String, String>>,
        err: Option<String>,
    }

    impl FakeSecretStore {
        fn new(name: &str) -> Self {
            FakeSecretStore {
                name: name.to_string(),
                stored: Mutex::new(BTreeMap::new()),
                err: None,
            }
        }

        fn failing(name: &str, err: &str) -> Self {
            FakeSecretStore {
                name: name.to_string(),
                stored: Mutex::new(BTreeMap::new()),
                err: Some(err.to_string()),
            }
        }

        fn stored(&self) -> BTreeMap<String, String> {
            self.stored.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl SecretStore for FakeSecretStore {
        fn name(&self) -> &str {
            &self.name
        }
        fn description(&self) -> String {
            format!("{} (fake)", self.name)
        }
        async fn store(&self, _ctx: &Context, name: &str, value: &str) -> std::result::Result<(), String> {
            if let Some(e) = &self.err {
                return Err(e.clone());
            }
            self.stored
                .lock()
                .unwrap()
                .insert(name.to_string(), value.to_string());
            Ok(())
        }
    }

    /// Test output buffer: the wizard owns one clone, assertions read
    /// another, and the scripted secret prompts write through a third.
    #[derive(Clone, Default)]
    struct SharedOut(Arc<Mutex<Vec<u8>>>);

    impl SharedOut {
        fn push_str(&self, s: &str) {
            self.0.lock().unwrap().extend_from_slice(s.as_bytes());
        }
        fn string(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    impl Write for SharedOut {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The wizard as the tests drive it: scripted answers through a cursor
    /// buffer, output through the shared assertion buffer.
    type TestWizard = SetupWizard<BufReader<std::io::Cursor<Vec<u8>>>, SharedOut>;

    struct SecretScript {
        keys: Vec<String>,
        calls: usize,
    }

    /// Go `newTestWizard`: builds a wizard fed by scripted answers, returning
    /// the output buffer. Secrets are answered by keys (one per prompt); DMR
    /// state comes from dmr_models/dmr_err. The custom-provider seams default
    /// to "no models listed" and an in-memory provider store; tests override
    /// the fields as needed.
    ///
    /// DEVIATION: Go's `dmrErr error` becomes a message string re-wrapped as
    /// `core::Error::Other` per call (the seam closure is `Fn`, and
    /// `core::Error` is not cloneable).
    fn new_test_wizard(
        answers: &str,
        keys: &[&str],
        stores: Vec<Arc<dyn SecretStore>>,
        dmr_models: Vec<String>,
        dmr_err: Option<String>,
    ) -> (
        TestWizard,
        SharedOut,
        Arc<Mutex<Vec<String>>>,
    ) {
        let out = SharedOut::default();
        let pulled: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        // The closure below takes ownership of its own handle; keep the
        // original to return to the caller.
        let pull_sink = Arc::clone(&pulled);
        let secret_script = Arc::new(Mutex::new(SecretScript {
            keys: keys.iter().map(|k| k.to_string()).collect(),
            calls: 0,
        }));

        let script_out = out.clone();
        let wizard = SetupWizard {
            input: BufReader::new(std::io::Cursor::new(answers.as_bytes().to_vec())),
            out: out.clone(),
            read_secret: Arc::new(move |prompt: &str| {
                // Echo the prompt like the terminal readSecret so tests can
                // assert on it.
                script_out.push_str(prompt);
                script_out.push_str("\n");
                let mut script = secret_script.lock().unwrap();
                if script.calls >= script.keys.len() {
                    return Err(WizardError::Message("no scripted key left".into()));
                }
                let key = script.keys[script.calls].clone();
                script.calls += 1;
                Ok(key)
            }),
            stores,
            dmr_lister: Arc::new(move |_ctx: &Context| -> BoxFuture<ruagent_core::Result<Vec<String>>> {
                let models = dmr_models.clone();
                let err = dmr_err.clone();
                Box::pin(async move {
                    match err {
                        None => Ok(models),
                        Some(m) => Err(ruagent_core::Error::Other(anyhow::Error::msg(m))),
                    }
                })
            }),
            pull_model: Arc::new(
                move |_ctx: &Context, model: &str| -> BoxFuture<ruagent_core::Result<()>> {
                    let pulled = Arc::clone(&pull_sink);
                    let model = model.to_string();
                    Box::pin(async move {
                        pulled.lock().unwrap().push(model);
                        Ok(())
                    })
                },
            ),
            chatgpt_login: Arc::new(
                |_ctx: &Context| -> LocalBoxFuture<ruagent_core::Result<LoginResult>> {
                    Box::pin(async {
                        Err(ruagent_core::Error::Other(anyhow::Error::msg(
                            "chatgpt login is not scripted",
                        )))
                    })
                },
            ),
            save_provider: Arc::new(|_name: &str, _provider: ProviderConfig| Ok(())),
            list_models: Arc::new(
                |_ctx: &Context, _base_url: &str, _token: &str| -> BoxFuture<Vec<String>> {
                    Box::pin(async { Vec::new() })
                },
            ),
            probe_claude_cli: Arc::new(|_ctx: &Context| -> BoxFuture<ClaudeCliStatus> {
                Box::pin(async {
                    ClaudeCliStatus {
                        state: CLAUDE_STATE_NOT_INSTALLED.to_string(),
                        detail: "not scripted".to_string(),
                        ..Default::default()
                    }
                })
            }),
            claude_login: Arc::new(|_ctx: &Context| -> BoxFuture<ruagent_core::Result<()>> {
                Box::pin(async {
                    Err(ruagent_core::Error::Other(anyhow::Error::msg(
                        "claude login is not scripted",
                    )))
                })
            }),
            agent_file_dir: PathBuf::from("."),
        };
        (wizard, out, pulled)
    }

    fn store_arc(store: &Arc<FakeSecretStore>) -> Arc<dyn SecretStore> {
        // Annotate so `clone` resolves on the concrete type; the return
        // position then performs the unsize coercion to the trait object.
        let concrete: Arc<FakeSecretStore> = Arc::clone(store);
        concrete
    }

    fn assert_contains(output: &str, needle: &str) {
        assert!(output.contains(needle), "output missing {needle:?}:\n{output}");
    }

    fn assert_not_contains(output: &str, needle: &str) {
        assert!(
            !output.contains(needle),
            "output must not contain {needle:?}:\n{output}"
        );
    }

    #[tokio::test]
    async fn cloud_path_stores_key() {
        let store = Arc::new(FakeSecretStore::new("config-env-file"));
        // cloud -> provider 1 (anthropic); a single store is used without a prompt
        let (mut wizard, out, _pulled) = new_test_wizard(
            "1\n1\n",
            &["sk-cloud-key"],
            vec![store_arc(&store)],
            Vec::new(),
            None,
        );

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        let stored = store.stored();
        assert_eq!(stored.get("ANTHROPIC_API_KEY").map(String::as_str), Some("sk-cloud-key"));
        assert_eq!(result.env_var, "ANTHROPIC_API_KEY");
        assert_eq!(result.value, "sk-cloud-key");
        assert_eq!(result.model, "anthropic/claude-sonnet-5");

        let output = out.string();
        assert_not_contains(&output, "Where should");
        assert_contains(&output, "anthropic credential");
        // Not every built-in credential is an "API key"; the anthropic
        // prompt says "credential".
        assert_not_contains(&output, "anthropic API key");
        assert_contains(&output, "Stored ANTHROPIC_API_KEY in the config-env-file (fake).");
        assert_contains(&output, "ruagent run");
        assert_contains(&output, "--model anthropic/claude-sonnet-5");
        assert_contains(&output, "ruagent doctor");
        assert_not_contains(&output, "sk-cloud-key");
    }

    #[tokio::test]
    async fn defaults_select_cloud_and_first_entries() {
        let store = Arc::new(FakeSecretStore::new("config-env-file"));
        // Empty answers take every default: cloud, first provider.
        let (mut wizard, _out, _pulled) = new_test_wizard(
            "\n\n",
            &["sk-key"],
            vec![store_arc(&store)],
            Vec::new(),
            None,
        );

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        let providers = cloud_provider_env_vars();
        let first = &providers[0];
        assert_eq!(result.env_var, first.env_vars[0]);
        assert_eq!(
            store.stored().get(&first.env_vars[0]).map(String::as_str),
            Some("sk-key")
        );
    }

    #[tokio::test]
    async fn cloud_path_retries_failed_store() {
        let broken = Arc::new(FakeSecretStore::failing("broken-store", "store is unavailable"));
        let working = Arc::new(FakeSecretStore::new("config-env-file"));
        // cloud -> provider 1 -> store 1 (fails) -> store 2 (succeeds)
        let (mut wizard, out, _pulled) = new_test_wizard(
            "1\n1\n1\n2\n",
            &["sk-key"],
            vec![store_arc(&broken), store_arc(&working)],
            Vec::new(),
            None,
        );

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_contains(&out.string(), "Could not store the key: store is unavailable");
        assert_eq!(
            working.stored().get(&result.env_var).map(String::as_str),
            Some("sk-key")
        );
    }

    #[tokio::test]
    async fn cloud_path_single_store_failure_is_fatal() {
        let broken = Arc::new(FakeSecretStore::failing("config-env-file", "disk full"));
        let (mut wizard, _out, _pulled) = new_test_wizard(
            "1\n1\n",
            &["sk-key"],
            vec![store_arc(&broken)],
            Vec::new(),
            None,
        );

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert_contains(&err.to_string(), "storing the key");
        assert_contains(&err.to_string(), "disk full");
    }

    #[tokio::test]
    async fn cloud_path_no_stores_is_fatal() {
        let (mut wizard, _out, _pulled) =
            new_test_wizard("1\n1\n", &["sk-key"], Vec::new(), Vec::new(), None);

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert_contains(&err.to_string(), "no secret store is available");
    }

    #[tokio::test]
    async fn cloud_path_reasks_on_empty_key() {
        let store = Arc::new(FakeSecretStore::new("config-env-file"));
        let (mut wizard, out, _pulled) = new_test_wizard(
            "1\n1\n",
            &["  ", "sk-key"],
            vec![store_arc(&store)],
            Vec::new(),
            None,
        );

        wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_contains(&out.string(), "The key is empty");
        assert_eq!(
            store.stored().get("ANTHROPIC_API_KEY").map(String::as_str),
            Some("sk-key")
        );
    }

    #[tokio::test]
    async fn chatgpt_path_runs_browser_sign_in() {
        let providers = cloud_provider_env_vars();
        let idx = providers
            .iter()
            .position(|p| p.provider == chatgpt::PROVIDER_NAME)
            .expect("chatgpt must be offered by the wizard");

        let store = Arc::new(FakeSecretStore::new("config-env-file"));
        // cloud -> chatgpt: no key prompt, no store involved.
        let (mut wizard, out, _pulled) = new_test_wizard(
            &format!("1\n{}\n", idx + 1),
            &[],
            vec![store_arc(&store)],
            Vec::new(),
            None,
        );
        let login_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let called = Arc::clone(&login_called);
        wizard.chatgpt_login = Arc::new(
            move |_ctx: &Context| -> LocalBoxFuture<ruagent_core::Result<LoginResult>> {
                let called = Arc::clone(&called);
                Box::pin(async move {
                    called.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(LoginResult {
                        email: "user@example.com".to_string(),
                        plan: "plus".to_string(),
                        account_id: String::new(),
                    })
                })
            },
        );

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert!(login_called.load(std::sync::atomic::Ordering::SeqCst));
        assert!(
            result.env_var.is_empty(),
            "the sign-in stores the credential itself; nothing to export"
        );
        assert_eq!(
            result.model,
            format!("chatgpt/{}", default_model_of("chatgpt"))
        );
        assert!(store.stored().is_empty(), "no secret store is involved");

        let output = out.string();
        assert_contains(&output, "ChatGPT account sign-in");
        assert_contains(&output, "Signed in as user@example.com.");
        assert_contains(
            &output,
            &format!("--model chatgpt/{}", default_model_of("chatgpt")),
        );
    }

    #[tokio::test]
    async fn cloud_path_offers_github_copilot() {
        let providers = cloud_provider_env_vars();
        let idx = providers
            .iter()
            .position(|p| p.provider == "github-copilot")
            .expect("github-copilot must be offered by the wizard");

        let store = Arc::new(FakeSecretStore::new("config-env-file"));
        let (mut wizard, out, _pulled) = new_test_wizard(
            &format!("1\n{}\n", idx + 1),
            &["ghp-token"],
            vec![store_arc(&store)],
            Vec::new(),
            None,
        );

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_eq!(result.env_var, "GITHUB_TOKEN");
        assert_eq!(
            store.stored().get("GITHUB_TOKEN").map(String::as_str),
            Some("ghp-token")
        );
        assert_eq!(
            result.model,
            format!("github-copilot/{}", default_model_of("github-copilot"))
        );
        let output = out.string();
        assert_contains(&output, "github-copilot");
        assert_contains(&output, "GITHUB_TOKEN");
    }

    #[tokio::test]
    async fn local_path_with_pulled_models() {
        let (mut wizard, out, pulled) = new_test_wizard(
            "2\n",
            &[],
            Vec::new(),
            vec!["ai/smollm2".to_string()],
            None,
        );

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert!(
            pulled.lock().unwrap().is_empty(),
            "no pull needed when a model is already available"
        );
        assert_eq!(result.model, "dmr/ai/smollm2");
        let output = out.string();
        assert_contains(&output, "- ai/smollm2");
        assert_contains(&output, "ruagent run");
    }

    #[tokio::test]
    async fn local_path_pulls_default_model() {
        // local -> accept the default model
        let (mut wizard, out, pulled) =
            new_test_wizard("2\n\n", &[], Vec::new(), Vec::new(), None);

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_eq!(
            *pulled.lock().unwrap(),
            vec!["ai/qwen3:latest".to_string()]
        );
        assert_eq!(result.model, "dmr/ai/qwen3:latest");
        assert_contains(&out.string(), "no model is pulled yet");
    }

    #[tokio::test]
    async fn local_path_pulls_custom_model() {
        let (mut wizard, _out, pulled) =
            new_test_wizard("2\nai/llama3.2\n", &[], Vec::new(), Vec::new(), None);

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_eq!(*pulled.lock().unwrap(), vec!["ai/llama3.2".to_string()]);
        assert_eq!(result.model, "dmr/ai/llama3.2");
    }

    #[tokio::test]
    async fn local_path_dmr_not_installed() {
        let (mut wizard, _out, _pulled) = new_test_wizard(
            "2\n",
            &[],
            Vec::new(),
            Vec::new(),
            Some(NOT_INSTALLED_MESSAGE.to_string()),
        );

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert_contains(&err.to_string(), "not installed");
        assert_contains(&err.to_string(), DMR_DOCS_URL);
    }

    #[tokio::test]
    async fn local_path_dmr_unreachable() {
        let (mut wizard, _out, _pulled) = new_test_wizard(
            "2\n",
            &[],
            Vec::new(),
            Vec::new(),
            Some("connection refused".to_string()),
        );

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert_contains(&err.to_string(), "not reachable");
        assert_contains(&err.to_string(), "connection refused");
    }

    #[tokio::test]
    async fn invalid_choice_reasks() {
        let (mut wizard, out, pulled) = new_test_wizard(
            "9\nx\n2\n",
            &[],
            Vec::new(),
            vec!["ai/smollm2".to_string()],
            None,
        );

        wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_contains(&out.string(), "Enter a number between 1 and 4.");
        assert!(pulled.lock().unwrap().is_empty());
    }

    /// The top-level menu must make the built-in vs custom distinction
    /// obvious: Groq and Hugging Face are built into option 1, and option 3
    /// is only for a custom endpoint reached through its base URL.
    #[tokio::test]
    async fn menu_distinguishes_built_in_from_custom_endpoint() {
        let (mut wizard, out, _pulled) = new_test_wizard(
            "2\n",
            &[],
            Vec::new(),
            vec!["ai/smollm2".to_string()],
            None,
        );

        wizard.run(&Context::background()).await.expect("wizard must succeed");

        let output = out.string();
        assert_contains(
            &output,
            "1. Built-in cloud provider (Anthropic, OpenAI, Groq, Hugging Face, ...)",
        );
        assert_contains(
            &output,
            "3. Custom OpenAI-compatible endpoint (your own base URL, e.g. vLLM, LiteLLM)",
        );
        assert_not_contains(&output, "needs an API key");

        // The menu names Groq and Hugging Face as built-in; keep that honest.
        let providers = cloud_provider_env_vars();
        for name in ["groq", "huggingface"] {
            assert!(
                providers.iter().any(|p| p.provider == name),
                "{name} must be a built-in cloud provider"
            );
        }
    }

    #[tokio::test]
    async fn eof_cancels() {
        let (mut wizard, _out, _pulled) =
            new_test_wizard("", &[], Vec::new(), Vec::new(), None);

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert!(matches!(err, WizardError::Cancelled));
    }

    /// Go `customProviderRecorder`: overrides the wizard's saveProvider seam
    /// and records what the custom path persisted.
    struct CustomProviderRecorder {
        name: Mutex<String>,
        provider: Mutex<ProviderConfig>,
        err: Option<String>,
    }

    impl CustomProviderRecorder {
        fn new() -> Arc<Self> {
            Arc::new(CustomProviderRecorder {
                name: Mutex::new(String::new()),
                provider: Mutex::new(ProviderConfig::default()),
                err: None,
            })
        }

        fn failing(err: &str) -> Arc<Self> {
            Arc::new(CustomProviderRecorder {
                name: Mutex::new(String::new()),
                provider: Mutex::new(ProviderConfig::default()),
                err: Some(err.to_string()),
            })
        }
    }

    fn recorder_seam(rec: Arc<CustomProviderRecorder>) -> SaveProvider {
        Arc::new(move |name: &str, provider: ProviderConfig| {
            if let Some(e) = &rec.err {
                return Err(e.clone());
            }
            *rec.name.lock().unwrap() = name.to_string();
            *rec.provider.lock().unwrap() = provider;
            Ok(())
        })
    }

    #[tokio::test]
    async fn custom_path_saves_provider_and_key() {
        let store = Arc::new(FakeSecretStore::new("config-env-file"));
        let recorder = CustomProviderRecorder::new();
        // custom -> name -> base URL -> format 2 (responses) -> env var -> model (default)
        let (mut wizard, out, _pulled) = new_test_wizard(
            "3\nmyprovider\nhttps://llm.corp.example.com/v1\n2\nMYPROVIDER_API_KEY\n\n",
            &["sk-custom-key"],
            vec![store_arc(&store)],
            Vec::new(),
            None,
        );
        wizard.save_provider = recorder_seam(Arc::clone(&recorder));
        wizard.list_models = Arc::new(
            move |_ctx: &Context, base_url: &str, token: &str| -> BoxFuture<Vec<String>> {
                assert_eq!(base_url, "https://llm.corp.example.com/v1");
                assert_eq!(token, "sk-custom-key");
                Box::pin(async {
                    vec!["corp-model-a".to_string(), "corp-model-b".to_string()]
                })
            },
        );

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_eq!(*recorder.name.lock().unwrap(), "myprovider");
        assert_eq!(
            *recorder.provider.lock().unwrap(),
            ProviderConfig {
                base_url: "https://llm.corp.example.com/v1".to_string(),
                api_type: "openai_responses".to_string(),
                token_key: "MYPROVIDER_API_KEY".to_string(),
                ..Default::default()
            }
        );

        assert_eq!(
            store.stored().get("MYPROVIDER_API_KEY").map(String::as_str),
            Some("sk-custom-key")
        );
        assert_eq!(result.env_var, "MYPROVIDER_API_KEY");
        assert_eq!(result.provider_name, "myprovider");
        assert!(result.provider.is_some());
        assert_eq!(
            result.model, "myprovider/corp-model-a",
            "empty answer picks the first discovered model"
        );

        let output = out.string();
        assert_contains(&output, "corp-model-a");
        assert_contains(&output, "ruagent run --model myprovider/corp-model-a");
        assert_not_contains(&output, "sk-custom-key");
    }

    #[tokio::test]
    async fn custom_path_without_key_or_models() {
        let recorder = CustomProviderRecorder::new();
        // custom -> name -> base URL -> format default -> no env var -> no model
        let (mut wizard, out, _pulled) = new_test_wizard(
            "3\nlocal-vllm\nhttp://localhost:8000/v1\n\n\n\n",
            &[],
            Vec::new(),
            Vec::new(),
            None,
        );
        wizard.save_provider = recorder_seam(Arc::clone(&recorder));

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_eq!(*recorder.name.lock().unwrap(), "local-vllm");
        assert_eq!(
            *recorder.provider.lock().unwrap(),
            ProviderConfig {
                base_url: "http://localhost:8000/v1".to_string(),
                api_type: "openai_chatcompletions".to_string(),
                ..Default::default()
            }
        );

        assert!(result.env_var.is_empty());
        assert!(result.model.is_empty());
        assert_eq!(result.provider_name, "local-vllm");

        let output = out.string();
        assert_contains(&output, "Could not list models from the endpoint");
        assert_contains(&output, "ruagent models --provider local-vllm");
        assert_contains(&output, "ruagent run --model local-vllm/<model>");
    }

    #[tokio::test]
    async fn custom_path_validates_name_and_url() {
        let recorder = CustomProviderRecorder::new();
        // Rejected names: empty, slash, built-in (openai), reserved (auto);
        // then a bad URL before a valid one.
        let (mut wizard, out, _pulled) = new_test_wizard(
            "3\n\nbad/name\nopenai\nauto\nmyprovider\nnot-a-url\nhttps://ok.example.com/v1\n1\n\ncorp-model\n",
            &[],
            Vec::new(),
            Vec::new(),
            None,
        );
        wizard.save_provider = recorder_seam(Arc::clone(&recorder));

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        let output = out.string();
        assert_contains(&output, "The name is empty");
        assert_contains(&output, "cannot contain '/'");
        assert_contains(&output, "\"openai\" is a built-in provider name");
        assert_contains(&output, "\"auto\" is a built-in provider name");
        assert_contains(&output, "Enter an absolute http(s) URL");

        assert_eq!(*recorder.name.lock().unwrap(), "myprovider");
        assert_eq!(
            recorder.provider.lock().unwrap().base_url,
            "https://ok.example.com/v1"
        );
        assert_eq!(result.model, "myprovider/corp-model");
    }

    #[tokio::test]
    async fn custom_path_reasks_on_invalid_env_var_name() {
        let store = Arc::new(FakeSecretStore::new("config-env-file"));
        let recorder = CustomProviderRecorder::new();
        let (mut wizard, out, _pulled) = new_test_wizard(
            "3\nmyprovider\nhttps://ok.example.com/v1\n1\nMY BAD VAR\nMY_KEY\nm1\n",
            &["sk-key"],
            vec![store_arc(&store)],
            Vec::new(),
            None,
        );
        wizard.save_provider = recorder_seam(Arc::clone(&recorder));

        wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_contains(&out.string(), "Enter a valid environment variable name");
        assert_eq!(recorder.provider.lock().unwrap().token_key, "MY_KEY");
        assert_eq!(
            store.stored().get("MY_KEY").map(String::as_str),
            Some("sk-key")
        );
    }

    #[tokio::test]
    async fn custom_path_surfaces_save_failure() {
        let recorder = CustomProviderRecorder::failing("disk full");
        let (mut wizard, _out, _pulled) = new_test_wizard(
            "3\nmyprovider\nhttps://ok.example.com/v1\n1\n\nm1\n",
            &[],
            Vec::new(),
            Vec::new(),
            None,
        );
        wizard.save_provider = recorder_seam(recorder);

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert_contains(
            &err.to_string(),
            "saving provider \"myprovider\" to the user config",
        );
        assert_contains(&err.to_string(), "disk full");
    }

    /// Go `claudeProbeScript`: scripts successive probe results for the
    /// Claude harness path and records how often the probe and the login ran.
    struct ClaudeProbeScript {
        statuses: Vec<ClaudeCliStatus>,
        /// (probe calls, login calls)
        calls: Mutex<(usize, usize)>,
        login_err: Option<String>,
    }

    impl ClaudeProbeScript {
        fn new(statuses: Vec<ClaudeCliStatus>) -> Arc<Self> {
            Arc::new(ClaudeProbeScript {
                statuses,
                calls: Mutex::new((0, 0)),
                login_err: None,
            })
        }
    }

    fn claude_authenticated_status() -> ClaudeCliStatus {
        ClaudeCliStatus {
            state: CLAUDE_STATE_AUTHENTICATED.to_string(),
            version: "2.1.210 (Claude Code)".to_string(),
            auth_method: "claude.ai".to_string(),
            api_provider: "firstParty".to_string(),
            subscription_type: "pro".to_string(),
            ..Default::default()
        }
    }

    /// Go `newClaudeHarnessWizard`: wires a wizard for the Claude harness
    /// path: scripted probe results and a temp dir for the generated agent
    /// file.
    fn new_claude_harness_wizard(
        answers: &str,
        script: Arc<ClaudeProbeScript>,
    ) -> (
        TestWizard,
        SharedOut,
        tempfile::TempDir,
    ) {
        let (mut wizard, out, _pulled) =
            new_test_wizard(answers, &[], Vec::new(), Vec::new(), None);

        let probe_script = Arc::clone(&script);
        wizard.probe_claude_cli = Arc::new(move |_ctx: &Context| -> BoxFuture<ClaudeCliStatus> {
            let script = Arc::clone(&probe_script);
            Box::pin(async move {
                let mut g = script.calls.lock().unwrap();
                let idx = g.0.min(script.statuses.len() - 1);
                g.0 += 1;
                script.statuses[idx].clone()
            })
        });

        let login_script = Arc::clone(&script);
        wizard.claude_login = Arc::new(move |_ctx: &Context| {
            let script = Arc::clone(&login_script);
            Box::pin(async move {
                script.calls.lock().unwrap().1 += 1;
                match &script.login_err {
                    Some(m) => Err(ruagent_core::Error::Other(anyhow::Error::msg(m.clone()))),
                    None => Ok(()),
                }
            })
        });

        let dir = tempfile::tempdir().unwrap();
        wizard.agent_file_dir = dir.path().to_path_buf();
        (wizard, out, dir)
    }

    #[tokio::test]
    async fn claude_harness_already_logged_in() {
        let script = ClaudeProbeScript::new(vec![claude_authenticated_status()]);
        // harness -> no model override -> default effort
        let (mut wizard, out, dir) = new_claude_harness_wizard("4\n\n\n", script);

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert!(
            result.claude_harness,
            "the harness path must be marked"
        );
        assert_eq!(
            result.agent_file,
            dir.path().join(CLAUDE_AGENT_FILE_NAME).to_string_lossy()
        );

        let content = std::fs::read_to_string(&result.agent_file).unwrap();
        assert_contains(&content, "type: claude-code");
        assert_contains(&content, "effort: medium");
        assert_not_contains(&content, "model:");

        let output = out.string();
        assert_contains(
            &output,
            "Claude Code 2.1.210 is installed and logged in (auth: claude.ai, api: firstParty, subscription: pro).",
        );
        assert_not_contains(&output, "(Claude Code)");
        assert_contains(&output, "--dangerously-skip-permissions");
        assert_contains(&output, "--worktree");
        assert_contains(
            &output,
            "`--sandbox` does not carry the `claude` CLI or its login",
        );
        assert_contains(&output, &format!("ruagent run {}", result.agent_file));
        assert_contains(&output, &format!("ruagent doctor {}", result.agent_file));
        assert_not_contains(&output, "--model");
    }

    #[tokio::test]
    async fn claude_harness_not_installed() {
        let script = ClaudeProbeScript::new(vec![ClaudeCliStatus {
            state: CLAUDE_STATE_NOT_INSTALLED.to_string(),
            detail: "the `claude` CLI was not found in PATH".to_string(),
            ..Default::default()
        }]);
        let (mut wizard, _out, _dir) = new_claude_harness_wizard("4\n", script);

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert_contains(&err.to_string(), "not found in PATH");
        assert_contains(&err.to_string(), CLAUDE_INSTALL_DOCS_URL);
        assert_contains(&err.to_string(), "claude auth login --claudeai");
    }

    #[tokio::test]
    async fn claude_harness_login_declined() {
        let script = ClaudeProbeScript::new(vec![ClaudeCliStatus {
            state: CLAUDE_STATE_UNAUTHENTICATED.to_string(),
            version: "2.1.210 (Claude Code)".to_string(),
            ..Default::default()
        }]);
        // harness -> decline the login offer
        let (mut wizard, out, _dir) = new_claude_harness_wizard("4\nn\n", script);

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert_contains(&err.to_string(), "not logged in");
        assert_contains(&err.to_string(), "claude auth login --claudeai");

        let output = out.string();
        assert_contains(&output, "Claude Code 2.1.210 is installed but not logged in.");
        assert_contains(&output, "same OS user and environment");
    }

    /// An empty answer to the login offer must not run the login either:
    /// only an explicit yes does.
    #[tokio::test]
    async fn claude_harness_login_needs_explicit_yes() {
        let script = ClaudeProbeScript::new(vec![ClaudeCliStatus {
            state: CLAUDE_STATE_UNAUTHENTICATED.to_string(),
            ..Default::default()
        }]);
        let (mut wizard, _out, _dir) = new_claude_harness_wizard("4\n\n", script);

        wizard.run(&Context::background()).await.unwrap_err();
    }

    #[tokio::test]
    async fn claude_harness_login_runs_after_confirmation() {
        let mut authenticated = claude_authenticated_status();
        authenticated.state = CLAUDE_STATE_UNAUTHENTICATED.to_string();
        authenticated.version = "2.1.210 (Claude Code)".to_string();
        let script = ClaudeProbeScript::new(vec![authenticated, claude_authenticated_status()]);
        // harness -> confirm login -> model override -> xhigh effort
        let (mut wizard, out, _dir) =
            new_claude_harness_wizard("4\ny\nsonnet\nxhigh\n", script);

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        let content = std::fs::read_to_string(&result.agent_file).unwrap();
        assert_contains(&content, "model: sonnet");
        assert_contains(&content, "effort: xhigh");

        assert_contains(
            &out.string(),
            "Logged in (auth: claude.ai, api: firstParty, subscription: pro)",
        );
    }

    #[tokio::test]
    async fn claude_harness_still_unauthenticated_after_login() {
        let script = ClaudeProbeScript::new(vec![ClaudeCliStatus {
            state: CLAUDE_STATE_UNAUTHENTICATED.to_string(),
            ..Default::default()
        }]);
        let (mut wizard, _out, _dir) = new_claude_harness_wizard("4\ny\n", script);

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert_contains(&err.to_string(), "still reports it is not logged in");
        assert_contains(&err.to_string(), "claude auth status");
    }

    #[tokio::test]
    async fn claude_harness_login_failure() {
        let mut script = ClaudeProbeScript::new(vec![ClaudeCliStatus {
            state: CLAUDE_STATE_AUTH_CHECK_FAILED.to_string(),
            detail: "`claude auth status` failed: exit status 1".to_string(),
            ..Default::default()
        }]);
        Arc::get_mut(&mut script).unwrap().login_err = Some("exit status 130".to_string());
        let (mut wizard, out, _dir) = new_claude_harness_wizard("4\ny\n", script);

        let err = wizard.run(&Context::background()).await.unwrap_err();
        assert_contains(&err.to_string(), "`claude auth login --claudeai` failed");
        assert_contains(&err.to_string(), "exit status 130");
        assert_contains(
            &out.string(),
            "login check failed: `claude auth status` failed: exit status 1",
        );
    }

    #[tokio::test]
    async fn claude_harness_invalid_effort_reasks() {
        let script = ClaudeProbeScript::new(vec![claude_authenticated_status()]);
        // harness -> no model -> invalid effort -> xhigh
        let (mut wizard, out, _dir) =
            new_claude_harness_wizard("4\n\nturbo\nxhigh\n", script);

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_contains(&out.string(), "Enter one of low, medium, high, xhigh, max");
        let content = std::fs::read_to_string(&result.agent_file).unwrap();
        assert_contains(&content, "effort: xhigh");
    }

    #[tokio::test]
    async fn claude_harness_generated_file_is_valid_config() {
        let script = ClaudeProbeScript::new(vec![claude_authenticated_status()]);
        let (mut wizard, _out, _dir) =
            new_claude_harness_wizard("4\nclaude-sonnet-5-5\nmax\n", script);

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        // The generated file must load and validate like Go's config.Load.
        let ctx = Context::background();
        let source = new_file_source(result.agent_file.as_str());
        let cfg = load(&ctx, &*source, LoadOptions::new())
            .await
            .expect("the generated file must load and validate");
        assert_eq!(cfg.agents.0.len(), 1);
        let agent = &cfg.agents.0[0];
        let harness = agent.harness.as_ref().expect("harness must be set");
        assert_eq!(harness.r#type, "claude-code");
        assert_eq!(harness.model, "claude-sonnet-5-5");
        assert_eq!(harness.effort, "max");
    }

    /// Only an explicit yes overwrites: "n" and an empty answer both decline.
    #[tokio::test]
    async fn claude_harness_does_not_overwrite_without_confirmation() {
        for (name, answer) in [("explicit no", "n"), ("empty answer", "")] {
            let script = ClaudeProbeScript::new(vec![claude_authenticated_status()]);
            // harness -> no model -> default effort -> decline the overwrite
            let (mut wizard, out, dir) =
                new_claude_harness_wizard(&format!("4\n\n\n{answer}\n"), script);
            let existing = dir.path().join(CLAUDE_AGENT_FILE_NAME);
            std::fs::write(&existing, "# precious\n").unwrap();

            let result = wizard
                .run(&Context::background())
                .await
                .unwrap_or_else(|e| panic!("{name}: {e}"));

            assert!(result.claude_harness);
            assert!(result.agent_file.is_empty());

            let content = std::fs::read_to_string(&existing).unwrap();
            assert_eq!(content, "# precious\n", "the existing file must be left untouched");

            // The declined path prints the complete copyable config and the
            // command.
            let output = out.string();
            assert_contains(&output, "already exists");
            assert_contains(&output, "type: claude-code");
            assert_contains(&output, "effort: medium");
            assert_contains(&output, "ruagent run");
        }
    }

    #[tokio::test]
    async fn claude_harness_overwrite_after_confirmation() {
        let script = ClaudeProbeScript::new(vec![claude_authenticated_status()]);
        // harness -> no model -> default effort -> confirm the overwrite
        let (mut wizard, _out, dir) = new_claude_harness_wizard("4\n\n\ny\n", script);
        let existing = dir.path().join(CLAUDE_AGENT_FILE_NAME);
        std::fs::write(&existing, "# old\n").unwrap();

        let result = wizard.run(&Context::background()).await.expect("wizard must succeed");

        assert_eq!(
            result.agent_file,
            existing.to_string_lossy()
        );
        let content = std::fs::read_to_string(&existing).unwrap();
        assert_contains(&content, "type: claude-code");
    }

    /// The Claude Code harness path configures an external CLI agent file
    /// the failed invocation cannot use: completing the offer must not retry
    /// the old configuration and must not exit zero, because the original run
    /// never happened.
    #[test]
    fn complete_offered_setup_claude_harness_fails_without_retry() {
        for result in [
            SetupResult {
                claude_harness: true,
                agent_file: "claude-code-agent.yaml".to_string(),
                ..Default::default()
            },
            // declined overwrite: the config was printed, not written
            SetupResult {
                claude_harness: true,
                ..Default::default()
            },
        ] {
            let mut run_config = RuntimeConfig::default();
            let mut out: Vec<u8> = Vec::new();
            let mut retried = false;

            let err = complete_offered_setup(
                &result,
                &mut run_config,
                &mut out,
                || {
                    retried = true;
                    Ok(())
                },
            )
            .unwrap_err();

            assert!(matches!(err, WizardError::ClaudeHarnessConfigured));
            assert!(!retried, "the old configuration must not be retried");
            assert_contains(&err.to_string(), "ruagent run");
            assert!(out.is_empty(), "no retry banner when nothing is retried");
        }
    }

    /// The cloud, local, and custom paths still bridge the wizard's outcome
    /// into the failed run and retry it exactly once.
    ///
    /// DEVIATION: Go marks this test non-parallel (it exports a key into the
    /// process environment); the cloud case takes the crate test lock and an
    /// EnvGuard instead.
    #[test]
    fn complete_offered_setup_model_paths_retry() {
        // cloud key is exported for the retry
        {
            let _lock = crate::test_support::lock();
            let _guard = crate::test_support::EnvGuard::set("SETUP_RETRY_TEST_KEY", "");
            let result = SetupResult {
                env_var: "SETUP_RETRY_TEST_KEY".to_string(),
                value: "sk-retry".to_string(),
                model: "anthropic/claude-sonnet-5".to_string(),
                ..Default::default()
            };
            let mut run_config = RuntimeConfig::default();
            let mut out: Vec<u8> = Vec::new();
            let mut retries = 0;

            complete_offered_setup(&result, &mut run_config, &mut out, || {
                retries += 1;
                Ok(())
            })
            .expect("retry must succeed");

            assert_eq!(retries, 1);
            assert_contains(
                &String::from_utf8_lossy(&out),
                "Retrying with the new configuration...",
            );
            assert_eq!(
                std::env::var("SETUP_RETRY_TEST_KEY").ok().as_deref(),
                Some("sk-retry")
            );
        }

        // local model needs no bridging
        {
            let result = SetupResult {
                model: "dmr/ai/qwen3:latest".to_string(),
                ..Default::default()
            };
            let mut run_config = RuntimeConfig::default();
            let mut out: Vec<u8> = Vec::new();
            let mut retries = 0;

            complete_offered_setup(&result, &mut run_config, &mut out, || {
                retries += 1;
                Ok(())
            })
            .expect("retry must succeed");

            assert_eq!(retries, 1);
            assert!(run_config.providers.is_none());
        }

        // custom provider is bridged into the run config
        {
            let result = SetupResult {
                provider_name: "myprovider".to_string(),
                provider: Some(ProviderConfig {
                    base_url: "https://llm.example.com/v1".to_string(),
                    api_type: "openai_chatcompletions".to_string(),
                    ..Default::default()
                }),
                model: "myprovider/corp-model".to_string(),
                ..Default::default()
            };
            let mut run_config = RuntimeConfig::default();
            let mut out: Vec<u8> = Vec::new();
            let mut retries = 0;

            complete_offered_setup(&result, &mut run_config, &mut out, || {
                retries += 1;
                Ok(())
            })
            .expect("retry must succeed");

            assert_eq!(retries, 1);
            let providers = run_config.providers.as_ref().expect("providers bridged");
            assert!(providers.contains_key("myprovider"));
            assert_eq!(
                run_config.default_model,
                Some(("myprovider".to_string(), "corp-model".to_string()))
            );
        }
    }

    #[test]
    fn error_indicates_no_usable_model() {
        // `super::` because this test's own name shadows the function.
        assert!(super::error_indicates_no_usable_model(Some(
            &AutoModelFallbackError { cause: None }
        )));

        let wrapped = ruagent_core::Error::Other(anyhow::Error::msg(format!(
            "loading team: {NOT_INSTALLED_MESSAGE}"
        )));
        assert!(super::error_indicates_no_usable_model(Some(&wrapped)));

        let creds = RequiredEnvError {
            missing: vec!["OPENAI_API_KEY".to_string()],
            missing_model_credentials: true,
        };
        assert!(super::error_indicates_no_usable_model(Some(&creds)));

        // Missing tool secrets are not fixable by the model setup wizard.
        let tool = RequiredEnvError {
            missing: vec!["GITHUB_PERSONAL_ACCESS_TOKEN".to_string()],
            missing_model_credentials: false,
        };
        assert!(!super::error_indicates_no_usable_model(Some(&tool)));

        let boom = ruagent_core::Error::Other(anyhow::Error::msg("boom"));
        assert!(!super::error_indicates_no_usable_model(Some(&boom)));
        assert!(!super::error_indicates_no_usable_model(None));

        // Pull errors already carry their own exact remediation.
        let pull = PullFailedError {
            model: "ai/qwen3".to_string(),
            detail: String::new(),
            cause: None,
            corrupt_partial: String::new(),
        };
        assert!(!super::error_indicates_no_usable_model(Some(&pull)));
    }

    #[tokio::test]
    async fn error_indicates_no_usable_model_first_available_variant() {
        let mut cfg = LatestConfig::default();
        cfg.models.insert(
            "smart".to_string(),
            ModelConfig {
                first_available: Some(vec!["anthropic/claude-sonnet-5".to_string()]),
                ..Default::default()
            },
        );
        // Reachability is computed from agent references: a selector no
        // agent names is never resolved, so reference it like a real config.
        cfg.agents.0.push(AgentConfig {
            name: "root".to_string(),
            model: "smart".to_string(),
            ..Default::default()
        });

        let ctx = Context::background();
        let env: DynProvider = Arc::new(NoEnvProvider::new());
        let err = resolve_first_available_models(&ctx, &mut cfg, "", &env, &[])
            .await
            .unwrap_err();

        assert!(super::error_indicates_no_usable_model(Some(&err)));
    }

    #[test]
    fn setup_offer_disabled_by_env() {
        assert!(!super::setup_offer_disabled_by_env(|_| String::new()));
        for name in NO_SETUP_OFFER_ENV_VARS {
            let env = move |key: &str| {
                if key == name {
                    "1".to_string()
                } else {
                    String::new()
                }
            };
            assert!(super::setup_offer_disabled_by_env(env), "{name}");
        }
    }

    #[test]
    fn should_offer_setup() {
        let no_env = |_key: &str| String::new();
        let model_err = AutoModelFallbackError { cause: None };

        assert!(!super::should_offer_setup(None, false, no_env));
        assert!(
            !super::should_offer_setup(Some(&model_err), true, no_env),
            "exec mode never prompts"
        );
        assert!(!super::should_offer_setup(
            Some(&model_err),
            false,
            |_key: &str| "1".to_string()
        ));
        // The remaining conditions require a real terminal on stdin and
        // stdout. cargo test captures both through pipes, so the guard must
        // say no; only assert that while they are indeed not terminals.
        if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
            assert!(!super::should_offer_setup(Some(&model_err), false, no_env));
        }
    }

    #[test]
    fn setup_command_requires_terminal() {
        let mut stdin = std::io::empty();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut io = super::super::Io {
            stdin: &mut stdin,
            stdout: &mut stdout,
            stderr: &mut stderr,
        };
        let err = super::super::execute(["setup"], &mut io).unwrap_err();
        let msg = format!("{err}");
        assert_contains(&msg, "needs a terminal");
        assert_contains(&msg, SECRETS_DOCS_URL);
    }

    #[test]
    fn terminal_error_mentions_secret_sources() {
        let msg = needs_terminal_error().to_string();
        assert!(msg.starts_with("ruagent setup is interactive and needs a terminal\n"));
        assert!(msg.ends_with(&format!(
            "See {SECRETS_DOCS_URL} for every secret source"
        )));
    }
}