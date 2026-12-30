//! Port of docker-agent `pkg/userconfig` (module owned by ru-cli): user-level configuration stored in
//! `<config-dir>/config.yaml` (aliases, settings, gateway, sandbox allowlist).
//!
//! Fields typed by `pkg/config/latest` in Go (`default_model`, `providers`,
//! `settings.permissions`, `settings.hooks`, `markdown_transformers`) are kept
//! as raw YAML until ru-config's `latest` types land.

mod lock;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_yaml::Value;

use ruagent_config::latest::SafetyMode;
use ruagent_support::paths;

pub use lock::acquire_file_lock;

pub const CURRENT_VERSION: &str = "v1";
pub const DEFAULT_TAB_TITLE_MAX_LENGTH: i64 = 20;
pub const DEFAULT_SOUND_THRESHOLD: i64 = 10;
pub const DEFAULT_BACKGROUND_COMPACTION_THRESHOLD: i64 = 70;

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Alias with optional runtime settings. JSON and YAML tags match Go.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alias {
    pub path: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub yolo: bool,
    #[serde(default, skip_serializing_if = "SafetyMode::is_empty")]
    pub safety: SafetyMode,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_tool_results: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sandbox: bool,
}

impl Alias {
    pub fn has_options(&self) -> bool {
        self.yolo
            || !self.safety.is_empty()
            || !self.model.is_empty()
            || self.hide_tool_results
            || self.sandbox
    }

    /// Safety when set, otherwise autonomous for the legacy yolo flag.
    pub fn get_safety(&self) -> SafetyMode {
        if !self.safety.is_empty() {
            return self.safety.clone();
        }
        if self.yolo {
            return SafetyMode::new(SafetyMode::AUTONOMOUS);
        }
        SafetyMode::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExperimentalSettings {
    #[serde(default, skip_serializing_if = "is_false")]
    pub mcp_apps: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mcp_events: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mcp_skills: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mcp_tasks: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutSettings {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sidebar_position: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub section_spacing: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sidebar_info_mode: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub active_agents_only: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_session_path: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_usage: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_agents: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_tools: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub show_plans: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_todos: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Keybinding {
    pub action: String,
    #[serde(default)]
    pub keys: Vec<String>,
}

/// Global user settings. A missing `settings:` section behaves exactly like
/// `Settings::default()` (Go getters are nil-safe with the same defaults).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown_transformers: Option<Value>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_tool_results: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expand_thinking: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_work_log: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub visible_replies: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_diff_view: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticky_user_message: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_images: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_banner: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub top_margin: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_single_tab: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_scroll_edges: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub theme: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub theme_dark: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub theme_light: String,
    #[serde(default, rename = "YOLO", skip_serializing_if = "is_false")]
    pub yolo: bool,
    #[serde(default, skip_serializing_if = "SafetyMode::is_empty")]
    pub safety: SafetyMode,
    #[serde(default, skip_serializing_if = "is_false")]
    pub lean: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub lean_full_file_preview: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tab_title_max_length: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_tabs: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sound: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_awake: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sound_threshold: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_stable_prompts: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub background_compaction: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub background_compaction_threshold: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn_on_cache_miss: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keybindings: Vec<Keybinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<LayoutSettings>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub busy_send_mode: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub interrupt_confirmation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experimental: Option<ExperimentalSettings>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Settings {
    /// Go `GlobalHooks`: the user-level hooks, or `None` (with a warning)
    /// when they fail to decode or validate. The raw section is kept so a
    /// later save does not destroy it.
    pub fn global_hooks(&self) -> Option<ruagent_config::latest::HooksConfig> {
        let value = self.hooks.as_ref()?;
        let parsed = serde_yaml::from_value::<ruagent_config::latest::HooksConfig>(value.clone())
            .map_err(|e| e.to_string())
            .and_then(|h| h.validate().map(|()| h).map_err(|e| e.to_string()));
        match parsed {
            Ok(hooks) => Some(hooks),
            Err(error) => {
                tracing::warn!(path = %path().display(), %error, "Ignoring invalid global hooks from user config");
                None
            }
        }
    }

    pub fn get_layout(&self) -> LayoutSettings {
        self.layout.clone().unwrap_or_default()
    }
    pub fn get_tab_title_max_length(&self) -> i64 {
        if self.tab_title_max_length <= 0 {
            DEFAULT_TAB_TITLE_MAX_LENGTH
        } else {
            self.tab_title_max_length
        }
    }
    pub fn get_keep_awake(&self) -> bool {
        self.keep_awake
    }
    pub fn get_sound(&self) -> bool {
        self.sound
    }
    pub fn get_sound_threshold(&self) -> i64 {
        if self.sound_threshold <= 0 {
            DEFAULT_SOUND_THRESHOLD
        } else {
            self.sound_threshold
        }
    }
    pub fn get_expand_thinking(&self) -> bool {
        self.expand_thinking.unwrap_or(false)
    }
    pub fn get_visible_replies(&self) -> &str {
        match self.visible_replies.as_str() {
            v @ ("latest" | "5" | "all") => v,
            _ => "3",
        }
    }
    pub fn get_compact_work_log(&self) -> bool {
        self.compact_work_log.unwrap_or(false)
    }
    pub fn get_split_diff_view(&self) -> bool {
        self.split_diff_view.unwrap_or(true)
    }
    pub fn get_sticky_user_message(&self) -> bool {
        self.sticky_user_message.unwrap_or(true)
    }
    pub fn get_render_images(&self) -> bool {
        self.render_images.unwrap_or(true)
    }
    pub fn get_show_banner(&self) -> bool {
        self.show_banner.unwrap_or(true)
    }
    pub fn get_fade_scroll_edges(&self) -> bool {
        self.fade_scroll_edges.unwrap_or(true)
    }
    pub fn get_restore_tabs(&self) -> bool {
        self.restore_tabs.unwrap_or(false)
    }
    pub fn get_interrupt_confirmation(&self) -> &str {
        if self.interrupt_confirmation.is_empty() {
            "always"
        } else {
            &self.interrupt_confirmation
        }
    }
    pub fn snapshots_enabled(&self) -> bool {
        self.snapshot == Some(true)
    }
    pub fn cache_stable_prompts_enabled(&self) -> bool {
        self.cache_stable_prompts == Some(true)
    }
    pub fn cache_miss_warnings_enabled(&self) -> bool {
        self.warn_on_cache_miss == Some(true)
    }
    pub fn get_background_compaction_threshold(&self) -> i64 {
        if (1..=99).contains(&self.background_compaction_threshold) {
            self.background_compaction_threshold
        } else {
            DEFAULT_BACKGROUND_COMPACTION_THRESHOLD
        }
    }
    /// Safety when set, otherwise autonomous for the legacy `YOLO` flag.
    pub fn get_safety(&self) -> SafetyMode {
        if !self.safety.is_empty() {
            return self.safety.clone();
        }
        if self.yolo {
            return SafetyMode::new(SafetyMode::AUTONOMOUS);
        }
        SafetyMode::default()
    }
    fn experimental(&self) -> ExperimentalSettings {
        self.experimental.clone().unwrap_or_default()
    }
    pub fn mcp_apps_enabled(&self) -> bool {
        self.experimental().mcp_apps
    }
    pub fn mcp_events_enabled(&self) -> bool {
        self.experimental().mcp_events
    }
    pub fn mcp_skills_enabled(&self) -> bool {
        self.experimental().mcp_skills
    }
    pub fn mcp_tasks_enabled(&self) -> bool {
        self.experimental().mcp_tasks
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BoardProject {
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BoardColumn {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub emoji: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Board {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<BoardProject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<BoardColumn>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CredentialHelper {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// User-level configuration. Field order matches Go so saved files look alike.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub models_gateway: String,
    /// `provider/model` shorthand or a full model definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<Value>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub aliases: BTreeMap<String, Alias>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub providers: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Settings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<Board>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_helper: Option<CredentialHelper>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub sandbox_allowlist: Vec<String>,
    /// Unknown top-level keys survive a load/save round trip.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

pub fn path() -> PathBuf {
    paths::get_config_dir().join("config.yaml")
}

fn legacy_aliases_path() -> PathBuf {
    paths::get_config_dir().join("aliases.yaml")
}

pub fn load() -> Result<Config, String> {
    load_from(&path(), Some(&legacy_aliases_path()))
}

pub fn load_from(config_path: &Path, legacy_path: Option<&Path>) -> Result<Config, String> {
    let mut config = read_config(config_path)?;
    if config.aliases.is_empty() {
        if let Some(legacy) = legacy_path {
            if config.migrate_from_legacy(legacy) {
                config
                    .save_to(config_path)
                    .map_err(|e| format!("failed to save migrated config: {e}"))?;
            }
        }
    }
    Ok(config)
}

fn read_config(config_path: &Path) -> Result<Config, String> {
    let data = match std::fs::read_to_string(config_path) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("failed to read config file: {e}")),
    };
    // A file with only comments parses as null.
    let config: Config = match serde_yaml::from_str::<Option<Config>>(&data) {
        Ok(c) => c.unwrap_or_default(),
        Err(e) => return Err(format!("failed to parse config file: {e}")),
    };
    if !config.version.is_empty() && config.version != CURRENT_VERSION {
        tracing_warn(&format!(
            "User config file has an unexpected version; treating it as {CURRENT_VERSION} (path={}, version={})",
            config_path.display(),
            config.version
        ));
    }
    config
        .validate_safety()
        .map_err(|e| format!("invalid config file {}: {e}", config_path.display()))?;
    Ok(config)
}

// Logging is wired with the root --debug flag; until then warnings are dropped
// like Go's discard handler without --debug.
fn tracing_warn(_msg: &str) {}

impl Config {
    fn validate_safety(&self) -> Result<(), String> {
        if let Some(s) = &self.settings {
            s.safety
                .validate()
                .map_err(|e| format!("settings.safety: {e}"))?;
        }
        for (name, alias) in &self.aliases {
            alias
                .safety
                .validate()
                .map_err(|e| format!("aliases.{name}.safety: {e}"))?;
        }
        Ok(())
    }

    /// Migrates `aliases.yaml` (name → path map) and deletes it on success.
    fn migrate_from_legacy(&mut self, legacy_path: &Path) -> bool {
        let Ok(data) = std::fs::read_to_string(legacy_path) else {
            return false;
        };
        let Ok(Some(legacy)) = serde_yaml::from_str::<Option<BTreeMap<String, String>>>(&data)
        else {
            return false;
        };
        if legacy.is_empty() {
            return false;
        }
        for (name, p) in legacy {
            self.aliases.insert(
                name,
                Alias {
                    path: p,
                    ..Default::default()
                },
            );
        }
        let _ = std::fs::remove_file(legacy_path);
        true
    }

    /// Prefer [`update`] for load-mutate-save cycles; `save` alone does not
    /// guard against concurrent writers.
    pub fn save(&mut self) -> Result<(), String> {
        self.save_to(&path())
    }

    pub fn save_to(&mut self, p: &Path) -> Result<(), String> {
        if let Some(dir) = p.parent() {
            create_dir_private(dir)
                .map_err(|e| format!("failed to create config directory: {e}"))?;
        }
        self.version = CURRENT_VERSION.to_string();
        let data =
            serde_yaml::to_string(self).map_err(|e| format!("failed to marshal config: {e}"))?;
        // May contain a credential helper command: keep it private.
        atomic_write(p, data.as_bytes(), 0o600).map_err(|e| e.to_string())
    }

    pub fn get_alias(&self, name: &str) -> Option<&Alias> {
        self.aliases.get(name)
    }

    pub fn set_alias(&mut self, name: &str, alias: Alias) -> Result<(), String> {
        validate_alias_name(name)?;
        if alias.path.is_empty() {
            return Err("agent path cannot be empty".into());
        }
        alias
            .safety
            .validate()
            .map_err(|e| format!("safety: {e}"))?;
        self.aliases.insert(name.to_string(), alias);
        Ok(())
    }

    pub fn delete_alias(&mut self, name: &str) -> bool {
        self.aliases.remove(name).is_some()
    }

    /// Copy of the user-defined providers; None when empty (Go returns nil).
    pub fn get_providers(&self) -> Option<BTreeMap<String, Value>> {
        (!self.providers.is_empty()).then(|| self.providers.clone())
    }

    pub fn set_provider(&mut self, name: &str, provider: Value) -> Result<(), String> {
        if name.trim().is_empty() {
            return Err("provider name cannot be empty".into());
        }
        self.providers.insert(name.to_string(), provider);
        Ok(())
    }

    /// Settings with defaults applied (`restore_tabs` defaults to false).
    pub fn get_settings(&self) -> Settings {
        let mut s = self.settings.clone().unwrap_or_default();
        s.restore_tabs.get_or_insert(false);
        s
    }

    /// `provider/model` of `default_model`, from the shorthand or a mapping.
    pub fn default_model(&self) -> Option<(String, String)> {
        match self.default_model.as_ref()? {
            Value::String(s) => parse_model_shorthand(s),
            Value::Mapping(m) => {
                let get = |k: &str| {
                    m.get(Value::from(k))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                };
                Some((get("provider"), get("model")))
            }
            _ => None,
        }
    }

    /// Appends hosts (trimmed, deduplicated). All entries are validated first
    /// so a bad batch leaves the list untouched. Returns the newly added ones.
    pub fn add_sandbox_hosts<S: AsRef<str>>(&mut self, hosts: &[S]) -> Result<Vec<String>, String> {
        let mut cleaned = Vec::with_capacity(hosts.len());
        for h in hosts {
            let h = h.as_ref().trim();
            if h.is_empty() {
                continue;
            }
            if h.contains([',', ' ', '\t']) {
                return Err(format!(
                    "refusing to allowlist host {h:?}: contains comma or whitespace"
                ));
            }
            cleaned.push(h.to_string());
        }
        let mut added = Vec::new();
        for h in cleaned {
            if self.sandbox_allowlist.contains(&h) {
                continue;
            }
            self.sandbox_allowlist.push(h.clone());
            added.push(h);
        }
        Ok(added)
    }

    pub fn remove_sandbox_host(&mut self, host: &str) -> bool {
        let host = host.trim();
        if host.is_empty() {
            return false;
        }
        match self.sandbox_allowlist.iter().position(|h| h == host) {
            Some(i) => {
                self.sandbox_allowlist.remove(i);
                true
            }
            None => false,
        }
    }
}

/// Go `parseModelShorthand`: `provider/model` with both sides non-empty.
pub fn parse_model_shorthand(s: &str) -> Option<(String, String)> {
    let idx = s.find('/')?;
    (idx > 0 && idx < s.len() - 1).then(|| (s[..idx].to_string(), s[idx + 1..].to_string()))
}

pub fn validate_alias_name(name: &str) -> Result<(), String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    if name.is_empty() {
        return Err("alias name cannot be empty".into());
    }
    let re = RE.get_or_init(|| Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9_-]*$").expect("valid regex"));
    if !re.is_match(name) {
        return Err(format!(
            "invalid alias name {name:?}: must start with a letter or digit and contain only letters, digits, hyphens, and underscores"
        ));
    }
    Ok(())
}

/// Returns default settings when the config is missing or broken: a bad user
/// config must never take the caller down.
pub fn get() -> Settings {
    match load() {
        Ok(c) => c.get_settings(),
        Err(_) => Config::default().get_settings(),
    }
}

// Keeps in-process writers from consuming the file-lock timeout while queued.
static UPDATE_MU: Mutex<()> = Mutex::new(());

/// Applies `mutate` to the freshest on-disk config under an advisory file lock
/// and saves it. A mutate error aborts without touching the file.
pub fn update<F>(mutate: F) -> Result<(), String>
where
    F: FnOnce(&mut Config) -> Result<(), String>,
{
    update_with(mutate, acquire_file_lock)
}

pub fn update_with<F, L>(mutate: F, acquire_lock: L) -> Result<(), String>
where
    F: FnOnce(&mut Config) -> Result<(), String>,
    L: FnOnce(&Path) -> Result<lock::FileLock, String>,
{
    let _g = UPDATE_MU.lock().unwrap_or_else(|e| e.into_inner());
    let mut lock_path = path().into_os_string();
    lock_path.push(".lock");
    let _lock = acquire_lock(Path::new(&lock_path))?;
    let mut cfg = load()?;
    mutate(&mut cfg)?;
    cfg.save()
}

fn create_dir_private(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn atomic_write(p: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    ruagent_support::atomicfile::write(p, data, mode)
}

#[cfg(test)]
pub(crate) mod test_lock {
    //! Delegates to the crate-wide test lock (`crate::test_lock`) so
    //! userconfig tests serialize with environment tests that mutate the
    //! same process-global `paths` overrides. userconfig tests are plain
    //! `#[test]`s, so they use the blocking entry point.
    pub fn lock() -> tokio::sync::MutexGuard<'static, ()> {
        crate::test_lock::lock_blocking()
    }

    /// `None` while the crate-wide lock is held by another test.
    pub fn try_lock() -> Option<tokio::sync::MutexGuard<'static, ()>> {
        crate::test_lock::try_lock()
    }
}

#[cfg(test)]
mod tests;
