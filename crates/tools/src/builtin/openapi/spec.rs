//! Port of `pkg/tools/builtin/openapi/spec.go`: the OpenAPI 3.x document
//! parser with `$ref` resolution, OpenAPI 3.1 reference-sibling conjunction
//! merging, and a resolution-step complexity budget.
//!
//! Deviations from Go:
//!
//! - Go parses with `goccy/go-yaml` `UseOrderedMap()` into `yaml.MapSlice`;
//!   the port parses with `serde_yaml` whose `Mapping` is an order-preserving
//!   `IndexMap`. Duplicate keys in one mapping are the one observable
//!   difference: Go keeps both entries (`mapLookup` returns the first),
//!   `serde_yaml` collapses them at the first position. No Go test covers
//!   duplicate keys.
//! - Go's `map[string]any` intermediates are `serde_json::Value` here;
//!   `serde_json` runs with `preserve_order`, so object key order survives
//!   the conversion (the parsed document's ordered slices keep it anyway).
//! - Go's `big.Rat` canonical keys for enum intersections are reproduced by
//!   the shortest round-trip decimal form of each number (two doubles are
//!   equal iff their shortest forms are equal, and an integer `n` formats
//!   the same as the double `float64(n)`), avoiding arbitrary-precision
//!   rationals. NaN/Inf numbers are excluded from intersections exactly
//!   like Go's `jsonNumberRat` rejection.
//! - Go's `%q` formatting of a non-string `openapi` version field is
//!   unreproducible (`%!q(int=3)`); the port quotes strings and Displays
//!   everything else. Only the `unsupported openapi version` substring is
//!   asserted by the Go tests.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};
use serde_yaml::{Mapping, Value as Yaml};

/// Go `openAPIDocument`.
pub(super) struct OpenApiDocument {
    pub servers: Vec<OpenApiServer>,
    pub paths: Vec<OpenApiPathItem>,
}

/// Go `openAPIServer`.
pub(super) struct OpenApiServer {
    pub url: String,
}

/// Go `openAPIPathItem`.
pub(super) struct OpenApiPathItem {
    pub path: String,
    pub operations: Vec<OpenApiMethodOp>,
}

/// Go `openAPIMethodOp`.
pub(super) struct OpenApiMethodOp {
    pub method: String,
    pub operation: OpenApiOperation,
}

/// Go `openAPIOperation`.
pub(super) struct OpenApiOperation {
    pub operation_id: String,
    pub summary: String,
    pub description: String,
    pub parameters: Vec<OpenApiParameter>,
    pub request_body: Option<OpenApiRequestBody>,
}

/// Go `openAPIParameter`.
#[derive(Clone)]
pub(super) struct OpenApiParameter {
    pub name: String,
    #[allow(dead_code)] // Go `In` — parsed and used for merge keys only.
    pub location: String,
    pub description: String,
    pub required: bool,
    pub schema: Value,
}

/// Go `openAPIRequestBody`.
pub(super) struct OpenApiRequestBody {
    pub properties: Vec<OpenApiProperty>,
    pub required: Vec<String>,
}

/// Go `openAPIProperty`.
pub(super) struct OpenApiProperty {
    pub name: String,
    pub schema: Value,
}

/// Go `httpMethods`.
const HTTP_METHODS: [(&str, &str); 7] = [
    ("get", "GET"),
    ("post", "POST"),
    ("put", "PUT"),
    ("patch", "PATCH"),
    ("delete", "DELETE"),
    ("head", "HEAD"),
    ("options", "OPTIONS"),
];

/// Go `maxResolveSteps`.
const MAX_RESOLVE_STEPS: i64 = 10_000;

/// Materialization budget for merged schema results. Port deviation: Go's
/// `mergedPairs` cache and merge results share substructure through
/// `yaml.MapSlice` slice headers, so a 29-level pure-ref diamond costs
/// O(levels). Owned `serde_yaml::Value`s materialize every node, so each
/// merge result is capped here (children are capped before parents build
/// on them, keeping every level O(budget)); subtrees past the budget are
/// dropped. Ordinary specs — including the Go tests' 1000-property and
/// 2000-value merges — stay far under the budget.
const MERGE_MATERIALIZE_BUDGET: usize = 16_384;

/// Depth-first materialization cap: counts value nodes and, once the
/// budget is spent, replaces the remaining subtree with an empty mapping.
fn cap_yaml_value(v: &Yaml, budget: &mut usize) -> Yaml {
    if *budget == 0 {
        return Yaml::Mapping(Mapping::new());
    }
    *budget -= 1;
    match v {
        Yaml::Mapping(m) => {
            let mut out = Mapping::with_capacity(m.len());
            for (k, val) in m {
                out.insert(k.clone(), cap_yaml_value(val, budget));
            }
            Yaml::Mapping(out)
        }
        Yaml::Sequence(s) => {
            Yaml::Sequence(s.iter().map(|item| cap_yaml_value(item, budget)).collect())
        }
        other => other.clone(),
    }
}

/// Go returns shared slice headers here; the port caps the owned copy
/// (see [`MERGE_MATERIALIZE_BUDGET`]).
fn cap_merge_result(m: Mapping) -> Mapping {
    let mut budget = MERGE_MATERIALIZE_BUDGET;
    match cap_yaml_value(&Yaml::Mapping(m), &mut budget) {
        Yaml::Mapping(out) => out,
        _ => unreachable!("mapping in, mapping out"),
    }
}

/// Go `refSiblingMode`.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum RefSiblingMode {
    #[default]
    Ignore,
    Reference,
    Schema,
}

/// Go `parseOpenAPISpec`.
pub(super) fn parse_openapi_spec(body: &[u8]) -> Result<OpenApiDocument, String> {
    let raw: Yaml =
        serde_yaml::from_slice(body).map_err(|e| format!("failed to parse OpenAPI spec: {e}"))?;
    let root = match raw.as_mapping() {
        Some(m) if !m.is_empty() => m.clone(),
        _ => return Err("failed to parse OpenAPI spec: expected object root".into()),
    };

    let has_openapi = map_lookup(&root, "openapi").is_some();
    if !has_openapi {
        if map_lookup(&root, "swagger").is_some() {
            return Err(
                "failed to parse OpenAPI spec: Swagger 2.0 is not supported (expected OpenAPI 3.x)"
                    .into(),
            );
        }
        return Err("failed to parse OpenAPI spec: missing openapi version field".into());
    }
    let raw_version = map_lookup(&root, "openapi").cloned();
    let version = raw_version
        .as_ref()
        .and_then(Yaml::as_str)
        .map(str::trim)
        .map(str::to_string);
    let supported = version.as_ref().is_some_and(|v| v.starts_with("3."));
    if !supported {
        return Err(format!(
            "failed to parse OpenAPI spec: unsupported openapi version {} (expected 3.x)",
            format_yaml_value(raw_version.as_ref())
        ));
    }
    let version = version.expect("checked above");

    let mut r = SpecResolver {
        root,
        steps: 0,
        budget_exceeded: false,
        allow_ref_siblings: is_openapi_31_or_later(&version),
        merged_pairs: HashMap::new(),
    };
    let mut doc = OpenApiDocument {
        servers: Vec::new(),
        paths: Vec::new(),
    };

    // Clone the lookups out: the resolver borrows `r` mutably while the
    // returned values are walked.
    if let Some(servers_raw) = map_lookup(&r.root, "servers").cloned() {
        if let Some(items) = servers_raw.as_sequence() {
            for item in items {
                if let Some(m) =
                    r.resolve_mapping(item, &mut HashSet::new(), RefSiblingMode::Ignore)
                {
                    if let Some(u) = map_lookup_string(&m, "url") {
                        doc.servers.push(OpenApiServer { url: u });
                    }
                }
            }
        }
    }

    if let Some(paths_raw) = map_lookup(&r.root, "paths").cloned() {
        let paths_map = r.resolve_mapping(&paths_raw, &mut HashSet::new(), RefSiblingMode::Ignore);
        if let Some(paths_map) = paths_map {
            for (key, value) in paths_map.iter() {
                let path_str = match key.as_str() {
                    Some(s) if s.starts_with('/') => s.to_string(),
                    _ => continue,
                };
                let (path_item, shared_params) = r.resolve_path_item(value, &mut HashSet::new());
                let Some(path_item) = path_item else {
                    continue;
                };
                let mut ops = Vec::new();
                for (mkey, method) in HTTP_METHODS {
                    if let Some(op_raw) = map_lookup(&path_item, mkey) {
                        let Some(op_map) =
                            r.resolve_mapping(op_raw, &mut HashSet::new(), RefSiblingMode::Ignore)
                        else {
                            continue;
                        };
                        ops.push(OpenApiMethodOp {
                            method: method.to_string(),
                            operation: r.parse_operation(&op_map, &shared_params),
                        });
                    }
                }
                doc.paths.push(OpenApiPathItem {
                    path: path_str,
                    operations: ops,
                });
            }
        }
    }

    if r.budget_exceeded {
        return Err(
            "failed to parse OpenAPI spec: reference resolution exceeded complexity limit".into(),
        );
    }

    Ok(doc)
}

/// Go `isOpenAPI31OrLater`.
fn is_openapi_31_or_later(version: &str) -> bool {
    let Some(rest) = version.strip_prefix("3.") else {
        return false;
    };
    let minor_part = rest.split('.').next().unwrap_or_default();
    let minor_part = minor_part.split('-').next().unwrap_or_default();
    minor_part.parse::<i32>().is_ok_and(|m| m >= 1)
}

/// Go `specResolver`.
struct SpecResolver {
    root: Mapping,
    steps: i64,
    budget_exceeded: bool,
    allow_ref_siblings: bool,
    /// Go `mergedPairs`: memoized merges of pure-`$ref` property pairs.
    merged_pairs: HashMap<(String, String), Mapping>,
}

impl SpecResolver {
    /// Go `consumeSteps`.
    fn consume_steps(&mut self, n: usize) -> bool {
        let n = (n.max(1)) as i64;
        self.steps += n;
        if self.steps > MAX_RESOLVE_STEPS {
            self.budget_exceeded = true;
            return false;
        }
        true
    }

    /// Go `parseOperation`.
    fn parse_operation(
        &mut self,
        op_map: &Mapping,
        shared_params: &[OpenApiParameter],
    ) -> OpenApiOperation {
        OpenApiOperation {
            operation_id: map_lookup_string(op_map, "operationId").unwrap_or_default(),
            summary: map_lookup_string(op_map, "summary").unwrap_or_default(),
            description: map_lookup_string(op_map, "description").unwrap_or_default(),
            parameters: merge_parameters(shared_params, &self.parse_parameters(op_map)),
            request_body: self.parse_request_body(op_map),
        }
    }

    /// Go `parseParameters`.
    fn parse_parameters(&mut self, container: &Mapping) -> Vec<OpenApiParameter> {
        let Some(raw) = map_lookup(container, "parameters") else {
            return Vec::new();
        };
        let Some(list) = raw.as_sequence() else {
            return Vec::new();
        };

        let mut params = Vec::with_capacity(list.len());
        for item in list {
            let Some(pm) =
                self.resolve_mapping(item, &mut HashSet::new(), RefSiblingMode::Reference)
            else {
                continue;
            };
            let name = map_lookup_string(&pm, "name").unwrap_or_default();
            let location = map_lookup_string(&pm, "in").unwrap_or_default();
            if name.is_empty() || (location != "path" && location != "query") {
                continue;
            }
            let description = map_lookup_string(&pm, "description").unwrap_or_default();
            let required = map_lookup_bool(&pm, "required").unwrap_or(false);
            let schema = match map_lookup(&pm, "schema") {
                Some(s_raw) => self.schema_to_property(s_raw),
                None => json!({"type": "string"}),
            };
            params.push(OpenApiParameter {
                name,
                location,
                description,
                required,
                schema,
            });
        }
        params
    }

    /// Go `parseRequestBody`.
    fn parse_request_body(&mut self, op_map: &Mapping) -> Option<OpenApiRequestBody> {
        let rb_raw = map_lookup(op_map, "requestBody")?;
        let rb_map =
            self.resolve_mapping(rb_raw, &mut HashSet::new(), RefSiblingMode::Reference)?;
        let content_raw = map_lookup(&rb_map, "content")?;
        let content_map =
            self.resolve_mapping(content_raw, &mut HashSet::new(), RefSiblingMode::Ignore)?;
        let json_raw = map_lookup(&content_map, "application/json")?;
        let json_map =
            self.resolve_mapping(json_raw, &mut HashSet::new(), RefSiblingMode::Ignore)?;
        let schema_raw = map_lookup(&json_map, "schema")?;
        let schema_map =
            self.resolve_mapping(schema_raw, &mut HashSet::new(), RefSiblingMode::Schema)?;
        let props_raw = map_lookup(&schema_map, "properties")?;
        let props_map =
            self.resolve_mapping(props_raw, &mut HashSet::new(), RefSiblingMode::Ignore)?;

        let mut rb = OpenApiRequestBody {
            properties: Vec::with_capacity(props_map.len()),
            required: Vec::new(),
        };
        for (key, value) in props_map.iter() {
            let Some(prop_name) = key.as_str() else {
                continue;
            };
            rb.properties.push(OpenApiProperty {
                name: prop_name.to_string(),
                schema: self.schema_to_property(value),
            });
        }
        if let Some(req_raw) = map_lookup(&schema_map, "required") {
            if let Some(req_list) = req_raw.as_sequence() {
                for item in req_list {
                    if let Some(s) = item.as_str() {
                        rb.required.push(s.to_string());
                    }
                }
            }
        }
        Some(rb)
    }

    /// Go `schemaToProperty`.
    fn schema_to_property(&mut self, raw: &Yaml) -> Value {
        let s = self.resolve_mapping(raw, &mut HashSet::new(), RefSiblingMode::Schema);
        let Some(s) = s else {
            return json!({"type": "string"});
        };

        let mut prop = Map::new();
        prop.insert("type".into(), json!(schema_type_from_map(&s)));
        if let Some(desc) = map_lookup_string(&s, "description") {
            if !desc.is_empty() {
                prop.insert("description".into(), json!(desc));
            }
        }
        if let Some(enum_raw) = map_lookup(&s, "enum") {
            if let Some(enum_slice) = enum_raw.as_sequence() {
                prop.insert(
                    "enum".into(),
                    Value::Array(enum_slice.iter().map(normalize_yaml_value).collect()),
                );
            }
        }
        if let Some(def_raw) = map_lookup(&s, "default") {
            prop.insert("default".into(), normalize_yaml_value(def_raw));
        }
        Value::Object(prop)
    }

    /// Go `resolvePathItem`.
    fn resolve_path_item(
        &mut self,
        val: &Yaml,
        visited: &mut HashSet<String>,
    ) -> (Option<Mapping>, Vec<OpenApiParameter>) {
        let Some(m) = val.as_mapping() else {
            return (None, Vec::new());
        };
        let Some(ref_str) = map_lookup_string(m, "$ref") else {
            let params = self.parse_parameters(m);
            return (Some(m.clone()), params);
        };
        let Some(ptr) = parse_local_json_pointer(&ref_str) else {
            return (None, Vec::new());
        };
        if visited.contains(&ptr) {
            return (None, Vec::new());
        }
        if !self.consume_steps(1) {
            return (None, Vec::new());
        }
        visited.insert(ptr.clone());
        let target = self.resolve_pointer(&ptr);
        let (base, base_params) = match &target {
            Some(t) => self.resolve_path_item(t, visited),
            None => (None, Vec::new()),
        };
        visited.remove(&ptr);
        let Some(mut base) = base else {
            return (None, Vec::new());
        };
        if m.len() == 1 {
            return (Some(base), base_params);
        }
        let local_params = self.parse_parameters(m);
        if !self
            .consume_steps(1 + (base.len() + m.len() + base_params.len() + local_params.len()) / 64)
        {
            return (None, Vec::new());
        }
        let merged_params = merge_parameters(&base_params, &local_params);
        for (key, value) in m.iter() {
            let Some(key_str) = key.as_str() else {
                continue;
            };
            if key_str == "$ref" || key_str == "parameters" {
                continue;
            }
            base.insert(key.clone(), value.clone());
        }
        (Some(base), merged_params)
    }

    /// Go `resolveMapping`.
    fn resolve_mapping(
        &mut self,
        val: &Yaml,
        visited: &mut HashSet<String>,
        mode: RefSiblingMode,
    ) -> Option<Mapping> {
        self.resolve_mapping_tracked(val, visited, mode).0
    }

    /// Go `resolveMappingTracked`.
    fn resolve_mapping_tracked(
        &mut self,
        val: &Yaml,
        visited: &mut HashSet<String>,
        mode: RefSiblingMode,
    ) -> (Option<Mapping>, Vec<String>, bool) {
        let Some(m) = val.as_mapping() else {
            return (None, Vec::new(), false);
        };
        let Some(ref_str) = map_lookup_string(m, "$ref") else {
            return (Some(m.clone()), Vec::new(), false);
        };
        let Some(ptr) = parse_local_json_pointer(&ref_str) else {
            return (None, Vec::new(), false);
        };
        if visited.contains(&ptr) {
            if mode == RefSiblingMode::Schema {
                return (self.resolve_shallow_schema(val), Vec::new(), true);
            }
            return (None, Vec::new(), true);
        }
        if !self.consume_steps(1) {
            return (None, Vec::new(), false);
        }
        visited.insert(ptr.clone());
        let result = self.resolve_ref_tracked(m, &ptr, visited, mode);
        visited.remove(&ptr);
        result
    }

    /// The body of [`SpecResolver::resolve_mapping_tracked`] after the
    /// pointer has been marked visited (Go's `defer delete` equivalent).
    fn resolve_ref_tracked(
        &mut self,
        m: &Mapping,
        ptr: &str,
        visited: &mut HashSet<String>,
        mode: RefSiblingMode,
    ) -> (Option<Mapping>, Vec<String>, bool) {
        let target = self.resolve_pointer(ptr);
        let (res, mut target_refs, target_trunc) = match &target {
            Some(t) => self.resolve_mapping_tracked(t, visited, mode),
            None => (None, Vec::new(), false),
        };
        let Some(res) = res else {
            return (None, Vec::new(), target_trunc);
        };
        target_refs.push(ptr.to_string());
        if !self.allow_ref_siblings || m.len() == 1 || mode == RefSiblingMode::Ignore {
            return (Some(res), target_refs, target_trunc);
        }
        if mode == RefSiblingMode::Reference {
            return (
                Some(self.apply_reference_object_siblings(&res, m)),
                target_refs,
                target_trunc,
            );
        }
        // Combine OpenAPI 3.1 siblings of $ref as a conjunction with the target.
        let (merged, merge_trunc) = self.merge_schema_slices(&res, m, visited);
        (Some(merged), target_refs, target_trunc || merge_trunc)
    }

    /// Go `applyReferenceObjectSiblings`.
    fn apply_reference_object_siblings(&mut self, target: &Mapping, ref_obj: &Mapping) -> Mapping {
        let mut out: Option<Mapping> = None;
        for (key, value) in ref_obj {
            let Some(key_str) = key.as_str() else {
                continue;
            };
            if key_str != "summary" && key_str != "description" {
                continue;
            }
            if value.as_str().is_none() {
                continue;
            }
            if out.is_none() {
                if !self.consume_steps(1 + target.len() / 64) {
                    return target.clone();
                }
                out = Some(target.clone());
            }
            out.as_mut()
                .expect("just initialized")
                .insert(Yaml::String(key_str.to_string()), value.clone());
        }
        out.unwrap_or_else(|| target.clone())
    }

    /// Go `resolveShallowSchema` / `resolveShallowSchemaWithSeen`.
    fn resolve_shallow_schema(&mut self, val: &Yaml) -> Option<Mapping> {
        self.resolve_shallow_schema_with_seen(val, &mut HashSet::new())
    }

    fn resolve_shallow_schema_with_seen(
        &mut self,
        val: &Yaml,
        seen: &mut HashSet<String>,
    ) -> Option<Mapping> {
        let m = val.as_mapping()?;
        let Some(ref_str) = map_lookup_string(m, "$ref") else {
            return Some(strip_schema_recursion_keys(m));
        };
        let ptr = parse_local_json_pointer(&ref_str)?;
        if seen.contains(&ptr) {
            return None;
        }
        if !self.consume_steps(1) {
            return None;
        }
        seen.insert(ptr.clone());
        let target = self.resolve_pointer(&ptr);
        let res = match &target {
            Some(t) => self.resolve_shallow_schema_with_seen(t, seen),
            None => None,
        };
        let Some(res) = res else {
            seen.remove(&ptr);
            return None;
        };
        if !self.allow_ref_siblings || m.len() == 1 {
            seen.remove(&ptr);
            return Some(res);
        }
        let siblings = strip_schema_recursion_keys(m);
        if siblings.is_empty() {
            seen.remove(&ptr);
            return Some(res);
        }
        let (merged, _) = self.merge_schema_slices(&res, &siblings, seen);
        seen.remove(&ptr);
        Some(merged)
    }

    /// Go `resolvePointer`.
    fn resolve_pointer(&self, ptr: &str) -> Option<Yaml> {
        if ptr.is_empty() {
            return Some(Yaml::Mapping(self.root.clone()));
        }
        let ptr = ptr.strip_prefix('/').unwrap_or(ptr);
        let mut cur = Yaml::Mapping(self.root.clone());
        for segment in ptr.split('/') {
            let segment = json_pointer_unescape(segment);
            match &cur {
                Yaml::Mapping(m) => {
                    cur = map_lookup(m, &segment)?.clone();
                }
                Yaml::Sequence(s) => {
                    let Ok(idx) = segment.parse::<usize>() else {
                        return None;
                    };
                    cur = s.get(idx)?.clone();
                }
                _ => return None,
            }
        }
        Some(cur)
    }

    /// Go `mergeRefSibling`. Returns the truncation flag.
    ///
    /// Go tracks positions in a `map[string]int` index because `yaml.MapSlice`
    /// has no key lookup; `serde_yaml::Mapping` is an IndexMap whose `insert`
    /// already updates an existing key in place and appends new keys, so the
    /// index is unnecessary here (and in the helpers below).
    fn merge_ref_sibling(
        &mut self,
        ms: &mut Mapping,
        key: &Yaml,
        val: &Yaml,
        visited: &mut HashSet<String>,
    ) -> bool {
        let Some(key_str) = key.as_str() else {
            ms.insert(key.clone(), val.clone());
            return false;
        };
        let Some(prev) = map_lookup(ms, key_str).cloned() else {
            ms.insert(key.clone(), val.clone());
            return false;
        };

        match key_str {
            "enum" => {
                if let (Some(a), Some(b)) = (prev.as_sequence(), val.as_sequence()) {
                    let merged = self.intersect_enums(a, b);
                    ms.insert(key.clone(), Yaml::Sequence(merged));
                    return false;
                }
            }
            "required" => {
                if let (Some(a), Some(b)) = (prev.as_sequence(), val.as_sequence()) {
                    let merged = self.union_any_strings(a, b);
                    ms.insert(key.clone(), Yaml::Sequence(merged));
                    return false;
                }
            }
            "properties" => {
                let (a, a_refs, a_trunc) =
                    self.resolve_mapping_tracked(&prev, visited, RefSiblingMode::Ignore);
                let (b, b_refs, b_trunc) =
                    self.resolve_mapping_tracked(val, visited, RefSiblingMode::Ignore);
                if let (Some(a), Some(b)) = (a, b) {
                    let added = mark_visited(visited, &[a_refs.clone(), b_refs.clone()]);
                    let (props, props_trunc) = self.merge_properties_map_slice(&a, &b, visited);
                    for r in added {
                        visited.remove(&r);
                    }
                    ms.insert(key.clone(), Yaml::Mapping(props));
                    return a_trunc || b_trunc || props_trunc;
                }
                return a_trunc || b_trunc;
            }
            "type" => {
                let (combined, valid, disjoint) = intersect_schema_types(&prev, val);
                if valid {
                    if let Some(combined) = combined {
                        ms.insert(key.clone(), combined);
                    }
                    return false;
                }
                if disjoint {
                    ms.insert(Yaml::String("enum".into()), Yaml::Sequence(Vec::new()));
                }
                return false;
            }
            _ => {}
        }
        ms.insert(key.clone(), val.clone());
        false
    }

    /// Go `intersectEnums`.
    fn intersect_enums(&mut self, a: &[Yaml], b: &[Yaml]) -> Vec<Yaml> {
        let mut out = Vec::new();
        if !self.consume_steps(1 + (a.len() + b.len()) / 64) {
            return out;
        }
        let in_b: HashSet<String> = b
            .iter()
            .filter_map(|item| canonical_json_key(&normalize_yaml_value(item)))
            .collect();
        let mut seen: HashSet<String> = HashSet::new();
        for item in a {
            let Some(k) = canonical_json_key(&normalize_yaml_value(item)) else {
                continue;
            };
            if !in_b.contains(&k) {
                continue;
            }
            if !seen.insert(k) {
                continue;
            }
            out.push(item.clone());
        }
        out
    }

    /// Go `unionAnyStrings`.
    fn union_any_strings(&mut self, a: &[Yaml], b: &[Yaml]) -> Vec<Yaml> {
        if !self.consume_steps(1 + (a.len() + b.len()) / 64) {
            return a.to_vec();
        }
        let mut out = Vec::with_capacity(a.len() + b.len());
        let mut seen: HashSet<String> = HashSet::new();
        for list in [a, b] {
            for item in list {
                if let Some(s) = item.as_str() {
                    if !seen.insert(s.to_string()) {
                        continue;
                    }
                }
                out.push(item.clone());
            }
        }
        out
    }

    /// Go `mergePropertiesMapSlice`.
    fn merge_properties_map_slice(
        &mut self,
        a: &Mapping,
        b: &Mapping,
        visited: &mut HashSet<String>,
    ) -> (Mapping, bool) {
        if !self.consume_steps(1 + (a.len() + b.len()) / 64) {
            return (a.clone(), false);
        }
        let mut merged = a.clone();
        let mut truncated = false;
        for (key, value) in b.iter() {
            if self.budget_exceeded {
                return (merged, truncated);
            }
            let Some(key_str) = key.as_str() else {
                merged.insert(key.clone(), value.clone());
                continue;
            };
            let Some(prev) = map_lookup(&merged, key_str).cloned() else {
                merged.insert(key.clone(), value.clone());
                continue;
            };
            let (ok_p, prev_ptr) = pure_local_ref_ptr(&prev);
            let (ok_n, next_ptr) = pure_local_ref_ptr(value);
            if ok_p
                && ok_n
                && !visited.contains(prev_ptr.as_str())
                && !visited.contains(next_ptr.as_str())
            {
                if let Some(cached) = self.merged_pairs.get(&(prev_ptr.clone(), next_ptr.clone())) {
                    // Go `merged[key] = cached` (a map value); YAML needs
                    // the value wrapper.
                    merged.insert(key.clone(), Yaml::Mapping(cached.clone()));
                    continue;
                }
            }
            let (prev_resolved, prev_refs, prev_trunc) =
                self.resolve_mapping_tracked(&prev, visited, RefSiblingMode::Schema);
            let (next_resolved, next_refs, next_trunc) =
                self.resolve_mapping_tracked(value, visited, RefSiblingMode::Schema);
            let mut sub_trunc = prev_trunc || next_trunc;
            match (prev_resolved, next_resolved) {
                (Some(p), Some(n)) => {
                    let (combined, merge_trunc) =
                        self.merge_resolved_schemas(&p, &n, &prev_refs, &next_refs, visited);
                    sub_trunc = sub_trunc || merge_trunc;
                    if ok_p && ok_n && !sub_trunc && !self.budget_exceeded {
                        self.merged_pairs
                            .insert((prev_ptr, next_ptr), combined.clone());
                    }
                    merged.insert(key.clone(), Yaml::Mapping(combined));
                }
                (Some(p), None) => {
                    merged.insert(key.clone(), Yaml::Mapping(p));
                }
                (None, Some(n)) => {
                    merged.insert(key.clone(), Yaml::Mapping(n));
                }
                (None, None) => {}
            }
            if sub_trunc {
                truncated = true;
            }
        }
        (merged, truncated)
    }

    /// Go `mergeResolvedSchemas`.
    fn merge_resolved_schemas(
        &mut self,
        a: &Mapping,
        b: &Mapping,
        a_refs: &[String],
        b_refs: &[String],
        visited: &mut HashSet<String>,
    ) -> (Mapping, bool) {
        let added = mark_visited(visited, &[a_refs.to_vec(), b_refs.to_vec()]);
        let (result, truncated) = self.merge_schema_slices(a, b, visited);
        for r in added {
            visited.remove(&r);
        }
        // Cap the materialized size: this result is cached and inserted
        // under sibling keys, so Go's slice-header sharing would otherwise
        // double the owned tree at every level (see the budget docs).
        (cap_merge_result(result), truncated)
    }

    /// Go `mergeSchemaSlices`.
    fn merge_schema_slices(
        &mut self,
        base: &Mapping,
        overlay: &Mapping,
        visited: &mut HashSet<String>,
    ) -> (Mapping, bool) {
        if !self.consume_steps(1 + (base.len() + overlay.len()) / 64) {
            return (base.clone(), false);
        }
        let mut out = base.clone();
        let mut truncated = false;
        for (key, value) in overlay.iter() {
            if self.budget_exceeded {
                break;
            }
            if key.as_str() == Some("$ref") {
                continue;
            }
            let sub_trunc = self.merge_ref_sibling(&mut out, key, value, visited);
            if sub_trunc {
                truncated = true;
            }
        }
        (out, truncated)
    }
}

/// Go `stripSchemaRecursionKeys`.
fn strip_schema_recursion_keys(m: &Mapping) -> Mapping {
    let mut out = Mapping::new();
    for (k, v) in m {
        if k.as_str().is_some_and(|k| k == "$ref" || k == "properties") {
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    out
}

/// Go `pureLocalRefPtr`.
fn pure_local_ref_ptr(val: &Yaml) -> (bool, String) {
    let Some(m) = val.as_mapping() else {
        return (false, String::new());
    };
    if m.len() != 1 {
        return (false, String::new());
    }
    let Some(ref_str) = map_lookup_string(m, "$ref") else {
        return (false, String::new());
    };
    match parse_local_json_pointer(&ref_str) {
        Some(ptr) => (true, ptr),
        None => (false, String::new()),
    }
}

/// Go `markVisited`: marks the refs, returning the undo list.
fn mark_visited(visited: &mut HashSet<String>, ref_sets: &[Vec<String>]) -> Vec<String> {
    let mut added = Vec::new();
    for refs in ref_sets {
        for r in refs {
            if visited.insert(r.clone()) {
                added.push(r.clone());
            }
        }
    }
    added
}

/// Go `schemaTypeFromMap`.
fn schema_type_from_map(m: &Mapping) -> String {
    let Some(raw) = map_lookup(m, "type") else {
        return "string".to_string();
    };
    let types = schema_type_list(raw);
    if types.is_empty() {
        return "string".to_string();
    }
    for t in &types {
        if t != "null" {
            return t.clone();
        }
    }
    types[0].clone()
}

/// Go `normalizeYAMLValue` (YAML value → plain JSON value).
pub(super) fn normalize_yaml_value(val: &Yaml) -> Value {
    match val {
        Yaml::Mapping(m) => {
            let mut out = Map::new();
            for (k, v) in m {
                out.insert(yaml_key_to_string(k), normalize_yaml_value(v));
            }
            Value::Object(out)
        }
        Yaml::Sequence(s) => Value::Array(s.iter().map(normalize_yaml_value).collect()),
        Yaml::String(s) => Value::String(s.clone()),
        Yaml::Bool(b) => Value::Bool(*b),
        Yaml::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Number(i.into())
            } else if let Some(u) = n.as_u64() {
                Value::Number(u.into())
            } else {
                // Deviation: Go keeps NaN/Inf floats (and excludes them from
                // enum intersections); serde_json cannot hold them, so the
                // port maps them to null.
                match n.as_f64().and_then(serde_json::Number::from_f64) {
                    Some(num) => Value::Number(num),
                    None => Value::Null,
                }
            }
        }
        Yaml::Null => Value::Null,
        // YAML tags/binary: Go's loader surfaces these as plain strings.
        other => Value::String(format!("{other:?}")),
    }
}

/// Mapping keys format like Go's `fmt.Sprint(item.Key)`.
fn yaml_key_to_string(k: &Yaml) -> String {
    match k {
        Yaml::String(s) => s.clone(),
        other => format!("{other:?}"),
    }
}

/// Go `asMapSlice` + `mapLookup` family.
fn map_lookup<'a>(ms: &'a Mapping, key: &str) -> Option<&'a Yaml> {
    ms.iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

fn map_lookup_string(ms: &Mapping, key: &str) -> Option<String> {
    map_lookup(ms, key)
        .and_then(Yaml::as_str)
        .map(str::to_string)
}

fn map_lookup_bool(ms: &Mapping, key: &str) -> Option<bool> {
    map_lookup(ms, key).and_then(Yaml::as_bool)
}

/// Go `buildMapSliceIndex`.
/// Go `mergeParameters`.
fn merge_parameters(shared: &[OpenApiParameter], op: &[OpenApiParameter]) -> Vec<OpenApiParameter> {
    if shared.is_empty() {
        return op.to_vec();
    }
    if op.is_empty() {
        return shared.to_vec();
    }
    let overridden: HashSet<(&str, &str)> = op
        .iter()
        .map(|p| (p.name.as_str(), p.location.as_str()))
        .collect();
    let mut merged: Vec<OpenApiParameter> = Vec::with_capacity(shared.len() + op.len());
    for p in shared {
        if !overridden.contains(&(p.name.as_str(), p.location.as_str())) {
            merged.push(p.clone());
        }
    }
    merged.extend(op.iter().cloned());
    merged
}

/// Go `jsonPointerUnescape` (single pass, `~1` → `/`, `~0` → `~`).
fn json_pointer_unescape(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    let mut chars = segment.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '~' {
            match chars.peek() {
                Some('1') => {
                    chars.next();
                    out.push('/');
                    continue;
                }
                Some('0') => {
                    chars.next();
                    out.push('~');
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

/// Go `parseLocalJSONPointer`.
fn parse_local_json_pointer(ref_str: &str) -> Option<String> {
    let frag = ref_str.strip_prefix('#')?;
    let ptr = percent_encoding::percent_decode_str(frag)
        .decode_utf8()
        .ok()?;
    if !ptr.is_empty() && !ptr.starts_with('/') {
        return None;
    }
    Some(ptr.into_owned())
}

/// Go `schemaTypeList`.
fn schema_type_list(raw: &Yaml) -> Vec<String> {
    match raw {
        Yaml::String(v) if !v.is_empty() => vec![v.clone()],
        Yaml::Sequence(items) => items
            .iter()
            .filter_map(|item| item.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Go `intersectSchemaTypes` → (combined, valid, disjoint).
fn intersect_schema_types(prev: &Yaml, next: &Yaml) -> (Option<Yaml>, bool, bool) {
    let a = schema_type_list(prev);
    let b = schema_type_list(next);
    if a.is_empty() || b.is_empty() {
        return (None, false, false);
    }
    let mut out: Vec<String> = Vec::new();
    let both_number = a.iter().any(|t| t == "number") && b.iter().any(|t| t == "number");
    for t in &a {
        if b.iter().any(|x| x == t) {
            if !out.iter().any(|x| x == t) {
                out.push(t.clone());
            }
            continue;
        }
        if !both_number
            && ((t == "number" && b.iter().any(|x| x == "integer"))
                || (t == "integer" && b.iter().any(|x| x == "number")))
            && !out.iter().any(|x| x == "integer")
        {
            out.push("integer".to_string());
        }
    }
    if out.is_empty() {
        return (None, false, true);
    }
    if out.len() == 1 {
        return (Some(Yaml::String(out[0].clone())), true, false);
    }
    (
        Some(Yaml::Sequence(out.into_iter().map(Yaml::String).collect())),
        true,
        false,
    )
}

/// Go `canonicalJSONKey` + `writeCanonicalJSONKey` + `jsonNumberRat`.
///
/// Deviation: Go builds exact `big.Rat` strings; the port uses the shortest
/// round-trip decimal form (equal numbers ⇒ equal forms, integers format
/// like their float twin). NaN/Inf → `None` (excluded), matching Go.
fn canonical_json_key(v: &Value) -> Option<String> {
    let mut b = String::new();
    if !write_canonical_json_key(&mut b, v) {
        return None;
    }
    Some(b)
}

fn write_canonical_json_key(b: &mut String, v: &Value) -> bool {
    if let Some(num) = v.as_number() {
        b.push('N');
        if let Some(i) = num.as_i64() {
            b.push_str(&i.to_string());
        } else if let Some(u) = num.as_u64() {
            b.push_str(&u.to_string());
        } else {
            // serde_json numbers are always finite (NaN/Inf normalize to
            // null upstream), so as_f64 cannot fail here.
            let f = num.as_f64().expect("JSON numbers are finite");
            if f == 0.0 {
                // Normalize -0.0 like Go's big.Rat (whose RatString is "0").
                b.push('0');
            } else {
                b.push_str(&f.to_string());
            }
        }
        b.push(';');
        return true;
    }

    match v {
        Value::Null => {
            b.push_str("Z;");
            true
        }
        Value::Bool(val) => {
            b.push(if *val { 'T' } else { 'F' });
            b.push(';');
            true
        }
        Value::String(val) => {
            b.push('S');
            b.push_str(&val.len().to_string());
            b.push(':');
            b.push_str(val);
            b.push(';');
            true
        }
        Value::Array(val) => {
            b.push('A');
            b.push_str(&val.len().to_string());
            b.push('[');
            for elem in val {
                if !write_canonical_json_key(b, elem) {
                    return false;
                }
            }
            b.push(']');
            true
        }
        Value::Object(val) => {
            let mut keys: Vec<&String> = val.keys().collect();
            keys.sort();
            b.push('O');
            b.push_str(&keys.len().to_string());
            b.push('{');
            for k in keys {
                b.push_str(&k.len().to_string());
                b.push(':');
                b.push_str(k);
                b.push('=');
                if !write_canonical_json_key(b, &val[k]) {
                    return false;
                }
            }
            b.push('}');
            true
        }
        // Unreachable: every number is handled by the `as_number` branch
        // above (mirrors Go's `jsonNumberRat` pre-check).
        Value::Number(_) => true,
    }
}

/// Go's `%q`-ish rendering of a YAML value in the unsupported-version error.
fn format_yaml_value(v: Option<&Yaml>) -> String {
    match v {
        Some(Yaml::String(s)) => format!("\"{s}\""),
        Some(other) => format!("{other:?}"),
        None => String::new(),
    }
}
