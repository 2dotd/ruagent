//! Port of `cmd/root/alias.go`.

use std::io::Write;

use clap::{Args, Subcommand};
use serde::Serialize;
use unicode_width::UnicodeWidthStr;

use super::flags::parse_go_bool;
use super::Ctx;
use crate::compat::path as pathx;
use crate::compat::references::{is_oci_reference, is_url_reference};
use crate::compat::safety::SafetyMode;
use crate::error::{CliError, Result};
use crate::userconfig::{self, Alias};

#[derive(Args, Debug)]
#[command(
    about = "Manage aliases",
    long_about = "Create and manage aliases for agent configurations or OCI registry references.",
    after_help = "Examples:
  # Create an alias for a registry agent
  ruagent alias add code myorg/notion-expert

  # Create an alias for a local agent file
  ruagent alias add myagent ~/myagent.yaml

  # List all registered aliases
  ruagent alias list

  # List all registered aliases as JSON
  ruagent alias list --json

  # Remove an alias
  ruagent alias remove code",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct AliasCmd {
    #[command(subcommand)]
    pub command: AliasSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum AliasSubcommand {
    Add(AliasAddCmd),
    #[command(visible_alias = "ls")]
    List(AliasListCmd),
    #[command(visible_alias = "rm")]
    Remove(AliasRemoveCmd),
}

#[derive(Args, Debug, Default, Clone)]
#[command(
    about = "Add a new alias",
    long_about = "Add a new alias for an agent configuration or OCI registry reference.

You can optionally specify runtime options that will be applied whenever
the alias is used:

  --yolo               Automatically approve all tool calls without prompting
  --safety             Default safety mode: strict, balanced, restricted, or autonomous
  --model              Override the agent's model (format: [agent=]provider/model)
  --hide-tool-results  Hide tool call results in the TUI
  --sandbox            Always run the agent inside a Docker sandbox",
    after_help = "Examples:
  # Create a simple alias
  ruagent alias add code myorg/notion-expert

  # Create an alias that always runs in yolo mode
  ruagent alias add yolo-coder myorg/coder --yolo

  # Create an alias that defaults to the balanced safety mode
  ruagent alias add careful-coder myorg/coder --safety balanced

  # Create an alias with a specific model
  ruagent alias add fast-coder myorg/coder --model openai/gpt-4o-mini

  # Create an alias with hidden tool results
  ruagent alias add quiet myorg/coder --hide-tool-results

  # Create an alias that always runs in a sandbox
  ruagent alias add safe-coder myorg/coder --sandbox

  # Create an alias with multiple options
  ruagent alias add turbo myorg/coder --yolo --model anthropic/claude-sonnet-4-0"
)]
pub struct AliasAddCmd {
    #[arg(value_name = "alias-name")]
    pub name: String,
    #[arg(value_name = "agent-path")]
    pub agent_path: String,
    /// Automatically approve all tool calls without prompting
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value = "false", value_parser = parse_go_bool)]
    pub yolo: bool,
    /// Default safety mode when running the alias: strict, balanced, restricted, or autonomous (wins over --yolo)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub safety: String,
    /// Override agent model (format: [agent=]provider/model)
    #[arg(
        long,
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub model: String,
    /// Hide tool call results in the TUI
    #[arg(long = "hide-tool-results", num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value = "false", value_parser = parse_go_bool)]
    pub hide_tool_results: bool,
    /// Always run the agent inside a Docker sandbox
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value = "false", value_parser = parse_go_bool)]
    pub sandbox: bool,
}

#[derive(Args, Debug, Default)]
#[command(about = "List all registered aliases")]
pub struct AliasListCmd {
    /// Output aliases as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
#[command(about = "Remove a registered alias")]
pub struct AliasRemoveCmd {
    #[arg(value_name = "alias-name")]
    pub name: String,
}

impl AliasCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        match self.command {
            AliasSubcommand::Add(c) => run_alias_add(ctx.out(), &c),
            AliasSubcommand::List(c) => run_alias_list(ctx.out(), c.json),
            AliasSubcommand::Remove(c) => run_alias_remove(ctx.out(), &c.name),
        }
    }
}

pub fn run_alias_add(out: &mut dyn Write, f: &AliasAddCmd) -> Result<()> {
    // Fail fast on a typo: only the canonical modes may be stored.
    let safety = SafetyMode::new(&f.safety);
    safety
        .validate()
        .map_err(|e| CliError::usage(format!("invalid --safety value: {e}")))?;

    let mut abs = pathx::expand_home_dir(&f.agent_path).map_err(CliError::usage)?;
    if !is_oci_reference(&abs)
        && !is_url_reference(&abs)
        && !std::path::Path::new(&abs).is_absolute()
    {
        abs = std::path::absolute(&abs)
            .map_err(|e| CliError::usage(format!("failed to resolve absolute path: {e}")))?
            .display()
            .to_string();
    }

    let alias = Alias {
        path: abs.clone(),
        yolo: f.yolo,
        safety: safety.clone(),
        model: f.model.clone(),
        hide_tool_results: f.hide_tool_results,
        sandbox: f.sandbox,
    };
    userconfig::update(|cfg| cfg.set_alias(&f.name, alias)).map_err(CliError::usage)?;

    let name = &f.name;
    writeln!(out, "Alias '{name}' created successfully")?;
    writeln!(out, "  Alias: {name}")?;
    writeln!(out, "  Agent: {abs}")?;
    if f.yolo {
        writeln!(out, "  Yolo:  enabled")?;
    }
    if !safety.is_empty() {
        writeln!(out, "  Safety: {}", safety.as_str())?;
    }
    if !f.model.is_empty() {
        writeln!(out, "  Model: {}", f.model)?;
    }
    if f.hide_tool_results {
        writeln!(out, "  Hide tool results: enabled")?;
    }
    if f.sandbox {
        writeln!(out, "  Sandbox: enabled")?;
    }
    if name == "default" {
        writeln!(
            out,
            "\nYou can now run: ruagent run {name} (or even ruagent run)"
        )?;
    } else {
        writeln!(out, "\nYou can now run: ruagent run {name}")?;
    }
    Ok(())
}

/// JSON form of an alias: its options plus the map key as `name`.
#[derive(Serialize)]
struct AliasListEntry<'a> {
    #[serde(flatten)]
    alias: &'a Alias,
    name: &'a str,
}

pub fn run_alias_list(out: &mut dyn Write, as_json: bool) -> Result<()> {
    let cfg =
        userconfig::load().map_err(|e| CliError::usage(format!("failed to load config: {e}")))?;
    // BTreeMap iteration is already sorted by name.
    if as_json {
        let entries: Vec<_> = cfg
            .aliases
            .iter()
            .map(|(name, alias)| AliasListEntry { alias, name })
            .collect();
        let encoded = serde_json::to_string_pretty(&entries)
            .map_err(|e| CliError::usage(format!("failed to encode aliases as JSON: {e}")))?;
        writeln!(out, "{encoded}")?;
        return Ok(());
    }

    if cfg.aliases.is_empty() {
        writeln!(out, "No aliases registered.")?;
        writeln!(
            out,
            "\nCreate an alias with: ruagent alias add <name> <agent-path>"
        )?;
        return Ok(());
    }

    writeln!(out, "Registered aliases ({}):\n", cfg.aliases.len())?;
    let max_len = cfg.aliases.keys().map(|n| n.width()).max().unwrap_or(0);
    for (name, alias) in &cfg.aliases {
        let padding = " ".repeat(max_len - name.width());
        let mut options = Vec::new();
        if alias.yolo {
            options.push("yolo".to_string());
        }
        if !alias.safety.is_empty() {
            options.push(format!("safety={}", alias.safety.as_str()));
        }
        if !alias.model.is_empty() {
            options.push(format!("model={}", alias.model));
        }
        if alias.hide_tool_results {
            options.push("hide-tool-results".into());
        }
        if alias.sandbox {
            options.push("sandbox".into());
        }
        if options.is_empty() {
            writeln!(out, "  {name}{padding} → {}", alias.path)?;
        } else {
            writeln!(
                out,
                "  {name}{padding} → {} [{}]",
                alias.path,
                options.join(", ")
            )?;
        }
    }
    writeln!(out, "\nRun an alias with: ruagent run <alias>")?;
    Ok(())
}

pub fn run_alias_remove(out: &mut dyn Write, name: &str) -> Result<()> {
    userconfig::update(|cfg| {
        if cfg.delete_alias(name) {
            Ok(())
        } else {
            Err(format!("alias '{name}' not found"))
        }
    })
    .map_err(CliError::usage)?;
    writeln!(out, "Alias '{name}' removed successfully")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{lock, DirsGuard};

    fn add(name: &str, path: &str, f: AliasAddCmd) -> (Result<()>, String) {
        let mut buf = Vec::new();
        let r = run_alias_add(
            &mut buf,
            &AliasAddCmd {
                name: name.into(),
                agent_path: path.into(),
                ..f
            },
        );
        (r, String::from_utf8(buf).unwrap())
    }

    #[test]
    fn list_json_format() {
        let _g = lock();
        let _d = DirsGuard::new();
        let mut cfg = userconfig::load().unwrap();
        cfg.set_alias(
            "build",
            Alias {
                path: "./build.yaml".into(),
                yolo: true,
                model: "anthropic/claude".into(),
                ..Default::default()
            },
        )
        .unwrap();
        cfg.set_alias(
            "deploy",
            Alias {
                path: "oci://deploy".into(),
                ..Default::default()
            },
        )
        .unwrap();
        cfg.save().unwrap();

        let mut buf = Vec::new();
        run_alias_list(&mut buf, true).unwrap();
        let entries: Vec<serde_json::Value> = serde_json::from_slice(&buf).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["name"], "build");
        assert_eq!(entries[0]["path"], "./build.yaml");
        assert_eq!(entries[0]["yolo"], true);
        assert_eq!(entries[0]["model"], "anthropic/claude");
        assert_eq!(entries[1]["name"], "deploy");
        assert_eq!(entries[1]["path"], "oci://deploy");
        assert!(entries[1].get("yolo").is_none());
        assert!(!String::from_utf8(buf).unwrap().contains("\"sandbox\""));
    }

    #[test]
    fn list_json_format_empty() {
        let _g = lock();
        let _d = DirsGuard::new();
        let mut buf = Vec::new();
        run_alias_list(&mut buf, true).unwrap();
        assert_eq!(String::from_utf8(buf).unwrap().trim(), "[]");
    }

    #[test]
    fn list_text_format_aligns_and_shows_options() {
        let _g = lock();
        let _d = DirsGuard::new();
        let mut buf = Vec::new();
        run_alias_list(&mut buf, false).unwrap();
        assert!(String::from_utf8(buf)
            .unwrap()
            .contains("No aliases registered."));

        let mut cfg = userconfig::load().unwrap();
        cfg.set_alias(
            "a",
            Alias {
                path: "x/a".into(),
                sandbox: true,
                ..Default::default()
            },
        )
        .unwrap();
        cfg.set_alias(
            "longer",
            Alias {
                path: "x/b".into(),
                ..Default::default()
            },
        )
        .unwrap();
        cfg.save().unwrap();
        let mut buf = Vec::new();
        run_alias_list(&mut buf, false).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("Registered aliases (2):"));
        assert!(out.contains("  a      → x/a [sandbox]"), "{out}");
        assert!(out.contains("  longer → x/b\n"), "{out}");
    }

    #[test]
    fn add_safety() {
        let _g = lock();
        let _d = DirsGuard::new();
        let (r, out) = add(
            "careful",
            "myorg/coder",
            AliasAddCmd {
                safety: "balanced".into(),
                ..Default::default()
            },
        );
        r.unwrap();
        assert!(out.contains("Safety: balanced"));
        let (r, out) = add(
            "headless",
            "myorg/coder",
            AliasAddCmd {
                safety: "restricted".into(),
                ..Default::default()
            },
        );
        r.unwrap();
        assert!(out.contains("Safety: restricted"));
        let cfg = userconfig::load().unwrap();
        assert_eq!(
            cfg.get_alias("careful").unwrap().safety.as_str(),
            "balanced"
        );
        assert_eq!(
            cfg.get_alias("headless").unwrap().safety.as_str(),
            "restricted"
        );
        assert_eq!(
            cfg.get_alias("careful").unwrap().path,
            "myorg/coder",
            "OCI refs stay as-is"
        );
    }

    #[test]
    fn add_invalid_safety() {
        let _g = lock();
        let _d = DirsGuard::new();
        let (r, _) = add(
            "careful",
            "myorg/coder",
            AliasAddCmd {
                safety: "yolo".into(),
                ..Default::default()
            },
        );
        let err = r.unwrap_err().to_string();
        assert!(err.contains("invalid --safety value"), "{err}");
        assert!(
            err.contains("strict, balanced, restricted, autonomous"),
            "{err}"
        );
        assert!(
            userconfig::load().unwrap().get_alias("careful").is_none(),
            "an invalid alias must not be stored"
        );
    }

    #[test]
    fn add_relative_local_path_is_absolutized() {
        let _g = lock();
        let _d = DirsGuard::new();
        let (r, out) = add("local", "./agent.yaml", AliasAddCmd::default());
        r.unwrap();
        let stored = userconfig::load()
            .unwrap()
            .get_alias("local")
            .unwrap()
            .path
            .clone();
        assert!(std::path::Path::new(&stored).is_absolute(), "{stored}");
        assert!(out.contains("You can now run: ruagent run local"));
    }

    #[test]
    fn add_default_hint_and_invalid_name() {
        let _g = lock();
        let _d = DirsGuard::new();
        let (r, out) = add(
            "default",
            "myorg/coder",
            AliasAddCmd {
                yolo: true,
                ..Default::default()
            },
        );
        r.unwrap();
        assert!(out.contains("(or even ruagent run)"));
        assert!(out.contains("Yolo:  enabled"));
        let (r, _) = add("../bad", "myorg/coder", AliasAddCmd::default());
        assert!(r.unwrap_err().to_string().contains("invalid alias name"));
    }

    #[test]
    fn remove() {
        let _g = lock();
        let _d = DirsGuard::new();
        add("x", "myorg/coder", AliasAddCmd::default()).0.unwrap();
        let mut buf = Vec::new();
        run_alias_remove(&mut buf, "x").unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "Alias 'x' removed successfully\n"
        );
        let err = run_alias_remove(&mut Vec::new(), "x")
            .unwrap_err()
            .to_string();
        assert_eq!(err, "alias 'x' not found");
    }
}
