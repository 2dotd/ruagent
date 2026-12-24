//! Cobra's built-in `completion` command, via clap_complete.

use clap::{Args, ValueEnum};
use clap_complete::Shell as CShell;

use super::Ctx;
use crate::error::Result;

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

#[derive(Args, Debug, Clone)]
#[command(
    about = "Generate the autocompletion script for the specified shell",
    long_about = "Generate the autocompletion script for ruagent for the specified shell.\nSee each sub-command's help for details on how to use the generated script."
)]
pub struct CompletionCmd {
    #[arg(value_enum)]
    pub shell: Shell,
    /// disable completion descriptions
    #[arg(long = "no-descriptions")]
    pub no_descriptions: bool,
}

impl CompletionCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>, mut cmd: clap::Command) -> Result<()> {
        let shell = match self.shell {
            Shell::Bash => CShell::Bash,
            Shell::Zsh => CShell::Zsh,
            Shell::Fish => CShell::Fish,
            Shell::Powershell => CShell::PowerShell,
        };
        clap_complete::generate(shell, &mut cmd, crate::version::APP_NAME, ctx.out());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{execute, Io};

    #[test]
    fn generates_scripts_for_every_shell() {
        for shell in ["bash", "zsh", "fish", "powershell"] {
            let (mut i, mut o, mut e) = (std::io::empty(), Vec::new(), Vec::new());
            let mut io = Io {
                stdin: &mut i,
                stdout: &mut o,
                stderr: &mut e,
            };
            execute(["completion", shell].map(String::from), &mut io).unwrap();
            let out = String::from_utf8(o).unwrap();
            assert!(out.contains("ruagent"), "{shell}");
        }
        let (mut i, mut o, mut e) = (std::io::empty(), Vec::new(), Vec::new());
        let mut io = Io {
            stdin: &mut i,
            stdout: &mut o,
            stderr: &mut e,
        };
        assert!(execute(["completion", "tcsh"].map(String::from), &mut io).is_err());
    }
}
