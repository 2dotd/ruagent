//! Port of `cmd/root/run.go`'s mutable flag state and safety resolution:
//! Go `runExecFlags` (the fields `runOrExec`, `applyUserSettings`,
//! `applyAliasOptions`, `buildSessionOpts` mutate), plus `aliasOptions`,
//! `effectiveNewSessionSafety`, `explicitCLISafety`, `userSafetyPolicy`,
//! `scopedSafetyDefault` and `explicitDefaultWorkingDir`.
//!
//! Deviation: Go tracks "was this flag passed" with pflag's
//! `cmd.Flags().Changed`; the Rust side gets it from [`super::Changed`]
//! (clap `ValueSource::Explicit`) at construction. Go's empty-string
//! `session.SafetyPolicy` maps to [`SafetyPolicy::Legacy`].

use ruagent_config::latest::SafetyMode;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::payload::CreateSessionRequest;
use ruagent_runtime::session::{SafetyPolicy, Session};
use ruagent_runtime::team::Team;

use super::run::RunExecFlags;
use super::Changed;
use crate::userconfig::{Alias, Config, Settings};

/// The mutable overlay Go `runExecFlags` accumulates while resolving user
/// settings and alias options. CLI values are seeded by [`RunFlags::from_cli`].
#[derive(Debug, Clone, Default)]
pub struct RunFlags {
    /// Go `autoApprove` (the `--yolo` flag value).
    pub auto_approve: bool,
    /// Go `safety` (the `--safety` flag value).
    pub safety: String,
    /// Go `safetyChanged`.
    pub safety_changed: bool,
    /// Go `yoloChanged`.
    pub yolo_changed: bool,
    /// Go `defaultSafety`: the alias/settings default, empty until one applies.
    pub default_safety: SafetyPolicy,
    /// Go `workingDirChanged` (captured in `runRunCommand` because
    /// `runOrExec` later overwrites the working dir for worktrees/resumes).
    /// Read only by `explicit_default_working_dir`, whose sole consumer is
    /// the TUI (not ported yet); the in-crate test drives it directly.
    #[allow(dead_code)] // used by in-crate tests; plain lib build sees none
    pub working_dir_changed: bool,
    pub hide_tool_results: bool,
    pub lean: bool,
    pub lean_changed: bool,
    pub tour: bool,
    /// Go `snapshotsEnabled`.
    pub snapshots_enabled: bool,
    /// Go `modelOverrides`: CLI `--model` values plus an alias's model.
    pub model_overrides: Vec<String>,
}

impl RunFlags {
    /// Go `runRunCommand`'s flag capture: the parsed values plus the
    /// explicit-change set. `working_dir` is the resolved (absolute or
    /// empty) `--working-dir`, checked before worktree/resume overwrite it.
    pub fn from_cli(f: &RunExecFlags, changed: &Changed, working_dir: &str) -> Self {
        Self {
            auto_approve: f.yolo,
            safety: f.safety.clone(),
            safety_changed: changed.get("safety"),
            yolo_changed: changed.get("yolo"),
            default_safety: SafetyPolicy::Legacy,
            working_dir_changed: changed.get("working_dir") && !working_dir.is_empty(),
            hide_tool_results: f.hide_tool_results,
            lean: f.lean,
            lean_changed: changed.get("lean"),
            tour: f.tour,
            snapshots_enabled: false,
            model_overrides: f.model.clone(),
        }
    }

    /// Go `applyUserSettings`: user settings are defaults; an explicitly
    /// passed flag wins.
    pub fn apply_user_settings(&mut self, s: &Settings) {
        if s.hide_tool_results && !self.hide_tool_results {
            self.hide_tool_results = true;
        }
        if s.yolo && !self.yolo_changed && !self.auto_approve {
            self.auto_approve = true;
        }
        let scoped = self.scoped_safety_default(&s.safety, s.yolo);
        if !scoped.is_legacy() {
            self.default_safety = scoped;
        }
        // The tour needs the full TUI's overlay support, so a lean default
        // from user config is not applied when the tour was requested.
        if s.lean && !self.lean_changed && !self.lean && !self.tour {
            self.lean = true;
        }
        if s.snapshots_enabled() {
            self.snapshots_enabled = true;
        }
    }

    /// Go `applyAliasOptions`: like user settings these are defaults, but
    /// they are applied after them so an alias's own choices (including its
    /// safety default) take priority over the global settings.
    pub fn apply_alias_options(&mut self, alias: &Alias) {
        if alias.yolo && !self.yolo_changed && !self.auto_approve {
            self.auto_approve = true;
        }
        let scoped = self.scoped_safety_default(&alias.safety, alias.yolo);
        if !scoped.is_legacy() {
            self.default_safety = scoped;
        }
        if !alias.model.is_empty() && self.model_overrides.is_empty() {
            self.model_overrides.push(alias.model.clone());
        }
        if alias.hide_tool_results && !self.hide_tool_results {
            self.hide_tool_results = true;
        }
        // alias.sandbox is consumed earlier in runRunCommand before
        // dispatch; reaching here means the sandbox decision resolved to
        // false, so flipping it would be a no-op.
    }

    /// Go `scopedSafetyDefault`: one scope's (user settings or alias)
    /// safety default — the typed safety field wins over the legacy yolo
    /// boolean at the same scope, and the legacy boolean is ignored entirely
    /// once --yolo was explicitly passed. [`SafetyPolicy::Legacy`] (Go `""`)
    /// means "no mode chosen".
    pub fn scoped_safety_default(&self, safety: &SafetyMode, legacy_yolo: bool) -> SafetyPolicy {
        if !safety.is_empty() {
            // Go casts the raw string; upstream validation guarantees one of
            // the four canonical modes, where parse is the identity.
            return SafetyPolicy::parse(safety.as_str());
        }
        if legacy_yolo && !self.yolo_changed {
            return SafetyPolicy::Autonomous;
        }
        SafetyPolicy::Legacy
    }

    /// Go `explicitCLISafety`: the safety mode explicitly requested on the
    /// command line, or [`SafetyPolicy::Legacy`] when neither --safety nor
    /// --yolo was passed. --safety wins over --yolo; an explicit --yolo=false
    /// expresses no mode.
    pub fn explicit_cli_safety(&self) -> SafetyPolicy {
        if self.safety_changed && !self.safety.is_empty() {
            return SafetyPolicy::parse(&self.safety);
        }
        if self.yolo_changed && self.auto_approve {
            return SafetyPolicy::Autonomous;
        }
        SafetyPolicy::Legacy
    }

    /// Go `userSafetyPolicy`: the user-owned safety mode for this run —
    /// explicit CLI flags first, then the alias/settings default. Legacy
    /// means the user expressed no preference and author-declared YAML
    /// defaults may apply to fresh sessions.
    pub fn user_safety_policy(&self) -> SafetyPolicy {
        let explicit = self.explicit_cli_safety();
        if !explicit.is_legacy() {
            return explicit;
        }
        self.default_safety
    }

    /// Go `explicitDefaultWorkingDir`: the working directory generic
    /// new-session actions should default to instead of opening the picker,
    /// or "" when --working-dir was not explicitly supplied. It mirrors the
    /// TUI's resolution of the initial tab's directory (session working dir,
    /// then process CWD) so new tabs open exactly where the initial session
    /// did — the worktree or resume directory, not the raw flag value.
    /// Go's only consumer is the TUI (`tui.WithDefaultWorkingDir`); until
    /// the TUI is ported, the in-crate test drives it directly.
    #[allow(dead_code)] // used by in-crate tests; plain lib build sees none
    pub fn explicit_default_working_dir(&self, sess: &Session) -> String {
        if !self.working_dir_changed {
            return String::new();
        }
        if !sess.working_dir.is_empty() {
            return sess.working_dir.clone();
        }
        std::env::current_dir()
            .map(|wd| wd.display().to_string())
            .unwrap_or_default()
    }
}

/// Go `aliasOptions` (run.go:780): mirrors sources.ResolveAlias against an
/// already-loaded config — the empty reference maps to the "default" alias,
/// and an alias without options is not returned. Deviation: Go returns a
/// pointer into the config; this clones (callers only read it).
pub fn alias_options(cfg: &Config, agent_file: &str) -> Option<Alias> {
    let name = if agent_file.is_empty() {
        "default"
    } else {
        agent_file
    };
    let alias = cfg.get_alias(name)?;
    alias.has_options().then(|| alias.clone())
}

/// Go `effectiveNewSessionSafety` (run.go:1358): the safety mode a FRESH
/// session starts with. The user-owned request value (explicit CLI flags,
/// alias options, user settings — already resolved in that order) always
/// wins; only when the user expressed no preference do the author-declared
/// YAML defaults apply: the selected agent's safety first, then the
/// config-wide runtime.safety. Author configs can therefore never override
/// a user choice. Resumed sessions never go through this resolution.
pub fn effective_new_session_safety(
    req: &CreateSessionRequest,
    agt: Option<&Agent>,
    team: Option<&Team>,
) -> SafetyPolicy {
    if !req.safety_policy.is_legacy() {
        return req.safety_policy;
    }
    if req.tools_approved {
        // Legacy user-owned yolo without a resolved policy: the tools_approved
        // flag already pins autonomous; author defaults must not downgrade it.
        return SafetyPolicy::Legacy;
    }
    if let Some(agt) = agt {
        let s = agt.safety();
        if !s.is_empty() {
            return SafetyPolicy::parse(s.as_str());
        }
    }
    if let Some(team) = team {
        let s = team.runtime_safety();
        if !s.is_empty() {
            return SafetyPolicy::parse(s.as_str());
        }
    }
    SafetyPolicy::Legacy
}