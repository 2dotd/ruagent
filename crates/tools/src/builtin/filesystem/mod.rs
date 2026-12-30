//! Port of `pkg/tools/builtin/filesystem`. Tool-name constants are frozen API.
//!
//! Deviation: Go routes allow-listed I/O through `*os.Root` handles, which
//! re-check containment in the kernel on every access. Rust std has no
//! equivalent, so the containment check (with symlinks resolved) is repeated
//! right before each I/O call; a symlink swapped in between can still race.

mod paths;
mod postedit;
pub mod types;

use std::any::{Any, TypeId};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use base64::Engine;
use ruagent_config::latest;
use ruagent_core::context::Context;
use ruagent_core::tools::{
    MediaContent, Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler, ToolRuntime,
    ToolSet as CoreToolSet,
};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::{Closer, Instructable};
use crate::handler::new_handler;
use crate::support::glob::path_match;
use crate::support::ignore::{directory_tree, AgentsIgnoreMatcher, TreeNode, VcsMatcher};

pub use paths::PathRootSet;
pub use postedit::PostEditConfig;
pub use types::*;

/// Go `ToolNameDirectoryTree`.
pub const TOOL_NAME_DIRECTORY_TREE: &str = "directory_tree";
/// Go `ToolNameEditFile`.
pub const TOOL_NAME_EDIT_FILE: &str = "edit_file";
/// Go `ToolNameListDirectory`.
pub const TOOL_NAME_LIST_DIRECTORY: &str = "list_directory";
/// Go `ToolNameMkdir`.
pub const TOOL_NAME_MKDIR: &str = "create_directory";
/// Go `ToolNameReadFile`.
pub const TOOL_NAME_READ_FILE: &str = "read_file";
/// Go `ToolNameReadMultipleFiles`.
pub const TOOL_NAME_READ_MULTIPLE_FILES: &str = "read_multiple_files";
/// Go `ToolNameRmdir`.
pub const TOOL_NAME_RMDIR: &str = "remove_directory";
/// Go `ToolNameSearchFilesContent`.
pub const TOOL_NAME_SEARCH_FILES_CONTENT: &str = "search_files_content";
/// Go `ToolNameWriteFile`.
pub const TOOL_NAME_WRITE_FILE: &str = "write_file";

/// Go `limit.go`.
pub const MAX_FILES: usize = 100;
pub const MAX_SEARCH_FILE_SIZE: u64 = 10 << 20;
pub const MAX_BINARY_SNIFF_BYTES: usize = 512;
pub const MAX_SEARCH_OUTPUT_BYTES: usize = 1 << 20;
/// Go `chat.MaxImageBytes`.
pub const MAX_IMAGE_BYTES: usize = 4_500_000;

/// Go `Opt`s.
#[derive(Default, Clone)]
pub struct Opts {
    post_edit_commands: Vec<PostEditConfig>,
    ignore_vcs: bool,
    agents_ignore: Option<Arc<AgentsIgnoreMatcher>>,
    allow_list: Vec<String>,
    deny_list: Vec<String>,
}

impl Opts {
    pub fn with_post_edit_commands(mut self, c: Vec<PostEditConfig>) -> Self {
        self.post_edit_commands = c;
        self
    }
    pub fn with_ignore_vcs(mut self, v: bool) -> Self {
        self.ignore_vcs = v;
        self
    }
    pub fn with_agents_ignore(mut self, m: Option<Arc<AgentsIgnoreMatcher>>) -> Self {
        self.agents_ignore = m;
        self
    }
    /// Go `WithAllowList`: only paths under these roots are accessible.
    pub fn with_allow_list(mut self, roots: Vec<String>) -> Self {
        self.allow_list = roots;
        self
    }
    /// Go `WithDenyList`: paths under these roots are rejected (wins over allow).
    pub fn with_deny_list(mut self, roots: Vec<String>) -> Self {
        self.deny_list = roots;
        self
    }
}

/// Go `filesystem.ToolSet`.
pub struct FilesystemToolSet {
    working_dir: PathBuf,
    post_edit_commands: Vec<PostEditConfig>,
    ignore_vcs: bool,
    repo_matcher: OnceLock<Option<Arc<VcsMatcher>>>,
    sandbox_broken: bool,
    allow_list: Option<PathRootSet>,
    deny_list: Option<PathRootSet>,
    agents_ignore: Option<Arc<AgentsIgnoreMatcher>>,
    me: std::sync::Weak<FilesystemToolSet>,
}

/// Go name (`filesystem.ToolSet`).
pub type ToolSet = FilesystemToolSet;

fn err(msg: impl Into<String>) -> ToolCallResult {
    ToolCallResult::error(msg)
}

fn meta<T: serde::Serialize>(mut r: ToolCallResult, m: &T) -> ToolCallResult {
    r.meta = serde_json::to_value(m).ok();
    r
}

impl FilesystemToolSet {
    /// Go `New`.
    pub fn new(working_dir: impl Into<PathBuf>, opts: Opts) -> Arc<Self> {
        let working_dir = working_dir.into();
        let mut broken = false;
        let mut build = |roots: &[String], kind: &str| match PathRootSet::new(&working_dir, roots) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(error = %e, "filesystem {kind}: invalid entry; disabling toolset");
                broken = true;
                None
            }
        };
        let allow_list = build(&opts.allow_list, "allow-list");
        let deny_list = build(&opts.deny_list, "deny-list");
        Arc::new_cyclic(|me| Self {
            working_dir,
            post_edit_commands: opts.post_edit_commands,
            ignore_vcs: opts.ignore_vcs,
            repo_matcher: OnceLock::new(),
            sandbox_broken: broken,
            allow_list,
            deny_list,
            agents_ignore: opts.agents_ignore,
            me: me.clone(),
        })
    }

    /// Go `NewFromConfig`: VCS ignore on by default, `.agentsignore` from the working dir.
    pub fn new_from_config(
        toolset: &latest::Toolset,
        working_dir: &str,
    ) -> std::result::Result<Arc<Self>, String> {
        let wd = if working_dir.is_empty() {
            std::env::current_dir().map_err(|e| format!("failed to get working directory: {e}"))?
        } else {
            PathBuf::from(working_dir)
        };
        let matcher = AgentsIgnoreMatcher::new(&wd)
            .map_err(|e| format!("reading {}: {e}", crate::support::fsx::AGENTS_IGNORE_FILE))?;
        let opts = Opts::default()
            .with_ignore_vcs(toolset.ignore_vcs.unwrap_or(true))
            .with_agents_ignore(matcher.map(Arc::new))
            .with_allow_list(toolset.allow_list.clone())
            .with_deny_list(toolset.deny_list.clone())
            .with_post_edit_commands(
                toolset
                    .post_edit
                    .iter()
                    .map(|p| PostEditConfig {
                        path: p.path.clone(),
                        cmd: p.cmd.clone(),
                    })
                    .collect(),
            );
        Ok(Self::new(wd, opts))
    }

    pub fn working_dir(&self) -> &Path {
        &self.working_dir
    }

    /// Go `AgentsIgnorePatterns`.
    pub fn agents_ignore_patterns(&self) -> Vec<String> {
        self.agents_ignore
            .as_ref()
            .map(|m| m.patterns())
            .unwrap_or_default()
    }

    /// Go `HasPostEditCommands`.
    pub fn has_post_edit_commands(&self) -> bool {
        !self.post_edit_commands.is_empty()
    }

    /// Go `ExecutePostEditCommands`: for transports that wrote a checked path.
    pub async fn execute_post_edit_commands(
        &self,
        ctx: &Context,
        path: &Path,
    ) -> std::result::Result<(), String> {
        if self.post_edit_commands.is_empty() {
            return Ok(());
        }
        let wd = crate::support::ignore::eval_symlinks(&self.working_dir)
            .map_err(|e| format!("resolving post-edit working directory: {e}"))?;
        postedit::run(ctx, &wd, &self.post_edit_commands, path).await
    }

    /// Go `resolvePath`: `~` expansion, relative paths joined to the working dir.
    fn resolve_path(&self, p: &str) -> PathBuf {
        let p = crate::support::path::expand_home_dir(p).unwrap_or_else(|_| p.to_string());
        let path = Path::new(&p);
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.working_dir.join(path)
        };
        crate::support::ignore::lexical_abs(&joined)
    }

    /// Go `ResolveAndCheckPath`: resolves and applies `.agentsignore` and the
    /// allow/deny lists, without touching file contents.
    pub fn resolve_and_check_path(&self, p: &str) -> std::result::Result<PathBuf, String> {
        if self.sandbox_broken {
            return Err(
                "filesystem toolset is disabled due to invalid allow/deny list configuration"
                    .into(),
            );
        }
        let resolved = self.resolve_path(p);
        if self
            .agents_ignore
            .as_ref()
            .is_some_and(|m| m.matches(&resolved))
        {
            return Err(format!(
                "path {p:?} is excluded by {}",
                crate::support::fsx::AGENTS_IGNORE_FILE
            ));
        }
        self.check_lists(p, &resolved)?;
        Ok(resolved)
    }

    fn check_lists(&self, p: &str, resolved: &Path) -> std::result::Result<(), String> {
        if self.allow_list.is_none() && self.deny_list.is_none() {
            return Ok(());
        }
        let real =
            paths::resolve_real_path(resolved).map_err(|e| format!("resolving {p:?}: {e}"))?;
        if let Some(d) = &self.deny_list {
            if d.contains(&real) {
                return Err(format!(
                    "path {p:?} is inside a denied directory ({})",
                    d.describe()
                ));
            }
        }
        if let Some(a) = &self.allow_list {
            if !a.contains(&real) {
                return Err(format!(
                    "path {p:?} is outside the allowed directories ({})",
                    a.describe()
                ));
            }
        }
        Ok(())
    }

    /// Re-check right before I/O (see module docs).
    fn guard(&self, resolved: &Path) -> std::io::Result<()> {
        if self.allow_list.is_none() && self.deny_list.is_none() {
            return Ok(());
        }
        self.check_lists(&resolved.to_string_lossy(), resolved)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e))
    }

    fn read(&self, p: &Path) -> std::io::Result<Vec<u8>> {
        self.guard(p)?;
        std::fs::read(p)
    }

    fn write(&self, p: &Path, data: &[u8]) -> std::io::Result<()> {
        self.guard(p)?;
        std::fs::write(p, data)
    }

    fn should_ignore(&self, p: &Path) -> bool {
        if self.agents_ignore.as_ref().is_some_and(|m| m.matches(p)) {
            return true;
        }
        if !self.ignore_vcs {
            return false;
        }
        let norm = p.to_string_lossy().replace('\\', "/");
        if norm.contains("/.git/") || norm.ends_with("/.git") {
            return true;
        }
        let m = self.repo_matcher.get_or_init(|| {
            VcsMatcher::new(&crate::support::ignore::lexical_abs(&self.working_dir))
        });
        m.as_ref().is_some_and(|m| m.should_ignore(p))
    }

    async fn post_edit(&self, ctx: &Context, p: &Path) -> std::result::Result<(), String> {
        if self.post_edit_commands.is_empty() {
            return Ok(());
        }
        postedit::run(ctx, &self.working_dir, &self.post_edit_commands, p).await
    }

    pub async fn handle_directory_tree(
        &self,
        ctx: &Context,
        a: DirectoryTreeArgs,
    ) -> Result<ToolCallResult> {
        let resolved = match self.resolve_and_check_path(&a.path) {
            Ok(r) => r,
            Err(e) => return Ok(err(e)),
        };
        let allowed = |c: &Path| self.resolve_and_check_path(&c.to_string_lossy()).is_ok();
        let ignore = |c: &Path| self.should_ignore(c);
        let tree = match directory_tree(ctx, &resolved, &allowed, &ignore, MAX_FILES) {
            Ok(t) => t,
            Err(e) => return Ok(err(format!("Error building directory tree: {e}"))),
        };
        let (files, dirs) = count_tree(tree.as_ref());
        let out = serde_json::to_string(&tree).unwrap_or_default();
        Ok(meta(
            ToolCallResult::success(out),
            &DirectoryTreeMeta {
                file_count: files,
                dir_count: dirs,
                truncated: files + dirs >= MAX_FILES,
            },
        ))
    }

    pub async fn handle_edit_file(&self, ctx: &Context, a: EditFileArgs) -> Result<ToolCallResult> {
        let resolved = match self.resolve_and_check_path(&a.path) {
            Ok(r) => r,
            Err(e) => return Ok(err(e)),
        };
        let original = match self.read(&resolved) {
            Ok(c) => String::from_utf8_lossy(&c).into_owned(),
            Err(e) => return Ok(err(format!("Error reading file: {e}"))),
        };
        let modified = match apply_edits(&original, &a.edits) {
            Ok(m) => m,
            Err(e) => return Ok(err(e)),
        };
        let mut m = match new_edit_file_meta(&a.path, &original, &modified) {
            Ok(m) => m,
            Err(e) => return Ok(err(e)),
        };
        let changes: Vec<String> = a
            .edits
            .iter()
            .enumerate()
            .map(|(i, e)| format!("Edit {}: Replaced {} characters", i + 1, e.old_text.len()))
            .collect();
        if let Err(e) = self.write(&resolved, modified.as_bytes()) {
            return Ok(err(format!("Error writing file: {e}")));
        }
        let post_err = self.post_edit(ctx, &resolved).await.err();
        if !self.post_edit_commands.is_empty() {
            let final_content = match self.read(&resolved) {
                Ok(c) => String::from_utf8_lossy(&c).into_owned(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => {
                    return Ok(err(format!(
                        "File edited but could not read post-edit contents: {e}"
                    )))
                }
            };
            m = match new_edit_file_meta(&a.path, &original, &final_content) {
                Ok(m) => m,
                Err(e) => return Ok(err(e)),
            };
        }
        let mut r = if changes.len() == 1 {
            ToolCallResult::success(format!(
                "File edited successfully. {}",
                changes[0].trim_start_matches("Edit 1: ")
            ))
        } else {
            ToolCallResult::success(format!(
                "File edited successfully. Changes:\n{}",
                changes.join("\n")
            ))
        };
        if let Some(e) = post_err {
            r = err(format!(
                "File edited successfully but post-edit command failed: {e}"
            ));
        }
        Ok(meta(r, &m))
    }

    pub async fn handle_list_directory(
        &self,
        _ctx: &Context,
        a: ListDirectoryArgs,
    ) -> Result<ToolCallResult> {
        let resolved = match self.resolve_and_check_path(&a.path) {
            Ok(r) => r,
            Err(e) => return Ok(err(e)),
        };
        if let Err(e) = self.guard(&resolved) {
            return Ok(err(format!("Error reading directory: {e}")));
        }
        let mut entries: Vec<_> = match std::fs::read_dir(&resolved) {
            Ok(rd) => rd.filter_map(|e| e.ok()).collect(),
            Err(e) => return Ok(err(format!("Error reading directory: {e}"))),
        };
        entries.sort_by_key(|e| e.file_name());
        let mut out = String::new();
        let mut m = ListDirectoryMeta::default();
        let mut count = 0;
        for e in &entries {
            let p = e.path();
            if self.should_ignore(&p) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_dir()) || p.is_dir() {
                out.push_str(&format!("DIR  {name}\n"));
                m.dirs.get_or_insert_with(Vec::new).push(name);
            } else {
                out.push_str(&format!("FILE {name}\n"));
                m.files.get_or_insert_with(Vec::new).push(name);
            }
            count += 1;
            if count >= MAX_FILES {
                out.push_str("...output truncated due to file limit...\n");
                m.truncated = true;
                break;
            }
        }
        if count == 0 {
            if entries.is_empty() {
                out.push_str(&format!("Directory is empty: {}\n", resolved.display()));
            } else {
                out.push_str(&format!(
                    "Directory has no visible entries ({} hidden by ignore patterns): {}\n",
                    entries.len(),
                    resolved.display()
                ));
            }
        }
        Ok(meta(ToolCallResult::success(out), &m))
    }

    pub async fn handle_read_file(
        &self,
        _ctx: &Context,
        a: ReadFileArgs,
    ) -> Result<ToolCallResult> {
        let fail = |path: &str, e: String| {
            meta(
                err(e.clone()),
                &ReadFileMeta {
                    path: path.into(),
                    error: e,
                    ..Default::default()
                },
            )
        };
        if let Err(e) = validate_read_file_range(a.line, a.limit) {
            return Ok(fail(&a.path, e));
        }
        let resolved = match self.resolve_and_check_path(&a.path) {
            Ok(r) => r,
            Err(e) => return Ok(fail(&a.path, e)),
        };
        let info = match self
            .guard(&resolved)
            .and_then(|_| std::fs::metadata(&resolved))
        {
            Ok(i) => i,
            Err(e) => {
                let msg = if e.kind() == std::io::ErrorKind::NotFound {
                    "not found".to_string()
                } else {
                    e.to_string()
                };
                return Ok(fail("", msg));
            }
        };
        if info.is_file() {
            if let Some(mime) = image_mime(&resolved) {
                if a.line.is_some() || a.limit.is_some() {
                    return Ok(fail(&a.path, "line/limit are only supported for text files; read the image without line/limit".into()));
                }
                return Ok(self.read_image(&resolved, &a.path, mime));
            }
        }
        if a.line.is_some() || a.limit.is_some() {
            return Ok(match self.read_line_range(&resolved, a.line, a.limit) {
                Ok((sel, total)) => meta(
                    ToolCallResult::success(String::from_utf8_lossy(&sel).into_owned()),
                    &ReadFileMeta {
                        path: a.path,
                        line_count: total,
                        ..Default::default()
                    },
                ),
                Err(e) => fail(&a.path, e.to_string()),
            });
        }
        match self.read(&resolved) {
            Ok(c) => {
                let text = String::from_utf8_lossy(&c).into_owned();
                let lines = text.matches('\n').count() + 1;
                Ok(meta(
                    ToolCallResult::success(text),
                    &ReadFileMeta {
                        path: a.path,
                        line_count: lines,
                        ..Default::default()
                    },
                ))
            }
            Err(e) => Ok(fail("", e.to_string())),
        }
    }

    /// Go `readFileLineRange`: exact bytes of the 1-based range plus the
    /// file's total line count.
    fn read_line_range(
        &self,
        p: &Path,
        line: Option<i64>,
        limit: Option<i64>,
    ) -> std::io::Result<(Vec<u8>, usize)> {
        use std::io::BufRead;
        self.guard(p)?;
        let start = line.unwrap_or(1) as usize;
        let max = limit.map(|l| l as usize);
        let mut r = std::io::BufReader::new(std::fs::File::open(p)?);
        let (mut selected, mut newlines, mut current) = (Vec::new(), 0usize, 1usize);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = r.read_until(b'\n', &mut buf)?;
            if n == 0 {
                return Ok((selected, newlines + 1));
            }
            if current >= start && max.is_none_or(|m| current - start < m) {
                selected.extend_from_slice(&buf);
            }
            if buf.last() == Some(&b'\n') {
                newlines += 1;
                current += 1;
            }
        }
    }

    /// Go `readImageFile` with `chat.ResizeImage`.
    fn read_image(&self, resolved: &Path, original: &str, mime: &'static str) -> ToolCallResult {
        self.read_image_with(resolved, original, mime, ruagent_core::chat::resize_image)
    }

    /// Go `readImageFile`: images over the provider limits are resized; a
    /// dimension-policy rejection is final, any other resize failure falls
    /// back to the original when it fits.
    fn read_image_with(
        &self,
        resolved: &Path,
        original: &str,
        mime: &'static str,
        resize: impl Fn(&[u8], &str) -> std::result::Result<ruagent_core::chat::ImageResizeResult, ruagent_core::chat::ResizeImageError>,
    ) -> ToolCallResult {
        let data = match self.read(resolved) {
            Ok(d) => d,
            Err(e) => {
                return meta(
                    err(e.to_string()),
                    &ReadFileMeta {
                        error: e.to_string(),
                        ..Default::default()
                    },
                )
            }
        };
        let resized = match resize(&data, mime) {
            Ok(r) => r,
            Err(e @ ruagent_core::chat::ResizeImageError::Dimensions { .. }) => {
                return meta(
                    err(e.to_string()),
                    &ReadFileMeta {
                        path: original.into(),
                        error: e.to_string(),
                        ..Default::default()
                    },
                );
            }
            Err(e) => {
                if data.len() > MAX_IMAGE_BYTES {
                    return meta(
                        err(format!(
                            "Error: Image file too large ({} bytes, max {MAX_IMAGE_BYTES} bytes)",
                            data.len()
                        )),
                        &ReadFileMeta {
                            path: original.into(),
                            error: "image too large".into(),
                            ..Default::default()
                        },
                    );
                }
                tracing::warn!(path = original, error = %e, "Image resize failed, sending original (within limits)");
                ruagent_core::chat::ImageResizeResult {
                    data,
                    mime_type: mime.into(),
                    ..Default::default()
                }
            }
        };
        let mut output = format!(
            "Read image file {original} [{}] ({} bytes)",
            resized.mime_type,
            resized.data.len()
        );
        let note = ruagent_core::chat::format_dimension_note(&resized);
        if !note.is_empty() {
            output.push('\n');
            output.push_str(&note);
        }
        let mut r = ToolCallResult::success(output);
        r.images = vec![MediaContent {
            data: base64::engine::general_purpose::STANDARD.encode(&resized.data),
            mime_type: resized.mime_type,
        }];
        meta(
            r,
            &ReadFileMeta {
                path: original.into(),
                ..Default::default()
            },
        )
    }

    pub async fn handle_read_multiple_files(
        &self,
        ctx: &Context,
        a: ReadMultipleFilesArgs,
    ) -> Result<ToolCallResult> {
        let mut contents: Vec<(String, String)> = Vec::new();
        let mut m = ReadMultipleFilesMeta::default();
        for p in &a.paths {
            if ctx.is_cancelled() {
                return Err(ruagent_core::Error::Cancelled);
            }
            let mut entry = ReadFileMeta {
                path: p.clone(),
                ..Default::default()
            };
            let res = self.resolve_and_check_path(p).and_then(|r| {
                self.read(&r).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        "not found".to_string()
                    } else {
                        e.to_string()
                    }
                })
            });
            match res {
                Ok(c) => {
                    let text = String::from_utf8_lossy(&c).into_owned();
                    entry.line_count = text.matches('\n').count() + 1;
                    contents.push((p.clone(), text));
                }
                Err(e) => {
                    entry.error = e.clone();
                    contents.push((p.clone(), e));
                }
            }
            m.files.push(entry);
        }
        let out = if a.json {
            let v: Vec<Value> = contents
                .iter()
                .map(|(p, c)| json!({"path": p, "content": c}))
                .collect();
            serde_json::to_string(&v).unwrap_or_default()
        } else {
            contents
                .iter()
                .map(|(p, c)| format!("=== {p} ===\n{c}\n\n"))
                .collect()
        };
        Ok(meta(ToolCallResult::success(out), &m))
    }

    pub async fn handle_search_files_content(
        &self,
        ctx: &Context,
        a: SearchFilesContentArgs,
    ) -> Result<ToolCallResult> {
        let resolved = match self.resolve_and_check_path(&a.path) {
            Ok(r) => r,
            Err(e) => return Ok(err(e)),
        };
        let re = if a.is_regex {
            match regex::Regex::new(&a.query) {
                Ok(r) => Some(r),
                Err(e) => return Ok(err(format!("Invalid regex pattern: {e}"))),
            }
        } else {
            None
        };
        let mut out = String::new();
        let mut files = std::collections::BTreeSet::new();
        let (mut count, mut truncated) = (0usize, false);
        let mut walker = walkdir::WalkDir::new(&resolved)
            .sort_by_file_name()
            .into_iter();
        while let Some(entry) = walker.next() {
            if ctx.is_cancelled() {
                return Err(ruagent_core::Error::Cancelled);
            }
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let is_dir = entry.file_type().is_dir();
            if self.should_ignore(path) {
                if is_dir {
                    walker.skip_current_dir();
                }
                continue;
            }
            let rel = path
                .strip_prefix(&resolved)
                .unwrap_or(path)
                .to_string_lossy()
                .into_owned();
            if a.exclude_patterns
                .iter()
                .any(|x| match_exclude_pattern(x, &rel))
            {
                if is_dir {
                    walker.skip_current_dir();
                }
                continue;
            }
            if is_dir {
                continue;
            }
            if self
                .resolve_and_check_path(&path.to_string_lossy())
                .is_err()
            {
                continue;
            }
            let Ok(info) = std::fs::metadata(path) else {
                continue;
            };
            if !info.is_file() || info.len() > MAX_SEARCH_FILE_SIZE {
                continue;
            }
            let Ok(content) = self.read(path) else {
                continue;
            };
            if is_binary(&content[..content.len().min(MAX_BINARY_SNIFF_BYTES)]) {
                continue;
            }
            let text = String::from_utf8_lossy(&content);
            for (i, line) in text.split('\n').enumerate() {
                let found = match &re {
                    Some(r) => r.find(line).map(|m| (m.start(), m.end())),
                    None => line.find(&a.query).map(|s| (s, s + a.query.len())),
                };
                let Some((ms, me)) = found else { continue };
                files.insert(path.to_path_buf());
                let mut preview = line;
                if preview.len() > 100 {
                    let mut s = ms.saturating_sub(20);
                    let mut e = (me + 20).min(preview.len());
                    while s > 0 && !preview.is_char_boundary(s) {
                        s -= 1;
                    }
                    while e < preview.len() && !preview.is_char_boundary(e) {
                        e += 1;
                    }
                    preview = &preview[s..e];
                }
                if count > 0 {
                    out.push('\n');
                }
                out.push_str(&format!(
                    "{}:{}:{}: {preview}",
                    path.display(),
                    i + 1,
                    ms + 1
                ));
                count += 1;
                if out.len() >= MAX_SEARCH_OUTPUT_BYTES {
                    truncated = true;
                    break;
                }
            }
            if truncated {
                break;
            }
        }
        let m = SearchFilesContentMeta {
            match_count: count,
            file_count: files.len(),
        };
        if count == 0 {
            return Ok(meta(ToolCallResult::success("No results found"), &m));
        }
        if truncated {
            out.push_str("\n\n[Output truncated: exceeded 1 MiB limit. Narrow the search with a more specific query, path, or exclude patterns.]");
        }
        Ok(meta(ToolCallResult::success(out), &m))
    }

    pub async fn handle_write_file(
        &self,
        ctx: &Context,
        a: WriteFileArgs,
    ) -> Result<ToolCallResult> {
        let resolved = match self.resolve_and_check_path(&a.path) {
            Ok(r) => r,
            Err(e) => return Ok(err(e)),
        };
        if let Some(dir) = resolved.parent() {
            if let Err(e) = self.guard(dir).and_then(|_| std::fs::create_dir_all(dir)) {
                return Ok(err(format!("Error creating directory structure: {e}")));
            }
        }
        if let Err(e) = self.write(&resolved, a.content.as_bytes()) {
            return Ok(err(format!("Error writing file: {e}")));
        }
        if let Err(e) = self.post_edit(ctx, &resolved).await {
            return Ok(err(format!(
                "File written successfully but post-edit command failed: {e}"
            )));
        }
        Ok(ToolCallResult::success(format!(
            "File written successfully: {} ({} bytes)",
            a.path,
            a.content.len()
        )))
    }

    pub async fn handle_create_directory(
        &self,
        _ctx: &Context,
        a: PathsArgs,
    ) -> Result<ToolCallResult> {
        self.batch(
            &a.paths,
            "created",
            |r| self.guard(r).and_then(|_| std::fs::create_dir_all(r)),
            "Error creating directory",
        )
    }

    pub async fn handle_remove_directory(
        &self,
        _ctx: &Context,
        a: PathsArgs,
    ) -> Result<ToolCallResult> {
        self.batch(
            &a.paths,
            "removed",
            |r| self.guard(r).and_then(|_| rmdir(r)),
            "Error removing directory",
        )
    }

    fn batch(
        &self,
        paths: &[String],
        verb: &str,
        op: impl Fn(&Path) -> std::io::Result<()>,
        err_prefix: &str,
    ) -> Result<ToolCallResult> {
        let mut done = Vec::new();
        for (i, p) in paths.iter().enumerate() {
            let res = self
                .resolve_and_check_path(p)
                .and_then(|r| op(&r).map_err(|e| format!("{err_prefix} {p}: {e}")));
            if let Err(e) = res {
                return Ok(err(batch_abort(&done, &e, &paths[i + 1..])));
            }
            done.push(format!("Directory {verb} successfully: {p}"));
        }
        Ok(ToolCallResult::success(done.join("\n")))
    }
}

/// Go `CreateDirectoryArgs` / `RemoveDirectoryArgs`.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize)]
pub struct PathsArgs {
    #[serde(default)]
    pub paths: Vec<String>,
}

/// Go `batchAbort`: completed parts, the error, then what was never attempted.
fn batch_abort(done: &[String], e: &str, remaining: &[String]) -> String {
    let mut parts: Vec<String> = done.to_vec();
    parts.push(e.to_string());
    if !remaining.is_empty() {
        parts.push(format!("Stopped before: {}", remaining.join(", ")));
    }
    parts.join("\n")
}

fn count_tree(n: Option<&TreeNode>) -> (usize, usize) {
    let Some(n) = n else { return (0, 0) };
    match n.kind.as_str() {
        "file" => (1, 0),
        "directory" => n.children.iter().flatten().fold((0, 1), |(f, d), c| {
            let (cf, cd) = count_tree(Some(c));
            (f + cf, d + cd)
        }),
        _ => (0, 0),
    }
}

/// Go `matchExcludePattern`.
pub fn match_exclude_pattern(pattern: &str, rel: &str) -> bool {
    let path = rel.replace('\\', "/");
    let pat = pattern.replace('\\', "/");
    if let Some(dir) = pat.strip_suffix("/*") {
        if path.starts_with(&format!("{dir}/")) || path == dir {
            return true;
        }
    }
    if path_match(&pat, &path) == Ok(true) {
        return true;
    }
    let base = path.rsplit('/').next().unwrap_or(&path);
    if path_match(&pat, base) == Ok(true) {
        return true;
    }
    let parts: Vec<&str> = path.split('/').collect();
    (1..=parts.len()).any(|i| path_match(&pat, &parts[..i].join("/")) == Ok(true))
}

/// Content-sniffed image MIME type (Go `chat.DetectMimeType` for images).
fn image_mime(p: &Path) -> Option<&'static str> {
    use std::io::Read;
    let mut buf = [0u8; 16];
    let n = std::fs::File::open(p)
        .and_then(|mut f| f.read(&mut buf))
        .ok()?;
    let b = &buf[..n];
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Go `isBinaryContent`: NUL bytes or non-text content.
/// Go `isBinaryContent`: a NUL byte, or a non-`text/` sniffed type.
fn is_binary(header: &[u8]) -> bool {
    if header.is_empty() {
        return false;
    }
    if header.contains(&0) {
        return true;
    }
    !ruagent_core::chat::detect_content_type(header).starts_with("text/")
}

const INSTRUCTIONS: &str = "## Filesystem Tools

- Relative paths resolve from the working directory; absolute paths and \"..\" work as expected
- Prefer read_multiple_files over sequential read_file calls
- Use search_files_content to locate code or text across files
- Use exclude patterns in searches and max_depth in directory_tree to limit output";

impl Instructable for FilesystemToolSet {
    fn instructions(&self) -> String {
        let mut s = INSTRUCTIONS.to_string();
        if let Some(d) = self
            .allow_list
            .as_ref()
            .map(|a| a.describe())
            .filter(|d| !d.is_empty())
        {
            s.push_str(&format!("\n- These tools are restricted to paths under: {d}. Any other path is rejected without touching the filesystem."));
        }
        if let Some(d) = self
            .deny_list
            .as_ref()
            .map(|a| a.describe())
            .filter(|d| !d.is_empty())
        {
            s.push_str(&format!("\n- These tools must not access paths under: {d}. Such paths are rejected without touching the filesystem."));
        }
        s
    }
}

#[async_trait]
impl Closer for FilesystemToolSet {
    /// Go `Close` releases `*os.Root` handles; nothing is held here.
    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

struct EditHandler(Arc<FilesystemToolSet>);

#[async_trait]
impl ToolHandler for EditHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        let data = if call.function.arguments.is_empty() {
            "{}"
        } else {
            call.function.arguments.as_str()
        };
        let args = parse_edit_file_args(data.as_bytes())
            .map_err(|e| ruagent_core::Error::Other(anyhow::anyhow!(e)))?;
        self.0.handle_edit_file(ctx, args).await
    }
}

/// Go's schema generator (`google/jsonschema-go` via `MustSchemaFor`) emits
/// `additionalProperties: false` on every object node; keep the hand-written
/// parameter schemas equal so provider-side conversions see the same input.
fn obj(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

fn str_schema() -> Value {
    json!({"type": "string"})
}

macro_rules! h {
    ($me:expr, $schema:expr, $args:ty, $method:ident) => {{
        let me = $me.clone();
        new_handler($schema, move |ctx, a: $args| {
            let me = me.clone();
            async move { me.$method(&ctx, a).await }
        })
    }};
}

#[async_trait]
impl CoreToolSet for FilesystemToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let me = self
            .me
            .upgrade()
            .expect("FilesystemToolSet is always held in an Arc");
        let path = |d: &str| {
            obj(
                json!({"path": {"type": "string", "description": d}}),
                &["path"],
            )
        };
        let paths = |d: &str| {
            obj(
                json!({"paths": {"type": "array", "items": {"type": "string"}, "description": d}}),
                &["paths"],
            )
        };
        let tree_out = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "The name of the node"},
                "type": {"type": "string", "description": "The type of the node (file or directory)"},
                "children": {"type": "array", "description": "Optional list of child nodes", "items": {"$ref": "#"}}
            },
            "required": ["name", "type"],
            "additionalProperties": false
        });
        let read_params = obj(
            json!({
                "path": {"type": "string", "description": "File to read"},
                // Go `*int` fields: the schema generator emits `["null",
                // "integer"]`, which `makeAllRequired` then leaves untouched
                // (array types are not scalars). Keep the null first.
                "line": {"type": ["null", "integer"], "description": "1-based line number to start reading from (text files only; defaults to the first line)"},
                "limit": {"type": ["null", "integer"], "description": "Maximum number of lines to read (text files only; defaults to reading through the end of the file)"}
            }),
            &["path"],
        );
        let multi_params = obj(
            json!({
                "paths": {"type": "array", "items": {"type": "string"}, "description": "Files to read"},
                "json": {"type": "boolean", "description": "Return result as JSON"}
            }),
            &["paths"],
        );
        let search_params = obj(
            json!({
                "path": {"type": "string", "description": "Starting directory"},
                "query": {"type": "string", "description": "Text or regex to search"},
                "is_regex": {"type": "boolean", "description": "Treat query as regex"},
                // Go `[]string` with `omitempty`: the schema generator emits
                // `["null", "array"]`.
                "excludePatterns": {"type": ["null", "array"], "items": {"type": "string"}, "description": "Patterns to exclude"}
            }),
            &["path", "query"],
        );
        let write_params = obj(
            json!({
                "path": {"type": "string", "description": "File to write"},
                "content": {"type": "string", "description": "File content"}
            }),
            &["path", "content"],
        );
        let edit_params = obj(
            json!({
                "path": {"type": "string", "description": "File to edit"},
                "edits": {"type": "array", "description": "Edits to apply", "items": obj(json!({
                    "oldText": {"type": "string", "description": "Exact text to replace"},
                    "newText": {"type": "string", "description": "Replacement text"}
                }), &["oldText", "newText"])}
            }),
            &["path", "edits"],
        );
        let tool = |name: &str,
                    desc: &str,
                    params: Value,
                    out: Value,
                    h: Arc<dyn ToolHandler>,
                    title: &str,
                    ro: bool,
                    add_desc: bool| Tool {
            name: name.into(),
            category: "filesystem".into(),
            description: desc.into(),
            parameters: params,
            output_schema: out,
            handler: Some(h),
            annotations: ToolAnnotations {
                title: title.into(),
                read_only_hint: ro.then_some(true),
                ..Default::default()
            },
            add_description_parameter: add_desc,
            ..Default::default()
        };
        Ok(vec![
            tool(TOOL_NAME_DIRECTORY_TREE, "Get a recursive tree view of files and directories as a JSON structure.", path("Directory to traverse"), tree_out, h!(me, path("Directory to traverse"), DirectoryTreeArgs, handle_directory_tree), "Directory Tree", true, false),
            tool(TOOL_NAME_EDIT_FILE, "Make line-based edits to a text file. Each edit replaces exact line sequences with new content.", edit_params, str_schema(), Arc::new(EditHandler(me.clone())), "Edit", false, true),
            tool(TOOL_NAME_LIST_DIRECTORY, "Get a detailed listing of all files and directories in a specified path.", path("Directory to list"), str_schema(), h!(me, path("Directory to list"), ListDirectoryArgs, handle_list_directory), "List Directory", true, true),
            tool(TOOL_NAME_READ_FILE, "Read the contents of a file from the file system. By default the complete file is returned; for text files the optional line (1-based start line) and limit (maximum number of lines) arguments select a line range. Supports text files and images (jpg, png, gif, webp). Images are returned as image content that you can view directly.", read_params.clone(), str_schema(), h!(me, read_params, ReadFileArgs, handle_read_file), "Read", true, false),
            tool(TOOL_NAME_READ_MULTIPLE_FILES, "Read the contents of multiple files simultaneously.", multi_params.clone(), str_schema(), h!(me, multi_params, ReadMultipleFilesArgs, handle_read_multiple_files), "Read Multiple Files", true, false),
            tool(TOOL_NAME_SEARCH_FILES_CONTENT, "Searches for text or regex patterns in the content of files matching a GLOB pattern.", search_params.clone(), str_schema(), h!(me, search_params, SearchFilesContentArgs, handle_search_files_content), "Search Files Content", true, true),
            tool(TOOL_NAME_WRITE_FILE, "Create a new file or completely overwrite an existing file with new content.", write_params.clone(), str_schema(), h!(me, write_params, WriteFileArgs, handle_write_file), "Write", false, true),
            tool(TOOL_NAME_MKDIR, "Create one or more new directories or nested directory structures.", paths("Directories to create"), str_schema(), h!(me, paths("Directories to create"), PathsArgs, handle_create_directory), "Create Directory", false, false),
            tool(TOOL_NAME_RMDIR, "Remove one or more empty directories.", paths("Directories to remove"), str_schema(), h!(me, paths("Directories to remove"), PathsArgs, handle_remove_directory), "Remove Directory", false, false),
        ])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, dyn Closer, Self)
    }
}

/// Go `rmdir` (`rmdir_unix.go`, `rmdir_windows.go`): a single
/// rmdir/RemoveDirectory syscall, so a non-directory fails without a
/// stat-then-remove race.
#[cfg(not(target_family = "wasm"))]
fn rmdir(path: &Path) -> std::io::Result<()> {
    std::fs::remove_dir(path)
}

/// Go `rmdir_js.go`: `os.Remove`, which unlinks a file and falls back to
/// removing an empty directory.
#[cfg(target_family = "wasm")]
fn rmdir(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
}

#[cfg(test)]
#[path = "filesystem_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "agentsignore_tests.rs"]
mod agentsignore_tests;

#[cfg(test)]
#[path = "paths_tests.rs"]
mod paths_tests;

#[cfg(test)]
#[path = "filesystem_go_tests.rs"]
mod filesystem_go_tests;
