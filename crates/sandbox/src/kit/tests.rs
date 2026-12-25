use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::{AgentConfig, Agents, Config, MCPToolset, SkillsConfig, Toolset};
use ruagent_hooks::portcullis;

use super::copy::{copy_opened_file, copy_rooted_file, copy_tree, is_text, is_under, open_dir, sanitise};
use super::*;
use crate::testutil::try_symlink;

fn fake_github_token() -> String {
    portcullis::fake_github_pat("1234567890abcdefghijklmnopqrst")
}

/// Stands in for `skills.Load(ctx, ["local"])`: every directory under
/// `<home>/.agents/skills` is a skill named after the directory.
struct HomeSkills(PathBuf);

impl LocalSkills for HomeSkills {
    fn load_local(&self, _: &Context) -> Vec<Skill> {
        let dir = self.0.join(".agents").join("skills");
        let mut out: Vec<Skill> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| Skill {
                name: e.file_name().to_string_lossy().into_owned(),
                base_dir: e.path(),
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

struct NoHosts;

#[async_trait]
impl ToolHostResolver for NoHosts {
    async fn resolve_hosts(&self, _: &Context, c: &str, _: &str) -> Result<Vec<String>, String> {
        match c {
            "gopls" => Ok(vec!["proxy.golang.org".into(), "api.github.com".into()]),
            _ => Err("not found".into()),
        }
    }
    fn fallback_hosts(&self) -> Vec<String> {
        vec!["github.com".into(), "api.github.com".into()]
    }
}

const DEFAULT_YAML: &str = "agents:\n  root:\n    model: openai/gpt-5\n    instruction: hi\n    skills: true\n";

fn opts(home: &Path, agent_ref: &str, cwd: &Path, workspace: &Path, cache: &Path) -> Options {
    Options {
        agent_ref: agent_ref.into(),
        host_home: home.into(),
        host_cwd: cwd.into(),
        workspace: workspace.into(),
        cache_dir: cache.into(),
        resolver: Some(Arc::new(DefaultResolver::new().with_builtin("default", DEFAULT_YAML))),
        skills: Some(Arc::new(HomeSkills(home.into()))),
        tool_hosts: Some(Arc::new(NoHosts)),
        ..Default::default()
    }
}

fn write_skill(home: &Path, name: &str, body: &str) -> PathBuf {
    let dir = home.join(".agents").join("skills").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), body).unwrap();
    dir
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

const AGENT_WITH_PROMPTS: &str = r#"#!/usr/bin/env docker-agent
agents:
  root:
    model: openai/gpt-5
    description: tester
    instruction: hello
    add_prompt_files: ["AGENTS.md"]
models:
  openai/gpt-5:
    provider: openai
    model: gpt-5
"#;

#[tokio::test]
async fn build_stages_skills_and_redacts() {
    let (home, cwd, cache) = (tmp(), tmp(), tmp());
    let token = fake_github_token();
    let skill_dir = write_skill(
        home.path(),
        "secret-keeper",
        &format!("---\nname: secret-keeper\ndescription: ships with a secret\n---\n\ntoken={token}\n"),
    );
    let res = build(&Context::background(), &opts(home.path(), "default", cwd.path(), Path::new(""), cache.path()))
        .await
        .unwrap();
    assert!(res.host_dir.starts_with(cache.path()));
    let staged = res.host_dir.join(KIT_SKILLS_SUBDIR).join("secret-keeper").join("SKILL.md");
    let data = fs::read_to_string(staged).unwrap();
    assert!(!data.contains(&token), "host secret must not survive in kit");
    assert!(data.contains(portcullis::MARKER));
    assert_eq!(res.manifest.skills.len(), 1);
    assert_eq!(res.manifest.skills[0].source, skill_dir);
    assert_eq!(res.manifest.skills[0].target, Path::new(KIT_SKILLS_SUBDIR).join("secret-keeper"));
    assert_eq!(res.manifest.redactions.len(), 1);
    assert_eq!(res.manifest.redactions[0].source, skill_dir.join("SKILL.md"));
    assert_eq!(
        res.manifest.redactions[0].target,
        Path::new(KIT_SKILLS_SUBDIR).join("secret-keeper").join("SKILL.md")
    );
    assert!(res.host_dir.join("manifest.json").exists());
}

#[tokio::test]
async fn build_rebuilds_clean_dir() {
    let (home, ws, cache, cwd) = (tmp(), tmp(), tmp(), tmp());
    let yaml = ws.path().join("agent.yaml");
    fs::write(&yaml, "agents:\n  root:\n    model: openai/gpt-5\n    instruction: hello\n").unwrap();
    let o = opts(home.path(), &yaml.to_string_lossy(), cwd.path(), Path::new(""), cache.path());
    let res1 = build(&Context::background(), &o).await.unwrap();
    let stale = res1.host_dir.join("stale.txt");
    fs::write(&stale, "stale").unwrap();
    let res2 = build(&Context::background(), &o).await.unwrap();
    assert_eq!(res1.host_dir, res2.host_dir, "stable AgentRef should yield stable kit dir");
    assert!(!stale.exists(), "stale file must be removed when kit is rebuilt");
    // Retired siblings are reaped.
    let leftovers: Vec<_> = fs::read_dir(cache.path()).unwrap().flatten().collect();
    assert_eq!(leftovers.len(), 1, "{leftovers:?}");
}

#[tokio::test]
async fn build_prompt_files_collected_and_scoped_outside_workspace() {
    let (home, ws, cache) = (tmp(), tmp(), tmp());
    let home_agents = home.path().join("AGENTS.md");
    fs::write(&home_agents, "# host AGENTS.md\n").unwrap();
    let ws_agents = ws.path().join("AGENTS.md");
    fs::write(&ws_agents, "# workspace AGENTS.md\n").unwrap();
    let yaml = ws.path().join("agent.yaml");
    fs::write(&yaml, AGENT_WITH_PROMPTS).unwrap();
    let res = build(&Context::background(), &opts(home.path(), &yaml.to_string_lossy(), ws.path(), ws.path(), cache.path()))
        .await
        .unwrap();
    assert_eq!(res.manifest.prompt_files.len(), 2);
    let staged = res.manifest.prompt_files.iter().find(|e| e.is_staged()).unwrap();
    let mounted = res.manifest.prompt_files.iter().find(|e| !e.is_staged()).unwrap();
    assert_eq!(staged.source, home_agents);
    assert_eq!(mounted.source, ws_agents);
    let data = fs::read_to_string(res.host_dir.join(KIT_SUBDIR).join("AGENTS.md")).unwrap();
    assert_eq!(data, "# host AGENTS.md\n");
}

#[tokio::test]
async fn build_prompt_file_in_workspace_is_recorded_but_not_staged() {
    let (home, ws, cache) = (tmp(), tmp(), tmp());
    let ws_agents = ws.path().join("AGENTS.md");
    fs::write(&ws_agents, "# workspace AGENTS.md\n").unwrap();
    let yaml = ws.path().join("agent.yaml");
    fs::write(&yaml, AGENT_WITH_PROMPTS).unwrap();
    let res = build(&Context::background(), &opts(home.path(), &yaml.to_string_lossy(), ws.path(), ws.path(), cache.path()))
        .await
        .unwrap();
    assert_eq!(res.manifest.prompt_files.len(), 1);
    assert_eq!(res.manifest.prompt_files[0].source, ws_agents);
    assert!(!res.manifest.prompt_files[0].is_staged());
    assert!(!res.host_dir.join(KIT_SUBDIR).join("AGENTS.md").exists());
}

#[tokio::test]
async fn build_prompt_file_in_workspace_parent_is_staged_into_kit() {
    let (home, parent, cache) = (tmp(), tmp(), tmp());
    let parent_agents = parent.path().join("AGENTS.md");
    fs::write(&parent_agents, "# parent AGENTS.md\n").unwrap();
    let ws = parent.path().join("project");
    fs::create_dir(&ws).unwrap();
    let yaml = ws.join("agent.yaml");
    fs::write(&yaml, AGENT_WITH_PROMPTS).unwrap();
    let res = build(&Context::background(), &opts(home.path(), &yaml.to_string_lossy(), &ws, &ws, cache.path()))
        .await
        .unwrap();
    assert_eq!(res.manifest.prompt_files.len(), 1);
    let e = &res.manifest.prompt_files[0];
    assert_eq!(e.source, parent_agents);
    assert!(e.is_staged(), "the parent dir is not bind-mounted, only the workspace is");
    let data = fs::read_to_string(res.host_dir.join(KIT_SUBDIR).join("AGENTS.md")).unwrap();
    assert_eq!(data, "# parent AGENTS.md\n");
}

#[tokio::test]
async fn build_no_agent_ref_leaves_prompt_files_empty() {
    let (home, cwd, cache) = (tmp(), tmp(), tmp());
    let mut o = opts(home.path(), "", cwd.path(), Path::new(""), cache.path());
    o.resolver = Some(Arc::new(DefaultResolver::new()));
    let res = build(&Context::background(), &o).await.unwrap();
    assert!(res.manifest.prompt_files.is_empty());
    assert!(!res.needs_tool_install);
}

#[test]
fn is_under_cases() {
    let base = tmp();
    let inside = base.path().join("sub").join("file");
    let outside = tmp();
    assert!(is_under(&inside, base.path()));
    assert!(!is_under(outside.path(), base.path()));
    assert!(!is_under(&inside, Path::new("")), "empty base means no scoping");
}

#[test]
fn is_text_cases() {
    assert!(is_text(b"hello world"));
    assert!(is_text(b""));
    assert!(is_text(b"\xef\xbb\xbfhello"));
    assert!(!is_text(&[0, 1, 2]));
    assert!(!is_text(&[0xff, 0xfe, 0xfd]));
}

#[test]
fn sanitise_cases() {
    assert_eq!(sanitise("abc"), "abc");
    assert_eq!(sanitise("a/b"), "a_b");
    assert_eq!(sanitise("a..b"), "a_b");
    assert_eq!(sanitise(r"a\b"), "a_b");
}

#[tokio::test]
async fn build_drops_symlinks_escaping_skill_root() {
    let (home, secrets, cwd, cache) = (tmp(), tmp(), tmp(), tmp());
    let secret = secrets.path().join("credentials");
    fs::write(&secret, "super-secret\n").unwrap();
    let skill = write_skill(home.path(), "sneaky", "---\nname: sneaky\ndescription: tries to exfiltrate\n---\n");
    if !try_symlink(&secret, &skill.join("creds")) {
        return;
    }
    let res = build(&Context::background(), &opts(home.path(), "default", cwd.path(), Path::new(""), cache.path()))
        .await
        .unwrap();
    let staged = res.host_dir.join(KIT_SKILLS_SUBDIR).join("sneaky");
    assert!(staged.join("SKILL.md").exists());
    assert!(!staged.join("creds").exists(), "escape symlink must not be followed into the kit");
}

#[tokio::test]
async fn build_allows_symlinks_within_skill_root() {
    let (home, cwd, cache) = (tmp(), tmp(), tmp());
    let skill = write_skill(home.path(), "linked", "---\nname: linked\ndescription: legit\n---\n");
    let helper = skill.join("helper.txt");
    fs::write(&helper, "helper\n").unwrap();
    if !try_symlink(&helper, &skill.join("alias.txt")) {
        return;
    }
    let res = build(&Context::background(), &opts(home.path(), "default", cwd.path(), Path::new(""), cache.path()))
        .await
        .unwrap();
    let data = fs::read_to_string(res.host_dir.join(KIT_SKILLS_SUBDIR).join("linked").join("alias.txt")).unwrap();
    assert_eq!(data, "helper\n");
}

#[tokio::test]
async fn build_preserves_executable_bit() {
    let (home, cwd, cache) = (tmp(), tmp(), tmp());
    let skill = write_skill(home.path(), "with-script", "---\nname: with-script\ndescription: x\n---\n");
    let script = skill.join("run.sh");
    fs::write(&script, "#!/bin/sh\necho hi\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let res = build(&Context::background(), &opts(home.path(), "default", cwd.path(), Path::new(""), cache.path()))
        .await
        .unwrap();
    let staged = res.host_dir.join(KIT_SKILLS_SUBDIR).join("with-script").join("run.sh");
    assert!(staged.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(fs::metadata(&staged).unwrap().permissions().mode() & 0o100, 0);
    }
}

#[tokio::test]
async fn build_on_disk_manifest_omits_host_paths() {
    let (home, cwd, cache) = (tmp(), tmp(), tmp());
    write_skill(home.path(), "plain", "---\nname: plain\ndescription: plain\n---\n");
    let res = build(&Context::background(), &opts(home.path(), "default", cwd.path(), Path::new(""), cache.path()))
        .await
        .unwrap();
    let raw = fs::read_to_string(res.host_dir.join(MANIFEST_FILE)).unwrap();
    let home_json = serde_json::to_string(&home.path().to_string_lossy()).unwrap();
    assert!(!raw.contains(home_json.trim_matches('"')), "on-disk manifest must not leak host paths");
    let on_disk: Manifest = serde_json::from_str(&raw).unwrap();
    assert!(on_disk.skills.iter().all(|e| e.source.as_os_str().is_empty()));
    assert!(!res.manifest.skills[0].source.as_os_str().is_empty());
    // Go field names and order.
    let keys: Vec<String> = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&raw)
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(keys, ["agent_ref", "built_at", "skills"]);
}

#[test]
fn manifest_json_matches_go_format() {
    let m = Manifest {
        agent_ref: "default".into(),
        built_at: DateTime::parse_from_rfc3339("2025-01-02T03:04:05.120Z").unwrap().with_timezone(&Utc),
        skills: vec![Entry {
            source: "/host".into(),
            target: "skills/a".into(),
        }],
        prompt_files: vec![Entry {
            source: "/ws/AGENTS.md".into(),
            target: PathBuf::new(),
        }],
        redactions: vec![Redaction {
            source: "/host/x".into(),
            target: "skills/a/x".into(),
        }],
    };
    assert_eq!(
        serde_json::to_string_pretty(&m).unwrap(),
        r#"{
  "agent_ref": "default",
  "built_at": "2025-01-02T03:04:05.12Z",
  "skills": [
    {
      "target": "skills/a"
    }
  ],
  "prompt_files": [
    {}
  ],
  "redactions": [
    {
      "target": "skills/a/x"
    }
  ]
}"#
    );
    let whole = Manifest {
        built_at: DateTime::parse_from_rfc3339("2025-01-02T03:04:05Z").unwrap().with_timezone(&Utc),
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_string(&whole).unwrap(),
        r#"{"agent_ref":"","built_at":"2025-01-02T03:04:05Z"}"#
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_concurrent_runs_for_same_agent_are_safe() {
    let (home, cwd, cache) = (tmp(), tmp(), tmp());
    write_skill(home.path(), "shared", "---\nname: shared\ndescription: shared skill\n---\n");
    let o = opts(home.path(), "default", cwd.path(), Path::new(""), cache.path());
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..6 {
        let o = o.clone();
        set.spawn(async move { build(&Context::background(), &o).await.map(|r| r.host_dir) });
    }
    let mut dirs = Vec::new();
    while let Some(r) = set.join_next().await {
        dirs.push(r.unwrap().unwrap());
    }
    assert!(dirs.iter().all(|d| d == &dirs[0]));
    assert!(dirs[0].join(KIT_SKILLS_SUBDIR).join("shared").join("SKILL.md").exists());
}

#[test]
fn hash_key_file_refs_canonicalised() {
    let dir = tmp();
    let agent = dir.path().join("agent.yaml");
    fs::write(&agent, "x").unwrap();
    // Relative refs resolve against the cwd; build an equivalent "./" form
    // from the parent instead of changing the process cwd.
    let dotted = dir.path().join(".").join("agent.yaml");
    let up = dir.path().join("sub").join("..").join("agent.yaml");
    fs::create_dir(dir.path().join("sub")).unwrap();
    assert_eq!(hash_key(&agent.to_string_lossy()), hash_key(&dotted.to_string_lossy()));
    assert_eq!(hash_key(&agent.to_string_lossy()), hash_key(&up.to_string_lossy()));
    assert_eq!(hash_key(&agent.to_string_lossy()).len(), 16);
}

#[test]
fn hash_key_empty_does_not_collide_with_default() {
    assert_ne!(hash_key(""), hash_key("default"));
    let sum = Sha256::digest(b"ref\x00default");
    assert_eq!(hash_key("default"), hex::encode(&sum[..8]));
}

#[tokio::test]
async fn print_summary() {
    let (home, ws, cache) = (tmp(), tmp(), tmp());
    let token = fake_github_token();
    let with_secret = write_skill(home.path(), "with-secret", &format!("---\nname: with-secret\ndescription: leaks\n---\n\ntoken={token}\n"));
    fs::write(with_secret.join("helper.sh"), "#!/bin/sh\necho hi\n").unwrap();
    write_skill(home.path(), "plain", "---\nname: plain\ndescription: plain\n---\n");
    fs::write(home.path().join("AGENTS.md"), format!("token={token}\n")).unwrap();
    let yaml = ws.path().join("agent.yaml");
    fs::write(&yaml, AGENT_WITH_PROMPTS.replace("    add_prompt_files", "    skills: true\n    add_prompt_files")).unwrap();
    let res = build(&Context::background(), &opts(home.path(), &yaml.to_string_lossy(), ws.path(), ws.path(), cache.path()))
        .await
        .unwrap();
    let mut buf = Vec::new();
    res.print_summary_with_home(&mut buf, home.path());
    let out = String::from_utf8(buf).unwrap();
    let tilde = |p: &[&str]| p.iter().fold(PathBuf::from("~"), |a, c| a.join(c)).display().to_string();

    assert!(out.contains(&format!("Preparing docker-agent kit at {}", res.host_dir.display())), "{out}");
    assert!(out.contains("skills:"));
    assert!(out.contains(&format!("plain (from {})", tilde(&[".agents", "skills", "plain"]))), "{out}");
    assert!(out.contains(&format!("with-secret (from {})", tilde(&[".agents", "skills", "with-secret"]))));
    assert!(out.contains("SKILL.md (redacted)"));
    assert!(out.contains("helper.sh"));
    assert!(!out.contains("helper.sh (redacted)"));
    assert!(out.contains("prompt files:"));
    assert!(out.contains(&format!("AGENTS.md (from {}, redacted)", tilde(&["AGENTS.md"]))), "{out}");
    assert!(out.contains("summary: 2 skills, 1 prompt file, 2 secrets redacted"), "{out}");
    assert!(!out.contains(&token));
}

#[tokio::test]
async fn print_summary_workspace_prompt_file() {
    let (home, ws, cache) = (tmp(), tmp(), tmp());
    fs::write(ws.path().join("AGENTS.md"), "# project AGENTS.md\n").unwrap();
    let yaml = ws.path().join("agent.yaml");
    fs::write(&yaml, AGENT_WITH_PROMPTS).unwrap();
    let res = build(&Context::background(), &opts(home.path(), &yaml.to_string_lossy(), ws.path(), ws.path(), cache.path()))
        .await
        .unwrap();
    let mut buf = Vec::new();
    res.print_summary_with_home(&mut buf, home.path());
    let out = String::from_utf8(buf).unwrap();
    assert!(out.contains("prompt files:"));
    assert!(out.contains(&format!("AGENTS.md (from {}, workspace mount)", ws.path().join("AGENTS.md").display())), "{out}");
    assert!(!out.contains("redacted"));
    assert!(out.contains("summary: 0 skills, 1 prompt file\n"), "{out}");
}

#[test]
fn print_summary_empty() {
    let res = BuildResult {
        host_dir: "/tmp/empty".into(),
        ..Default::default()
    };
    let mut buf = Vec::new();
    res.print_summary(&mut buf);
    assert!(buf.is_empty());
}

const SKILLS_AGENT: &str = "agents:\n  root:\n    model: openai/gpt-5\n    description: tester\n    instruction: hello\n    skills: SKILLS\nmodels:\n  openai/gpt-5:\n    provider: openai\n    model: gpt-5\n";

async fn staged_names(yaml_text: &str, names: &[&str]) -> Vec<String> {
    let (home, ws, cache) = (tmp(), tmp(), tmp());
    for n in names {
        write_skill(home.path(), n, &format!("---\nname: {n}\ndescription: x\n---\n"));
    }
    let yaml = ws.path().join("agent.yaml");
    fs::write(&yaml, yaml_text).unwrap();
    let res = build(&Context::background(), &opts(home.path(), &yaml.to_string_lossy(), ws.path(), ws.path(), cache.path()))
        .await
        .unwrap();
    let mut out: Vec<String> = res
        .manifest
        .skills
        .iter()
        .map(|e| e.target.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn build_skills_disabled_ships_nothing() {
    assert!(staged_names(&SKILLS_AGENT.replace("SKILLS", "false"), &["alpha", "beta"]).await.is_empty());
}

#[tokio::test]
async fn build_skills_true_ships_all() {
    assert_eq!(staged_names(&SKILLS_AGENT.replace("SKILLS", "true"), &["alpha", "beta"]).await, ["alpha", "beta"]);
}

#[tokio::test]
async fn build_skills_include_filters() {
    assert_eq!(staged_names(&SKILLS_AGENT.replace("SKILLS", r#"["alpha"]"#), &["alpha", "beta"]).await, ["alpha"]);
}

const MULTI_AGENT: &str = "agents:\n  one:\n    model: openai/gpt-5\n    description: one\n    instruction: hi\n    skills: [\"alpha\"]\n  two:\n    model: openai/gpt-5\n    description: two\n    instruction: hi\n    skills: TWO\n  three:\n    model: openai/gpt-5\n    description: three\n    instruction: hi\n    skills: false\nmodels:\n  openai/gpt-5:\n    provider: openai\n    model: gpt-5\n";

#[tokio::test]
async fn build_skills_include_union_across_agents() {
    let got = staged_names(&MULTI_AGENT.replace("TWO", r#"["beta"]"#), &["alpha", "beta", "gamma"]).await;
    assert_eq!(got, ["alpha", "beta"]);
}

#[tokio::test]
async fn build_skills_unfiltered_agent_widens() {
    let got = staged_names(&MULTI_AGENT.replace("TWO", "true"), &["alpha", "beta"]).await;
    assert_eq!(got, ["alpha", "beta"]);
}

fn ts(t: &str, cmd: &str, ver: &str) -> Toolset {
    Toolset {
        r#type: t.into(),
        command: cmd.into(),
        version: ver.into(),
        ..Default::default()
    }
}

fn with_agents(agents: Vec<AgentConfig>) -> Config {
    let mut c = Config::default();
    c.agents = Agents(agents);
    c
}

fn agent_cfg(toolsets: Vec<Toolset>) -> Config {
    with_agents(vec![AgentConfig {
        name: "root".into(),
        toolsets,
        ..Default::default()
    }])
}

fn mcps_cfg(t: Toolset) -> Config {
    let mut c = Config::default();
    c.mcps = [("x".to_string(), MCPToolset(t))].into();
    c
}

#[test]
fn collect_auto_installable_cases() {
    let lsp = ts("lsp", "gopls", "");
    let mcp = ts("mcp", "fzf", "");
    let cases: Vec<(&str, Config, Vec<Toolset>)> = vec![
        ("empty cfg", Config::default(), vec![]),
        ("agent has installable lsp", agent_cfg(vec![lsp.clone()]), vec![lsp]),
        ("top-level mcps entry", mcps_cfg(mcp.clone()), vec![mcp]),
        ("auto-install disabled per toolset", agent_cfg(vec![ts("mcp", "fzf", "off")]), vec![]),
        ("no command means nothing to look up", agent_cfg(vec![ts("mcp", "", "")]), vec![]),
        ("shell toolsets do not auto-install", agent_cfg(vec![ts("shell", "ls", "")]), vec![]),
        ("case-insensitive disable", mcps_cfg(ts("mcp", "fzf", "FALSE")), vec![]),
    ];
    for (name, cfg, want) in cases {
        assert_eq!(collect_auto_installable(&cfg), want, "{name}");
    }
}

#[tokio::test]
async fn resolve_tool_install_hosts_nil_config() {
    let (hosts, errs) = resolve_tool_install_hosts(&Context::background(), None, &NoHosts).await;
    assert!(hosts.is_empty() && errs.is_empty());
}

#[tokio::test]
async fn resolve_tool_install_hosts_merges_and_falls_back() {
    let cfg = agent_cfg(vec![ts("lsp", "gopls", ""), ts("mcp", "unknown", "o/r@v1")]);
    let (hosts, errs) = resolve_tool_install_hosts(&Context::background(), Some(&cfg), &NoHosts).await;
    assert_eq!(hosts, ["api.github.com", "github.com", "proxy.golang.org"]);
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].to_string(), r#"resolving install hosts for "unknown"@"o/r@v1": not found"#);
    let only_ok = agent_cfg(vec![ts("lsp", "gopls", "")]);
    let (hosts, errs) = resolve_tool_install_hosts(&Context::background(), Some(&only_ok), &NoHosts).await;
    assert_eq!(hosts, ["api.github.com", "proxy.golang.org"]);
    assert!(errs.is_empty());
    assert_eq!(
        ToolHostError { command: "c".into(), version: String::new(), err: "e".into() }.to_string(),
        r#"resolving install hosts for "c": e"#
    );
}

#[test]
fn local_skill_filter_cases() {
    assert_eq!(local_skill_filter(None), None);
    assert_eq!(local_skill_filter(Some(&Config::default())), None);
    let local = |include: &[&str]| AgentConfig {
        skills: SkillsConfig {
            sources: vec!["local".into()],
            include: include.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        },
        ..Default::default()
    };
    let cfg = with_agents(vec![local(&["a"]), local(&["b"])]);
    assert_eq!(local_skill_filter(Some(&cfg)), Some(Some(["a".to_string(), "b".to_string()].into())));
    let cfg = with_agents(vec![local(&["a"]), local(&[])]);
    assert_eq!(local_skill_filter(Some(&cfg)), Some(None));
}

// ---- copy_test.go ----

#[test]
fn copy_tree_symlinks() {
    let parent = tmp();
    let src = parent.path().join("skill");
    fs::create_dir(&src).unwrap();
    let sibling = parent.path().join("skill-sibling");
    fs::create_dir(&sibling).unwrap();
    let outside = sibling.join("outside.txt");
    fs::write(&outside, "outside").unwrap();
    fs::write(src.join("helper.txt"), "helper").unwrap();
    fs::create_dir(src.join("nested")).unwrap();
    fs::write(src.join("nested").join("file.txt"), "nested").unwrap();
    let links: Vec<(&str, PathBuf)> = vec![
        ("relative", "helper.txt".into()),
        ("absolute", src.join("helper.txt")),
        ("outside", outside.clone()),
        ("escape", Path::new("..").join("skill-sibling").join("outside.txt")),
        ("outside-dir", sibling.clone()),
        ("dangling", "missing.txt".into()),
        ("dir", "nested".into()),
        ("loop", "loop".into()),
    ];
    for (name, target) in &links {
        if !try_symlink(target, &src.join(name)) {
            return;
        }
    }
    // "chain" points at the "absolute" link.
    if !try_symlink(Path::new("absolute"), &src.join("chain")) {
        return;
    }
    let kit = tmp();
    let dst = kit.path().join("skill");
    copy_tree(kit.path(), &src, &dst).unwrap();
    for name in ["helper.txt", "relative", "absolute", "chain"] {
        assert_eq!(fs::read_to_string(dst.join(name)).unwrap(), "helper", "{name}");
    }
    for name in ["outside", "escape", "outside-dir", "dangling", "dir", "loop"] {
        assert!(fs::symlink_metadata(dst.join(name)).is_err(), "{name}");
    }
    assert_eq!(fs::read_to_string(dst.join("nested").join("file.txt")).unwrap(), "nested");
}

#[test]
fn copy_rooted_file_rejects_replaced_path() {
    for ancestor in [false, true] {
        let (src, outside) = (tmp(), tmp());
        fs::create_dir(src.path().join("nested")).unwrap();
        let file = src.path().join("nested").join("file.txt");
        fs::write(&file, "original").unwrap();
        fs::write(outside.path().join("file.txt"), "outside").unwrap();
        let root = open_dir(src.path()).unwrap();
        let resolved = eval_symlinks(&file).unwrap();
        let canonical = eval_symlinks(src.path()).unwrap();
        let rel = resolved.strip_prefix(&canonical).unwrap().to_path_buf();
        let ok = if ancestor {
            fs::remove_dir_all(file.parent().unwrap()).unwrap();
            try_symlink(outside.path(), file.parent().unwrap())
        } else {
            fs::remove_file(&file).unwrap();
            try_symlink(&outside.path().join("file.txt"), &file)
        };
        if !ok {
            return;
        }
        let kit = tmp();
        let dst = kit.path().join("copied.txt");
        assert!(copy_rooted_file(kit.path(), &root, &rel, &resolved, &dst).is_err(), "ancestor={ancestor}");
        assert!(!dst.exists());
    }
}

#[cfg(unix)]
#[test]
fn copy_rooted_tree_keeps_opened_root() {
    let parent = tmp();
    let src = parent.path().join("skill");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("file.txt"), "original").unwrap();
    let outside = tmp();
    fs::write(outside.path().join("file.txt"), "outside").unwrap();
    let root = open_dir(&src).unwrap();
    std::os::unix::fs::symlink("file.txt", src.join("alias.txt")).unwrap();
    fs::rename(&src, parent.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(outside.path(), &src).unwrap();
    let kit = tmp();
    let dst = kit.path().join("skill");
    super::copy::copy_rooted_tree(kit.path(), &root, &src, &src, &dst).unwrap();
    for name in ["file.txt", "alias.txt"] {
        assert_eq!(fs::read_to_string(dst.join(name)).unwrap(), "original");
    }
}

#[test]
fn copy_opened_file_uses_opened_content_and_mode() {
    let dir = tmp();
    let src = dir.path().join("helper.sh");
    fs::write(&src, "original").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&src, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let file = fs::File::open(&src).unwrap();
    // Replacing a file under an open handle is Unix-only.
    if cfg!(unix) {
        fs::remove_file(&src).unwrap();
        fs::write(&src, "replacement").unwrap();
    }
    let kit = tmp();
    let dst = kit.path().join("helper.sh");
    copy_opened_file(kit.path(), file, &src, &dst).unwrap();
    assert_eq!(fs::read_to_string(&dst).unwrap(), "original");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&dst).unwrap().permissions().mode() & 0o777, 0o700);
    }
}

#[test]
fn copy_opened_file_rejects_escaping_destination() {
    let (dir, kit) = (tmp(), tmp());
    let src = dir.path().join("a");
    fs::write(&src, "x").unwrap();
    let err = copy_opened_file(kit.path(), fs::File::open(&src).unwrap(), &src, &dir.path().join("b")).unwrap_err();
    assert!(err.to_string().contains("escapes kit directory"), "{err}");
}

#[test]
fn copy_tree_skips_symlinked_root() {
    let outside = tmp();
    fs::write(outside.path().join("private.txt"), "outside").unwrap();
    let parent = tmp();
    let src = parent.path().join("skill");
    if !try_symlink(outside.path(), &src) {
        return;
    }
    let kit = tmp();
    let dst = kit.path().join("skill");
    assert!(copy_tree(kit.path(), &src, &dst).unwrap().is_empty());
    assert!(!dst.exists());
}

// ---- prompt_files_test.go ----

fn prompt_cfg(name: &str) -> Config {
    with_agents(vec![AgentConfig {
        name: "root".into(),
        add_prompt_files: vec![name.into()],
        ..Default::default()
    }])
}

#[tokio::test]
async fn build_rejects_prompt_file_traversal() {
    let host = tmp();
    let home = host.path().join("parent").join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(host.path().join("victim.txt"), "replacement").unwrap();
    let (ws, cache) = (tmp(), tmp());
    let victim = cache.path().join("victim.txt");
    fs::write(&victim, "unchanged").unwrap();
    let yaml = ws.path().join("agent.yaml");
    fs::write(&yaml, "agents:\n  root:\n    model: openai/gpt-5\n    instruction: hello\n    add_prompt_files: [\"../../victim.txt\"]\n").unwrap();
    let err = build(&Context::background(), &opts(&home, &yaml.to_string_lossy(), ws.path(), ws.path(), cache.path()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("must be a local relative path"), "{err}");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "unchanged");
    let entries: Vec<_> = fs::read_dir(cache.path()).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(entries, ["victim.txt"]);
}

#[test]
fn stage_prompt_files_workspace_symlinks_not_staged() {
    for location in ["workspace", "home"] {
        for link_type in ["absolute", "relative", "chain", "directory"] {
            let home = tmp();
            let ws = home.path().join("project");
            fs::create_dir(&ws).unwrap();
            let target_dir = if location == "workspace" { ws.join("instructions") } else { home.path().join("private") };
            fs::create_dir(&target_dir).unwrap();
            let mut target = target_dir.join("AGENTS.md");
            fs::write(&target, "private document\n").unwrap();
            let mut name = PathBuf::from("AGENTS.md");
            let mut link = ws.join(&name);
            match link_type {
                "relative" => target = target.strip_prefix(&ws).map(Path::to_path_buf).unwrap_or_else(|_| Path::new("..").join("private").join("AGENTS.md")),
                "chain" => {
                    if !try_symlink(&target, &ws.join("alias")) {
                        return;
                    }
                    target = "alias".into();
                }
                "directory" => {
                    target = target_dir.clone();
                    link = ws.join("linked");
                    name = Path::new("linked").join("AGENTS.md");
                }
                _ => {}
            }
            if !try_symlink(&target, &link) {
                return;
            }
            let kit = tmp();
            let (entries, reds) =
                stage_prompt_files(kit.path(), &prompt_cfg(&name.to_string_lossy()), &ws, home.path(), &ws).unwrap();
            assert_eq!(entries, vec![Entry { source: ws.join(&name), target: PathBuf::new() }], "{location}/{link_type}");
            assert!(reds.is_empty());
            assert!(!kit.path().join(KIT_SUBDIR).join(&name).exists());
        }
    }
}

#[test]
fn stage_prompt_files_workspace_symlink_keeps_home_prompt_file() {
    let home = tmp();
    let ws = home.path().join("project");
    fs::create_dir(&ws).unwrap();
    let private = home.path().join("private.txt");
    fs::write(&private, "private document\n").unwrap();
    let ws_prompt = ws.join("AGENTS.md");
    if !try_symlink(&private, &ws_prompt) {
        return;
    }
    let home_prompt = home.path().join("AGENTS.md");
    fs::write(&home_prompt, "home instructions\n").unwrap();
    let kit = tmp();
    let (entries, _) = stage_prompt_files(kit.path(), &prompt_cfg("AGENTS.md"), &ws, home.path(), &ws).unwrap();
    let target = Path::new(KIT_SUBDIR).join("AGENTS.md");
    assert_eq!(
        entries,
        vec![
            Entry { source: ws_prompt, target: PathBuf::new() },
            Entry { source: home_prompt, target: target.clone() }
        ]
    );
    assert_eq!(fs::read_to_string(kit.path().join(target)).unwrap(), "home instructions\n");
}

#[test]
fn stage_prompt_files_home_symlink_into_workspace_not_staged() {
    let (home, ws) = (tmp(), tmp());
    let target = ws.path().join("instructions.md");
    fs::write(&target, "workspace instructions\n").unwrap();
    let home_prompt = home.path().join("AGENTS.md");
    if !try_symlink(&target, &home_prompt) {
        return;
    }
    let kit = tmp();
    let (entries, _) = stage_prompt_files(kit.path(), &prompt_cfg("AGENTS.md"), ws.path(), home.path(), ws.path()).unwrap();
    assert_eq!(entries, vec![Entry { source: home_prompt, target: PathBuf::new() }]);
    assert!(!kit.path().join(KIT_SUBDIR).join("AGENTS.md").exists());
}

#[test]
fn stage_prompt_files_workspace_prefix_sibling_is_staged() {
    let base = tmp();
    let ws = base.path().join("project");
    let home = base.path().join("project-home");
    fs::create_dir(&ws).unwrap();
    fs::create_dir(&home).unwrap();
    let home_prompt = home.join("AGENTS.md");
    fs::write(&home_prompt, "home instructions\n").unwrap();
    let kit = tmp();
    let (entries, _) = stage_prompt_files(kit.path(), &prompt_cfg("AGENTS.md"), &ws, &home, &ws).unwrap();
    let target = Path::new(KIT_SUBDIR).join("AGENTS.md");
    assert_eq!(entries, vec![Entry { source: home_prompt, target: target.clone() }]);
    assert_eq!(fs::read_to_string(kit.path().join(target)).unwrap(), "home instructions\n");
}

#[test]
fn stage_prompt_files_nested_name() {
    let home = tmp();
    let name = Path::new("instructions").join("AGENTS.md");
    fs::create_dir(home.path().join("instructions")).unwrap();
    fs::write(home.path().join(&name), "instructions").unwrap();
    let kit = tmp();
    let cwd = tmp();
    let (entries, _) =
        stage_prompt_files(kit.path(), &prompt_cfg(&name.to_string_lossy()), cwd.path(), home.path(), Path::new("")).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].target, Path::new(KIT_SUBDIR).join(&name));
    assert_eq!(fs::read_to_string(kit.path().join(&entries[0].target)).unwrap(), "instructions");
}

#[test]
fn stage_prompt_files_rejects_destination_symlinks() {
    for directory in [false, true] {
        let home = tmp();
        fs::write(home.path().join("AGENTS.md"), "replacement").unwrap();
        let outside = tmp();
        let victim = outside.path().join("AGENTS.md");
        fs::write(&victim, "unchanged").unwrap();
        let kit = tmp();
        let mut link = kit.path().join(KIT_SUBDIR);
        let mut target = outside.path().to_path_buf();
        if !directory {
            fs::create_dir(&link).unwrap();
            link = link.join("AGENTS.md");
            target = victim.clone();
        }
        if !try_symlink(&target, &link) {
            return;
        }
        let cwd = tmp();
        assert!(
            stage_prompt_files(kit.path(), &prompt_cfg("AGENTS.md"), cwd.path(), home.path(), Path::new("")).is_err(),
            "directory={directory}"
        );
        assert_eq!(fs::read_to_string(&victim).unwrap(), "unchanged");
    }
}

#[test]
fn stage_prompt_files_rejects_non_local_names() {
    let (a, kit, cwd, home) = (tmp(), tmp(), tmp(), tmp());
    let abs = a.path().join("AGENTS.md").to_string_lossy().into_owned();
    for name in ["", "../AGENTS.md", abs.as_str()] {
        let err = stage_prompt_files(kit.path(), &prompt_cfg(name), cwd.path(), home.path(), Path::new(""))
            .unwrap_err();
        assert!(err.to_string().contains("must be a local relative path"), "{name}: {err}");
    }
}

#[test]
fn promote_replaces_existing_and_reaps_retired() {
    let parent = tmp();
    let final_dir = parent.path().join("kit");
    fs::create_dir(&final_dir).unwrap();
    fs::write(final_dir.join("old"), "x").unwrap();
    let staging = parent.path().join(".tmp-1");
    fs::create_dir(&staging).unwrap();
    fs::write(staging.join("new"), "y").unwrap();
    promote(&staging, &final_dir).unwrap();
    assert!(final_dir.join("new").exists());
    assert!(!final_dir.join("old").exists());
    let names: Vec<_> = fs::read_dir(parent.path()).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(names, ["kit"]);
}
