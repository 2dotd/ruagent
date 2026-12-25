//! Port of `pkg/tui/styles/theme.go`: theme model, YAML loading, the
//! built-in/user/registered theme registry and `ApplyTheme`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::colorutil::{color_to_rgb, raised_editor_color, rgb_to_hex};

/// Theme loading errors; messages mirror the Go `fmt.Errorf` texts.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ThemeError(pub String);

fn err(msg: impl Into<String>) -> ThemeError {
    ThemeError(msg.into())
}

/// The reference for the built-in default theme.
pub const DEFAULT_THEME_REF: &str = "default";
/// Distinguishes user themes from built-ins with the same base name.
pub const USER_THEME_PREFIX: &str = "user:";

/// A complete color theme for the TUI. All fields are optional in YAML;
/// unset fields use the built-in defaults.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    #[serde(skip_serializing_if = "is_zero")]
    pub version: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Set by the loader, never read from YAML.
    #[serde(skip)]
    pub r#ref: String,
    pub colors: ThemeColors,
    pub chroma: ChromaColors,
    pub markdown: MarkdownTheme,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// Every color definition for the TUI (hex like "#7AA2F7" or ANSI numbers).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeColors {
    pub text_bright: String,
    pub text_primary: String,
    pub text_secondary: String,
    pub text_muted: String,
    pub text_faint: String,
    pub accent: String,
    pub accent_muted: String,
    pub background: String,
    pub background_alt: String,
    pub border_secondary: String,
    pub success: String,
    pub error: String,
    pub warning: String,
    pub info: String,
    pub highlight: String,
    pub brand: String,
    pub brand_bg: String,
    pub error_strong: String,
    pub error_dark: String,
    pub spinner_dim: String,
    pub spinner_bright: String,
    pub spinner_brightest: String,
    pub diff_add_bg: String,
    pub diff_remove_bg: String,
    pub line_number: String,
    pub separator: String,
    pub selected: String,
    pub selected_fg: String,
    pub suggestion_ghost: String,
    pub editor_bg: String,
    pub tab_bg: String,
    pub tab_active_bg: String,
    pub tab_active_fg: String,
    pub tab_inactive_fg: String,
    pub tab_border: String,
    pub placeholder: String,
    pub badge_accent: String,
    pub badge_info: String,
    pub badge_success: String,
    /// Hue values (0-360) for agent color generation.
    pub agent_hues: Vec<f64>,
}

/// Syntax highlighting colors for code blocks.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChromaColors {
    pub error_fg: String,
    pub error_bg: String,
    pub success: String,
    pub comment: String,
    pub comment_preproc: String,
    pub keyword: String,
    pub keyword_reserved: String,
    pub keyword_namespace: String,
    pub keyword_type: String,
    pub operator: String,
    pub punctuation: String,
    pub name_builtin: String,
    pub name_tag: String,
    pub name_attribute: String,
    pub name_decorator: String,
    pub literal_number: String,
    pub literal_string: String,
    pub literal_string_escape: String,
    pub generic_deleted: String,
    pub generic_subheading: String,
    pub background: String,
}

/// Markdown-specific color overrides.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownTheme {
    pub heading: String,
    pub link: String,
    pub strong: String,
    pub code: String,
    pub code_bg: String,
    pub blockquote: String,
    pub list: String,
    pub hr: String,
}

/// The bundled `themes/*.yaml` (Go `//go:embed themes/*.yaml`).
pub(crate) const BUILTIN_THEMES: &[(&str, &str)] = &[
    ("calm-roots.yaml", include_str!("themes/calm-roots.yaml")),
    ("catppuccin-latte.yaml", include_str!("themes/catppuccin-latte.yaml")),
    ("catppuccin-mocha.yaml", include_str!("themes/catppuccin-mocha.yaml")),
    ("default-light.yaml", include_str!("themes/default-light.yaml")),
    ("default.yaml", include_str!("themes/default.yaml")),
    ("dracula.yaml", include_str!("themes/dracula.yaml")),
    ("gruvbox-dark.yaml", include_str!("themes/gruvbox-dark.yaml")),
    ("gruvbox-light.yaml", include_str!("themes/gruvbox-light.yaml")),
    ("neon-pink.yaml", include_str!("themes/neon-pink.yaml")),
    ("nord.yaml", include_str!("themes/nord.yaml")),
    ("one-dark.yaml", include_str!("themes/one-dark.yaml")),
    ("solarized-dark.yaml", include_str!("themes/solarized-dark.yaml")),
    ("tokyo-night.yaml", include_str!("themes/tokyo-night.yaml")),
];

/// A read-only file tree holding `themes/<ref>.yaml` files (Go `fs.FS`).
pub trait ThemeFs: Send + Sync {
    /// Lists `(name, is_dir)` entries of `dir`, sorted by name like `fs.ReadDir`.
    fn read_dir(&self, dir: &str) -> std::io::Result<Vec<(String, bool)>>;
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>>;
}

/// In-memory [`ThemeFs`] (Go `fstest.MapFS`).
#[derive(Debug, Clone, Default)]
pub struct MapFs(pub BTreeMap<String, Vec<u8>>);

impl MapFs {
    pub fn new<I, K, V>(files: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<Vec<u8>>,
    {
        Self(files.into_iter().map(|(k, v)| (k.into(), v.into())).collect())
    }
}

impl ThemeFs for MapFs {
    fn read_dir(&self, dir: &str) -> std::io::Result<Vec<(String, bool)>> {
        let prefix = format!("{dir}/");
        let mut entries: BTreeMap<String, bool> = BTreeMap::new();
        for path in self.0.keys() {
            if let Some(rest) = path.strip_prefix(&prefix) {
                match rest.split_once('/') {
                    Some((d, _)) => entries.insert(d.to_string(), true),
                    None => entries.insert(rest.to_string(), false),
                };
            }
        }
        if entries.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("open {dir}: file does not exist"),
            ));
        }
        Ok(entries.into_iter().collect())
    }

    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.get(path).cloned().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("open {path}: file does not exist"),
            )
        })
    }
}

/// [`ThemeFs`] rooted at a directory on disk (Go `os.DirFS`).
#[derive(Debug, Clone)]
pub struct DirFs(pub PathBuf);

impl ThemeFs for DirFs {
    fn read_dir(&self, dir: &str) -> std::io::Result<Vec<(String, bool)>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(self.0.join(dir))? {
            let entry = entry?;
            out.push((
                entry.file_name().to_string_lossy().into_owned(),
                entry.file_type()?.is_dir(),
            ));
        }
        out.sort();
        Ok(out)
    }

    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.0.join(path))
    }
}

struct BuiltinFs;

impl ThemeFs for BuiltinFs {
    fn read_dir(&self, dir: &str) -> std::io::Result<Vec<(String, bool)>> {
        if dir != "themes" {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        Ok(BUILTIN_THEMES.iter().map(|(n, _)| (n.to_string(), false)).collect())
    }

    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        path.strip_prefix("themes/")
            .and_then(|name| BUILTIN_THEMES.iter().find(|(n, _)| *n == name))
            .map(|(_, data)| data.as_bytes().to_vec())
            .ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
}

fn theme_refs(entries: &[(String, bool)]) -> Vec<String> {
    entries
        .iter()
        .filter(|(_, is_dir)| !is_dir)
        .filter_map(|(name, _)| {
            name.strip_suffix(".yaml")
                .or_else(|| name.strip_suffix(".yml"))
                .map(str::to_string)
        })
        .collect()
}

fn read_theme_refs_from_fs(fsys: &dyn ThemeFs) -> std::io::Result<Vec<String>> {
    Ok(theme_refs(&fsys.read_dir("themes")?))
}

fn read_theme_data(fsys: &dyn ThemeFs, r: &str) -> Option<Vec<u8>> {
    fsys.read_file(&format!("themes/{r}.yaml"))
        .or_else(|_| fsys.read_file(&format!("themes/{r}.yml")))
        .ok()
}

fn parse_yaml(data: &[u8]) -> Result<Theme, String> {
    if data.iter().all(u8::is_ascii_whitespace) {
        return Ok(Theme::default());
    }
    serde_yaml::from_slice(data).map_err(|e| e.to_string())
}

#[derive(Clone)]
struct CacheEntry {
    theme: Arc<Theme>,
    mod_time: Option<SystemTime>,
    path: Option<PathBuf>,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, CacheEntry>,
    /// Bumped on every invalidation so in-flight loads do not repopulate
    /// stale data after a registration.
    generation: u64,
}

/// Theme sources registered by embedders plus the caches derived from them
/// (Go `themeRegistry`). Tests build isolated instances with
/// [`ThemeRegistry::new`].
#[derive(Default)]
pub struct ThemeRegistry {
    cache: RwLock<Cache>,
    builtin_refs: Mutex<Option<Vec<String>>>,
    extra: RwLock<Vec<Arc<dyn ThemeFs>>>,
    /// Overrides [`themes_dir`] (tests).
    themes_dir: Option<PathBuf>,
}

impl ThemeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry whose user themes live in `dir` instead of [`themes_dir`].
    pub fn with_themes_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            themes_dir: Some(dir.into()),
            ..Self::default()
        }
    }

    fn user_dir(&self) -> PathBuf {
        self.themes_dir.clone().unwrap_or_else(themes_dir)
    }

    /// Adds a source of built-in themes (`themes/<ref>.yaml`). Registered
    /// sources win over bundled themes, later registrations win over earlier
    /// ones, and overrides still merge onto the bundled default.
    pub fn register_builtin_themes(&self, fsys: Option<Arc<dyn ThemeFs>>) -> Result<(), ThemeError> {
        let Some(fsys) = fsys else {
            return Err(err("register built-in themes: nil fs"));
        };
        if let Err(e) = fsys.read_dir("themes") {
            return Err(err(format!("register built-in themes: {e}")));
        }
        self.extra.write().unwrap().push(fsys);
        *self.builtin_refs.lock().unwrap() = None;
        self.invalidate_theme_cache("");
        Ok(())
    }

    fn registered(&self) -> Vec<Arc<dyn ThemeFs>> {
        self.extra.read().unwrap().clone()
    }

    fn read_registered_theme_data(&self, r: &str) -> Option<Vec<u8>> {
        self.registered()
            .iter()
            .rev()
            .find_map(|fsys| read_theme_data(fsys.as_ref(), r))
    }

    /// Clears the cache entry for `r`, or everything when `r` is empty.
    pub fn invalidate_theme_cache(&self, r: &str) {
        let mut cache = self.cache.write().unwrap();
        cache.generation += 1;
        if r.is_empty() {
            cache.entries.clear();
        } else {
            cache.entries.remove(r);
        }
    }

    /// Available theme refs: "default" first, then built-ins, then user
    /// themes (prefixed with "user:" when they shadow a built-in or "auto").
    pub fn list_theme_refs(&self) -> Result<Vec<String>, ThemeError> {
        let mut builtin_set = std::collections::HashSet::new();
        let mut refs = vec![DEFAULT_THEME_REF.to_string()];
        builtin_set.insert(DEFAULT_THEME_REF.to_string());
        builtin_set.insert(super::auto_theme::AUTO_THEME_REF.to_string());

        let builtin = self
            .list_builtin_theme_refs()
            .map_err(|e| err(format!("listing built-in themes: {e}")))?;
        for r in builtin {
            if builtin_set.insert(r.clone()) {
                refs.push(r);
            }
        }
        let user = list_theme_refs_from(&self.user_dir())
            .map_err(|e| err(format!("listing user themes: {e}")))?;
        for r in user {
            if builtin_set.contains(&r) {
                refs.push(format!("{USER_THEME_PREFIX}{r}"));
            } else {
                refs.push(r);
            }
        }
        Ok(refs)
    }

    pub(crate) fn list_builtin_theme_refs(&self) -> Result<Vec<String>, ThemeError> {
        let mut guard = self.builtin_refs.lock().unwrap();
        if let Some(refs) = guard.as_ref() {
            return Ok(refs.clone());
        }
        let mut refs = read_theme_refs_from_fs(&BuiltinFs)
            .map_err(|e| err(format!("reading embedded themes directory: {e}")))?;
        let mut seen: std::collections::HashSet<String> = refs.iter().cloned().collect();
        for fsys in self.registered() {
            let extra = read_theme_refs_from_fs(fsys.as_ref())
                .map_err(|e| err(format!("reading registered themes: {e}")))?;
            for r in extra {
                if r == DEFAULT_THEME_REF || seen.contains(&r) {
                    continue;
                }
                seen.insert(r.clone());
                refs.push(r);
            }
        }
        *guard = Some(refs.clone());
        Ok(refs)
    }

    /// True for "default", bundled and registered refs; never for "user:" refs.
    pub fn is_builtin_theme(&self, r: &str) -> bool {
        if r.starts_with(USER_THEME_PREFIX) {
            return false;
        }
        if r == DEFAULT_THEME_REF {
            return true;
        }
        self.list_builtin_theme_refs()
            .map(|refs| refs.iter().any(|x| x == r))
            .unwrap_or(false)
    }

    /// Loads a theme by reference with mtime-aware caching.
    pub fn load_theme(&self, r: &str) -> Result<Arc<Theme>, ThemeError> {
        if r.is_empty() {
            return Err(err(format!(
                "cannot load theme with empty ref; use {DEFAULT_THEME_REF:?} instead"
            )));
        }
        let force_user = r.starts_with(USER_THEME_PREFIX);
        let base_ref = r.strip_prefix(USER_THEME_PREFIX).unwrap_or(r);
        validate_theme_ref(base_ref)?;

        loop {
            let generation = self.cache.read().unwrap().generation;
            let is_builtin = !force_user && self.is_builtin_theme(base_ref);
            let (user_path, user_mod) = if is_builtin {
                (None, None)
            } else {
                user_theme_file_info(&self.user_dir(), base_ref)
            };

            if let Some(cached) = self.cache.read().unwrap().entries.get(r).cloned() {
                if is_builtin || (cached.path == user_path && cached.mod_time == user_mod) {
                    return Ok(cached.theme);
                }
            }

            let entry = if is_builtin {
                CacheEntry {
                    theme: Arc::new(self.load_builtin_theme(base_ref)?),
                    mod_time: None,
                    path: None,
                }
            } else if user_path.is_some() {
                CacheEntry {
                    theme: Arc::new(load_theme_from(base_ref, &self.user_dir())?),
                    mod_time: user_mod,
                    path: user_path,
                }
            } else {
                return Err(err(format!("theme {r:?} not found")));
            };

            let mut cache = self.cache.write().unwrap();
            if cache.generation != generation {
                continue;
            }
            cache.entries.insert(r.to_string(), entry.clone());
            return Ok(entry.theme);
        }
    }

    pub(crate) fn load_builtin_theme(&self, r: &str) -> Result<Theme, ThemeError> {
        let base = default_theme();
        let data = self
            .read_registered_theme_data(r)
            .or_else(|| read_theme_data(&BuiltinFs, r))
            .ok_or_else(|| err(format!("built-in theme {r:?} not found")))?;
        let over = parse_yaml(&data).map_err(|e| err(format!("parsing built-in theme {r:?}: {e}")))?;
        let mut merged = merge_theme(&base, &over);
        merged.r#ref = r.to_string();
        if merged.name.is_empty() {
            merged.name = r.to_string();
        }
        Ok(merged)
    }
}

static DEFAULT_REGISTRY: RwLock<Option<Arc<ThemeRegistry>>> = RwLock::new(None);

/// The process-wide registry backing the package-level API.
pub fn default_registry() -> Arc<ThemeRegistry> {
    if let Some(r) = DEFAULT_REGISTRY.read().unwrap().as_ref() {
        return r.clone();
    }
    let mut guard = DEFAULT_REGISTRY.write().unwrap();
    guard.get_or_insert_with(|| Arc::new(ThemeRegistry::new())).clone()
}

/// Replaces the process-wide registry, returning the previous one (tests).
pub fn swap_default_registry(r: Arc<ThemeRegistry>) -> Arc<ThemeRegistry> {
    let previous = default_registry();
    *DEFAULT_REGISTRY.write().unwrap() = Some(r);
    previous
}

pub fn register_builtin_themes(fsys: Option<Arc<dyn ThemeFs>>) -> Result<(), ThemeError> {
    default_registry().register_builtin_themes(fsys)
}

pub fn invalidate_theme_cache(r: &str) {
    default_registry().invalidate_theme_cache(r)
}

pub fn list_theme_refs() -> Result<Vec<String>, ThemeError> {
    default_registry().list_theme_refs()
}

pub fn list_builtin_theme_refs() -> Result<Vec<String>, ThemeError> {
    default_registry().list_builtin_theme_refs()
}

pub fn load_theme(r: &str) -> Result<Arc<Theme>, ThemeError> {
    default_registry().load_theme(r)
}

pub fn load_builtin_theme(r: &str) -> Result<Theme, ThemeError> {
    default_registry().load_builtin_theme(r)
}

pub fn is_builtin_theme(r: &str) -> bool {
    default_registry().is_builtin_theme(r)
}

/// Directory holding user themes (`<data dir>/themes`).
pub fn themes_dir() -> PathBuf {
    ruagent_support::paths::get_data_dir().join("themes")
}

/// The built-in default theme parsed from the embedded `default.yaml`.
/// Each call returns a fresh copy of the cached value.
pub fn default_theme() -> Theme {
    static CACHED: std::sync::OnceLock<Theme> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            let data = BuiltinFs
                .read_file("themes/default.yaml")
                .expect("embedded default.yaml");
            let mut theme = parse_yaml(&data).expect("failed to parse embedded default.yaml");
            theme.r#ref = DEFAULT_THEME_REF.to_string();
            if theme.colors.editor_bg.is_empty() {
                let (r, g, b) = color_to_rgb(raised_editor_color(&theme.colors));
                theme.colors.editor_bg = rgb_to_hex(r, g, b);
            }
            theme
        })
        .clone()
}

/// Lists theme refs in `dir` without adding defaults; a missing dir is empty.
pub fn list_theme_refs_from(dir: &Path) -> Result<Vec<String>, ThemeError> {
    match DirFs(dir.to_path_buf()).read_dir("") {
        Ok(entries) => Ok(theme_refs(&entries)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(err(format!("reading themes directory: {e}"))),
    }
}

fn user_theme_file_info(dir: &Path, r: &str) -> (Option<PathBuf>, Option<SystemTime>) {
    for ext in ["yaml", "yml"] {
        let p = dir.join(format!("{r}.{ext}"));
        if let Ok(meta) = std::fs::metadata(&p) {
            return (Some(p), meta.modified().ok());
        }
    }
    (None, None)
}

/// Rejects refs containing path separators or traversal.
pub fn validate_theme_ref(r: &str) -> Result<(), ThemeError> {
    if r.is_empty() || r == DEFAULT_THEME_REF {
        return Ok(());
    }
    if r.contains('/') || r.contains('\\') || r.contains("..") {
        return Err(err(format!(
            "invalid theme ref {r:?}: must not contain path separators or traversal"
        )));
    }
    Ok(())
}

/// Loads `<dir>/<ref>.yaml` (or `.yml`) merged onto the default theme.
pub fn load_theme_from(r: &str, dir: &Path) -> Result<Theme, ThemeError> {
    let base = default_theme();
    let data = match std::fs::read(dir.join(format!("{r}.yaml"))) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::read(dir.join(format!("{r}.yml"))),
        other => other,
    };
    let data = match data {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(err(format!("theme {r:?} not found in {}", dir.display())))
        }
        Err(e) => return Err(err(format!("reading theme file: {e}"))),
    };
    let over = parse_yaml(&data).map_err(|e| err(format!("parsing theme {r:?}: {e}")))?;
    let mut merged = merge_theme(&base, &over);
    merged.r#ref = r.to_string();
    if merged.name.is_empty() {
        merged.name = r.to_string();
    }
    Ok(merged)
}

/// Merges `over` onto `base`; only non-empty override fields win.
pub fn merge_theme(base: &Theme, over: &Theme) -> Theme {
    let mut result = base.clone();
    if over.version != 0 {
        result.version = over.version;
    }
    if !over.name.is_empty() {
        result.name = over.name.clone();
    }
    result.colors = merge_colors(&base.colors, &over.colors);
    result.chroma = merge_chroma_colors(&base.chroma, &over.chroma);
    result.markdown = merge_markdown_theme(&base.markdown, &over.markdown);
    result
}

macro_rules! merge_fields {
    ($result:ident, $over:ident, $($f:ident),* $(,)?) => {
        $(if !$over.$f.is_empty() { $result.$f = $over.$f.clone(); })*
    };
}

pub fn merge_colors(base: &ThemeColors, over: &ThemeColors) -> ThemeColors {
    let mut result = base.clone();
    merge_fields!(
        result, over, text_bright, text_primary, text_secondary, text_muted, text_faint, accent,
        accent_muted, background, background_alt, border_secondary, success, error, warning, info,
        highlight, brand, brand_bg, error_strong, error_dark, spinner_dim, spinner_bright,
        spinner_brightest, diff_add_bg, diff_remove_bg, line_number, separator, selected,
        selected_fg, suggestion_ghost,
    );
    if !over.editor_bg.is_empty() {
        result.editor_bg = over.editor_bg.clone();
    } else if !over.background.is_empty() {
        let (r, g, b) = color_to_rgb(raised_editor_color(over));
        result.editor_bg = rgb_to_hex(r, g, b);
    } else if !over.tab_bg.is_empty() {
        result.editor_bg = over.tab_bg.clone();
    }
    merge_fields!(
        result, over, tab_bg, tab_active_bg, tab_active_fg, tab_inactive_fg, tab_border,
        placeholder, badge_accent, badge_info, badge_success, agent_hues,
    );
    result
}

pub fn merge_chroma_colors(base: &ChromaColors, over: &ChromaColors) -> ChromaColors {
    let mut result = base.clone();
    merge_fields!(
        result, over, error_fg, error_bg, success, comment, comment_preproc, keyword,
        keyword_reserved, keyword_namespace, keyword_type, operator, punctuation, name_builtin,
        name_tag, name_attribute, name_decorator, literal_number, literal_string,
        literal_string_escape, generic_deleted, generic_subheading, background,
    );
    result
}

pub fn merge_markdown_theme(base: &MarkdownTheme, over: &MarkdownTheme) -> MarkdownTheme {
    let mut result = base.clone();
    merge_fields!(result, over, heading, link, strong, code, code_bg, blockquote, list, hr);
    result
}

/// Raw YAML of a bundled theme (tests check what is explicitly defined).
#[cfg(test)]
pub(crate) fn builtin_theme_raw(r: &str) -> Option<Theme> {
    read_theme_data(&BuiltinFs, r).and_then(|d| parse_yaml(&d).ok())
}
