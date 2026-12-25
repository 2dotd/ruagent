//! Port of `Result.PrintSummary` (`pkg/sandbox/kit/kit.go`).

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use super::{BuildResult, Entry};
use crate::paths::shorten_home_dir;

/// ANSI styling, disabled when stdout is not a terminal or NO_COLOR is set
/// (fatih/color's rule), so tests and piped output stay plain.
#[derive(Clone, Copy)]
struct Styles(bool);

impl Styles {
    fn detect() -> Self {
        Self(std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none())
    }

    fn paint(self, code: &str, s: &str) -> String {
        if self.0 {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }

    fn bold(self, s: &str) -> String {
        self.paint("1", s)
    }
    fn host_path(self, s: &str) -> String {
        self.paint("36", s)
    }
    fn note(self, s: &str) -> String {
        self.paint("2", s)
    }
    fn redacted(self, s: &str) -> String {
        self.paint("33", s)
    }
}

struct SkillGroup<'a> {
    entry: &'a Entry,
    files: Vec<PathBuf>,
}

impl BuildResult {
    /// Go `PrintSummary`: one block per skill listing every staged file,
    /// then the prompt files, then a count line. Redacted files are tagged;
    /// prints nothing when the kit shipped nothing.
    pub fn print_summary(&self, w: &mut dyn Write) {
        self.print_summary_with_home(w, &ruagent_support::paths::get_home_dir());
    }

    pub(crate) fn print_summary_with_home(&self, w: &mut dyn Write, home: &Path) {
        let st = Styles::detect();
        let redacted: std::collections::HashSet<&Path> =
            self.manifest.redactions.iter().map(|r| r.target.as_path()).collect();
        let groups = self.skill_files_grouped();
        let mut prompts: Vec<&Entry> = self.manifest.prompt_files.iter().collect();
        prompts.sort_by(|a, b| a.target.cmp(&b.target));
        if groups.is_empty() && prompts.is_empty() {
            return;
        }

        let _ = writeln!(
            w,
            "Preparing docker-agent kit at {}",
            st.host_path(&shorten_home_dir(&self.host_dir, home))
        );
        if !groups.is_empty() {
            let _ = writeln!(w, "  {}", st.bold("skills:"));
            for g in &groups {
                let name = base_name(&g.entry.target);
                let header = if g.entry.source.as_os_str().is_empty() {
                    st.bold(&name)
                } else {
                    format!(
                        "{} {}",
                        st.bold(&name),
                        st.note(&format!("(from {})", shorten_home_dir(&g.entry.source, home)))
                    )
                };
                let _ = writeln!(w, "    {header}");
                for file in &g.files {
                    let rel = file
                        .strip_prefix(&g.entry.target)
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|_| file.clone());
                    let rel = rel.display();
                    if redacted.contains(file.as_path()) {
                        let _ = writeln!(w, "      {rel} {}", st.redacted("(redacted)"));
                    } else {
                        let _ = writeln!(w, "      {rel}");
                    }
                }
            }
        }
        if !prompts.is_empty() {
            let _ = writeln!(w, "  {}", st.bold("prompt files:"));
            for e in &prompts {
                let name = if e.is_staged() {
                    base_name(&e.target)
                } else {
                    base_name(&e.source)
                };
                let mut notes = vec![format!("from {}", shorten_home_dir(&e.source, home))];
                let mut is_redacted = false;
                if !e.is_staged() {
                    notes.push("workspace mount".into());
                } else if redacted.contains(e.target.as_path()) {
                    notes.push("redacted".into());
                    is_redacted = true;
                }
                let paren = format!("({})", notes.join(", "));
                let paren = if is_redacted {
                    st.redacted(&paren)
                } else {
                    st.note(&paren)
                };
                let _ = writeln!(w, "    {} {paren}", st.bold(&name));
            }
        }
        let _ = writeln!(
            w,
            "  {} {}",
            st.bold("summary:"),
            summary_counts(st, groups.len(), prompts.len(), self.manifest.redactions.len())
        );
    }

    /// Walks each staged skill after staging, so it lists exactly what the
    /// sandbox will see.
    fn skill_files_grouped(&self) -> Vec<SkillGroup<'_>> {
        let mut entries: Vec<&Entry> = self.manifest.skills.iter().collect();
        entries.sort_by(|a, b| a.target.cmp(&b.target));
        entries
            .into_iter()
            .map(|entry| {
                let mut files = Vec::new();
                collect_files(&self.host_dir, &self.host_dir.join(&entry.target), &mut files);
                files.sort();
                SkillGroup { entry, files }
            })
            .collect()
    }
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => collect_files(root, &p, out),
            Ok(_) => {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.push(rel.to_path_buf());
                }
            }
            Err(_) => {}
        }
    }
}

fn base_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn summary_counts(st: Styles, skills: usize, prompts: usize, redactions: usize) -> String {
    let mut parts = vec![plural(st, skills, "skill"), plural(st, prompts, "prompt file")];
    if redactions > 0 {
        parts.push(st.redacted(&format!("{} redacted", plural(st, redactions, "secret"))));
    }
    parts.join(", ")
}

fn plural(st: Styles, n: usize, what: &str) -> String {
    if n == 1 {
        format!("{} {what}", st.bold("1"))
    } else {
        format!("{} {what}s", st.bold(&n.to_string()))
    }
}
