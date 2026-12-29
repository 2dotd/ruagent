//! Port of `docker-agent/pkg/tui/dialog/skills.go`.

use std::sync::Arc;

use ruagent_support::path::{relative_to, shorten_home};
use ruagent_tools::skills::local::is_home_skill_path;
use ruagent_tools::skills::Skill;

use crate::components::toolcommon::truncate_text;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::common::dialog::Dialog;
use crate::lipgloss;
use crate::styles::{self, Styles};
use crate::tea::{Cmd, Msg};

use super::base::{render_separator, render_title};
use super::readonly_scroll_dialog::{ReadOnlyScrollDialog, ReadOnlyScrollDialogSize};

pub(crate) struct SkillsDialog {
    read_only: ReadOnlyScrollDialog,
    #[cfg(test)]
    skills: Arc<Vec<Skill>>,
}

/// `NewSkillsDialog` creates the `/skills` dialog showing every skill
/// exposed to the current agent.
pub fn new_skills_dialog(skill_list: Vec<Skill>) -> Box<dyn Dialog> {
    let skills = Arc::new(skill_list);
    let render_skills = Arc::clone(&skills);
    Box::new(SkillsDialog {
        read_only: ReadOnlyScrollDialog::new(
            ReadOnlyScrollDialogSize {
                width_percent: 70,
                min_width: 60,
                max_width: 120,
                height_percent: 80,
                height_max: 40,
            },
            Box::new(move |content_width, _| render_skill_lines(&render_skills, content_width)),
        ),
        #[cfg(test)]
        skills,
    })
}

impl SkillsDialog {
    #[cfg(test)]
    fn render_lines(&self, content_width: i32, _max_height: i32) -> Vec<String> {
        render_skill_lines(&self.skills, content_width)
    }
}

fn render_skill_lines(skill_list: &[Skill], content_width: i32) -> Vec<String> {
    let st = styles::current();
    let title = format!("Skills ({})", skill_list.len());
    let mut lines = vec![
        render_title(&title, content_width, st.dialog_title_style.clone()),
        render_separator(content_width),
        String::new(),
    ];

    if skill_list.is_empty() {
        lines.push(format!(
            "  {}",
            st.muted_style.render("No skills available.")
        ));
        lines.push(String::new());
        return lines;
    }

    for skill in skill_list {
        lines.extend(format_skill(skill, content_width, &st));
    }

    lines
}

fn format_skill(skill: &Skill, content_width: i32, st: &Styles) -> Vec<String> {
    let mut name = lipgloss::new_style()
        .foreground(st.highlight)
        .render(&format!("  {}", skill.name));
    name.push(' ');
    name.push_str(&skill_source_badge(skill, st));
    if skill.is_fork() {
        name.push(' ');
        name.push_str(&st.muted_style.render("[fork]"));
    }

    let mut out = vec![name];

    if let Some(desc) = skill.description.split('\n').next() {
        if !desc.is_empty() {
            let indent = "    ";
            let available_width = content_width - lipgloss::width(indent) as i32;
            if available_width > 0 {
                out.push(format!(
                    "{indent}{}",
                    st.muted_style
                        .render(&truncate_text(desc, available_width as isize))
                ));
            }
        }
    }

    let path = skill_loaded_from(skill);
    if !path.is_empty() {
        let indent = "    ";
        let prefix = "from: ";
        let available_width =
            content_width - lipgloss::width(indent) as i32 - lipgloss::width(prefix) as i32;
        if available_width > 0 {
            out.push(format!(
                "{indent}{}",
                st.muted_style.render(&format!(
                    "{prefix}{}",
                    truncate_text(&path, available_width as isize)
                ))
            ));
        }
    }

    out.push(String::new());
    out
}

fn skill_loaded_from(skill: &Skill) -> String {
    if skill.is_inline() {
        return String::new();
    }

    let path = if !skill.base_dir.is_empty() {
        skill.base_dir.as_str()
    } else {
        skill.file_path.as_str()
    };
    if path.is_empty() {
        return String::new();
    }

    if skill.local {
        if is_home_skill_path(path) {
            return shorten_home(path);
        }
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        return relative_to(path, &cwd);
    }

    shorten_home(path)
}

fn skill_source_badge(skill: &Skill, st: &Styles) -> String {
    if skill.is_inline() {
        st.muted_style.render("[inline]")
    } else if skill.local {
        st.success_style.render("[local]")
    } else {
        st.warning_style.render("[remote]")
    }
}

impl Sizeable for SkillsDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.read_only.base.set_size(width as i32, height as i32)
    }
}

impl Model for SkillsDialog {
    fn init(&mut self) -> Cmd {
        self.read_only.init()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.read_only.update(msg)
    }

    fn view(&mut self) -> String {
        self.read_only.view()
    }
}

impl Dialog for SkillsDialog {
    fn position(&mut self) -> (i32, i32) {
        self.read_only.position()
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
#[path = "skills_test.rs"]
mod skills_test;
