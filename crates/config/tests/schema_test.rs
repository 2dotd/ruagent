//! JSON-schema validation tests for the repo-root `agent-schema.json`,
//! ported from docker-agent `pkg/config/schema_test.go` (9 of 11 tests) and
//! `pkg/config/evaluators_test.go` (#2 `TestEvaluatorHookSchemaEventRestrictions`,
//! #3 `TestEvaluatorSchemaRejectsInvalidDefinitions`).
//!
//! The schema is copied unchanged from docker-agent (draft-07); validation
//! goes through the `jsonschema` crate (0.33, the newest release whose MSRV
//! fits the workspace's 1.80) in place of Go's `xeipuuv/gojsonschema`. YAML
//! fixtures decode to `serde_json::Value` first, mirroring Go's
//! `yaml.Unmarshal(buf, &raw any)`.
//!
//! | Go test | Rust test |
//! |---|---|
//! | TestJsonSchemaWorksForExamples | `json_schema_works_for_examples` |
//! | TestJsonSchemaRejectsZeroAgents | `json_schema_rejects_zero_agents` |
//! | TestJsonSchemaRejectsMalformedCapabilities | `json_schema_rejects_malformed_capabilities` |
//! | TestJsonSchemaAcceptsAudioVideoCapabilities | `json_schema_accepts_audio_video_capabilities` |
//! | TestJsonSchemaRejectsMalformedOutputCapabilities | `json_schema_rejects_malformed_output_capabilities` |
//! | TestJsonSchemaAcceptsOutputCapabilities | `json_schema_accepts_output_capabilities` |
//! | TestJsonSchemaOpenAPIMaxOutputBytes | `json_schema_openapi_max_output_bytes` |
//! | TestSchemaMatchesGoTypes | `schema_matches_rust_types` (adapted — see its docs) |
//! | TestJsonSchemaRejectsNonPositiveContextWindow | `json_schema_rejects_non_positive_context_window` |
//! | TestEvaluatorHookSchemaEventRestrictions | `evaluator_hook_schema_event_restrictions` |
//! | TestEvaluatorSchemaRejectsInvalidDefinitions | `evaluator_schema_rejects_invalid_definitions` |
//!
//! Not ported here: `TestLoadOpenAPIMaxOutputBytes` (Load-level; already
//! ported in `tests/examples_schema.rs`) and `TestHCLBlockRulesCoverSchemaMaps`
//! (ruagent has no HCL converter yet).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// Repo-root `agent-schema.json`, two levels above this crate's manifest dir
/// (Go: `schemaFile = "../../agent-schema.json"`).
fn schema_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agent-schema.json")
}

fn load_schema() -> Value {
    let data = std::fs::read(schema_path()).expect("read repo-root agent-schema.json");
    serde_json::from_slice(&data).expect("parse agent-schema.json as JSON")
}

/// Compiles the schema fresh per test, mirroring Go's per-test
/// `gojsonschema.NewSchema`. Format assertions are off to match gojsonschema,
/// which does not validate `format` by default — e.g. the `${...}` template
/// URLs in the examples would otherwise fail the schema's `format: uri`.
fn validator() -> jsonschema::Validator {
    let schema = load_schema();
    jsonschema::Validator::options()
        .should_validate_formats(false)
        .build(&schema)
        .expect("compile agent-schema.json")
}

/// YAML fixture → JSON document (Go: `yaml.Unmarshal([]byte(tt.yaml), &raw)`).
fn yaml_doc(yaml: &str) -> Value {
    serde_yaml::from_str(yaml).unwrap_or_else(|e| panic!("parse YAML fixture:\n{yaml}→ {e}"))
}

/// Validation errors as strings (Go: `result.Errors()`).
fn errors_of(validator: &jsonschema::Validator, doc: &Value) -> Vec<String> {
    validator.iter_errors(doc).map(|e| e.to_string()).collect()
}

/// TestJsonSchemaWorksForExamples — every copied docker-agent example must
/// validate against the schema. `.hcl` examples are converted to YAML first,
/// as in Go.
#[test]
fn json_schema_works_for_examples() {
    let validator = validator();
    let files = collect_examples();
    assert!(
        !files.is_empty(),
        "examples not copied into testdata/examples"
    );

    let mut failures = Vec::new();
    for file in &files {
        let mut buf =
            std::fs::read(file).unwrap_or_else(|e| panic!("read {}: {e}", file.display()));
        if file.extension().is_some_and(|ext| ext == "hcl") {
            buf = ruagent_config::hcl::to_yaml(&buf, &file.display().to_string())
                .unwrap_or_else(|e| panic!("convert {}: {e}", file.display()));
        }
        // The crate's own document parser resolves YAML merge keys (`<<`) the
        // way goccy does while decoding; the schema describes the merged
        // document.
        let parsed = ruagent_config::strict::parse_document(&buf)
            .unwrap_or_else(|e| panic!("parse {}: {e}", file.display()));
        let doc = serde_json::to_value(&parsed)
            .unwrap_or_else(|e| panic!("convert to JSON {}: {e}", file.display()));
        if !validator.is_valid(&doc) {
            failures.push(format!(
                "{}: {}",
                file.display(),
                errors_of(&validator, &doc).join("; ")
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "examples do not match schema:\n{}",
        failures.join("\n")
    );
}

/// Walks testdata/examples the way Go's `collectExamples` walks `examples/`
/// (node_modules skipped, sorted for deterministic failure output).
fn collect_examples() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name != "node_modules") {
                    walk(&path, out);
                }
            } else if path
                .extension()
                .is_some_and(|ext| ext == "yaml" || ext == "yml" || ext == "hcl")
            {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/examples"),
        &mut files,
    );
    files.sort();
    files
}

/// TestHCLBlockRulesCoverSchemaMaps — every top-level schema property shaped
/// like a keyed map (has `additionalProperties`) needs a label-keyed HCL
/// block rule.
#[test]
fn hcl_block_rules_cover_schema_maps() {
    let root = load_schema();
    let covered = ruagent_config::hcl::label_keyed_map_out_keys();
    let props = root["properties"].as_object().expect("root properties");
    let mut checked = 0;
    for (name, prop) in props {
        if prop.get("additionalProperties").is_none() {
            continue;
        }
        checked += 1;
        assert!(
            covered.contains(name.as_str()),
            "top-level schema map {name:?} has no matching label-keyed rule in ruagent_config::hcl"
        );
    }
    assert!(checked > 0, "schema has no top-level keyed maps");
}

/// TestJsonSchemaRejectsZeroAgents — pins the runtime's "at least one agent"
/// invariant at the schema level: root `required: ["agents"]` plus
/// `agents.minProperties: 1`.
#[test]
fn json_schema_rejects_zero_agents() {
    let validator = validator();
    for (name, yaml) in [
        ("agents omitted entirely", "version: \"12\"\n"),
        ("agents is an empty map", "version: \"12\"\nagents: {}\n"),
    ] {
        let doc = yaml_doc(yaml);
        assert!(
            !validator.is_valid(&doc),
            "expected schema to reject config with {name}: {}",
            errors_of(&validator, &doc).join("; ")
        );
    }
}

/// TestJsonSchemaRejectsMalformedCapabilities — capability override fields are
/// strictly boolean; a string value must fail schema validation rather than
/// silently coercing.
#[test]
fn json_schema_rejects_malformed_capabilities() {
    let validator = validator();
    let base = r#"version: "15"
models:
  m:
    provider: openai
    model: gpt-4o
    capabilities:
{}
agents:
  root:
    model: m
    instruction: hi
"#;
    for (name, field) in [
        ("image not boolean", "      image: \"yes\"\n"),
        ("pdf not boolean", "      pdf: \"yes\"\n"),
        ("audio not boolean", "      audio: \"yes\"\n"),
        ("video not boolean", "      video: \"yes\"\n"),
    ] {
        let doc = yaml_doc(&base.replace("{}", field));
        assert!(
            !validator.is_valid(&doc),
            "expected schema to reject a non-boolean {name}: {}",
            errors_of(&validator, &doc).join("; ")
        );
    }
}

/// TestJsonSchemaAcceptsAudioVideoCapabilities — the audio/video capability
/// override fields validate, individually and together with image/pdf.
#[test]
fn json_schema_accepts_audio_video_capabilities() {
    let validator = validator();
    let doc = yaml_doc(
        r#"version: "15"
models:
  m:
    provider: openai
    model: gpt-4o
    capabilities:
      image: true
      pdf: true
      audio: true
      video: true
agents:
  root:
    model: m
    instruction: hi
"#,
    );
    assert!(
        validator.is_valid(&doc),
        "expected schema to accept audio/video capabilities: {}",
        errors_of(&validator, &doc).join("; ")
    );
}

/// TestJsonSchemaRejectsMalformedOutputCapabilities — same strictness for
/// `output_capabilities.image`.
#[test]
fn json_schema_rejects_malformed_output_capabilities() {
    let validator = validator();
    let doc = yaml_doc(
        r#"version: "15"
models:
  m:
    provider: google
    model: gemini-2.5-flash-image
    output_capabilities:
      image: "yes"
agents:
  root:
    model: m
    instruction: hi
"#,
    );
    assert!(
        !validator.is_valid(&doc),
        "expected schema to reject a non-boolean output_capabilities.image: {}",
        errors_of(&validator, &doc).join("; ")
    );
}

/// TestJsonSchemaAcceptsOutputCapabilities — `output_capabilities.image`
/// validates true/false/omitted; unknown keys are rejected
/// (`additionalProperties: false`).
#[test]
fn json_schema_accepts_output_capabilities() {
    let validator = validator();
    let base = r#"version: "15"
models:
  m:
    provider: google
    model: gemini-2.5-flash-image
    output_capabilities:
{}
agents:
  root:
    model: m
    instruction: hi
"#;
    for (name, field, valid) in [
        ("image true", "      image: true\n", true),
        ("image false", "      image: false\n", true),
        ("image omitted (empty block)", "      {}\n", true),
        ("unknown key", "      video: true\n", false),
    ] {
        let doc = yaml_doc(&base.replace("{}", field));
        assert_eq!(
            valid,
            validator.is_valid(&doc),
            "output_capabilities {name}: {}",
            errors_of(&validator, &doc).join("; ")
        );
    }
}

/// TestJsonSchemaOpenAPIMaxOutputBytes — `max_output_bytes` is accepted only
/// on openapi toolsets and only as a non-negative integer; fractional,
/// string, negative values and other tool types are rejected.
#[test]
fn json_schema_openapi_max_output_bytes() {
    let validator = validator();
    struct Case {
        name: &'static str,
        tool_type: Option<&'static str>,
        value: Option<Value>,
        valid: bool,
    }
    let cases = [
        Case {
            name: "omitted",
            tool_type: Some("openapi"),
            value: None,
            valid: true,
        },
        Case {
            name: "disabled",
            tool_type: Some("openapi"),
            value: Some(json!(0)),
            valid: true,
        },
        Case {
            name: "positive",
            tool_type: Some("openapi"),
            value: Some(json!(1024)),
            valid: true,
        },
        Case {
            name: "negative",
            tool_type: Some("openapi"),
            value: Some(json!(-1)),
            valid: false,
        },
        Case {
            name: "fractional",
            tool_type: Some("openapi"),
            value: Some(json!(1.5)),
            valid: false,
        },
        Case {
            name: "string",
            tool_type: Some("openapi"),
            value: Some(json!("1024")),
            valid: false,
        },
        Case {
            name: "shell zero",
            tool_type: Some("shell"),
            value: Some(json!(0)),
            valid: false,
        },
        Case {
            name: "fetch positive",
            tool_type: Some("fetch"),
            value: Some(json!(1024)),
            valid: false,
        },
        Case {
            name: "missing type",
            tool_type: None,
            value: Some(json!(0)),
            valid: false,
        },
    ];
    for case in cases {
        let mut toolset = serde_json::Map::new();
        if let Some(tool_type) = case.tool_type {
            toolset.insert("type".to_string(), json!(tool_type));
        }
        if case.tool_type == Some("openapi") {
            toolset.insert(
                "url".to_string(),
                json!("https://api.example.com/spec.yaml"),
            );
        }
        if let Some(value) = case.value {
            toolset.insert("max_output_bytes".to_string(), value);
        }
        let toolset = Value::Object(toolset);
        let configs = [
            (
                "inline",
                json!({ "agents": { "root": { "toolsets": [toolset.clone()] } } }),
            ),
            (
                "named",
                json!({
                    "agents": { "root": { "use_toolsets": ["api"] } },
                    "toolsets": { "api": toolset },
                }),
            ),
        ];
        for (config_name, config) in configs {
            assert_eq!(
                case.valid,
                validator.is_valid(&config),
                "{config_name} {}: {}",
                case.name,
                errors_of(&validator, &config).join("; ")
            );
        }
    }
}

/// TestSchemaMatchesGoTypes — every serialized field of the mapped Rust
/// config structs has a corresponding property in agent-schema.json (and vice
/// versa), preventing silent schema/type drift.
///
/// Go reflects over `json:"..."` tags; Rust has no runtime reflection for
/// serde, so this port extracts field names from the latest-module source
/// (`src/latest/types.rs`, `src/latest/flex.rs`): a field's JSON key is its
/// `#[serde(rename = "...")]` value when present, else the Rust field name.
/// Fields serde never serializes (`#[serde(skip)]`, `#[serde(skip_serializing)]`)
/// are excluded — they are outside the schema's contract (the analogue of Go
/// skipping `json:"-"` and untagged fields; e.g. `AgentConfig::name` is
/// runtime bookkeeping set while decoding `Agents`).
#[test]
fn schema_matches_rust_types() {
    let root = load_schema();
    let sources = [
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/latest/types.rs"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/latest/flex.rs"),
    ];
    let rust_fields = serde_fields::struct_json_fields(&sources);

    // Definitions that map 1:1 to a struct: (schema definition name, Rust
    // struct name).
    let definitions = [
        ("AgentConfig", "AgentConfig"),
        ("FallbackConfig", "FallbackConfig"),
        ("HarnessConfig", "HarnessConfig"),
        ("EvaluatorConfig", "EvaluatorConfig"),
        ("EvaluatorPolicy", "EvaluatorPolicy"),
        ("ModelConfig", "ModelConfig"),
        ("Metadata", "Metadata"),
        ("ProviderConfig", "ProviderConfig"),
        ("Toolset", "Toolset"),
        ("Remote", "Remote"),
        ("ScriptShellToolConfig", "ScriptShellToolConfig"),
        ("PostEditConfig", "PostEditConfig"),
        ("PermissionsConfig", "PermissionsConfig"),
        ("RuntimeDefaults", "RuntimeDefaults"),
        ("BudgetConfig", "BudgetConfig"),
        ("HooksConfig", "HooksConfig"),
        ("HookMatcherConfig", "HookMatcherConfig"),
        ("HookDefinition", "HookDefinition"),
        ("RoutingRule", "RoutingRule"),
        ("ApiConfig", "APIToolConfig"),
    ];

    // Inline schemas nested inside a parent: (Rust struct, message name, path
    // from a top-level definition; "*" derefs an array's items).
    let inlines = [
        (
            "StructuredOutput",
            "StructuredOutput (AgentConfig.structured_output)",
            &["AgentConfig", "structured_output"][..],
        ),
        ("RAGConfig", "RAGConfig", &["RAGConfig"][..]),
        (
            "RAGToolConfig",
            "RAGToolConfig (RAGConfig.tool)",
            &["RAGConfig", "tool"][..],
        ),
        (
            "RAGResultsConfig",
            "RAGResultsConfig (RAGConfig.results)",
            &["RAGConfig", "results"][..],
        ),
        (
            "RAGFusionConfig",
            "RAGFusionConfig (RAGConfig.results.fusion)",
            &["RAGConfig", "results", "fusion"][..],
        ),
        (
            "RAGRerankingConfig",
            "RAGRerankingConfig (RAGConfig.results.reranking)",
            &["RAGConfig", "results", "reranking"][..],
        ),
        (
            "RAGChunkingConfig",
            "RAGChunkingConfig (RAGConfig.strategies[].chunking)",
            &["RAGConfig", "strategies", "*", "chunking"][..],
        ),
    ];

    // (message name, Rust struct name, schema subschema) — root first, then
    // the 1:1 definitions, then the inlines. Go iterates maps in random
    // order; this order is deterministic.
    let mut entries: Vec<(&str, &str, Value)> =
        vec![("Config (top-level)", "Config", root.clone())];
    for (def_name, rust_struct) in definitions {
        let def = root
            .pointer(&format!("/definitions/{def_name}"))
            .unwrap_or_else(|| panic!("schema definition {def_name:?} not found"));
        entries.push((def_name, rust_struct, def.clone()));
    }
    for (rust_struct, name, path) in inlines {
        let def = navigate_schema(&root, path);
        entries.push((name, rust_struct, def.clone()));
    }

    let mut failures = Vec::new();
    for (name, rust_struct, def) in entries {
        let fields = rust_fields
            .get(rust_struct)
            .unwrap_or_else(|| panic!("rust struct {rust_struct} not found in latest source"));
        let props = schema_properties(&def);
        let missing_in_schema: Vec<_> = fields.difference(&props).cloned().collect();
        let missing_in_rust: Vec<_> = props.difference(fields).cloned().collect();
        if !missing_in_schema.is_empty() {
            failures.push(format!(
                "{name}: rust struct has JSON fields not present in the schema: {missing_in_schema:?}"
            ));
        }
        if !missing_in_rust.is_empty() {
            failures.push(format!(
                "{name}: schema has properties not present in the rust struct: {missing_in_rust:?}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "schema/type drift:\n{}",
        failures.join("\n")
    );
}

/// Top-level property names of a schema subschema (Go: `schemaProperties` —
/// does not follow `$ref` on individual properties).
fn schema_properties(def: &Value) -> BTreeSet<String> {
    def.get("properties")
        .and_then(|props| props.as_object())
        .map(|props| props.keys().cloned().collect())
        .unwrap_or_default()
}

/// Follows a `#/definitions/Foo` `$ref`; returns the receiver unchanged when
/// there is no (resolvable) `$ref` (Go: `jsonSchema.resolveRef`).
fn resolve_ref<'a>(schema: &'a Value, root: &'a Value) -> &'a Value {
    let Some(Value::String(r)) = schema.get("$ref") else {
        return schema;
    };
    let Some(name) = r.strip_prefix("#/definitions/") else {
        return schema;
    };
    root.pointer(&format!("/definitions/{name}"))
        .unwrap_or(schema)
}

/// Walks from a top-level definition through nested properties
/// (Go: `navigateSchema`; `"*"` derefs an array's `items`).
fn navigate_schema<'a>(root: &'a Value, path: &[&str]) -> &'a Value {
    assert!(!path.is_empty());
    let mut cur = root
        .pointer(&format!("/definitions/{}", path[0]))
        .unwrap_or_else(|| panic!("definition {:?} not found", path[0]));
    cur = resolve_ref(cur, root);
    for &segment in &path[1..] {
        if segment == "*" {
            let items = cur
                .get("items")
                .unwrap_or_else(|| panic!("expected items schema at {path:?}"));
            cur = resolve_ref(items, root);
        } else {
            let prop = cur
                .get("properties")
                .and_then(|props| props.get(segment))
                .unwrap_or_else(|| panic!("property {segment:?} not found at {path:?}"));
            cur = resolve_ref(prop, root);
        }
    }
    cur
}

/// TestJsonSchemaRejectsNonPositiveContextWindow — the model-level
/// `context_window` is a positive integer (schema: `type: integer,
/// minimum: 1`); zero, negative and string values are rejected.
///
/// Go round-trips through JSON because its raw YAML loader does not enforce
/// numeric bounds; `serde_yaml → serde_json::Value` is already JSON-typed, so
/// the same check applies directly. (The parse-level counterpart
/// `tests/examples_schema.rs::context_window_non_positive_rejected_via_parse`
/// stays as a complement.)
#[test]
fn json_schema_rejects_non_positive_context_window() {
    let validator = validator();
    let base = r#"version: "16"
models:
  m:
    provider: openai
    model: gpt-4o
    context_window: {}
agents:
  root:
    model: m
    instruction: hi
"#;
    for (name, value, valid) in [
        ("positive is accepted", "32768", true),
        ("zero is rejected", "0", false),
        ("negative is rejected", "-1", false),
        ("string is rejected", "\"big\"", false),
    ] {
        let doc = yaml_doc(&base.replace("{}", value));
        assert_eq!(
            valid,
            validator.is_valid(&doc),
            "context_window {value} ({name}): {}",
            errors_of(&validator, &doc).join("; ")
        );
    }
}

/// TestEvaluatorHookSchemaEventRestrictions — evaluator hooks are allowed
/// only on `tool_guard`; the guard/lifecycle events pin non-evaluator hook
/// shapes and reject evaluator hooks.
#[test]
fn evaluator_hook_schema_event_restrictions() {
    let validator = validator();
    let hook = json!({
        "type": "evaluator",
        "evaluator": "risk",
        "evaluator_policy": {
            "decisions": { "true": "ask" },
            "min_probability": 0.9,
            "fallback": "ask",
        },
    });
    for event in [
        "tool_guard",
        "pre_tool_use",
        "permission_request",
        "session_start",
        "prompt_file_guard",
        "skill_content_guard",
    ] {
        // session_start / prompt_file_guard / skill_content_guard take a bare
        // hook list; tool-matched events take matcher blocks.
        let hooks = if matches!(
            event,
            "session_start" | "prompt_file_guard" | "skill_content_guard"
        ) {
            json!([hook.clone()])
        } else {
            json!([{ "hooks": [hook.clone()] }])
        };
        let mut hooks_map = serde_json::Map::new();
        hooks_map.insert(event.to_string(), hooks);
        let cfg = json!({
            "agents": {
                "root": {
                    "model": "openai/gpt-5-mini",
                    "hooks": Value::Object(hooks_map),
                }
            }
        });
        assert_eq!(
            event == "tool_guard",
            validator.is_valid(&cfg),
            "{event}: {}",
            errors_of(&validator, &cfg).join("; ")
        );
    }
}

/// TestEvaluatorSchemaRejectsInvalidDefinitions — `choice` requires
/// `choices`, `boolean` rejects `choices`/`levels`, `score` requires ≥2
/// levels (schema `EvaluatorConfig` conditional rules).
#[test]
fn evaluator_schema_rejects_invalid_definitions() {
    let validator = validator();
    for definition in [
        r#"{"provider":"typesafe","model":"jev","type":"choice","instructions":"Assess"}"#,
        r#"{"provider":"typesafe","model":"jev","type":"boolean","instructions":"Assess","choices":{"a":"","b":""}}"#,
        r#"{"provider":"typesafe","model":"jev","type":"score","instructions":"Assess","levels":["Only"]}"#,
    ] {
        let def: Value =
            serde_json::from_str(definition).expect("definition fixtures are valid JSON");
        // 1:1 with Go — note the Go wrapper also omits the schema-required
        // "agents", so this assertion alone would hold regardless of the
        // evaluator rules.
        let bare = json!({ "evaluators": { "test": def.clone() } });
        assert!(!validator.is_valid(&bare), "{definition}");
        // Strengthened: with a schema-valid agents block present (and a
        // control: a valid boolean definition passes the same wrapper), each
        // invalid definition must still be rejected by the evaluator rules
        // themselves — the test cannot pass vacuously.
        let wrapped = json!({
            "agents": { "root": { "model": "openai/gpt-5-mini" } },
            "evaluators": { "test": def },
        });
        assert!(
            !validator.is_valid(&wrapped),
            "{definition} rejected only because agents is missing?"
        );
    }
    let control = json!({
        "provider": "typesafe",
        "model": "jev",
        "type": "boolean",
        "instructions": "Assess",
    });
    let cfg = json!({
        "agents": { "root": { "model": "openai/gpt-5-mini" } },
        "evaluators": { "test": control },
    });
    assert!(
        validator.is_valid(&cfg),
        "control (valid boolean evaluator) must pass the wrapper: {}",
        errors_of(&validator, &cfg).join("; ")
    );
}

/// Source-level extraction of serde-serialized field names — see
/// `schema_matches_rust_types` for the rules.
mod serde_fields {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;

    /// Returns `{struct name: {JSON keys}}` for every named-field struct in
    /// the given Rust sources.
    pub(super) fn struct_json_fields(sources: &[PathBuf]) -> BTreeMap<String, BTreeSet<String>> {
        let mut out = BTreeMap::new();
        for source in sources {
            let text = std::fs::read_to_string(source)
                .unwrap_or_else(|e| panic!("read {}: {e}", source.display()));
            parse_structs(&text, &mut out);
        }
        out
    }

    fn parse_structs(text: &str, out: &mut BTreeMap<String, BTreeSet<String>>) {
        let mut current: Option<(String, BTreeSet<String>)> = None;
        let mut attrs: Vec<String> = Vec::new();
        let mut multi_line_attr = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if multi_line_attr {
                attrs.push(trimmed.to_string());
                multi_line_attr = !trimmed.ends_with(")]");
                continue;
            }
            if trimmed.starts_with("//") || trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with("#[") {
                attrs.push(trimmed.to_string());
                multi_line_attr = !trimmed.ends_with(")]");
                continue;
            }
            if let Some((name, mut fields)) = current.take() {
                // Inside a struct body.
                if trimmed == "}" {
                    out.insert(name, fields);
                    attrs.clear();
                    continue;
                }
                if let Some(field) = field_name(trimmed) {
                    let attr_text = attrs.join(" ");
                    if !never_serialized(&attr_text) {
                        fields.insert(serde_rename(&attr_text).unwrap_or(field));
                    }
                    attrs.clear();
                }
                current = Some((name, fields));
                continue;
            }
            // Struct declaration: named-field structs only (`pub struct Name {`);
            // tuple/unit structs carry no serializable field names.
            if let Some(rest) = trimmed.strip_prefix("pub struct ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if rest.contains('{') {
                    current = Some((name, BTreeSet::new()));
                    attrs.clear();
                }
            }
        }
    }

    /// `pub [vis] field: Type,` → field name (raw idents like `r#type` are
    /// un-prefixed). None for non-field lines.
    fn field_name(trimmed: &str) -> Option<String> {
        let rest = trimmed.strip_prefix("pub")?;
        let rest = match rest.strip_prefix('(') {
            Some(after) => {
                let (_, after) = after.split_once(')')?;
                after
            }
            None => rest,
        };
        let rest = rest.trim_start();
        let mut ident_raw = String::new();
        for c in rest.chars() {
            // Accept the `r#` raw-identifier prefix (`pub r#type: String`).
            if c.is_alphanumeric()
                || c == '_'
                || (c == '#' && (ident_raw.is_empty() || ident_raw == "r"))
            {
                ident_raw.push(c);
            } else {
                break;
            }
        }
        if ident_raw.is_empty() {
            return None;
        }
        let ident = ident_raw
            .strip_prefix("r#")
            .unwrap_or(&ident_raw)
            .to_string();
        let after = &rest[ident_raw.len()..];
        if !after.starts_with(':') {
            return None;
        }
        Some(ident)
    }

    /// True when the accumulated attributes contain a bare `skip` or
    /// `skip_serializing` token (such fields never appear in the serialized
    /// form the schema describes). `skip_serializing_if` /
    /// `skip_deserializing` do not count — those fields still serialize.
    fn never_serialized(attr_text: &str) -> bool {
        attr_text
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|token| token == "skip" || token == "skip_serializing")
    }

    /// Value of `rename = "..."` in the accumulated attributes, if any.
    fn serde_rename(attr_text: &str) -> Option<String> {
        const KEY: &str = "rename";
        let mut search_from = 0;
        while let Some(rel) = attr_text[search_from..].find(KEY) {
            let start = search_from + rel;
            let after = &attr_text[start + KEY.len()..];
            // Skip longer keys such as `rename_all`.
            if after.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                search_from = start + KEY.len();
                continue;
            }
            if let Some(after) = after.trim_start().strip_prefix('=') {
                if let Some(rest) = after.trim_start().strip_prefix('"') {
                    if let Some(end) = rest.find('"') {
                        return Some(rest[..end].to_string());
                    }
                }
            }
            search_from = start + KEY.len();
        }
        None
    }
}
