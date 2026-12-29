//! Cobra's built-in `completion` command, via clap_complete, plus the port
//! of `cmd/root/completion.go`'s value completers.
//!
//! Deviation: clap_complete's static scripts cannot call back into the
//! binary, so the completers are not wired into the generated scripts yet
//! (that needs clap_complete's unstable dynamic engine). Go's
//! `completeMessage` (agent `/command` completion; no Go test) is not ported.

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

/// Go `cobra.ShellCompDirective` bits used by the completers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Directive(pub u8);

impl Directive {
    pub const NO_SPACE: Directive = Directive(1 << 1);
    pub const NO_FILE_COMP: Directive = Directive(1 << 2);

    pub fn contains(self, other: Directive) -> bool {
        self.0 & other.0 != 0
    }
}

impl std::ops::BitOr for Directive {
    type Output = Directive;
    fn bitor(self, rhs: Directive) -> Directive {
        Directive(self.0 | rhs.0)
    }
}

/// Go `completeRunExec`: positional 0 is the agent; positional 1 (the
/// message, Go `completeMessage`) and beyond complete nothing here.
pub fn complete_run_exec(args: &[String], to_complete: &str) -> (Vec<String>, Directive) {
    if args.is_empty() {
        return complete_alias(to_complete);
    }
    (Vec::new(), Directive::NO_FILE_COMP)
}

/// Go `completeAlias`: built-in agents, user aliases and agent files.
pub fn complete_alias(to_complete: &str) -> (Vec<String>, Directive) {
    if to_complete.starts_with('/') || to_complete.starts_with('.') {
        return complete_agent_filename(to_complete);
    }
    let mut candidates: Vec<String> = ruagent_configload::config::sources::builtin_agent_names()
        .into_iter()
        .filter(|n| n.starts_with(to_complete))
        .map(|n| format!("{n}\tbuilt-in agent"))
        .collect();
    if let Ok(cfg) = crate::userconfig::load() {
        for (k, v) in &cfg.aliases {
            if k.starts_with(to_complete) {
                candidates.push(format!("{k}\t{}", v.path));
            }
        }
    }
    candidates.extend(complete_agent_filename(to_complete).0);
    (candidates, Directive::NO_FILE_COMP)
}

/// Go `completeTheme`: "auto" first, then every theme ref.
pub fn complete_theme(to_complete: &str) -> (Vec<String>, Directive) {
    let Ok(refs) = ruagent_tui::styles::list_theme_refs() else {
        return (Vec::new(), Directive::NO_FILE_COMP);
    };
    let candidates = std::iter::once(ruagent_tui::styles::AUTO_THEME_REF.to_string())
        .chain(refs)
        .filter(|r| r.starts_with(to_complete))
        .collect();
    (candidates, Directive::NO_FILE_COMP)
}

/// Go `completeAgentFilename`: YAML files (case-insensitive extension) and
/// directories under the typed prefix's directory.
pub fn complete_agent_filename(to_complete: &str) -> (Vec<String>, Directive) {
    let sep = std::path::MAIN_SEPARATOR;
    // Go filepath.Split: everything up to and including the last separator.
    let split = to_complete.rfind(['/', sep]).map_or(0, |i| i + 1);
    let (dir_prefix, base) = to_complete.split_at(split);
    let dir_to_read = if dir_prefix.is_empty() {
        "."
    } else {
        dir_prefix
    };
    let Ok(entries) = std::fs::read_dir(dir_to_read) else {
        return (Vec::new(), Directive::NO_FILE_COMP);
    };
    let mut names: Vec<(String, bool)> = entries
        .flatten()
        .map(|e| {
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            (e.file_name().to_string_lossy().into_owned(), is_dir)
        })
        .collect();
    // os.ReadDir returns entries sorted by name.
    names.sort();
    let mut out = Vec::new();
    for (name, is_dir) in names {
        if !name.starts_with(base) {
            continue;
        }
        let ext = std::path::Path::new(&name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase());
        if is_dir {
            out.push(format!("{dir_prefix}{name}{sep}"));
        } else if matches!(ext.as_deref(), Some("yaml" | "yml")) {
            out.push(format!("{dir_prefix}{name}"));
        }
    }
    if out.len() == 1 && out[0].ends_with(sep) {
        return (out, Directive::NO_FILE_COMP | Directive::NO_SPACE);
    }
    (out, Directive::NO_FILE_COMP)
}

#[cfg(test)]
mod tests {
    use super::*;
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

    /// Go `t.Chdir`: restores the working directory on drop.
    struct Chdir(std::path::PathBuf);

    impl Chdir {
        fn to(dir: &std::path::Path) -> Self {
            let prev = std::env::current_dir().unwrap();
            std::env::set_current_dir(dir).unwrap();
            Self(prev)
        }
    }

    impl Drop for Chdir {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    fn touch(dir: &std::path::Path, name: &str) {
        std::fs::write(dir.join(name), b"").unwrap();
    }

    #[test]
    fn complete_builtin_agents() {
        let _g = crate::test_support::lock();
        let home = tempfile::TempDir::new().unwrap();
        let _h = crate::test_support::EnvGuard::set("HOME", home.path().to_str().unwrap());
        let _c = crate::test_support::EnvGuard::set(
            "DOCKER_AGENT_CONFIG_DIR",
            home.path().to_str().unwrap(),
        );
        let cwd = tempfile::TempDir::new().unwrap();
        let _d = Chdir::to(cwd.path());
        for (prefix, want) in [
            (
                "",
                vec!["default\tbuilt-in agent", "minimal\tbuilt-in agent"],
            ),
            ("min", vec!["minimal\tbuilt-in agent"]),
            ("coder", vec![]),
        ] {
            let (got, directive) = complete_alias(prefix);
            assert_eq!(got, want, "{prefix:?}");
            assert_eq!(directive, Directive::NO_FILE_COMP, "{prefix:?}");
        }
    }

    #[test]
    fn complete_agent_filename_cases() {
        let _g = crate::test_support::lock();
        let sep = std::path::MAIN_SEPARATOR;
        type Setup = fn(&std::path::Path);
        let cases: Vec<(&str, Setup, &str, Vec<String>, bool)> = vec![
            (
                "completes yaml files with prefix",
                |d| {
                    touch(d, "agent.yaml");
                    touch(d, "agent2.yaml");
                    touch(d, "other.yaml");
                    touch(d, "readme.md");
                },
                "./ag",
                vec!["./agent.yaml".into(), "./agent2.yaml".into()],
                false,
            ),
            (
                "completes yml files",
                |d| {
                    touch(d, "config.yml");
                    touch(d, "config.yaml");
                },
                "./conf",
                vec!["./config.yaml".into(), "./config.yml".into()],
                false,
            ),
            (
                "completes directories without trailing space",
                |d| std::fs::create_dir(d.join("subdir")).unwrap(),
                "./sub",
                vec![format!("./subdir{sep}")],
                true,
            ),
            (
                "completes both files and directories",
                |d| {
                    touch(d, "myagent.yaml");
                    std::fs::create_dir(d.join("mydir")).unwrap();
                },
                "./my",
                vec!["./myagent.yaml".into(), format!("./mydir{sep}")],
                false,
            ),
            (
                "single directory completion sets NoSpace",
                |d| std::fs::create_dir(d.join("onlydir")).unwrap(),
                "./only",
                vec![format!("./onlydir{sep}")],
                true,
            ),
            (
                "excludes non-yaml files",
                |d| {
                    touch(d, "agent.yaml");
                    touch(d, "agent.json");
                    touch(d, "agent.txt");
                },
                "./agent",
                vec!["./agent.yaml".into()],
                false,
            ),
            (
                "handles directory traversal",
                |d| {
                    std::fs::create_dir(d.join("configs")).unwrap();
                    touch(&d.join("configs"), "dev.yaml");
                    touch(&d.join("configs"), "prod.yaml");
                },
                "./configs/d",
                vec!["./configs/dev.yaml".into()],
                false,
            ),
            (
                "lists directory contents with trailing slash",
                |d| {
                    std::fs::create_dir(d.join("agents")).unwrap();
                    touch(&d.join("agents"), "one.yaml");
                    touch(&d.join("agents"), "two.yaml");
                },
                "./agents/",
                vec!["./agents/one.yaml".into(), "./agents/two.yaml".into()],
                false,
            ),
            (
                "handles case-insensitive yaml extension",
                |d| {
                    touch(d, "agent.YAML");
                    touch(d, "agent2.YML");
                },
                "./agent",
                vec!["./agent.YAML".into(), "./agent2.YML".into()],
                false,
            ),
            (
                "returns empty for non-existent directory",
                |_| {},
                "./nonexistent/ag",
                vec![],
                false,
            ),
            (
                "handles empty prefix in subdirectory",
                |d| {
                    std::fs::create_dir(d.join("empty")).unwrap();
                    touch(&d.join("empty"), "a.yaml");
                    touch(&d.join("empty"), "b.yml");
                },
                "./empty/",
                vec!["./empty/a.yaml".into(), "./empty/b.yml".into()],
                false,
            ),
            (
                "preserves original prefix in completions",
                |d| touch(d, "test.yaml"),
                "./te",
                vec!["./test.yaml".into()],
                false,
            ),
        ];
        for (name, setup, to_complete, mut want, want_no_space) in cases {
            let dir = tempfile::TempDir::new().unwrap();
            setup(dir.path());
            let _d = Chdir::to(dir.path());
            let (mut got, directive) = complete_agent_filename(to_complete);
            got.sort();
            want.sort();
            assert_eq!(got, want, "{name}");
            assert!(directive.contains(Directive::NO_FILE_COMP), "{name}");
            assert_eq!(
                directive.contains(Directive::NO_SPACE),
                want_no_space,
                "{name}"
            );
        }
    }

    #[test]
    fn complete_alias_delegation() {
        for to_complete in ["./agent", "/etc/agent", "myalias"] {
            let (_, directive) = complete_alias(to_complete);
            assert!(directive.contains(Directive::NO_FILE_COMP), "{to_complete}");
        }
    }

    #[test]
    fn complete_alias_includes_yaml_files() {
        let _g = crate::test_support::lock();
        let dir = tempfile::TempDir::new().unwrap();
        for f in [
            "golang_developer.yaml",
            "gopher.yaml",
            "other.yaml",
            "readme.md",
        ] {
            touch(dir.path(), f);
        }
        let _d = Chdir::to(dir.path());
        let (got, directive) = complete_alias("go");
        assert!(
            got.contains(&"golang_developer.yaml".to_string()),
            "{got:?}"
        );
        assert!(got.contains(&"gopher.yaml".to_string()));
        assert!(!got.contains(&"other.yaml".to_string()));
        assert!(!got.contains(&"readme.md".to_string()));
        assert!(directive.contains(Directive::NO_FILE_COMP));
    }

    #[test]
    fn complete_run_exec_rows() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for (args, to_complete) in [(s(&[]), "./"), (s(&["agent.yaml", "message"]), "anything")] {
            let (_, directive) = complete_run_exec(&args, to_complete);
            assert!(directive.contains(Directive::NO_FILE_COMP), "{args:?}");
        }
    }

    #[test]
    fn complete_theme_rows() {
        for (name, to_complete, some, none) in [
            (
                "empty prefix lists default and built-ins",
                "",
                vec!["auto", "default", "nord", "dracula"],
                vec![],
            ),
            (
                "auto sentinel completes",
                "au",
                vec!["auto"],
                vec!["default", "nord"],
            ),
            (
                "prefix filters to matching themes",
                "gruvbox",
                vec!["gruvbox-dark", "gruvbox-light"],
                vec!["auto", "default", "nord"],
            ),
            (
                "non-matching prefix yields no themes",
                "this-theme-does-not-exist",
                vec![],
                vec!["default", "nord"],
            ),
        ] {
            let (got, directive) = complete_theme(to_complete);
            for w in some {
                assert!(got.iter().any(|g| g == w), "{name}: missing {w} in {got:?}");
            }
            for w in none {
                assert!(!got.iter().any(|g| g == w), "{name}: unexpected {w}");
            }
            assert!(directive.contains(Directive::NO_FILE_COMP), "{name}");
        }
    }
}
