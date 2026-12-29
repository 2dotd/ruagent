//! Port of docker-agent `pkg/config/hcl/hcl_file.go`: the `file()` HCL
//! function.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use ::hcl::eval::{Context, Evaluate, FuncArgs};
use ::hcl::{Template, Value};

use crate::error::{Error, Result};

thread_local! {
    /// `hcl-rs` functions are plain `fn` pointers and cannot capture Go's
    /// `fileFunction(baseDir)` closure state, so `to_map` scopes the base
    /// directory to the (synchronous) evaluation on this thread.
    static BASE_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Restores the previous base directory on drop (also on panic).
pub(super) struct BaseDirGuard(Option<PathBuf>);

impl BaseDirGuard {
    pub(super) fn set(dir: Option<PathBuf>) -> Self {
        BaseDirGuard(BASE_DIR.with(|b| b.replace(dir)))
    }
}

impl Drop for BaseDirGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        BASE_DIR.with(|b| *b.borrow_mut() = prev);
    }
}

/// `fileFunction`: `file(path)` returns the contents verbatim;
/// `file(path, vars)` renders the file as an HCL template.
pub(super) fn file_function(args: FuncArgs) -> std::result::Result<Value, String> {
    if args.len() > 2 {
        return Err("file() takes a path and an optional variables object".into());
    }
    let path = args[0].as_str().unwrap_or_default();
    let base = BASE_DIR.with(|b| b.borrow().clone());
    let (data, read_path) = read_file_for_hcl(path, base.as_deref());
    let data = data.map_err(|e| format!("reading file {read_path:?}: {e}"))?;
    // Go `string(data)` keeps the bytes; invalid UTF-8 is replaced here.
    if args.len() == 1 {
        return Ok(Value::String(String::from_utf8_lossy(&data).into_owned()));
    }
    render_template(&data, &read_path, &args[1])
        .map(Value::String)
        .map_err(|e| e.to_string())
}

/// `renderTemplate`: evaluates `data` as an HCL template whose only
/// variables are the keys of `vars`. No functions are exposed, so templates
/// cannot recursively call `file()`. Go's unknown-value check has no
/// `hcl-rs` equivalent; `null` and non-object values take that branch.
pub fn render_template(data: &[u8], filename: &str, vars: &Value) -> Result<String> {
    let Value::Object(vars) = vars else {
        return Err(Error::msg(
            r#"template variables must be an object, e.g. { name = "value" }"#,
        ));
    };
    let text = String::from_utf8_lossy(data);
    let template: Template = text
        .parse()
        .map_err(|e| Error::msg(format!("parsing template {filename:?}: {e}")))?;

    let mut ctx = Context::new();
    for (k, v) in vars {
        ctx.declare_var(k.as_str(), v.clone());
    }
    template
        .evaluate(&ctx)
        .map_err(|e| Error::msg(format!("rendering template {filename:?}: {e}")))
}

/// `readFileForHCL`: returns the data (or error) and the path to report.
/// With a base directory, the path must be local and may not escape it,
/// including through symlinks (Go `os.OpenRoot`).
fn read_file_for_hcl(path: &str, base_dir: Option<&Path>) -> (Result<Vec<u8>>, String) {
    let Some(base) = base_dir else {
        return (std::fs::read(path).map_err(Error::from), path.to_owned());
    };
    if !is_local(path) {
        return (
            Err(Error::msg(
                "path must be a local relative path inside the config directory",
            )),
            path.to_owned(),
        );
    }
    let base_display = base.display().to_string();
    let root = match base.canonicalize() {
        Ok(root) => root,
        Err(e) => {
            return (
                Err(Error::msg(format!(
                    "opening config directory {base_display:?}: {e}"
                ))),
                base_display,
            )
        }
    };
    let read_path = base.join(path).display().to_string();
    let result = root
        .join(path)
        .canonicalize()
        .map_err(Error::from)
        .and_then(|target| {
            if target.starts_with(&root) {
                std::fs::read(&target).map_err(Error::from)
            } else {
                Err(Error::msg(format!(
                    "openat {path}: path escapes from parent"
                )))
            }
        });
    (result, read_path)
}

/// Go `filepath.IsLocal` (Unix): non-empty, relative, and lexically never
/// leaving its starting directory.
fn is_local(path: &str) -> bool {
    if path.is_empty() || Path::new(path).is_absolute() {
        return false;
    }
    let mut depth = 0usize;
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => match depth.checked_sub(1) {
                Some(d) => depth = d,
                None => return false,
            },
            _ => depth += 1,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::is_local;

    // Edge cases beyond Go: filepath.IsLocal semantics.
    #[test]
    fn is_local_matches_go() {
        for (path, want) in [
            ("", false),
            ("/etc/passwd", false),
            ("..", false),
            ("../x", false),
            ("a/../../x", false),
            ("a/../x", true),
            (".", true),
            ("a/b.txt", true),
            ("./a", true),
        ] {
            assert_eq!(is_local(path), want, "{path:?}");
        }
    }
}
