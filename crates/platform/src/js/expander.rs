//! Port of `pkg/js/expand.go` (`NewJsExpander`, `Expand`, `ExpandMap`,
//! `ExpandCommands`, `ExpandMapFunc`, `dynamicLookup`): `${...}` template
//! literals evaluated in a fresh Boa context with `env` bound lazily.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use boa_engine::{
    js_string, Context as JsContext, JsNativeError, JsResult, JsValue, NativeFunction, Source,
};
use ruagent_config::types::Commands;
use ruagent_core::Context;

use super::evaluator::run_expansion;
use super::lookup::env_lookup;
use crate::environment::Provider;

type Lookup = Arc<dyn Fn(&str) -> String + Send + Sync>;

thread_local! {
    // Boa native functions cannot capture Rust closures (GC `Trace`), and
    // evaluation is synchronous, so the active lookups live on a
    // thread-local stack (same pattern as the command evaluator).
    static LOOKUPS: RefCell<Vec<HashMap<String, Lookup>>> = const { RefCell::new(Vec::new()) };
}

struct LookupGuard;

impl LookupGuard {
    fn push(lookups: HashMap<String, Lookup>) -> Self {
        LOOKUPS.with(|slot| slot.borrow_mut().push(lookups));
        Self
    }
}

impl Drop for LookupGuard {
    fn drop(&mut self) {
        LOOKUPS.with(|slot| {
            slot.borrow_mut().pop();
        });
    }
}

const LOOKUP_BRIDGE: &str = "__ruagent_dynamic_lookup";

/// Go `Expander` as built by `NewJsExpander`.
#[derive(Clone, Default)]
pub struct Expander {
    env: Option<Arc<dyn Provider>>,
}

impl Expander {
    /// Go `NewJsExpander`.
    pub fn new(env: Arc<dyn Provider>) -> Self {
        Self { env: Some(env) }
    }

    /// Go `Expand`: `values` are bound as top-level variables after `env`.
    pub fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String {
        if !text.contains("${") {
            return text.to_owned();
        }
        let _guard = LookupGuard::push(self.lookups(ctx));
        let Some(mut js) = self.new_vm_with_bindings() else {
            return text.to_owned();
        };
        for (k, v) in values {
            if set_global(&mut js, k, js_string!(v.as_str()).into()).is_err() {
                return text.to_owned();
            }
        }
        run_expansion(&mut js, text)
    }

    /// Go `ExpandMap`: one VM shared by every value.
    pub fn expand_map(
        &self,
        ctx: &Context,
        kv: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        let _guard = LookupGuard::push(self.lookups(ctx));
        let Some(mut js) = self.new_vm_with_bindings() else {
            return kv.clone();
        };
        kv.iter()
            .map(|(k, v)| (k.clone(), run_expansion(&mut js, v)))
            .collect()
    }

    /// Go `ExpandCommands`: only the text fields are expanded.
    pub fn expand_commands(&self, ctx: &Context, cmds: Commands) -> Commands {
        let _guard = LookupGuard::push(self.lookups(ctx));
        let Some(mut js) = self.new_vm_with_bindings() else {
            return cmds;
        };
        let mut expanded = cmds;
        for cmd in expanded.0.values_mut() {
            cmd.description = run_expansion(&mut js, &cmd.description);
            cmd.instruction = run_expansion(&mut js, &cmd.instruction);
            cmd.url = run_expansion(&mut js, &cmd.url);
        }
        expanded
    }

    fn lookups(&self, ctx: &Context) -> HashMap<String, Lookup> {
        let mut lookups = HashMap::new();
        if let Some(env) = &self.env {
            lookups.insert("env".to_owned(), env_lookup(ctx, env.clone()));
        }
        lookups
    }

    /// Go `newVMWithBindings`.
    fn new_vm_with_bindings(&self) -> Option<JsContext> {
        let mut js = new_vm()?;
        if self.env.is_some() {
            bind_dynamic_object(&mut js, "env").ok()?;
        }
        Some(js)
    }
}

/// Go `ExpandMapFunc`: binds `obj_name` to a dynamic object resolving
/// property reads through `lookup`; each value is optionally preprocessed.
pub fn expand_map_func(
    values: &HashMap<String, String>,
    obj_name: &str,
    lookup: Arc<dyn Fn(&str) -> String + Send + Sync>,
    preprocess: Option<&dyn Fn(&str) -> String>,
) -> HashMap<String, String> {
    let _guard = LookupGuard::push(HashMap::from([(obj_name.to_owned(), lookup)]));
    let mut js =
        new_vm().and_then(|mut js| bind_dynamic_object(&mut js, obj_name).ok().map(|_| js));
    values
        .iter()
        .map(|(k, v)| {
            let v = preprocess.map_or_else(|| v.clone(), |p| p(v));
            let out = match js.as_mut() {
                Some(js) => run_expansion(js, &v),
                None => v,
            };
            (k.clone(), out)
        })
        .collect()
}

fn new_vm() -> Option<JsContext> {
    let mut js = JsContext::default();
    js.register_global_builtin_callable(
        js_string!(LOOKUP_BRIDGE),
        2,
        NativeFunction::from_fn_ptr(dynamic_get),
    )
    .ok()?;
    Some(js)
}

fn set_global(js: &mut JsContext, name: &str, value: JsValue) -> JsResult<()> {
    js.global_object()
        .set(js_string!(name), value, false, js)
        .map(|_| ())
}

/// Go `dynamicLookup` (`goja.DynamicObject`): every string key reads
/// through the lookup, `has` is always true, writes are rejected, deletes
/// succeed and there are no own keys. A JS `Proxy` gives the same shape.
fn bind_dynamic_object(js: &mut JsContext, name: &str) -> JsResult<()> {
    let name_lit = serde_json::to_string(name).unwrap_or_else(|_| "\"\"".to_owned());
    let script = format!(
        "globalThis[{name_lit}] = new Proxy({{}}, {{\
            get(_, k) {{ return typeof k === 'string' ? globalThis.{LOOKUP_BRIDGE}({name_lit}, k) : undefined; }},\
            has() {{ return true; }},\
            set() {{ return false; }},\
            deleteProperty() {{ return true; }},\
            ownKeys() {{ return []; }}\
        }});"
    );
    js.eval(Source::from_bytes(script.as_bytes())).map(|_| ())
}

fn dynamic_get(_this: &JsValue, args: &[JsValue], _js: &mut JsContext) -> JsResult<JsValue> {
    let arg = |i: usize| {
        args.get(i)
            .and_then(JsValue::as_string)
            .map(|s| s.to_std_string_escaped())
    };
    let (Some(object), Some(key)) = (arg(0), arg(1)) else {
        return Err(JsNativeError::typ()
            .with_message("dynamic lookup expects (object, key)")
            .into());
    };
    let lookup = LOOKUPS.with(|slot| slot.borrow().last().and_then(|m| m.get(&object).cloned()));
    let value = lookup.map(|l| l(&key)).unwrap_or_default();
    Ok(js_string!(value.as_str()).into())
}
