//! Tests for [`available_commands`], [`supported_command`],
//! [`parse_slash_command`], [`display_text`]. The pure portions of Go
//! `TestCommandDiscoveryIsMetadataOnly` and `TestCommandUnicodeWhitespace`
//! (commands_test.go:76, 340) port 1:1 below; the rest of commands_test.go
//! drives the Prompt dispatch integration and stays pending.

use std::collections::BTreeMap;

use ruagent_config::types::Command;

use super::{available_commands, display_text, parse_slash_command, supported_command};
use crate::sdk::types_gen::{ContentBlock, ContentBlockImage};

fn text_block(text: &str) -> ContentBlock {
    ContentBlock::Text(crate::sdk::types_gen::ContentBlockText {
        text: text.to_string(),
        r#type: "text".into(),
        ..Default::default()
    })
}

fn image_block() -> ContentBlock {
    ContentBlock::Image(ContentBlockImage::default())
}

fn command(instruction: &str) -> Command {
    Command {
        instruction: instruction.to_string(),
        ..Default::default()
    }
}

// --- 1:1 ports --------------------------------------------------------------

#[test]
fn command_discovery_is_metadata_only() {
    // Go TestCommandDiscoveryIsMetadataOnly: the discovery table (names
    // order + descriptions); the Go test's runtime-zero assertions
    // (rt.toolLists/runs) have no counterpart — the pure port takes no
    // runtime, and the Builtin collisions (usage/new/compact "collision"
    // instructions) are filtered by name here.
    let mut configured: BTreeMap<String, Command> = BTreeMap::new();
    configured.insert("zebra".into(), command("literal"));
    configured.insert(
        "alpha".into(),
        Command {
            description: "Alpha description".into(),
            instruction: "alpha".into(),
            ..Default::default()
        },
    );
    configured.insert(
        "switch".into(),
        Command {
            agent: "worker".into(),
            ..Default::default()
        },
    );
    for name in ["usage", "new", "compact"] {
        configured.insert(name.into(), command("collision"));
    }
    configured.insert("script".into(), command("${shell({cmd: 'touch marker'})}"));
    configured.insert("bang".into(), command("!shell(cmd='touch marker')"));
    configured.insert(
        "url".into(),
        Command {
            url: "https://example.com".into(),
            ..Default::default()
        },
    );

    let commands = available_commands(&configured);
    let names: Vec<&str> = commands.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["compact", "usage", "alpha", "switch", "zebra"]);
    assert_eq!(commands[2].description, "Alpha description");
    assert_eq!(commands[3].description, "Switch to worker");
    assert!(commands[0].input.is_some());
    assert!(commands[2].input.is_some());
    // Go leaves the usage builtin's Input nil (commands.go:33).
    assert!(commands[1].input.is_none());
}

#[test]
fn command_unicode_whitespace() {
    // Go TestCommandUnicodeWhitespace: the separator table drives both the
    // slash parse and the command-name filtering (the Go test's
    // "/explain<sep>argument" → "Explain argument" and "/usage<sep>"
    // dispatch assertions stay pending on the Prompt layer).
    for separator in ["\u{a0}", "\u{2003}", "\t", "\n"] {
        let parsed =
            parse_slash_command(&[text_block(&format!("/explain{separator}argument"))]).unwrap();
        assert_eq!(parsed.name, "explain");
        assert_eq!(parsed.args, "argument");

        let parsed = parse_slash_command(&[text_block(&format!("/usage{separator}"))]).unwrap();
        assert_eq!(parsed.name, "usage");
        assert_eq!(parsed.args, "");

        let mut configured: BTreeMap<String, Command> = BTreeMap::new();
        configured.insert("explain".into(), command("Explain"));
        configured.insert(
            format!("bad{separator}name"),
            command("hidden"),
        );
        // Builtins compact+usage survive; "bad<sep>name" is filtered.
        assert_eq!(available_commands(&configured).len(), 3);
    }
}

// --- additive parse cases ----------------------------------------------------

#[test]
fn slash_parse_requires_leading_slash() {
    assert!(parse_slash_command(&[text_block("explain args")]).is_none());
    assert!(parse_slash_command(&[]).is_none());
    // The slash must be in the FIRST (leading) text block.
    assert!(parse_slash_command(&[text_block("plain"), text_block("/cmd")]).is_none());
}

#[test]
fn slash_parse_bare_slash() {
    let parsed = parse_slash_command(&[text_block("/")]).unwrap();
    assert_eq!(parsed.name, "");
    assert_eq!(parsed.args, "");
    assert!(parsed.attachments.is_empty());
}

#[test]
fn slash_parse_splits_args_on_first_whitespace() {
    // Only the first whitespace rune separates; the rest (including later
    // whitespace) stays in args.
    let parsed = parse_slash_command(&[text_block("/cmd   two spaces  ")]).unwrap();
    assert_eq!(parsed.name, "cmd");
    assert_eq!(parsed.args, "  two spaces  ");
    // No whitespace: the whole remainder is the name.
    let parsed = parse_slash_command(&[text_block("/cmd-only")]).unwrap();
    assert_eq!(parsed.name, "cmd-only");
    assert_eq!(parsed.args, "");
}

#[test]
fn slash_parse_leading_text_blocks_only() {
    // Consecutive text blocks concatenate without a separator; the first
    // non-text block stops the scan.
    let parsed =
        parse_slash_command(&[text_block("/echo"), text_block(" hi there"), image_block()])
            .unwrap();
    assert_eq!(parsed.name, "echo");
    assert_eq!(parsed.args, "hi there");
    assert_eq!(parsed.attachments.len(), 1);
}

#[test]
fn slash_parse_attachments_preserved() {
    // Blocks after the leading text become attachments, in order.
    let parsed =
        parse_slash_command(&[text_block("/cmd"), image_block(), image_block()]).unwrap();
    assert_eq!(parsed.name, "cmd");
    assert_eq!(parsed.args, "");
    assert_eq!(parsed.attachments.len(), 2);
    // A lone text block leaves attachments empty.
    let parsed = parse_slash_command(&[text_block("/cmd")]).unwrap();
    assert!(parsed.attachments.is_empty());
}

#[test]
fn slash_parse_non_text_first_block() {
    // No leading text: nothing to interpret, even if a later block has "/".
    assert!(parse_slash_command(&[image_block(), text_block("/cmd")]).is_none());
}

// --- additive supported_command / display_text cases --------------------------

#[test]
fn supported_command_cases() {
    // Plain instructions are supported.
    assert!(supported_command(&command("Explain this")));
    assert!(supported_command(&command("")));
    // Bang with no terminateer after the name run is not the executable form.
    assert!(supported_command(&command("run !foo bar and a ! b")));
    // Template substitution, bang command, and URL are not supported.
    assert!(!supported_command(&command("${shell({cmd: 'x'})}")));
    assert!(!supported_command(&command("!`cmd`")));
    assert!(!supported_command(&command("!foo(")));
    assert!(!supported_command(&command("prefix !tool_name( suffix")));
    assert!(!supported_command(&Command {
        url: "https://example.com".into(),
        ..Default::default()
    }));
}

#[test]
fn display_text_precedence() {
    // Description wins; then Instruction; then Open/Switch hints; else "".
    assert_eq!(
        display_text(&Command {
            description: "desc".into(),
            instruction: "instr".into(),
            agent: "worker".into(),
            url: "https://example.com".into(),
        }),
        "desc"
    );
    assert_eq!(display_text(&command("instr")), "instr");
    assert_eq!(
        display_text(&Command {
            url: "https://example.com".into(),
            agent: "worker".into(),
            ..Default::default()
        }),
        "Open https://example.com"
    );
    assert_eq!(
        display_text(&Command {
            agent: "worker".into(),
            ..Default::default()
        }),
        "Switch to worker"
    );
    assert_eq!(display_text(&Command::default()), "");
}