//! Port of `docker-agent/pkg/tui/dialog/skills_test.go`.

use std::path::{Path, PathBuf};

use ruagent_tools::skills::Skill;

use crate::styles;

use super::{new_skills_dialog, skill_loaded_from, SkillsDialog};

fn join_skill_path(parts: &[&str]) -> String {
    let mut p = PathBuf::new();
    for part in parts {
        p.push(part);
    }
    p.to_string_lossy().into_owned()
}

struct HomeGuard {
    old: Vec<(&'static str, Option<String>)>,
}

impl HomeGuard {
    fn set(value: &str) -> Self {
        let old = ["HOME", "USERPROFILE"]
            .into_iter()
            .map(|key| (key, std::env::var(key).ok()))
            .collect();
        std::env::set_var("HOME", value);
        std::env::set_var("USERPROFILE", value);
        Self { old }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        for (key, value) in &self.old {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

struct CwdGuard {
    old: PathBuf,
}

impl CwdGuard {
    fn chdir(path: &Path) -> Self {
        let old = std::env::current_dir().expect("current dir");
        std::env::set_current_dir(path).expect("chdir");
        Self { old }
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.old);
    }
}

#[test]
fn test_new_skills_dialog_empty_shows_placeholder() {
    let _g = styles::test_lock();
    let mut d = new_skills_dialog(Vec::new());
    let d = d.as_any_mut().downcast_mut::<SkillsDialog>().unwrap();
    let out = d.render_lines(80, 24).join("\n");
    assert!(out.contains("Skills (0)"));
    assert!(out.contains("No skills available"));
}

#[test]
fn test_new_skills_dialog_renders_skills() {
    let _g = styles::test_lock();
    let skill_list = vec![
        Skill {
            name: "commit".to_string(),
            description: "Commit local changes".to_string(),
            base_dir: join_skill_path(&["skills", "commit"]),
            local: true,
            context: "fork".to_string(),
            ..Default::default()
        },
        Skill {
            name: "poem".to_string(),
            description: "Prints a poem".to_string(),
            base_dir: join_skill_path(&["cache", "skills", "poem"]),
            local: false,
            ..Default::default()
        },
    ];
    let mut d = new_skills_dialog(skill_list);
    let d = d.as_any_mut().downcast_mut::<SkillsDialog>().unwrap();
    let out = d.render_lines(80, 24).join("\n");
    assert!(out.contains("Skills (2)"));
    assert!(out.contains("commit"));
    assert!(out.contains("Commit local changes"));
    assert!(out.contains(&format!("from: {}", join_skill_path(&["skills", "commit"]))));
    assert!(out.contains("local"));
    assert!(out.contains("fork"));
    assert!(out.contains("poem"));
    assert!(out.contains("Prints a poem"));
    assert!(out.contains(&format!(
        "from: {}",
        join_skill_path(&["cache", "skills", "poem"])
    )));
    assert!(out.contains("remote"));
}

#[test]
fn test_skill_loaded_from_local_home_skill_uses_tilde() {
    let _g = styles::test_lock();
    let home = tempfile::tempdir().unwrap();
    let home_path = home.path().to_string_lossy().into_owned();
    let _home = HomeGuard::set(&home_path);

    let skill = Skill {
        base_dir: join_skill_path(&[home_path.as_str(), ".agents", "skills", "commit"]),
        local: true,
        ..Default::default()
    };

    assert_eq!(
        skill_loaded_from(&skill),
        join_skill_path(&["~", ".agents", "skills", "commit"])
    );
}

#[test]
fn test_skill_loaded_from_local_project_skill_uses_relative_path() {
    let _g = styles::test_lock();
    let home = tempfile::tempdir().unwrap();
    let home_path = home.path().to_string_lossy().into_owned();
    let _home = HomeGuard::set(&home_path);

    let repo = tempfile::tempdir().unwrap();
    let repo_path = repo
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let cwd = repo.path().join("subdir");
    std::fs::create_dir_all(&cwd).unwrap();
    let _cwd = CwdGuard::chdir(&cwd);

    let skill = Skill {
        base_dir: join_skill_path(&[repo_path.as_str(), ".agents", "skills", "commit"]),
        local: true,
        ..Default::default()
    };

    assert_eq!(
        skill_loaded_from(&skill),
        join_skill_path(&["..", ".agents", "skills", "commit"])
    );
}
