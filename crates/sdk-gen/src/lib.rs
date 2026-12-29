//! Port of docker-agent `sdk/typescript/gen`: emits the TypeScript SDK's
//! types (`<module>.ts`), Zod tool-argument schemas (`toolArgs.ts`), the
//! per-toolset tool-name lists (`toolsets.ts`), `index.ts`, and the two JSON
//! Schema documents.
//!
//! Deviation (see `docs/port/sdk-gen.md`): Go builds its defs by reflecting
//! over the Go API/runtime/config types. Rust has no runtime reflection and
//! the workspace does not derive `schemars::JsonSchema` on wire types, so
//! the source of truth here is the JSON Schema itself:
//! `docker-agent.schema.json` / `tool-args.schema.json` (the published
//! wire contract) are read back into [`Def`]s, and every emitter is a port
//! of the Go emitter over [`serde_json::Value`] schemas. Re-emitting the
//! published schemas reproduces the published `src/generated/*.ts`
//! byte-for-byte (tested).

pub mod builder;
pub mod names;
pub mod schema;
pub mod toolsets;
pub mod typescript;
pub mod zod;

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

pub use schema::{canonical_json, defs_from_document, emit_json_schema, module_for_comment};
pub use typescript::{emit_index, emit_typescript, HEADER};
pub use zod::{
    emit_tool_args_json_schema, emit_zod, unique_tool_args, ToolArgs, ToolInfo, ToolsetInfo,
};

/// Go `unionName`.
pub const UNION_NAME: &str = "AgentStreamingEvent";

/// Go `def`: one named schema and the module (`<module>.ts`) it goes to.
#[derive(Debug, Clone, PartialEq)]
pub struct Def {
    pub name: String,
    pub module: String,
    pub schema: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Go `errUnsupportedSchema`.
    UnsupportedSchema,
    /// Go `errUnsupportedZod`.
    UnsupportedZod,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn other(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Other,
            message: message.into(),
        }
    }
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    /// Go `fmt.Errorf("%s: %w", prefix, err)`.
    pub(crate) fn wrap(self, prefix: impl fmt::Display) -> Self {
        Self {
            kind: self.kind,
            message: format!("{prefix}: {}", self.message),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// File name → content.
pub type Files = BTreeMap<String, String>;

/// Go `addFiles`: merges emitter outputs, which must not share file names.
pub fn add_files(files: &mut Files, add: Files) -> Result<()> {
    for (name, content) in add {
        if files.contains_key(&name) {
            return Err(Error::other(format!("two emitters write {name}")));
        }
        files.insert(name, content);
    }
    Ok(())
}

/// Go `output`.
#[derive(Debug, Default, PartialEq)]
pub struct Output {
    pub sources: Files,
    pub schemas: Files,
}

/// Go `generate` minus the reflection/toolset-building front end: `defs`
/// are the API types, `toolsets` the builtin toolsets with their tools.
pub fn generate(defs: &[Def], toolsets: &[ToolsetInfo]) -> Result<Output> {
    let args = unique_tool_args(toolsets)?;
    let types = emit_typescript(defs)?;
    let taken = defs.iter().map(|d| d.name.clone()).collect();
    let zod_files = emit_zod(toolsets, &args, &taken)?;
    let mut sources = Files::new();
    add_files(&mut sources, types)?;
    add_files(&mut sources, zod_files)?;
    let index = emit_index(&sources);
    add_files(&mut sources, Files::from([("index.ts".to_string(), index)]))?;
    Ok(Output {
        sources,
        schemas: Files::from([
            (
                "docker-agent.schema.json".to_string(),
                emit_json_schema(defs),
            ),
            (
                "tool-args.schema.json".to_string(),
                emit_tool_args_json_schema(&args),
            ),
        ]),
    })
}

/// Go `writeDir`: replaces every `ext` file in `dir` by `files`.
pub fn write_dir(dir: &std::path::Path, ext: &str, files: &Files) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for e in std::fs::read_dir(dir)? {
        let path = e?.path();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if name.ends_with(ext) && !files.contains_key(&name) {
            std::fs::remove_file(&path)?;
        }
    }
    for (name, content) in files {
        if !name.ends_with(ext) {
            return Err(std::io::Error::other(format!(
                "{name}: expected a {ext} file"
            )));
        }
        std::fs::write(dir.join(name), content)?;
    }
    Ok(())
}

/// Go `reservedNames`.
pub const RESERVED_NAMES: [&str; 25] = [
    "Array",
    "Boolean",
    "Date",
    "Error",
    "Function",
    "Iterator",
    "JSON",
    "Map",
    "Number",
    "Object",
    "Omit",
    "Partial",
    "Pick",
    "Promise",
    "Readonly",
    "Record",
    "RegExp",
    "Required",
    "Set",
    "String",
    "Symbol",
    "console",
    "fetch",
    "globalThis",
    "process",
];

/// Go `allowedShadows`: the fetch toolset's tool-name list is named after
/// its config type.
pub const ALLOWED_SHADOWS: [&str; 1] = ["fetch"];

pub(crate) fn is_reserved(name: &str) -> bool {
    RESERVED_NAMES.contains(&name)
}

#[cfg(test)]
mod tests;
