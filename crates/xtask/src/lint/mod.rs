//! Port of docker-agent `lint/` (rubocop-go cops) for the Rust tree.
//!
//! Only the repo-structure and data-safety cops carry over; the
//! Go-concurrency and Go-idiom cops are dropped (see `docs/port/xtask.md`
//! for the triage ledger). Cops run on `syn` ASTs with `#[cfg(test)]` /
//! `#[test]` items stripped, mirroring Go's `p.IsTestFile()` skips.
//!
//! A line can opt out with `lint:allow(Lint/Name)` on the offending line or
//! the line above it (Go: `//rubocop:disable Lint/Name`).

pub mod atomic_state_write;
pub mod config_versions_registered;
pub mod environment_variable_prefix;
pub mod hook_builtins;
pub mod hook_config_sync;
pub mod http_client_transport;
pub mod otel_tracer_name;
pub mod session_state_accessors;
pub mod silent_limited_read;
pub mod state_path_via_paths_package;
pub mod tool_arguments_via_aijson;
pub mod toolset_schema_registry_sync;
pub mod tui;
pub mod tui_animation_duration;

use std::fmt;
use std::path::{Path, PathBuf};

use syn::visit_mut::VisitMut;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offense {
    pub cop: &'static str,
    pub severity: Severity,
    pub path: String,
    pub line: usize,
    pub message: String,
}

impl fmt::Display for Offense {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Warning => "W",
            Severity::Error => "E",
        };
        write!(
            f,
            "{}:{}: {sev}: {}: {}",
            self.path, self.line, self.cop, self.message
        )
    }
}

/// Go `cop.Pass`: one parsed file plus the repo root for cross-file cops.
pub struct Pass<'a> {
    /// Repo-relative, `/`-separated.
    pub path: &'a str,
    pub src: &'a str,
    /// The file with test-only items removed.
    pub file: &'a syn::File,
    pub root: &'a Path,
    cop: &'static str,
    severity: Severity,
    offenses: Vec<Offense>,
}

impl Pass<'_> {
    pub fn report(&mut self, line: usize, message: impl Into<String>) {
        if self.allowed(line) {
            return;
        }
        self.offenses.push(Offense {
            cop: self.cop,
            severity: self.severity,
            path: self.path.to_string(),
            line,
            message: message.into(),
        });
    }

    fn allowed(&self, line: usize) -> bool {
        let marker = format!("lint:allow({})", self.cop);
        let lines: Vec<&str> = self.src.lines().collect();
        [line, line.saturating_sub(1)]
            .iter()
            .filter(|&&l| l >= 1)
            .any(|&l| lines.get(l - 1).is_some_and(|s| s.contains(&marker)))
    }
}

/// Go `cop.Cop`.
pub trait Cop: Sync {
    fn name(&self) -> &'static str;
    fn severity(&self) -> Severity {
        Severity::Error
    }
    /// Go `Scope`; default: every non-test file.
    fn scope(&self, _path: &str) -> bool {
        true
    }
    fn run(&self, p: &mut Pass<'_>);
}

/// Go `cop.UnderDir`.
pub fn under_dir(path: &str, dir: &str) -> bool {
    path == dir || path.starts_with(&format!("{}/", dir.trim_end_matches('/')))
}

/// Go `p.IsTestFile()` for Rust layouts: integration tests, benches and the
/// `*_test(s).rs` / `tests.rs` sibling-module convention used in this repo.
pub fn is_test_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.split('/')
        .any(|c| c == "tests" || c == "benches" || c == "testdata")
        || name.ends_with("_test.rs")
        || name.ends_with("_tests.rs")
        || name == "tests.rs"
        || name == "testutil.rs"
        || name == "test_util.rs"
}

/// Strips `#[cfg(test)]` and `#[test]`-attributed items.
struct StripTests;

fn is_test_attr(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        let p = a.path();
        if p.is_ident("test") {
            return true;
        }
        if p.is_ident("cfg") {
            let toks = a
                .meta
                .require_list()
                .map(|l| l.tokens.to_string())
                .unwrap_or_default();
            return toks == "test" || toks.starts_with("test ,") || toks.contains("any (test");
        }
        p.segments.last().is_some_and(|s| s.ident == "test") && p.segments.len() == 2
    })
}

fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    use syn::Item::*;
    match item {
        Const(i) => &i.attrs,
        Enum(i) => &i.attrs,
        ExternCrate(i) => &i.attrs,
        Fn(i) => &i.attrs,
        ForeignMod(i) => &i.attrs,
        Impl(i) => &i.attrs,
        Macro(i) => &i.attrs,
        Mod(i) => &i.attrs,
        Static(i) => &i.attrs,
        Struct(i) => &i.attrs,
        Trait(i) => &i.attrs,
        TraitAlias(i) => &i.attrs,
        Type(i) => &i.attrs,
        Union(i) => &i.attrs,
        Use(i) => &i.attrs,
        _ => &[],
    }
}

impl VisitMut for StripTests {
    fn visit_file_mut(&mut self, f: &mut syn::File) {
        f.items.retain(|i| !is_test_attr(item_attrs(i)));
        syn::visit_mut::visit_file_mut(self, f);
    }
    fn visit_item_mod_mut(&mut self, m: &mut syn::ItemMod) {
        if let Some((_, items)) = &mut m.content {
            items.retain(|i| !is_test_attr(item_attrs(i)));
        }
        syn::visit_mut::visit_item_mod_mut(self, m);
    }
    fn visit_item_impl_mut(&mut self, i: &mut syn::ItemImpl) {
        i.items.retain(|it| match it {
            syn::ImplItem::Fn(f) => !is_test_attr(&f.attrs),
            _ => true,
        });
        syn::visit_mut::visit_item_impl_mut(self, i);
    }
}

/// Parses `src` and strips test items; `None` when it is not valid Rust.
pub fn parse(src: &str) -> Option<syn::File> {
    let mut file = syn::parse_file(src).ok()?;
    StripTests.visit_file_mut(&mut file);
    Some(file)
}

/// Go `coptest.RunNamed`: runs one cop on one in-memory file.
#[cfg(test)]
pub fn run_named(cop: &dyn Cop, root: &Path, path: &str, src: &str) -> Vec<Offense> {
    match parse(src) {
        Some(file) => run_parsed(cop, root, path, src, &file),
        None => Vec::new(),
    }
}

fn run_parsed(cop: &dyn Cop, root: &Path, path: &str, src: &str, file: &syn::File) -> Vec<Offense> {
    // The cops' own sources and fixtures are exempt.
    if is_test_path(path) || under_dir(path, "crates/xtask") || !cop.scope(path) {
        return Vec::new();
    }
    let mut pass = Pass {
        path,
        src,
        file,
        root,
        cop: cop.name(),
        severity: cop.severity(),
        offenses: Vec::new(),
    };
    cop.run(&mut pass);
    pass.offenses
}

/// Every registered cop (Go `cops` in `main.go`, triaged).
pub fn cops() -> Vec<&'static dyn Cop> {
    vec![
        &config_versions_registered::ConfigVersionsRegistered,
        &hook_builtins::HookBuiltinsRegistered,
        &hook_builtins::HookBuiltinsDocumented,
        &tool_arguments_via_aijson::ToolArgumentsViaAijson,
        &environment_variable_prefix::EnvironmentVariablePrefix,
        &atomic_state_write::AtomicStateWrite,
        &http_client_transport::HttpClientTransport,
        &toolset_schema_registry_sync::ToolsetSchemaRegistrySync,
        &state_path_via_paths_package::StatePathViaPathsPackage,
        &hook_config_sync::HookConfigSync,
        &otel_tracer_name::OtelTracerName,
        &tui::TuiViewPurity,
        &tui::TuiKeyBindings,
        &tui_animation_duration::TuiAnimationDuration,
        &silent_limited_read::SilentLimitedRead,
        &session_state_accessors::SessionStateAccessors,
    ]
}

/// Rust sources under `paths` (repo-relative), skipping `target*` dirs.
pub fn rust_files(root: &Path, paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in paths {
        for e in walkdir::WalkDir::new(root.join(p))
            .into_iter()
            .filter_entry(|e| {
                let n = e.file_name().to_string_lossy();
                !(e.file_type().is_dir()
                    && (n.starts_with("target") || n.starts_with('.') && n.len() > 1))
            })
            .flatten()
        {
            if e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "rs") {
                out.push(e.path().to_path_buf());
            }
        }
    }
    out.sort();
    out
}

/// Go `runner.Run`: all `cops` over all Rust files under `paths`.
pub fn run(root: &Path, paths: &[PathBuf], cops: &[&dyn Cop]) -> anyhow::Result<Vec<Offense>> {
    let mut offenses = Vec::new();
    for file in rust_files(root, paths) {
        let rel = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        if is_test_path(&rel) || under_dir(&rel, "crates/xtask") {
            continue;
        }
        let src = std::fs::read_to_string(&file)?;
        let Some(parsed) = parse(&src) else { continue };
        for cop in cops {
            offenses.extend(run_parsed(*cop, root, &rel, &src, &parsed));
        }
    }
    Ok(offenses)
}

/// Known offenses in code owned by other crates (`cop path` per line,
/// `#` comments), ledgered in `docs/port/xtask.md`. The repo check fails
/// only on offenses not listed here, like a rubocop todo file.
pub const BASELINE: &str = include_str!("../../lint-baseline.txt");

/// Offenses whose `(cop, path)` is not in `baseline`.
pub fn new_offenses<'a>(offenses: &'a [Offense], baseline: &str) -> Vec<&'a Offense> {
    let known: std::collections::BTreeSet<(&str, &str)> = baseline
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once(char::is_whitespace))
        .map(|(c, p)| (c, p.trim()))
        .collect();
    offenses
        .iter()
        .filter(|o| !known.contains(&(o.cop, o.path.as_str())))
        .collect()
}

/// Line of a span (1-based).
pub fn line_of(span: proc_macro2::Span) -> usize {
    span.start().line
}

/// Last `n` segments of a path expression, e.g. `["fs", "write"]`.
pub fn path_tail(path: &syn::Path, n: usize) -> Vec<String> {
    let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    segs[segs.len().saturating_sub(n)..].to_vec()
}

/// Repo root (the workspace dir holding `Cargo.lock`).
pub fn repo_root() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors()
        .find(|p| p.join("Cargo.lock").exists() && p.join("crates").is_dir())
        .unwrap_or(here)
        .to_path_buf()
}

#[cfg(test)]
mod tests;
