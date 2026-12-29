//! Port of `pkg/tools/builtin/lsp/lsp_test.go`.
//!
//! Go fakes a live session by assigning `handler.cmd = exec.Command("true")`;
//! the port sets `Conn::active` (the field that stands for `cmd != nil`).

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn ctx() -> Context {
    Context::background()
}

fn new_tool(command: &str, working_dir: &str) -> Arc<LspToolSet> {
    LspToolSet::new(command, Vec::new(), Vec::new(), working_dir, None)
}

async fn fake_live(tool: &LspToolSet) {
    tool.handler.initialized.store(true, Ordering::Release);
    tool.handler.conn.lock().await.active = true;
}

fn loc(uri: &str, line: i64, character: i64) -> LspLocation {
    LspLocation {
        uri: uri.into(),
        range: LspRange {
            start: LspPosition { line, character },
            end: LspPosition::default(),
        },
    }
}

fn diag(line: i64, severity: i64, message: &str) -> LspDiagnostic {
    LspDiagnostic {
        range: LspRange {
            start: LspPosition { line, character: 0 },
            end: LspPosition::default(),
        },
        severity,
        message: message.into(),
        ..Default::default()
    }
}

fn all_names() -> Vec<&'static str> {
    vec![
        TOOL_NAME_LSP_WORKSPACE,
        TOOL_NAME_LSP_HOVER,
        TOOL_NAME_LSP_DEFINITION,
        TOOL_NAME_LSP_REFERENCES,
        TOOL_NAME_LSP_DOCUMENT_SYMBOLS,
        TOOL_NAME_LSP_WORKSPACE_SYMBOLS,
        TOOL_NAME_LSP_DIAGNOSTICS,
        TOOL_NAME_LSP_RENAME,
        TOOL_NAME_LSP_CODE_ACTIONS,
        TOOL_NAME_LSP_FORMAT,
        TOOL_NAME_LSP_CALL_HIERARCHY,
        TOOL_NAME_LSP_TYPE_HIERARCHY,
        TOOL_NAME_LSP_IMPLEMENTATIONS,
        TOOL_NAME_LSP_SIGNATURE_HELP,
        TOOL_NAME_LSP_INLAY_HINTS,
    ]
}

// Go TestNew.
#[test]
fn new_builds_a_handler() {
    let tool = LspToolSet::new("gopls", Vec::new(), Vec::new(), "/tmp", None);
    assert_eq!(tool.handler.command, "gopls");
}

// Go TestLSPTool_Tools: exactly the 15 tools, no protocol extras.
#[tokio::test]
async fn tools_lists_every_lsp_tool() {
    let tool = new_tool("gopls", "/tmp");
    let tools = tool.tools(&ctx()).await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    for name in all_names() {
        assert!(names.contains(&name), "Expected tool {name} to be present");
    }
    assert_eq!(tools.len(), all_names().len());
}

// Go TestLSPTool_ToolDescriptions.
#[tokio::test]
async fn tool_descriptions_are_meaningful() {
    let tool = new_tool("gopls", "/tmp");
    for t in tool.tools(&ctx()).await.unwrap() {
        assert!(
            t.description.len() > 50,
            "Tool {} should have a meaningful description, got: {}",
            t.name,
            t.description
        );
    }
}

// Go TestLSPTool_Instructions.
#[test]
fn instructions_explain_the_tools() {
    let instructions = new_tool("gopls", "/tmp").instructions();
    for want in [
        "Stateless",
        "lsp_hover",
        "lsp_definition",
        "lsp_references",
        "1-based",
    ] {
        assert!(instructions.contains(want), "missing {want}");
    }
}

// Go TestFormatLocation: 0-based wire positions print 1-based.
#[test]
fn format_location_is_one_based() {
    let mut l = loc("file:///home/user/project/main.go", 9, 4);
    l.range.end = LspPosition {
        line: 9,
        character: 10,
    };
    assert_eq!(format_location(&l), "- /home/user/project/main.go:10:5");
}

// Go TestFormatLocations_Single.
#[test]
fn format_locations_single() {
    let data = serde_json::to_string(&loc("file:///test.go", 0, 0)).unwrap();
    assert!(format_locations(&data).contains("/test.go:1:1"));
}

// Go TestFormatLocations_Array.
#[test]
fn format_locations_array() {
    let data = serde_json::to_string(&vec![loc("file:///a.go", 0, 0), loc("file:///b.go", 5, 10)])
        .unwrap();
    let result = format_locations(&data);
    assert!(result.contains("Found 2 location(s)"));
    assert!(result.contains("/a.go:1:1"));
    assert!(result.contains("/b.go:6:11"));
}

// Go TestFormatSymbols_SymbolInformation.
#[test]
fn format_symbols_symbol_information() {
    let symbols = vec![
        LspSymbolInformation {
            name: "MyFunction".into(),
            kind: 12,
            location: loc("file:///test.go", 10, 0),
            container_name: "main".into(),
        },
        LspSymbolInformation {
            name: "MyVariable".into(),
            kind: 13,
            location: loc("file:///test.go", 5, 0),
            container_name: String::new(),
        },
    ];
    let result = format_symbols(&serde_json::to_string(&symbols).unwrap());
    assert!(result.contains("Function MyFunction"));
    assert!(result.contains("[in main]"));
    assert!(result.contains("Variable MyVariable"));
}

// Go TestFormatDiagnostics.
#[test]
fn format_diagnostics_lists_severity_and_line() {
    let result = format_diagnostics(
        "/test.go",
        &[
            diag(10, 1, "undefined: foo"),
            diag(20, 2, "unused variable"),
        ],
    );
    assert!(result.contains("Diagnostics for /test.go"));
    assert!(result.contains("[Error] Line 11: undefined: foo"));
    assert!(result.contains("[Warning] Line 21: unused variable"));
}

// Go TestSymbolKindName.
#[test]
fn symbol_kind_names() {
    for (kind, want) in [
        (1, "File"),
        (5, "Class"),
        (6, "Method"),
        (12, "Function"),
        (13, "Variable"),
        (23, "Struct"),
        (99, "Kind99"),
    ] {
        assert_eq!(symbol_kind_name(kind), want);
    }
}

// Go TestDiagnosticSeverityName.
#[test]
fn diagnostic_severity_names() {
    for (sev, want) in [
        (1, "Error"),
        (2, "Warning"),
        (3, "Info"),
        (4, "Hint"),
        (5, "Unknown"),
    ] {
        assert_eq!(diagnostic_severity_name(sev), want);
    }
}

// Go TestFormatHoverContents.
#[test]
fn format_hover_contents_shapes() {
    assert_eq!(format_hover_contents(&json!("hello")), "hello");
    assert_eq!(
        format_hover_contents(&json!({"value": "type info here"})),
        "type info here"
    );
    let result = format_hover_contents(&json!(["first", "second"]));
    assert!(result.contains("first"));
    assert!(result.contains("second"));
}

// Go TestLSPHandler_NotInitialized_AutoInitializes: the call tries to start
// the server and reports the initialization failure.
#[tokio::test]
async fn not_initialized_auto_initializes() {
    let tool = new_tool("nonexistent-lsp-server", "/tmp");
    let result = tool
        .handler
        .hover(
            &ctx(),
            PositionArgs {
                file: "/tmp/test.go".into(),
                line: 1,
                character: 1,
            },
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("LSP initialization failed"),
        "{}",
        result.output
    );
}

// Go TestLSPHandler_GetDiagnostics_NoDiagnostics.
#[tokio::test]
async fn get_diagnostics_without_diagnostics() {
    let tool = new_tool("gopls", "/tmp");
    fake_live(&tool).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir
        .path()
        .join("nonexistent.go")
        .to_string_lossy()
        .to_string();
    tool.handler
        .open_files
        .write()
        .unwrap()
        .insert(path_to_uri(&file), 1);

    let result = tool
        .handler
        .get_diagnostics(&ctx(), FileArgs { file })
        .await;
    assert!(!result.is_error);
    assert!(result.output.contains("No diagnostics"));
}

// Go TestLSPHandler_GetDiagnostics_WithDiagnostics.
#[tokio::test]
async fn get_diagnostics_with_diagnostics() {
    let tool = new_tool("gopls", "/tmp");
    fake_live(&tool).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("test.go").to_string_lossy().to_string();
    let uri = path_to_uri(&file);
    tool.handler
        .diagnostics
        .write()
        .unwrap()
        .insert(uri.clone(), vec![diag(5, 1, "test error")]);
    tool.handler.open_files.write().unwrap().insert(uri, 1);

    let result = tool
        .handler
        .get_diagnostics(&ctx(), FileArgs { file })
        .await;
    assert!(!result.is_error);
    assert!(result.output.contains("test error"));
}

fn publish(uri: &str, diagnostics: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "method": "textDocument/publishDiagnostics",
        "params": {"uri": uri, "diagnostics": diagnostics},
    }))
    .unwrap()
}

// Go TestProcessNotification_Diagnostics.
#[test]
fn process_notification_stores_diagnostics() {
    let tool = new_tool("gopls", "/tmp");
    tool.handler.process_notification(&publish(
        "file:///test.go",
        json!([{
            "range": {"start": {"line": 10, "character": 0}, "end": {"line": 10, "character": 5}},
            "severity": 1,
            "message": "test diagnostic",
        }]),
    ));
    let diags = tool.handler.diagnostics.read().unwrap();
    let got = diags.get("file:///test.go").expect("diagnostics stored");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].message, "test diagnostic");
}

// Go TestLSPHandler_Stop_NotStarted.
#[tokio::test]
async fn stop_not_started() {
    new_tool("gopls", "/tmp").stop(&ctx()).await.unwrap();
}

// Go TestDetectLanguageID (25 subcases).
#[test]
fn detect_language_ids() {
    for (path, want) in [
        ("main.go", "go"),
        ("app.py", "python"),
        ("index.js", "javascript"),
        ("component.jsx", "javascriptreact"),
        ("app.ts", "typescript"),
        ("component.tsx", "typescriptreact"),
        ("lib.rs", "rust"),
        ("main.c", "c"),
        ("app.cpp", "cpp"),
        ("Main.java", "java"),
        ("app.rb", "ruby"),
        ("index.php", "php"),
        ("Program.cs", "csharp"),
        ("app.swift", "swift"),
        ("Main.kt", "kotlin"),
        ("config.yaml", "yaml"),
        ("config.yml", "yaml"),
        ("data.json", "json"),
        ("index.html", "html"),
        ("styles.css", "css"),
        ("script.sh", "shellscript"),
        ("README.md", "markdown"),
        ("Dockerfile", "dockerfile"),
        ("Makefile", "makefile"),
        ("unknown.xyz", "plaintext"),
    ] {
        assert_eq!(detect_language_id(path), want, "{path}");
    }
}

// Go TestLSPTool_HandlesFile.
#[test]
fn handles_file_follows_file_types() {
    let all = new_tool("gopls", "/tmp");
    for f in ["main.go", "app.py", "anything.txt"] {
        assert!(all.handles_file(f));
    }

    let filtered = new_tool("gopls", "/tmp");
    filtered.set_file_types(vec![".go".into(), ".mod".into()]);
    assert!(filtered.handles_file("main.go"));
    assert!(filtered.handles_file("go.mod"));
    assert!(!filtered.handles_file("app.py"));
    assert!(!filtered.handles_file("index.js"));

    let no_dot = new_tool("gopls", "/tmp");
    no_dot.set_file_types(vec!["go".into(), "py".into()]);
    assert!(no_dot.handles_file("main.go"));
    assert!(no_dot.handles_file("app.py"));
    assert!(!no_dot.handles_file("index.js"));
}

// Go TestPathToURI.
#[test]
fn path_to_uri_is_a_file_uri() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project").join("main.go");
    let uri = path_to_uri(&path.to_string_lossy());
    assert!(
        uri.starts_with("file:///"),
        "expected file:/// prefix, got {uri:?}"
    );
    assert!(!uri.contains('\\'), "URI must not contain backslashes");
    let parsed = url::Url::parse(&uri).expect("pathToURI must produce a parseable URI");
    assert_eq!(parsed.scheme(), "file");
}

// Go TestPathToURI_RoundTrip.
#[test]
fn path_to_uri_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let base = crate::support::ignore::lexical_abs(dir.path());
    for path in [
        base.join("main.go"),
        base.join("dir with spaces").join("my file.go"),
        base.join("issue#42").join("a#b.go"),
    ] {
        let uri = path_to_uri(&path.to_string_lossy());
        assert!(
            !uri.contains(' '),
            "spaces must be percent-encoded in {uri:?}"
        );
        assert!(!uri.contains('#'), "'#' must be percent-encoded in {uri:?}");
        assert_eq!(uri_to_path(&uri).unwrap(), path);
    }
}

fn from_slash(p: &str) -> std::path::PathBuf {
    if std::path::MAIN_SEPARATOR == '\\' {
        p.replace('/', "\\").into()
    } else {
        p.into()
    }
}

// Go TestURIToPath (6 subcases).
#[test]
fn uri_to_path_cases() {
    for (name, uri, want) in [
        (
            "unix path",
            "file:///home/user/main.go",
            "/home/user/main.go",
        ),
        (
            "windows drive",
            "file:///C:/Users/dev/main.go",
            "C:/Users/dev/main.go",
        ),
        (
            "windows drive as authority",
            "file://C:/Users/dev/main.go",
            "C:/Users/dev/main.go",
        ),
        (
            "percent encoding",
            "file:///home/user/my%20file%23v2.go",
            "/home/user/my file#v2.go",
        ),
        (
            "unc path",
            "file://server/share/main.go",
            "//server/share/main.go",
        ),
        (
            "localhost authority",
            "file://localhost/etc/hosts",
            "/etc/hosts",
        ),
    ] {
        assert_eq!(uri_to_path(uri).unwrap(), from_slash(want), "{name}");
    }
}

// Go TestURIToPath_Errors (5 subcases).
#[test]
fn uri_to_path_errors() {
    for (name, uri) in [
        ("non-file scheme", "https://example.com/main.go"),
        ("plain path", "/home/user/main.go"),
        ("empty", ""),
        ("no path", "file:"),
        ("legacy backslash form", r"file://C:\Users\dev\main.go"),
    ] {
        assert!(uri_to_path(uri).is_err(), "{name}: {uri:?}");
    }
}

// Go TestURIToDisplayPath.
#[test]
fn uri_to_display_path_cases() {
    assert_eq!(
        uri_to_display_path("file:///home/user/my%20file.go"),
        "/home/user/my file.go"
    );
    assert_eq!(
        uri_to_display_path("file:///C:/Users/dev/main.go"),
        "C:/Users/dev/main.go"
    );
    assert_eq!(
        uri_to_display_path("untitled:Untitled-1"),
        "untitled:Untitled-1"
    );
}

// Go TestLSPHandler_IsFileOpen.
#[test]
fn is_file_open_tracks_open_files() {
    let tool = new_tool("gopls", "/tmp");
    assert!(!tool.handler.is_file_open("file:///test.go"));
    tool.handler
        .open_files
        .write()
        .unwrap()
        .insert("file:///test.go".into(), 1);
    assert!(tool.handler.is_file_open("file:///test.go"));
    assert!(!tool.handler.is_file_open("file:///other.go"));
}

// Go TestLSPHandler_DiagnosticsVersion.
#[test]
fn diagnostics_version_increments() {
    let tool = new_tool("gopls", "/tmp");
    assert_eq!(tool.handler.diagnostics_version.load(Ordering::SeqCst), 0);
    tool.handler
        .process_notification(&publish("file:///test.go", json!([])));
    assert_eq!(tool.handler.diagnostics_version.load(Ordering::SeqCst), 1);
}

// Go TestPositionArgs_SimplifiedParameters.
#[test]
fn position_args_are_flat() {
    let args: PositionArgs =
        serde_json::from_str(r#"{"file": "/path/to/file.go", "line": 42, "character": 15}"#)
            .unwrap();
    assert_eq!(args.file, "/path/to/file.go");
    assert_eq!(args.line, 42);
    assert_eq!(args.character, 15);
}

// Go TestReferencesArgs_DefaultIncludeDeclaration.
#[test]
fn references_args_include_declaration_is_optional() {
    let args: ReferencesArgs =
        serde_json::from_str(r#"{"file": "/path/to/file.go", "line": 10, "character": 5}"#)
            .unwrap();
    assert_eq!(args.file, "/path/to/file.go");
    assert_eq!(args.line, 10);
    assert_eq!(args.character, 5);
    assert_eq!(args.include_declaration, None);

    let args: ReferencesArgs = serde_json::from_str(
        r#"{"file": "/path/to/file.go", "line": 10, "character": 5, "include_declaration": false}"#,
    )
    .unwrap();
    assert_eq!(args.include_declaration, Some(false));
}

// Go TestWorkspaceSymbolsArgs_EmptyQuery.
#[test]
fn workspace_symbols_args_allow_empty_query() {
    let args: WorkspaceSymbolsArgs = serde_json::from_str(r#"{"query": ""}"#).unwrap();
    assert!(args.query.is_empty());
}

fn lines(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn edit(sl: i64, sc: i64, el: i64, ec: i64, text: &str) -> LspTextEdit {
    LspTextEdit {
        range: LspRange {
            start: LspPosition {
                line: sl,
                character: sc,
            },
            end: LspPosition {
                line: el,
                character: ec,
            },
        },
        new_text: text.into(),
    }
}

// Go TestApplyTextEdit_SingleLineReplacement.
#[test]
fn apply_text_edit_single_line() {
    let got = apply_text_edit(
        &lines(&["hello world", "foo bar", "baz qux"]),
        &edit(1, 4, 1, 7, "replaced"),
    );
    assert_eq!(got, lines(&["hello world", "foo replaced", "baz qux"]));
}

// Go TestApplyTextEdit_MultiLineReplacement.
#[test]
fn apply_text_edit_multi_line() {
    let got = apply_text_edit(
        &lines(&["line 0", "line 1", "line 2", "line 3"]),
        &edit(1, 5, 2, 5, "REPLACED"),
    );
    assert_eq!(got, lines(&["line 0", "line REPLACED2", "line 3"]));
}

// Go TestApplyTextEdit_InsertNewLine.
#[test]
fn apply_text_edit_insert_new_line() {
    let got = apply_text_edit(
        &lines(&["hello", "world"]),
        &edit(0, 5, 0, 5, "\nnew line\n"),
    );
    assert_eq!(got, lines(&["hello", "new line", "", "world"]));
}

// Go TestApplyTextEdit_ThroughEnd: the result never aliases the input.
#[test]
fn apply_text_edit_through_end() {
    for end_line in [1, 5] {
        let input = lines(&["hello", "world"]);
        let mut got = apply_text_edit(&input, &edit(0, 0, end_line, 5, ""));
        assert_eq!(got, lines(&[""]));
        got[0] = "changed".into();
        assert_eq!(input, lines(&["hello", "world"]));
    }
}

// Go TestApplyTextEdit_NegativePositions: no panic on negative wire values.
#[test]
fn apply_text_edit_negative_positions() {
    let input = lines(&["hello world", "foo bar", "baz qux"]);
    for e in [edit(-1, -1, -1, -1, "x"), edit(0, -3, -2, 0, "y")] {
        let _ = apply_text_edit(&input, &e);
    }
}

// Go TestFormatCodeActions_Empty.
#[test]
fn format_code_actions_empty() {
    assert_eq!(
        format_code_actions("/path/to/file.go", 42, "[]"),
        "No code actions available for /path/to/file.go:42"
    );
}

// Go TestFormatCodeActions_WithActions.
#[test]
fn format_code_actions_with_actions() {
    let result = format_code_actions(
        "/path/to/file.go",
        42,
        r#"[{"title": "Add import", "kind": "quickfix", "isPreferred": true}, {"title": "Extract function", "kind": "refactor.extract"}]"#,
    );
    assert!(result.contains("Available code actions for /path/to/file.go:42:"));
    assert!(result.contains("[quickfix] Add import (preferred)"));
    assert!(result.contains("[refactor.extract] Extract function"));
}

// Go TestFormatIncomingCalls_Empty.
#[test]
fn format_incoming_calls_empty() {
    assert_eq!(
        format_incoming_calls("myFunc", "[]"),
        "No incoming calls to 'myFunc'"
    );
}

// Go TestFormatIncomingCalls_WithCalls.
#[test]
fn format_incoming_calls_with_calls() {
    let calls = r#"[{
        "from": {
            "name": "caller",
            "kind": 12,
            "uri": "file:///path/to/caller.go",
            "range": {"start": {"line": 10, "character": 0}, "end": {"line": 10, "character": 10}},
            "selectionRange": {"start": {"line": 10, "character": 0}, "end": {"line": 10, "character": 10}}
        },
        "fromRanges": [{"start": {"line": 15, "character": 0}, "end": {"line": 15, "character": 10}}]
    }]"#;
    let result = format_incoming_calls("myFunc", calls);
    assert!(result.contains("Incoming calls to 'myFunc':"));
    assert!(result.contains("Function caller"));
    assert!(result.contains("/path/to/caller.go:11"));
}

// Go TestFormatOutgoingCalls_Empty.
#[test]
fn format_outgoing_calls_empty() {
    assert_eq!(
        format_outgoing_calls("myFunc", "[]"),
        "No outgoing calls from 'myFunc'"
    );
}

// Go TestFormatTypeHierarchy_Empty.
#[test]
fn format_type_hierarchy_empty() {
    assert_eq!(
        format_type_hierarchy("MyType", "Supertypes", "[]"),
        "No supertypes for 'MyType'"
    );
}

// Go TestFormatTypeHierarchy_WithTypes.
#[test]
fn format_type_hierarchy_with_types() {
    let types = r#"[{
        "name": "ParentType",
        "kind": 5,
        "uri": "file:///path/to/parent.go",
        "range": {"start": {"line": 5, "character": 0}, "end": {"line": 5, "character": 10}},
        "selectionRange": {"start": {"line": 5, "character": 0}, "end": {"line": 5, "character": 10}}
    }]"#;
    let result = format_type_hierarchy("MyType", "Supertypes", types);
    assert!(result.contains("Supertypes of 'MyType':"));
    assert!(result.contains("Class ParentType"));
    assert!(result.contains("/path/to/parent.go:6"));
}

// Go TestFormatSignatureHelp_Empty.
#[test]
fn format_signature_help_empty() {
    assert_eq!(
        format_signature_help(&LspSignatureHelp::default()),
        "No signature help available"
    );
}

// Go TestFormatSignatureHelp_WithSignature.
#[test]
fn format_signature_help_with_signature() {
    let help = LspSignatureHelp {
        signatures: vec![LspSignatureInformation {
            label: "func(a int, b string) error".into(),
            parameters: vec![
                LspParameterInformation {
                    label: json!("a int"),
                    documentation: None,
                },
                LspParameterInformation {
                    label: json!("b string"),
                    documentation: None,
                },
            ],
            ..Default::default()
        }],
        active_signature: 0,
        active_parameter: 1,
    };
    let result = format_signature_help(&help);
    assert!(result.contains("Function: func(a int, b string) error"));
    assert!(result.contains("Parameters:"));
    assert!(result.contains("1. a int"));
    assert!(result.contains("2. b string [ACTIVE]"));
    assert!(result.contains("Currently typing parameter 2 of 2"));
}

// Go TestFormatInlayHints_Empty.
#[test]
fn format_inlay_hints_empty() {
    assert_eq!(
        format_inlay_hints("/path/to/file.go", 1, 100, &[]),
        "No inlay hints for /path/to/file.go:1-100"
    );
}

// Go TestFormatInlayHints_WithHints.
#[test]
fn format_inlay_hints_with_hints() {
    let hints = vec![
        LspInlayHint {
            position: LspPosition {
                line: 9,
                character: 5,
            },
            label: json!(": string"),
            kind: 1,
        },
        LspInlayHint {
            position: LspPosition {
                line: 14,
                character: 10,
            },
            label: json!("ctx:"),
            kind: 2,
        },
    ];
    let result = format_inlay_hints("/path/to/file.go", 1, 50, &hints);
    assert!(result.contains("Inlay hints for /path/to/file.go:1-50:"));
    assert!(result.contains("Line 10, Col 6: ': string' (type)"));
    assert!(result.contains("Line 15, Col 11: 'ctx:' (parameter)"));
}

// Go TestInlayHintKindName.
#[test]
fn inlay_hint_kind_names() {
    assert_eq!(inlay_hint_kind_name(1), "type");
    assert_eq!(inlay_hint_kind_name(2), "parameter");
    assert_eq!(inlay_hint_kind_name(0), "hint");
    assert_eq!(inlay_hint_kind_name(99), "hint");
}

// Go TestCapabilityStatus.
#[test]
fn capability_status_values() {
    assert_eq!(capability_status(None), "No");
    assert_eq!(capability_status(Some(&json!(true))), "Yes");
    assert_eq!(capability_status(Some(&json!(false))), "No");
    assert_eq!(capability_status(Some(&json!({"option": true}))), "Yes");
    assert_eq!(capability_status(Some(&json!("some string"))), "Yes");
    assert_eq!(capability_status(Some(&json!(123))), "Yes");
}

// Go TestLSPHandler_Workspace.
#[tokio::test]
async fn workspace_reports_server_and_capabilities() {
    let tool = LspToolSet::new(
        "gopls",
        vec!["-remote=auto".into()],
        Vec::new(),
        "/tmp/project",
        None,
    );
    tool.set_file_types(vec![".go".into(), ".mod".into()]);
    fake_live(&tool).await;
    {
        let mut s = tool.handler.server.lock().unwrap();
        s.server_info = Some(ServerInfo {
            name: "gopls".into(),
            version: "v0.14.0".into(),
        });
        s.capabilities = Some(ServerCapabilities {
            hover_provider: Some(json!(true)),
            definition_provider: Some(json!(true)),
            references_provider: Some(json!(true)),
            document_symbol_provider: Some(json!(true)),
            workspace_symbol_provider: Some(json!(true)),
            code_action_provider: Some(json!({"codeActionKinds": ["quickfix"]})),
            document_formatting_provider: Some(json!(true)),
            rename_provider: Some(json!(true)),
            call_hierarchy_provider: Some(json!(true)),
            type_hierarchy_provider: None,
            implementation_provider: Some(json!(true)),
            signature_help_provider: Some(json!({})),
            inlay_hint_provider: Some(json!(false)),
            ..Default::default()
        });
    }
    let result = tool
        .handler
        .workspace(&ctx(), WorkspaceArgs::default())
        .await;
    assert!(!result.is_error);
    for want in [
        "Workspace Information:",
        "Root: /tmp/project",
        "LSP Command: gopls",
        "Server: gopls v0.14.0",
        "File types: .go, .mod",
        "Available Capabilities:",
        "Hover: Yes",
        "Go to Definition: Yes",
        "Type Hierarchy: No",
        "Inlay Hints: No",
    ] {
        assert!(
            result.output.contains(want),
            "missing {want:?} in {}",
            result.output
        );
    }
}

// Port-side edge cases not covered by Go.

/// Drives a handler over an in-memory duplex: the "server" half replies to
/// each request with the canned result for its method and records traffic.
async fn duplex_handler(results: Vec<(&'static str, serde_json::Value)>) -> Arc<LspToolSet> {
    let tool = new_tool("fake", "/tmp");
    let (client_w, server_r) = tokio::io::duplex(1 << 16);
    let (server_w, client_r) = tokio::io::duplex(1 << 16);
    {
        let mut conn = tool.handler.conn.lock().await;
        conn.active = true;
        conn.stdin = Some(Box::new(client_w));
        conn.stdout = Some(BufReader::new(Box::new(client_r)));
    }
    tool.handler.initialized.store(true, Ordering::Release);
    tokio::spawn(async move {
        let mut r = BufReader::new(server_r);
        let mut w = server_w;
        loop {
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let line = line.trim();
                if line.is_empty() {
                    break;
                }
                if let Some(n) = line.strip_prefix("Content-Length:") {
                    len = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).await.unwrap();
            let msg: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let Some(id) = msg.get("id").cloned() else {
                continue;
            };
            let method = msg["method"].as_str().unwrap_or_default().to_string();
            // A notification first: responses are read past notifications.
            let notif = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "method": "textDocument/publishDiagnostics",
                "params": {"uri": "file:///n.go", "diagnostics": []},
            }))
            .unwrap();
            let result = results
                .iter()
                .find(|(m, _)| *m == method)
                .map(|(_, v)| v.clone())
                .unwrap_or(serde_json::Value::Null);
            let resp =
                serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": id, "result": result})).unwrap();
            for b in [notif, resp] {
                w.write_all(format!("Content-Length: {}\r\n\r\n", b.len()).as_bytes())
                    .await
                    .unwrap();
                w.write_all(&b).await.unwrap();
            }
        }
    });
    tool
}

#[tokio::test]
async fn request_round_trip_skips_interleaved_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.go");
    std::fs::write(&file, "package main\n").unwrap();
    let tool = duplex_handler(vec![(
        "textDocument/hover",
        json!({"contents": {"kind": "markdown", "value": "func main()"}}),
    )])
    .await;

    let result = tool
        .handler
        .hover(
            &ctx(),
            PositionArgs {
                file: file.to_string_lossy().to_string(),
                line: 1,
                character: 1,
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(result.output, "func main()");
    assert!(tool
        .handler
        .is_file_open(&path_to_uri(&file.to_string_lossy())));
    assert!(tool
        .handler
        .diagnostics
        .read()
        .unwrap()
        .contains_key("file:///n.go"));
}

#[tokio::test]
async fn null_results_report_nothing_found() {
    let tool = duplex_handler(vec![]).await;
    let file = "/tmp/does-not-exist.go".to_string();
    let r = tool
        .handler
        .definition(
            &ctx(),
            PositionArgs {
                file: file.clone(),
                line: 1,
                character: 1,
            },
        )
        .await;
    assert_eq!(r.output, "No definition found at this position");
    let r = tool
        .handler
        .workspace_symbols(
            &ctx(),
            WorkspaceSymbolsArgs {
                query: "srv".into(),
            },
        )
        .await;
    assert_eq!(r.output, "No symbols found matching 'srv'");
}

#[tokio::test]
async fn rename_applies_workspace_edit_to_disk() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.go");
    std::fs::write(&file, "var old = 1\nprint(old)\n").unwrap();
    let uri = path_to_uri(&file.to_string_lossy());
    let tool = duplex_handler(vec![(
        "textDocument/rename",
        json!({"changes": {uri.clone(): [
            {"range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 7}}, "newText": "fresh"},
            {"range": {"start": {"line": 1, "character": 6}, "end": {"line": 1, "character": 9}}, "newText": "fresh"},
        ]}}),
    )])
    .await;
    let r = tool
        .handler
        .rename(
            &ctx(),
            RenameArgs {
                file: file.to_string_lossy().to_string(),
                line: 1,
                character: 5,
                new_name: "fresh".into(),
            },
        )
        .await;
    assert!(!r.is_error, "{}", r.output);
    assert!(r.output.contains("Renamed to 'fresh'"));
    assert!(r.output.contains("(2 change(s))"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "var fresh = 1\nprint(fresh)\n"
    );
}

#[tokio::test]
async fn argument_validation_happens_before_any_request() {
    let tool = new_tool("never-started", "/tmp");
    let r = tool
        .handler
        .rename(
            &ctx(),
            RenameArgs {
                file: "/x.go".into(),
                ..Default::default()
            },
        )
        .await;
    assert_eq!(r.output, "new_name is required");
    let r = tool
        .handler
        .call_hierarchy(
            &ctx(),
            CallHierarchyArgs {
                direction: "sideways".into(),
                ..Default::default()
            },
        )
        .await;
    assert_eq!(r.output, "direction must be 'incoming' or 'outgoing'");
    let r = tool
        .handler
        .type_hierarchy(
            &ctx(),
            TypeHierarchyArgs {
                direction: "up".into(),
                ..Default::default()
            },
        )
        .await;
    assert_eq!(r.output, "direction must be 'supertypes' or 'subtypes'");
}

#[test]
fn apply_text_edit_keeps_utf8_valid() {
    let got = apply_text_edit(&lines(&["héllo"]), &edit(0, 2, 0, 3, "e"));
    assert_eq!(got.len(), 1);
    assert!(got[0].is_char_boundary(0));
}

#[test]
fn name_is_the_command_basename() {
    assert_eq!(new_tool("/usr/local/bin/gopls", "/tmp").name(), "gopls");
    assert_eq!(new_tool("rust-analyzer", "/tmp").name(), "rust-analyzer");
    assert_eq!(new_tool("gopls", "/tmp").kind(), "LSP");
}

#[test]
fn uri_to_path_rejects_bad_escapes() {
    assert!(uri_to_path("file:///a%zz.go").is_err());
    assert!(uri_to_path("file:///a%2").is_err());
}
