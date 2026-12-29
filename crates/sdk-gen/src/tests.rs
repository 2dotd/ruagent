//! Ports of `typescript_test.go`, `zod_test.go`, `schema_test.go` and
//! `toolsets_test.go`, plus byte-for-byte checks against the published
//! package (`testdata/published`, copied from docker-agent sdk/typescript).

use std::collections::HashSet;
use std::path::Path;

use pretty_assertions::assert_eq;
use serde_json::{json, Value};

use crate::names::{camel_name, pascal_name};
use crate::schema::{parse_toolsets_ts, toolsets_with_args};
use crate::zod::{zod_of, TOOLSETS_FILE, TOOL_ARGS_FILE};
use crate::*;

fn testdata(p: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join(p)
}

fn read(p: &str) -> String {
    std::fs::read_to_string(testdata(p)).unwrap()
}

fn def(name: &str, schema: Value) -> Def {
    Def {
        name: name.into(),
        module: "sample".into(),
        schema,
    }
}

/// The defs Go's builder derives from `SampleEvent` & co.
/// (typescript_test.go), as JSON Schema: embedded structs flattened, a
/// shadowed field required, `omitempty`/`omitzero`/pointers optional or
/// nullable, `,string` options as strings, `time.Duration` as nanoseconds,
/// `[]byte` as base64 string, `json.Marshaler` via override.
fn sample_defs() -> Vec<Def> {
    let src = "sdk/typescript/gen/typescript_test.go";
    vec![
        def(
            UNION_NAME,
            json!({"description": "Any event streamed by a session, discriminated by `type`.", "oneOf": [{"$ref": "#/$defs/SampleEvent"}]}),
        ),
        def(
            "SampleCustom",
            json!({"type": "string", "$comment": format!("{src} SampleCustom")}),
        ),
        def(
            "SampleEvent",
            json!({
                "type": "object",
                "properties": {
                    "timestamp": {"type": "string"},
                    "extra": {"type": "string"},
                    "type": {"const": "sample"},
                    "agent_name": {"type": "string"},
                    "items": {"type": ["array", "null"], "items": {"$ref": "#/$defs/SampleItem"}},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "next": {"$ref": "#/$defs/SampleItem"},
                    "parent": {"oneOf": [{"$ref": "#/$defs/SampleItem"}, {"type": "null"}]},
                    "meta": {"type": ["object", "null"]},
                    "kind": {"$ref": "#/$defs/SampleKind"},
                    "wait": {"type": "integer", "description": "Nanoseconds."},
                    "raw": {"type": "string"},
                    "count": {"type": "string"},
                    "ratio": {"type": ["string", "null"]},
                    "nested": {"type": "object", "properties": {"depth": {"type": "integer"}}, "required": ["depth"]},
                    "always": {"$ref": "#/$defs/SampleItem"},
                    "maybe": {"$ref": "#/$defs/SampleItem"},
                    "custom": {"$ref": "#/$defs/SampleCustom"},
                    "untyped": true,
                    "NoTag": {"type": "boolean"}
                },
                "$comment": format!("{src} SampleEvent"),
                "required": ["timestamp", "type", "agent_name", "items", "parent", "meta", "kind", "count", "ratio", "nested", "always", "custom", "untyped", "NoTag"]
            }),
        ),
        def(
            "SampleItem",
            json!({"type": "object", "properties": {"children": {"type": "array", "items": {"$ref": "#/$defs/SampleItem"}}}, "$comment": format!("{src} SampleItem")}),
        ),
        def(
            "SampleKind",
            json!({"type": "string", "$comment": format!("{src} SampleKind"), "enum": ["a", "it's b", "c", "ad", ""]}),
        ),
    ]
}

// ---- typescript_test.go ----

#[test]
fn emit_typescript_golden() {
    let files = emit_typescript(&sample_defs()).unwrap();
    assert_eq!(files.keys().collect::<Vec<_>>(), ["sample.ts"]);
    assert_eq!(files["sample.ts"], read("sample.ts.golden"));
}

#[test]
fn emit_index_lists_files_sorted() {
    let got = emit_index(&Files::from([
        ("b.ts".into(), String::new()),
        ("a.ts".into(), String::new()),
    ]));
    assert_eq!(
        got,
        format!("{HEADER}export * from './a.ts';\nexport * from './b.ts';\n")
    );
}

#[test]
fn add_files_rejects_collisions() {
    let mut files = Files::from([("tools.ts".into(), "types".into())]);
    let err = add_files(&mut files, Files::from([("tools.ts".into(), "zod".into())])).unwrap_err();
    assert!(err.message.contains("two emitters write tools.ts"));
    add_files(
        &mut files,
        Files::from([("toolArgs.ts".into(), "zod".into())]),
    )
    .unwrap();
}

#[test]
fn emit_typescript_rejects_unsupported_schemas() {
    let d = Def {
        name: "X".into(),
        module: "x".into(),
        schema: json!({"allOf": [{"type": "string"}]}),
    };
    assert_eq!(
        emit_typescript(&[d]).unwrap_err().kind,
        ErrorKind::UnsupportedSchema
    );
}

#[test]
fn emit_typescript_imports_cross_module_refs_and_wraps_long_unions() {
    let defs = vec![
        Def {
            name: "A".into(),
            module: "a".into(),
            schema: json!({"type": "object", "properties": {"b": {"$ref": "#/$defs/B"}}, "required": ["b"]}),
        },
        Def {
            name: "B".into(),
            module: "b".into(),
            schema: json!({"enum": ["aaaaaaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbbbbbbbbbbb", "cccccccccccccccccccccccc", "dddddddddddddddddd"]}),
        },
    ];
    let files = emit_typescript(&defs).unwrap();
    assert_eq!(
        files["a.ts"],
        format!(
            "{HEADER}\nimport type {{ B }} from './b.ts';\n\nexport interface A {{\n  b: B;\n}}\n"
        )
    );
    assert!(files["b.ts"]
        .contains("export type B =\n  | 'aaaaaaaaaaaaaaaaaaaa'\n  | 'bbbbbbbbbbbbbbbbbbbbbbbbb'"));
    let unknown = Def {
        name: "C".into(),
        module: "c".into(),
        schema: json!({"$ref": "#/$defs/Nope"}),
    };
    assert!(emit_typescript(&[unknown])
        .unwrap_err()
        .message
        .contains("unknown def"));
}

// TestBuildFailsLoudly: the reflection builder is not ported (see the
// module docs); its Rust counterpart is `defs_from_document`.
#[test]
fn defs_from_document_requires_known_module() {
    let doc = json!({"$defs": {"X": {"type": "string", "$comment": "pkg/unknown/x.go X"}}});
    assert!(defs_from_document(&doc)
        .unwrap_err()
        .message
        .contains("has no output module"));
    assert!(defs_from_document(&json!({})).is_err());
    assert_eq!(
        module_for_comment("pkg/config/latest/types.go Toolset"),
        Some("config")
    );
    assert_eq!(
        module_for_comment("pkg/runtime/inspection/x.go Y"),
        Some("runtime")
    );
}

// ---- zod_test.go ----

#[test]
fn zod_of_table() {
    let cases: &[(&str, &str)] = &[
        (r#"{"type":"string","description":"ignored"}"#, "z.string()"),
        (r#"{"type":"string","minLength":1,"maxLength":3}"#, "z.string().min(1).max(3)"),
        (r#"{"type":"integer","minimum":1,"maximum":300}"#, "z.int().min(1).max(300)"),
        (r#"{"type":"number","exclusiveMinimum":0,"exclusiveMaximum":1}"#, "z.number().gt(0).lt(1)"),
        (r#"{"type":["null","integer"]}"#, "z.int().nullable()"),
        (r#"{"type":["string","boolean"]}"#, "z.union([z.string(), z.boolean()])"),
        (r#"{"type":"string","enum":["a","b"]}"#, "z.enum(['a', 'b'])"),
        (r#"{"enum":["a",1]}"#, "z.union([z.literal('a'), z.literal(1)])"),
        (r#"{"const":"x"}"#, "z.literal('x')"),
        (r#"{"const":1,"type":"integer","description":"ignored"}"#, "z.literal(1)"),
        (r#"{"type":"array","items":{"type":"string"},"minItems":1}"#, "z.array(z.string()).min(1)"),
        (r#"{}"#, "z.unknown()"),
        (r#"{"type":"object","additionalProperties":true}"#, "z.record(z.string(), z.unknown())"),
        (r#"{"type":"object","additionalProperties":{"type":"integer"}}"#, "z.record(z.string(), z.int())"),
        (r#"{"type":"object","additionalProperties":false}"#, "z.strictObject({})"),
        (r#"{"anyOf":[{"type":"string"},{"type":"null"}]}"#, "z.union([z.string(), z.null()])"),
        (
            r#"{"type":"object","properties":{"b":{"type":"string"},"a":{"type":"boolean"},"$k":{"type":"string"}},"required":["b"],"additionalProperties":false}"#,
            "z.strictObject({\n  b: z.string(),\n  a: z.boolean().optional(),\n  $k: z.string().optional(),\n})",
        ),
        (
            r#"{"type":"object","properties":{"a-b":{"type":"object","properties":{"c":{"type":"string"}},"required":["c"]}}}"#,
            "z.looseObject({\n  'a-b': z.looseObject({\n    c: z.string(),\n  }).optional(),\n})",
        ),
    ];
    for (schema, want) in cases {
        let s: Value = serde_json::from_str(schema).unwrap();
        assert_eq!(zod_of(&s, "").unwrap(), *want, "{schema}");
    }
}

#[test]
fn zod_of_fails_on_unsupported_schemas() {
    for schema in [
        r##"{"$ref":"#/$defs/X"}"##,
        r#"{"allOf":[{"type":"string"}]}"#,
        r#"{"not":{"type":"string"}}"#,
        r#"{"type":"string","pattern":"^a$"}"#,
        r#"{"type":"string","format":"date-time"}"#,
        r#"{"type":"array","uniqueItems":true}"#,
        r#"{"type":"object","patternProperties":{"^a":{}}}"#,
        r#"{"type":"object","properties":{"a":{"type":"string"}},"additionalProperties":{"type":"string"}}"#,
        r#"{"type":"object","properties":{"a":{"type":"string"}},"required":["b"]}"#,
        r#"{"type":"object","properties":{"a":{"type":"string","pattern":"x"}}}"#,
        r#"{"type":"object","required":["a"]}"#,
        r#"{"type":"object","required":["a"],"additionalProperties":false}"#,
        r#"{"const":"x","minLength":1}"#,
        r#"{"const":"x","type":"integer"}"#,
        r#"{"enum":["a"],"type":"integer"}"#,
        r#"{"enum":["a"],"maxLength":1}"#,
        r#"{"anyOf":[{"type":"string"}],"type":"string"}"#,
        r#"{"oneOf":[{"type":"string"}],"minLength":1}"#,
    ] {
        let s: Value = serde_json::from_str(schema).unwrap();
        assert_eq!(
            zod_of(&s, "").map_err(|e| e.kind),
            Err(ErrorKind::UnsupportedZod),
            "{schema}"
        );
    }
}

fn toolset(name: &str, tool: &str, params: Value) -> ToolsetInfo {
    ToolsetInfo {
        name: name.into(),
        tools: vec![ToolInfo {
            name: tool.into(),
            params,
        }],
    }
}

#[test]
fn unique_tool_args_rejects_conflicting_schemas() {
    let mut ts = vec![
        toolset("a", "read", json!({"type": "string"})),
        toolset("b", "read", json!({"type": "integer"})),
    ];
    assert!(unique_tool_args(&ts)
        .unwrap_err()
        .message
        .contains("takes different arguments"));
    ts[1].tools[0].params = json!({"type": "string"});
    assert_eq!(unique_tool_args(&ts).unwrap().len(), 1);
}

#[test]
fn emit_zod_rejects_name_collisions() {
    let ts = vec![toolset("shell", "shell", json!({}))];
    let args = unique_tool_args(&ts).unwrap();
    let taken = HashSet::from(["ShellArgs".to_string()]);
    assert!(emit_zod(&ts, &args, &taken)
        .unwrap_err()
        .message
        .contains("ShellArgs is exported twice"));
    let console = vec![ToolsetInfo {
        name: "console".into(),
        tools: ts[0].tools.clone(),
    }];
    assert!(emit_zod(&console, &args, &HashSet::new())
        .unwrap_err()
        .message
        .contains("console shadows a global"));
    let files = emit_zod(&ts, &args, &HashSet::new()).unwrap();
    assert!(files[TOOL_ARGS_FILE].contains("export const ShellArgsSchema = z.unknown();"));
    assert!(files[TOOLSETS_FILE].contains("export const shell = ['shell'] as const;"));
}

#[test]
fn names() {
    assert_eq!(
        pascal_name("search_remote_mcp_servers"),
        "SearchRemoteMCPServers"
    );
    assert_eq!(pascal_name("lsp_workspace_symbols"), "LSPWorkspaceSymbols");
    assert_eq!(pascal_name("open_url"), "OpenURL");
    assert_eq!(camel_name("open_url"), "openURL");
    assert_eq!(camel_name("mcp_catalog"), "mcpCatalog");
    assert_eq!(camel_name("shell"), "shell");
}

// ---- schema_test.go / toolsets_test.go, against the published package ----

fn published() -> (Vec<Def>, Vec<ToolsetInfo>) {
    let api: Value =
        serde_json::from_str(&read("published/schemas/docker-agent.schema.json")).unwrap();
    let args: Value =
        serde_json::from_str(&read("published/schemas/tool-args.schema.json")).unwrap();
    let lists = parse_toolsets_ts(&read("published/generated/toolsets.ts"));
    (
        defs_from_document(&api).unwrap(),
        toolsets_with_args(&lists, &args).unwrap(),
    )
}

#[test]
fn generate_is_deterministic() {
    let (defs, ts) = published();
    assert!(generate(&defs, &ts).unwrap() == generate(&defs, &ts).unwrap());
}

/// The compatibility contract: regenerating from the published schemas
/// reproduces every published file byte-for-byte.
#[test]
fn regenerates_published_package_byte_for_byte() {
    let (defs, ts) = published();
    let out = generate(&defs, &ts).unwrap();
    let dir = testdata("published/generated");
    let mut published: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    published.sort();
    assert_eq!(out.sources.keys().cloned().collect::<Vec<_>>(), published);
    for (name, content) in &out.sources {
        assert!(
            *content == read(&format!("published/generated/{name}")),
            "{name} differs from the published file"
        );
    }
    for (name, content) in &out.schemas {
        assert!(
            *content == read(&format!("published/schemas/{name}")),
            "{name} differs from the published file"
        );
    }
}

#[test]
fn every_rust_event_is_in_the_union() {
    // Go TestEveryEventIsInTheUnion, checked against the Rust runtime's wire
    // tags so a new ruagent event without an SDK type is caught.
    let (defs, _) = published();
    let by_name: std::collections::HashMap<&str, &Value> =
        defs.iter().map(|d| (d.name.as_str(), &d.schema)).collect();
    let union = by_name[UNION_NAME];
    let sdk: HashSet<String> = union["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let name = r["$ref"].as_str().unwrap().trim_start_matches("#/$defs/");
            by_name[name]["properties"]["type"]["const"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    let missing: Vec<&str> = ruagent_runtime::runtime::event::EVENT_TYPES
        .iter()
        .copied()
        .filter(|t| !sdk.contains(*t) && !RUST_ONLY_EVENTS.contains(t))
        .collect();
    assert!(
        missing.is_empty(),
        "runtime events missing from the SDK union: {missing:?}"
    );
}

/// Ruagent events with no docker-agent SDK type yet (ledgered).
const RUST_ONLY_EVENTS: &[&str] = &[];

#[test]
fn toolset_lists_cover_every_tool_arg() {
    // Go TestEveryBuiltinToolNameIsGenerated: each argument schema belongs
    // to a listed tool and vice versa.
    let (_, ts) = published();
    let args = unique_tool_args(&ts).unwrap();
    let api: Value =
        serde_json::from_str(&read("published/schemas/tool-args.schema.json")).unwrap();
    assert_eq!(args.len(), api["$defs"].as_object().unwrap().len());
}

#[test]
fn canonical_encoding_matches_jsonschema_go() {
    let s = json!({"required": ["a"], "$comment": "c", "properties": {"z": {}, "a": {"not": true}}, "type": "object", "x-extra": 1, "description": "<&>"});
    let c = schema::canonical(&s);
    assert_eq!(
        schema::canonical_json(&c),
        "{\n  \"type\": \"object\",\n  \"properties\": {\n    \"z\": true,\n    \"a\": false\n  },\n  \"$comment\": \"c\",\n  \"description\": \"\\u003c\\u0026\\u003e\",\n  \"required\": [\n    \"a\"\n  ],\n  \"x-extra\": 1\n}"
    );
}

#[test]
fn write_dir_replaces_stale_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("old.ts"), "x").unwrap();
    std::fs::write(dir.path().join("keep.md"), "x").unwrap();
    write_dir(
        dir.path(),
        ".ts",
        &Files::from([("new.ts".into(), "y".into())]),
    )
    .unwrap();
    assert!(!dir.path().join("old.ts").exists());
    assert!(dir.path().join("keep.md").exists());
    assert!(write_dir(
        dir.path(),
        ".ts",
        &Files::from([("bad.json".into(), String::new())])
    )
    .is_err());
}

// ---- toolsets.go collectToolsets, against the Rust toolsets ----

/// Known differences between ruagent's builtin toolsets and the published
/// SDK (owned by the tools crates); see docs/port/sdk-gen.md. Anything not
/// listed fails the test, so new drift is caught.
fn known_drift() -> Vec<String> {
    std::fs::read_to_string(testdata("toolset-drift.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

fn drift_key(d: &crate::toolsets::Drift) -> String {
    use crate::toolsets::Drift::*;
    match d {
        MissingToolset(n) => format!("missing-toolset {n}"),
        ExtraToolset(n) => format!("extra-toolset {n}"),
        ToolNames { toolset, .. } => format!("tool-names {toolset}"),
        Arguments { tool } => format!("arguments {tool}"),
    }
}

#[tokio::test]
async fn rust_toolsets_match_the_published_sdk() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ruagent_core::Context::background();
    let rust =
        crate::toolsets::collect_toolsets(&ctx, &crate::toolsets::default_specs(), dir.path())
            .await
            .unwrap();
    let (_, published) = published();
    let known = known_drift();
    let fresh: Vec<String> = crate::toolsets::drift(&rust, &published)
        .iter()
        .filter(|d| !known.contains(&drift_key(d)))
        .map(|d| format!("{} ({d:?})", drift_key(d)))
        .collect();
    assert!(
        fresh.is_empty(),
        "new toolset drift vs the published SDK:\n{}",
        fresh.join("\n")
    );
}

#[test]
fn params_schema_strips_prose_and_defaults_to_no_arguments() {
    let p = crate::toolsets::params_schema(
        &json!({"type": "object", "description": "x", "properties": {"a": {"type": "string", "description": "d", "items": {"title": "t"}}}}),
    );
    assert_eq!(
        p,
        json!({"type": "object", "properties": {"a": {"type": "string", "items": {}}}})
    );
    assert_eq!(
        crate::toolsets::params_schema(&Value::Null),
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    );
}
