//! Port of `lint/session_state_accessors.go`: outside the session module the
//! model-state fields of `Session` (`agent_model_overrides`,
//! `custom_models_used`) are read and written through the accessors
//! (`model_state_snapshot`, `set_agent_model_override`,
//! `replace_model_state`), which keep the two in sync.
//!
//! Deviation: Go resolves the field's owner type; this matches the field
//! names, which only `Session` uses in this workspace.

use syn::visit::Visit;

use super::{line_of, under_dir, Cop, Pass};

pub const OWNER: &str = "crates/runtime/src/session";

pub struct SessionStateAccessors;

impl Cop for SessionStateAccessors {
    fn name(&self) -> &'static str {
        "Lint/SessionStateAccessors"
    }
    fn scope(&self, path: &str) -> bool {
        !under_dir(path, OWNER)
    }
    fn run(&self, p: &mut Pass<'_>) {
        if !p.src.contains("agent_model_overrides") && !p.src.contains("custom_models_used") {
            return;
        }
        struct V(Vec<(usize, String, &'static str)>);
        impl<'ast> Visit<'ast> for V {
            fn visit_expr_field(&mut self, f: &'ast syn::ExprField) {
                if let syn::Member::Named(n) = &f.member {
                    let accessors = match n.to_string().as_str() {
                        "agent_model_overrides" => Some("agent_model_override/model_state_snapshot and set_agent_model_override/replace_model_state"),
                        "custom_models_used" => Some("model_state_snapshot and set_agent_model_override/replace_model_state"),
                        _ => None,
                    };
                    if let Some(a) = accessors {
                        self.0.push((line_of(n.span()), n.to_string(), a));
                    }
                }
                syn::visit::visit_expr_field(self, f);
            }
        }
        let mut v = V(Vec::new());
        v.visit_file(p.file);
        for (line, field, accessors) in v.0 {
            p.report(
                line,
                format!(
                    "direct access to Session.{field} bypasses synchronization; use {accessors}"
                ),
            );
        }
    }
}
