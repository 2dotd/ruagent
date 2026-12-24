//! Port of `cmd/root/toolsets.go`.

use std::io::Write;

use clap::Args;
use ruagent_teamloader::toolsets::BUILTIN_TOOLSETS;

use super::Ctx;
use crate::error::{CliError, Result};

#[derive(Args, Debug, Default)]
#[command(
    about = "List built-in toolset types",
    long_about = "List the built-in toolset types available for use in an agent configuration.

Each type can be referenced under 'toolsets:' in an agent YAML file, for example:

  toolsets:
    - type: filesystem
    - type: shell",
    after_help = "Examples:\n  ruagent toolsets\n  ruagent toolsets --format json"
)]
pub struct ToolsetsCmd {
    /// Output format: table, json
    #[arg(long, value_name = "string", default_value = "table")]
    pub format: String,
}

impl ToolsetsCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        self.render(ctx.out())
    }

    pub fn render(&self, out: &mut dyn Write) -> Result<()> {
        match self.format.as_str() {
            "table" => {
                // tabwriter(minwidth 0, tabwidth 2, padding 3)
                let width = BUILTIN_TOOLSETS
                    .iter()
                    .map(|t| t.kind.len())
                    .max()
                    .unwrap_or(0)
                    .max("TYPE".len());
                writeln!(out, "{:<w$}SUMMARY", "TYPE", w = width + 3)?;
                for ts in BUILTIN_TOOLSETS.iter() {
                    writeln!(out, "{:<w$}{}", ts.kind, ts.summary, w = width + 3)?;
                }
                Ok(())
            }
            "json" => {
                let s = serde_json::to_string_pretty(&*BUILTIN_TOOLSETS)
                    .map_err(anyhow::Error::from)?;
                writeln!(out, "{s}")?;
                Ok(())
            }
            other => Err(CliError::usage(format!(
                "unknown format {other:?}: must be \"table\" or \"json\""
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_teamloader::toolsets::BuiltinToolsetInfo;

    fn render(format: &str) -> (Result<()>, String) {
        let mut buf = Vec::new();
        let r = ToolsetsCmd {
            format: format.into(),
        }
        .render(&mut buf);
        (r, String::from_utf8(buf).unwrap())
    }

    #[test]
    fn table_lists_builtin_types() {
        let (r, out) = render("table");
        r.unwrap();
        for s in [
            "TYPE",
            "SUMMARY",
            "think",
            "filesystem",
            "Step-by-step reasoning scratchpad for planning",
        ] {
            assert!(out.contains(s), "{s}");
        }
        let think = out.lines().find(|l| l.starts_with("think ")).unwrap();
        let header = out.lines().next().unwrap();
        assert_eq!(
            think.find("Step"),
            header.find("SUMMARY"),
            "columns aligned"
        );
    }

    #[test]
    fn json_matches_catalog() {
        let (r, out) = render("json");
        r.unwrap();
        let got: Vec<BuiltinToolsetInfo> = serde_json::from_str(&out).unwrap();
        assert_eq!(got, *BUILTIN_TOOLSETS);
    }

    #[test]
    fn rejects_unknown_format() {
        let (r, _) = render("yaml");
        assert!(r.unwrap_err().to_string().to_lowercase().contains("format"));
    }
}
