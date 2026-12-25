//! Port of `pkg/skills/local.go`: local skill discovery.
//!
//! Search-path ordering, the kit-dir sandbox override, the git-anchored
//! ancestor walk and the symlink/cycle guards are all 1:1 with the Go
//! original. Go reads `$DOCKER_AGENT_KIT_DIR` and the home dir from the
//! environment inside these functions; here the env-reading wrappers are thin
//! and the inner functions take `kit`/`home` explicitly so tests do not mutate
//! process-global env (deviation 10 in `docs/port/skills.md`).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use ruagent_support::path::is_within;
use ruagent_support::paths;

use crate::skills::frontmatter::parse_frontmatter;
use crate::skills::Skill;

/// Go `skillFile`.
pub const SKILL_FILE: &str = "SKILL.md";

/// Go `KitDirEnv` (`pkg/skills/local.go`): names the environment variable
/// that points at a kit directory staged by the host before launching a
/// sandbox. When set, local skill discovery is rooted exclusively at the
/// kit's skills directory.
pub const KIT_DIR_ENV: &str = "DOCKER_AGENT_KIT_DIR";

/// Go `KitSkillsSubdir` (`pkg/skills/local.go`). Mirrors the sandbox seam's
/// `KIT_SKILLS_SUBDIR` (`crates/sandbox/src/kit/seams.rs`).
pub const KIT_SKILLS_SUBDIR: &str = "skills";

/// Go `localSearchPath`: one directory to scan for local skills, and whether
/// subdirectories should be walked recursively (Codex/agents format) or only
/// as immediate children of the search root (Claude format).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSearchPath {
    pub dir: String,
    pub recursive: bool,
}

/// Go `localSearchPathsFromDir`: every directory to scan for local skills,
/// in load order. Entries appearing later override skills with the same name
/// from earlier entries.
pub fn local_search_paths_from_dir(cwd: &str) -> Vec<LocalSearchPath> {
    let kit = std::env::var(KIT_DIR_ENV).unwrap_or_default();
    let home = paths::get_home_dir();
    local_search_paths(cwd, &kit, &home)
}

/// Go `localSearchPathsFromDir` body, with the env inputs (`kit`, `home`)
/// injected for testability.
fn local_search_paths(cwd: &str, kit: &str, home: &Path) -> Vec<LocalSearchPath> {
    // When a kit is staged (sandbox), only the kit's skills directory is
    // scanned: the usual host paths don't exist inside the sandbox.
    if !kit.is_empty() {
        return vec![LocalSearchPath {
            dir: join_clean(kit, KIT_SKILLS_SUBDIR),
            recursive: true,
        }];
    }

    let mut search_paths = Vec::new();

    let home_s = home.to_string_lossy().into_owned();
    if !home_s.is_empty() {
        search_paths.extend(home_skill_search_paths(&home_s));
    }

    if cwd.is_empty() {
        return search_paths;
    }

    search_paths.push(LocalSearchPath {
        dir: join_clean(cwd, ".claude/skills"),
        recursive: false,
    });
    for dir in project_search_dirs(cwd, &home_s) {
        search_paths.push(LocalSearchPath {
            dir: join_clean(&dir, ".github/skills"),
            recursive: false,
        });
        search_paths.push(LocalSearchPath {
            dir: join_clean(&dir, ".agents/skills"),
            recursive: false,
        });
    }
    search_paths
}

/// Go `loadLocalSkillsFromDirInto`: populates `skill_map` with every local
/// skill, with later search paths overriding earlier ones.
pub fn load_local_skills_from_dir_into(skill_map: &mut BTreeMap<String, Skill>, dir: &str) {
    for p in local_search_paths_from_dir(dir) {
        for skill in load_skills_from_dir(&p.dir, p.recursive) {
            skill_map.insert(skill.name.clone(), skill);
        }
    }
}

/// Go `IsHomeSkillPath`: whether `path` is under one of the global skill
/// directories in the user's home directory.
pub fn is_home_skill_path(path: &str) -> bool {
    is_home_skill_path_with(path, &paths::get_home_dir())
}

/// Go `IsHomeSkillPath` body with `home` injected for testability.
fn is_home_skill_path_with(path: &str, home: &Path) -> bool {
    let home_s = home.to_string_lossy().into_owned();
    if home_s.is_empty() {
        return false;
    }
    home_skill_search_paths(&home_s)
        .iter()
        .any(|p| is_within(path, &p.dir))
}

/// Go `homeSkillSearchPaths`.
fn home_skill_search_paths(home: &str) -> Vec<LocalSearchPath> {
    vec![
        LocalSearchPath {
            dir: join_clean(home, ".codex/skills"),
            recursive: true,
        },
        LocalSearchPath {
            dir: join_clean(home, ".claude/skills"),
            recursive: false,
        },
        LocalSearchPath {
            dir: join_clean(home, ".agents/skills"),
            recursive: true,
        },
    ]
}

/// Go `projectSearchDirs`: directories to scan for repo-local skill roots
/// (`.github/skills`, `.agents/skills`), ordered topmost-ancestor-first so a
/// project subdirectory can shadow a skill defined higher up.
///
/// When `cwd` is inside `home` the walk climbs up to (but not including)
/// `home` — a `.agents/skills` in a non-git "grouping" directory (e.g.
/// `~/work/org` holding several repos) stays reachable from inside any
/// sub-repo. Otherwise the walk is anchored at the enclosing git root.
fn project_search_dirs(cwd: &str, home: &str) -> Vec<String> {
    let abs = match absolute_path(cwd) {
        Some(a) => a,
        None => return vec![cwd.to_string()],
    };

    // Walk up to $HOME only when cwd is inside it (and not $HOME itself,
    // which is already covered by the global ~/.agents/skills scan).
    if !home.is_empty() && abs != home && is_within(&abs, home) {
        let mut dirs = Vec::new();
        let mut current = abs.clone();
        while current != home {
            dirs.push(current.clone());
            let parent = dir_of(&current);
            if parent == current {
                break;
            }
            current = parent;
        }
        dirs.reverse();
        return dirs;
    }

    git_anchored_dirs(&abs)
}

/// Go `gitAnchoredDirs`: directories from the enclosing git root down to
/// `abs` (inclusive), root-to-abs; or just `abs` outside a git repository.
fn git_anchored_dirs(abs: &str) -> Vec<String> {
    let mut dirs = Vec::new();
    let mut current = abs.to_string();
    loop {
        dirs.push(current.clone());
        if has_git_marker(&current) {
            dirs.reverse();
            return dirs;
        }
        let parent = dir_of(&current);
        if parent == current {
            return vec![abs.to_string()];
        }
        current = parent;
    }
}

/// Go `hasGitMarker`: whether `dir` contains a `.git` directory or `.git`
/// file (the latter is used by worktrees and submodules). `metadata` follows
/// symlinks like Go's `os.Stat`.
fn has_git_marker(dir: &str) -> bool {
    match std::fs::metadata(join_clean(dir, ".git")) {
        Ok(m) => m.is_dir() || m.is_file(),
        Err(_) => false,
    }
}

/// Go `loadSkillsFromDir`: recursive walks all subdirectories looking for
/// SKILL.md (Codex format); flat only looks at immediate subdirectories
/// (Claude format).
pub fn load_skills_from_dir(dir: &str, recursive: bool) -> Vec<Skill> {
    if recursive {
        return load_skills_recursive(dir);
    }
    load_skills_flat(dir)
}

/// Go `loadSkillsFlat`: immediate subdirectories only. Symlinks are
/// explicitly skipped because flat-mode skills are expected to live as plain
/// directories under the search root.
fn load_skills_flat(dir: &str) -> Vec<Skill> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    // Go's os.ReadDir sorts by filename; std::fs::read_dir does not.
    let mut entries: Vec<std::fs::DirEntry> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());

    let mut skills = Vec::new();
    for entry in entries {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !file_type.is_dir() || is_hidden(&name) || file_type.is_symlink() {
            continue;
        }
        if let Some(skill) = load_skill_file(&join_clean(dir, &format!("{name}/{SKILL_FILE}")), &name)
        {
            skills.push(skill);
        }
    }
    skills
}

/// Go `loadSkillsRecursive`: walks `dir` for SKILL.md files.
///
/// Like Go's `filepath.WalkDir`, the walk does not follow symlinks (it uses
/// lstat-based entry types), so a symlink-to-directory is naturally not
/// entered. The visited map is defensive: it catches the (rare) cases where
/// the same real directory is reachable via two non-symlink paths — e.g.
/// bind mounts, or a search root that is itself a symlink whose target also
/// appears deeper in the tree.
fn load_skills_recursive(dir: &str) -> Vec<Skill> {
    let mut visited: HashSet<String> = HashSet::new();
    if let Ok(real) = std::fs::canonicalize(dir) {
        visited.insert(real.to_string_lossy().into_owned());
    }

    let root = dir.to_string();
    let walker = walkdir::WalkDir::new(dir)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(move |entry| {
            if !entry.file_type().is_dir() {
                return true;
            }
            let path = entry.path().to_string_lossy().into_owned();
            if path == root {
                return true;
            }
            // Go: fs.SkipDir on hidden directories.
            if is_hidden(&entry.file_name().to_string_lossy()) {
                return false;
            }
            // De-duplicate by real path so symlink cycles are skipped.
            match std::fs::canonicalize(entry.path()) {
                Ok(real) => {
                    let real_s = real.to_string_lossy().into_owned();
                    if visited.contains(&real_s) {
                        return false;
                    }
                    visited.insert(real_s);
                    true
                }
                Err(_) => true,
            }
        });

    let mut skills = Vec::new();
    for entry in walker {
        // Go's WalkDir callback returns nil on error (skip, keep walking).
        let Ok(entry) = entry else {
            continue;
        };
        if entry.file_type().is_dir() {
            continue;
        }
        if entry.file_name() != SKILL_FILE {
            continue;
        }
        let path = entry.path().to_string_lossy().into_owned();
        let parent_dir = dir_of(&path);
        let dir_name = base_name(&parent_dir);
        if let Some(skill) = load_skill_file(&path, dir_name) {
            skills.push(skill);
        }
    }
    skills
}

/// Go `loadSkillFile`: reads and parses a SKILL.md file. `dir_name` is used
/// as the skill name when the frontmatter does not declare one.
fn load_skill_file(path: &str, dir_name: &str) -> Option<Skill> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut skill = parse_frontmatter(&content)?;

    // Go: skill.Name = cmp.Or(skill.Name, dirName)
    if skill.name.is_empty() {
        skill.name = dir_name.to_string();
    }
    if skill.name.is_empty() || skill.description.is_empty() {
        return None;
    }

    skill.file_path = path.to_string();
    skill.base_dir = dir_of(path);
    skill.local = true;
    Some(skill)
}

/// Go `isHidden`.
fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// ruagent-specific seam entry point (no Go counterpart): sync loader for
/// `crates/sandbox/src/kit/seams.rs` (`LocalSkills::load_local`). Scans
/// `<dir>/skills` recursively with later-wins semantics, mirroring the Go
/// kit branch of `localSearchPathsFromDir` + `loadLocalSkillsFromDirInto`.
/// The sandbox owner maps the result onto the seam's `Skill` type.
pub fn load_local_skills(dir: &Path) -> Vec<Skill> {
    let kit_root = join_clean(&dir.to_string_lossy(), KIT_SKILLS_SUBDIR);
    let mut map: BTreeMap<String, Skill> = BTreeMap::new();
    for skill in load_skills_from_dir(&kit_root, true) {
        map.insert(skill.name.clone(), skill);
    }
    map.into_values().collect()
}

// --- path helpers (Go filepath equivalents) ---

/// Go `filepath.Join` + `Clean` semantics on strings.
fn join_clean(a: &str, b: &str) -> String {
    let joined = if a.is_empty() {
        b.to_string()
    } else {
        format!("{a}/{b}")
    };
    paths::clean(&joined).to_string_lossy().into_owned()
}

/// Go `filepath.Dir`: `Clean(p + "/..")` for the absolute, separator-bearing
/// paths used here (the only Go edge where the two differ is a bare `..`,
/// which never occurs on the walked paths).
fn dir_of(p: &str) -> String {
    paths::clean(format!("{p}/..")).to_string_lossy().into_owned()
}

/// Go `filepath.Base`.
fn base_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// Go `filepath.Abs`: absolute under the current dir, cleaned.
fn absolute_path(cwd: &str) -> Option<String> {
    let abs = std::path::absolute(cwd).ok()?;
    Some(paths::clean(&abs).to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn write_skill(dir: &Path, body: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(SKILL_FILE), body).unwrap();
    }

    // Go skills_test.go TestLoadSkillsFromDir_Flat.
    #[test]
    fn test_load_skills_from_dir_flat() {
        let tmp = tempfile::tempdir().unwrap();
        let skill_dir = tmp.path().join("pdf-extractor");
        write_skill(
            &skill_dir, "---\nname: pdf-extractor\ndescription: Extract text from PDF files\n---\n\n# PDF Extraction\n\nUse pdftotext to extract content.\n",
        );

        let skills = load_skills_from_dir(&s(tmp.path()), false);

        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "pdf-extractor");
        assert_eq!(skills[0].description, "Extract text from PDF files");
        assert_eq!(skills[0].file_path, s(&skill_dir.join(SKILL_FILE)));
        assert_eq!(skills[0].base_dir, s(&skill_dir));
    }

    // Go skills_test.go TestLoadSkillsFromDir_Recursive.
    #[test]
    fn test_load_skills_from_dir_recursive() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("db").join("migrate");
        write_skill(
            &nested, "---\nname: migrate\ndescription: Database migration helper\n---\n\n# DB Migration\n\nRun migrations with care.\n",
        );

        let skills = load_skills_from_dir(&s(tmp.path()), true);

        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "migrate");
        assert_eq!(skills[0].description, "Database migration helper");
        assert_eq!(skills[0].file_path, s(&nested.join(SKILL_FILE)));
        assert_eq!(skills[0].base_dir, s(&nested));
    }

    // Go skills_test.go TestLoadSkillsFromDir_NameFromDirectory: skill
    // without a name field derives it from the directory.
    #[test]
    fn test_load_skills_from_dir_name_from_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let skill_dir = tmp.path().join("hola");
        write_skill(
            &skill_dir, "---\ndescription: Say hello in Spanish\n---\n\nRun the hola command.\n",
        );

        let skills = load_skills_from_dir(&s(tmp.path()), false);

        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "hola");
        assert_eq!(skills[0].description, "Say hello in Spanish");
    }

    // Go skills_test.go TestLoadSkillsFromDir_SkipHiddenAndSymlinks.
    #[test]
    fn test_load_skills_from_dir_skip_hidden_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        write_skill(
            &tmp.path().join(".hidden-skill"), "---\ndescription: Hidden\n---\n",
        );
        // Symlinked skill directory must also be skipped in flat mode.
        std::fs::create_dir_all(tmp.path().join("real")).unwrap();
        std::fs::write(tmp.path().join("real").join(SKILL_FILE), "---\ndescription: R\n---\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(tmp.path().join("real"), tmp.path().join("linked")).unwrap();

        let skills = load_skills_from_dir(&s(tmp.path()), false);
        let names: Vec<&str> = skills.iter().map(|sk| sk.name.as_str()).collect();
        assert_eq!(names, ["real"], "hidden and symlinked dirs must be skipped");
    }

    // Go skills_test.go TestLoadSkillsFromDir_SkipNoDescription.
    #[test]
    fn test_load_skills_from_dir_skip_no_description() {
        let tmp = tempfile::tempdir().unwrap();
        write_skill(
            &tmp.path().join("no-desc"), "---\nname: no-description\n---\n\n# No Description\n\nThis skill has no description field.\n",
        );

        let skills = load_skills_from_dir(&s(tmp.path()), false);
        assert!(skills.is_empty());
    }

    // Go skills_test.go TestLoadSkillsFromDir_AllOptionalFields.
    #[test]
    fn test_load_skills_from_dir_all_optional_fields() {
        let tmp = tempfile::tempdir().unwrap();
        write_skill(
            &tmp.path().join("full-skill"), "---\nname: full-skill\ndescription: A complete skill with all fields\nlicense: Apache-2.0\ncompatibility: Requires docker\nmetadata:\n  author: test-org\n  version: \"2.0\"\nallowed-tools:\n  - Bash(git:*)\n  - Read\n---\n\n# Full Skill\n",
        );

        let skills = load_skills_from_dir(&s(tmp.path()), false);

        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "full-skill");
        assert_eq!(skills[0].description, "A complete skill with all fields");
        assert_eq!(skills[0].license, "Apache-2.0");
        assert_eq!(skills[0].compatibility, "Requires docker");
        assert_eq!(skills[0].metadata.len(), 2);
        assert_eq!(skills[0].metadata["author"], "test-org");
        assert_eq!(skills[0].metadata["version"], "2.0");
        assert_eq!(skills[0].allowed_tools, ["Bash(git:*)", "Read"]);
    }

    // Go skills_test.go TestLoadSkillsFromDir_NonExistentDir.
    #[test]
    fn test_load_skills_from_dir_non_existent_dir() {
        let skills = load_skills_from_dir("/nonexistent/path/12345", false);
        assert!(skills.is_empty());
        assert!(load_skills_from_dir("/nonexistent/path/12345", true).is_empty());
    }

    // Go skills_test.go TestLoadSkillsFromDir_RecursiveSymlinkCycle:
    // real-skill/link -> tmpDir must not loop forever.
    #[cfg(unix)]
    #[test]
    fn test_load_skills_from_dir_recursive_symlink_cycle() {
        let tmp = tempfile::tempdir().unwrap();
        let skill_dir = tmp.path().join("real-skill");
        write_skill(
            &skill_dir, "---\nname: real-skill\ndescription: A real skill\n---\n\n# Real Skill\n",
        );
        std::os::unix::fs::symlink(tmp.path(), skill_dir.join("link")).unwrap();

        let skills = load_skills_from_dir(&s(tmp.path()), true);

        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "real-skill");
        assert_eq!(skills[0].description, "A real skill");
    }

    // Go skills_test.go TestLoadSkillsFromDir_RecursiveSymlinkSelfReference:
    // a directory that symlinks to itself must not loop forever.
    #[cfg(unix)]
    #[test]
    fn test_load_skills_from_dir_recursive_symlink_self_reference() {
        let tmp = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("self")).unwrap();

        let skills = load_skills_from_dir(&s(tmp.path()), true);
        assert!(skills.is_empty());
    }

    // Go skills_test.go TestGitAnchoredDirs (4 subcases).
    #[test]
    fn test_git_anchored_dirs() {
        // "git directory at current"
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        assert_eq!(git_anchored_dirs(&s(tmp.path())), vec![s(tmp.path())]);

        // "git directory at parent"
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        let nested = tmp.path().join("sub").join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(
            git_anchored_dirs(&s(&nested)),
            vec![s(tmp.path()), s(&tmp.path().join("sub")), s(&nested)]
        );

        // "git file (worktree)"
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(".git"),
            "gitdir: /somewhere/else/.git",
        )
        .unwrap();
        let nested = tmp.path().join("sub");
        std::fs::create_dir(&nested).unwrap();
        assert_eq!(git_anchored_dirs(&s(&nested)), vec![s(tmp.path()), s(&nested)]);

        // "no git repo"
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(git_anchored_dirs(&s(tmp.path())), vec![s(tmp.path())]);
    }

    // Go skills_test.go TestProjectSearchDirs (4 subcases). Go mocks HOME via
    // t.Setenv; here `home` is passed to the inner function explicitly
    // (deviation 10), preserving the sibling-tempdir isolation the comment
    // describes.
    #[test]
    fn test_project_search_dirs() {
        let fake_home = tempfile::tempdir().unwrap();

        // "in git repo"
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        let nested = tmp.path().join("a").join("b").join("c");
        std::fs::create_dir_all(&nested).unwrap();
        let dirs = project_search_dirs(&s(&nested), &s(fake_home.path()));
        // Ordered root-to-nested (root first, nested last).
        assert_eq!(
            dirs,
            vec![
                s(tmp.path()),
                s(&tmp.path().join("a")),
                s(&tmp.path().join("a").join("b")),
                s(&nested),
            ]
        );

        // "not in git repo"
        let tmp = tempfile::tempdir().unwrap();
        let dirs = project_search_dirs(&s(tmp.path()), &s(fake_home.path()));
        assert_eq!(dirs, vec![s(tmp.path())]);

        // "at git root"
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        let dirs = project_search_dirs(&s(tmp.path()), &s(fake_home.path()));
        assert_eq!(dirs, vec![s(tmp.path())]);

        // "under home walks past git root up to but not including home"
        let home = tempfile::tempdir().unwrap();
        // A sub-repo (its own .git) inside a non-git grouping parent.
        let repo = home.path().join("org").join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let nested = repo.join("pkg").join("skills");
        std::fs::create_dir_all(&nested).unwrap();

        let dirs = project_search_dirs(&s(&nested), &s(home.path()));

        // The git boundary is ignored: every dir from the child of $HOME
        // down to cwd is included, so the grouping parent (org) is reachable.
        assert_eq!(
            dirs,
            vec![
                s(&home.path().join("org")),
                s(&repo),
                s(&repo.join("pkg")),
                s(&nested),
            ]
        );
        assert!(!dirs.contains(&s(home.path())), "$HOME itself must be excluded");
    }

    // Go skills_test.go TestIsHomeSkillPath (home injected; Go used t.Setenv).
    #[test]
    fn test_is_home_skill_path() {
        let home = tempfile::tempdir().unwrap();
        let hp = home.path();

        assert!(is_home_skill_path_with(&s(&hp.join(".codex/skills/skill-a")), hp));
        assert!(is_home_skill_path_with(&s(&hp.join(".claude/skills/skill-b")), hp));
        assert!(is_home_skill_path_with(&s(&hp.join(".agents/skills/skill-c")), hp));
        assert!(!is_home_skill_path_with(
            &s(&hp.join("work/repo/.agents/skills/project-skill")),
            hp
        ));
        let parent = hp.parent().unwrap();
        assert!(!is_home_skill_path_with(&s(&parent.join("elsewhere/skill")), hp));
        // Edge (not in Go): unknown home rejects everything.
        assert!(!is_home_skill_path_with("/anything", Path::new("")));
    }

    // Go skills_test.go TestLoad_KitDirOverridesEverything: with a kit set,
    // only the kit's skills dir is searched — host paths are ignored. The Go
    // test drives this through Load(ctx, ["local"]) + t.Chdir; the Load part
    // lands with the Load family, the search-path contract is verified here.
    #[test]
    fn test_local_search_paths_kit_override() {
        let home = tempfile::tempdir().unwrap();
        // Stage a host-only skill the test must NOT see.
        write_skill(
            &home.path().join(".agents/skills/host-only"), "---\nname: host-only\ndescription: must be hidden\n---\n",
        );
        // Stage a kit skill the test MUST see.
        let kit = tempfile::tempdir().unwrap();
        write_skill(
            &kit.path().join(KIT_SKILLS_SUBDIR).join("from-kit"), "---\nname: from-kit\ndescription: kit skill\n---\n",
        );
        let cwd = tempfile::tempdir().unwrap();

        let paths = local_search_paths(&s(cwd.path()), &s(kit.path()), home.path());
        assert_eq!(
            paths,
            vec![LocalSearchPath {
                dir: join_clean(&s(kit.path()), KIT_SKILLS_SUBDIR),
                recursive: true,
            }]
        );

        let loaded = load_skills_from_dir(&paths[0].dir, paths[0].recursive);
        let names: Vec<&str> = loaded.iter().map(|sk| sk.name.as_str()).collect();
        assert!(names.contains(&"from-kit"));
        assert!(
            !names.contains(&"host-only"),
            "host paths must be ignored when a kit is set"
        );
    }

    // Edge (ruagent seam, no Go counterpart): load_local_skills scans
    // <dir>/skills recursively with later-wins semantics.
    #[test]
    fn test_load_local_skills_seam() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(KIT_SKILLS_SUBDIR).join("alpha")).unwrap();
        std::fs::write(
            dir.path().join(KIT_SKILLS_SUBDIR).join("alpha").join(SKILL_FILE),
            "---\nname: alpha\ndescription: first\n---\n",
        )
        .unwrap();
        // Nested skill (recursive scan) + skill outside the subdir (ignored).
        std::fs::create_dir_all(dir.path().join(KIT_SKILLS_SUBDIR).join("beta").join("deep"))
            .unwrap();
        std::fs::write(
            dir.path().join(KIT_SKILLS_SUBDIR).join("beta").join("deep").join(SKILL_FILE),
            "---\nname: beta\ndescription: nested\n---\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("outside")).unwrap();
        std::fs::write(
            dir.path().join("outside").join(SKILL_FILE),
            "---\nname: outside\ndescription: no\n---\n",
        )
        .unwrap();

        let skills = load_local_skills(dir.path());
        let names: Vec<&str> = skills.iter().map(|sk| sk.name.as_str()).collect();
        assert_eq!(names, ["alpha", "beta"]);
        assert!(skills.iter().all(|sk| sk.local));

        // Missing dir → empty, not an error.
        assert!(load_local_skills(Path::new("/nonexistent/kit/12345")).is_empty());
    }
}
