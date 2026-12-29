use ruagent_core::tools::Tool;
use ruagent_tools::lifecycle::{Error, State};
use ruagent_tools::status::ToolsetStatus;

use super::{new_tools_dialog, ToolsDialog};

#[test]
fn new_tools_dialog_empty_shows_both_placeholders() {
    let mut d = new_tools_dialog(Vec::new(), Vec::new());
    let td = d.as_any_mut().downcast_mut::<ToolsDialog>().unwrap();
    let out = td.render_lines(80, 24).join("\n");
    assert!(out.contains("Tools (0 toolsets · 0 tools)"));
    assert!(out.contains("No toolsets configured"));
    assert!(out.contains("No tools available"));
}

#[test]
fn new_tools_dialog_renders_toolset_section() {
    let statuses = vec![
        ToolsetStatus {
            name: "gopls".to_string(),
            kind: "LSP".to_string(),
            state: State::READY,
            ..Default::default()
        },
        ToolsetStatus {
            name: "github-mcp".to_string(),
            kind: "Remote MCP".to_string(),
            state: State::RESTARTING,
            last_error: Some(Error::msg("connection reset")),
            restart_count: 2,
            ..Default::default()
        },
    ];
    let mut d = new_tools_dialog(statuses, Vec::new());
    let td = d.as_any_mut().downcast_mut::<ToolsDialog>().unwrap();
    let out = td.render_lines(80, 24).join("\n");
    assert!(out.contains("Tools (2 toolsets · 0 tools)"));
    assert!(out.contains("gopls"));
    assert!(out.contains("ready"));
    assert!(out.contains("LSP"));
    assert!(out.contains("github-mcp"));
    assert!(out.contains("restarting"));
    assert!(out.contains("Remote MCP"));
    assert!(out.contains("connection reset"));
    assert!(out.contains("restarts: 2"));
}

#[test]
fn new_tools_dialog_no_kind_renders_built_in_label() {
    let statuses = vec![ToolsetStatus {
        name: "memory".to_string(),
        state: State::READY,
        ..Default::default()
    }];
    let mut d = new_tools_dialog(statuses, Vec::new());
    let td = d.as_any_mut().downcast_mut::<ToolsDialog>().unwrap();
    let out = td.render_lines(80, 24).join("\n");
    assert!(out.contains("Built-in"));
}

#[test]
fn new_tools_dialog_renders_tools_by_category() {
    let tool_list = vec![
        Tool {
            name: "fs_read".to_string(),
            category: "filesystem".to_string(),
            description: "Read a file".to_string(),
            ..Default::default()
        },
        Tool {
            name: "fs_write".to_string(),
            category: "filesystem".to_string(),
            description: "Write a file".to_string(),
            ..Default::default()
        },
        Tool {
            name: "shell".to_string(),
            category: "shell".to_string(),
            description: "Execute commands".to_string(),
            ..Default::default()
        },
    ];
    let mut d = new_tools_dialog(Vec::new(), tool_list);
    let td = d.as_any_mut().downcast_mut::<ToolsDialog>().unwrap();
    let out = td.render_lines(80, 24).join("\n");
    assert!(out.contains("Tools (0 toolsets · 3 tools)"));
    assert!(out.contains("filesystem"));
    assert!(out.contains("shell"));
    assert!(out.contains("fs_read"));
    assert!(out.contains("Read a file"));
    assert!(out.find("filesystem").unwrap() < out.find("fs_read").unwrap());
}

#[test]
fn format_toolset_status_truncates_long_errors() {
    let long = "a".repeat(1000);
    let statuses = vec![ToolsetStatus {
        name: "x".to_string(),
        state: State::FAILED,
        last_error: Some(Error::msg(long)),
        ..Default::default()
    }];
    let mut d = new_tools_dialog(statuses, Vec::new());
    let td = d.as_any_mut().downcast_mut::<ToolsDialog>().unwrap();
    let out = td.render_lines(80, 24).join("\n");
    assert!(out.contains("…"));
}

#[test]
fn format_toolset_status_truncates_at_rune_boundary() {
    let long = "\u{1F600}".repeat(1000);
    let statuses = vec![ToolsetStatus {
        name: "x".to_string(),
        state: State::FAILED,
        last_error: Some(Error::msg(long)),
        ..Default::default()
    }];
    let mut d = new_tools_dialog(statuses, Vec::new());
    let td = d.as_any_mut().downcast_mut::<ToolsDialog>().unwrap();
    let out = td.render_lines(80, 24).join("\n");
    assert!(out.contains("…"));
}
