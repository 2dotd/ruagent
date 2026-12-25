//! Port of `pkg/skills/frontmatter.go`.

use crate::skills::Skill;

/// Go `parseFrontmatter`: extracts and parses the YAML-like frontmatter from
/// a markdown file. Instead of using a full YAML parser (which rejects
/// unquoted colons in values), we do simple line-by-line key: value splitting
/// on the first ": ". This is more robust for the simple frontmatter format
/// used by skill files.
///
/// Go returns `(Skill, bool)`; here `None` is the `false` case.
pub fn parse_frontmatter(content: &str) -> Option<Skill> {
    let content = content.replace("\r\n", "\n");
    let content = content.replace('\r', "\n");

    let rest = content.strip_prefix("---\n")?;

    // Go: block, _, found := strings.Cut("\n"+rest+"\n", "\n---\n")
    let padded = format!("\n{rest}\n");
    let end = padded.find("\n---\n")?;
    let block = &padded[..end];

    let mut skill = Skill::default();
    // Tracks multi-line keys like "metadata" or "allowed-tools".
    let mut current_key = String::new();

    for line in block.split('\n') {
        // Indented lines belong to the current multi-line key.
        if let Some(first) = line.chars().next() {
            if first == ' ' || first == '\t' {
                parse_indented_line(&mut skill, &current_key, line.trim());
                continue;
            }
        }

        current_key.clear();
        let (key, value) = match split_key_value(line) {
            Some(kv) => kv,
            None => continue,
        };

        if parse_top_level_line(&mut skill, &key, &value) {
            current_key = key;
        }
    }

    Some(skill)
}

/// Go `parseTopLevelLine`: assigns a frontmatter key/value to the right
/// Skill field. Returns true if the key opens a multi-line block whose
/// subsequent indented lines must be collected by [`parse_indented_line`].
fn parse_top_level_line(skill: &mut Skill, key: &str, value: &str) -> bool {
    match key {
        "name" => skill.name = unquote(value),
        "description" => skill.description = unquote(value),
        "license" => skill.license = unquote(value),
        "compatibility" => skill.compatibility = unquote(value),
        "context" => skill.context = unquote(value),
        "model" => skill.model = unquote(value),
        "metadata" => {
            // metadata is always multi-line.
            return true;
        }
        "allowed-tools" => {
            if value.is_empty() {
                // Block form: subsequent indented "- item" lines.
                return true;
            }
            // Inline comma-separated list.
            for item in value.split(',') {
                let t = unquote(item.trim());
                if !t.is_empty() {
                    skill.allowed_tools.push(t);
                }
            }
        }
        "toolsets" => {
            if value.is_empty() {
                // Block form: subsequent indented "- item" lines.
                return true;
            }
            // Inline comma-separated list.
            for item in value.split(',') {
                let t = unquote(item.trim());
                if !t.is_empty() {
                    skill.toolsets.push(t);
                }
            }
        }
        _ => {}
    }
    false
}

/// Go `parseIndentedLine`: accumulates an indented child line into the
/// multi-line block identified by `parent_key`.
fn parse_indented_line(skill: &mut Skill, parent_key: &str, line: &str) {
    match parent_key {
        "metadata" => {
            if let Some((k, v)) = split_key_value(line) {
                skill.metadata.insert(k, unquote(&v));
            }
        }
        "allowed-tools" => {
            if let Some(item) = line.strip_prefix("- ") {
                skill.allowed_tools.push(unquote(item.trim()));
            }
        }
        "toolsets" => {
            if let Some(item) = line.strip_prefix("- ") {
                skill.toolsets.push(unquote(item.trim()));
            }
        }
        _ => {}
    }
}

/// Go `splitKeyValue`: splits a line on the first ": " into key and value.
/// It also handles bare "key:" (no value) for keys that introduce a block.
/// Go returns `(key, value, ok)`; `None` is the `false` case.
pub(crate) fn split_key_value(line: &str) -> Option<(String, String)> {
    if let Some(pos) = line.find(": ") {
        return Some((line[..pos].to_string(), line[pos + 2..].to_string()));
    }
    if let Some(key) = line.strip_suffix(':') {
        return Some((key.to_string(), String::new()));
    }
    None
}

/// Go `unquote`: strips matching surrounding single or double quotes.
fn unquote(s: &str) -> String {
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        // Safe: the stripped ends are ASCII quotes, so the interior bounds
        // are char boundaries.
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go frontmatter_test.go TestSplitKeyValue (all 9 table cases).
    #[test]
    fn test_split_key_value() {
        for (line, key, value, ok) in [
            ("name: value", "name", "value", true),
            ("metadata:", "metadata", "", true),
            (":", "", "", true),
            ("ключ:", "ключ", "", true),
            ("key::", "key:", "", true),
            ("key: value:", "key", "value:", true),
            ("", "", "", false),
            ("key", "", "", false),
            ("key:value", "", "", false),
        ] {
            let result = split_key_value(line);
            assert_eq!(
                result.is_some(),
                ok,
                "ok mismatch for {line:?}: got {result:?}"
            );
            if let Some((k, v)) = result {
                assert_eq!(k, key, "key mismatch for {line:?}");
                assert_eq!(v, value, "value mismatch for {line:?}");
            }
        }
    }

    // Go frontmatter_test.go TestParseFrontmatterMalformed (4 cases).
    #[test]
    fn test_parse_frontmatter_malformed() {
        for content in ["", "---", "---\n---garbage", "---\nname: test\n---garbage"] {
            assert!(
                parse_frontmatter(content).is_none(),
                "expected malformed for {content:?}"
            );
        }
    }

    #[test]
    fn test_parse_frontmatter_basic() {
        let skill = parse_frontmatter("---\nname: test-skill\ndescription: does things\n---\nbody\n").unwrap();
        assert_eq!(skill.name, "test-skill");
        assert_eq!(skill.description, "does things");
    }

    // Go skills_test.go TestParseFrontmatter: 17 table cases. Go compares
    // Name, Description, License, Compatibility, Metadata, AllowedTools,
    // Toolsets, Context and Model; the full-struct comparison here also pins
    // the remaining fields to their zero values.
    #[test]
    fn test_parse_frontmatter() {
        fn skill(name: &str, description: &str) -> Skill {
            Skill {
                name: name.to_string(),
                description: description.to_string(),
                ..Default::default()
            }
        }
        let mut full = skill("full-skill", "A complete skill");
        full.license = "Apache-2.0".to_string();
        full.compatibility = "Requires docker and git".to_string();
        full.metadata = [
            ("author".to_string(), "test-org".to_string()),
            ("version".to_string(), "1.0".to_string()),
        ]
        .into_iter()
        .collect();
        full.allowed_tools = vec!["Bash(git:*)".to_string(), "Read".to_string(), "Write".to_string()];

        let mut csv_tools = skill("csv-skill", "Skill with comma-separated allowed tools");
        csv_tools.allowed_tools = vec!["Read".to_string(), "Grep".to_string(), "Write".to_string()];

        let mut single_tool = skill("single-tool-skill", "Skill with a single allowed tool");
        single_tool.allowed_tools = vec!["Read".to_string()];

        let mut fork_tools = skill("scoped-fork", "Fork skill with tool restrictions");
        fork_tools.context = "fork".to_string();
        fork_tools.allowed_tools = vec!["Read".to_string(), "Grep".to_string()];

        let mut fork_toolsets = skill("tooled-fork", "Fork skill with assistive toolsets");
        fork_toolsets.context = "fork".to_string();
        fork_toolsets.toolsets = vec!["web".to_string(), "db".to_string()];

        let mut csv_toolsets = skill("csv-toolsets", "Fork skill with comma-separated toolsets");
        csv_toolsets.context = "fork".to_string();
        csv_toolsets.toolsets = vec!["web".to_string(), "db".to_string()];

        let mut model_skill = skill("model-skill", "A skill that overrides the model");
        model_skill.context = "fork".to_string();
        model_skill.model = "my_fast_model".to_string();

        let mut inline_model = skill("inline-model-skill", "Skill with inline provider/model override");
        inline_model.context = "fork".to_string();
        inline_model.model = "openai/gpt-4o-mini".to_string();

        let mut quoted_tools = skill("quoted-tools", "Skill with quoted tool items");
        quoted_tools.allowed_tools = vec!["Bash(git:*)".to_string(), "Read".to_string()];

        let cases: Vec<(&str, Option<Skill>)> = vec![
            // "valid frontmatter"
            (
                "---\nname: my-skill\ndescription: A test skill\n---\n\n# Skill Content",
                Some(skill("my-skill", "A test skill")),
            ),
            // "quoted values"
            (
                "---\nname: \"quoted-name\"\ndescription: 'single quoted desc'\n---\n\nBody",
                Some(skill("quoted-name", "single quoted desc")),
            ),
            // "no frontmatter"
            ("# Just content\n\nNo frontmatter here.", None),
            // "only description"
            (
                "---\ndescription: Just a description\n---\n\nContent",
                Some(skill("", "Just a description")),
            ),
            // "windows line endings"
            (
                "---\r\nname: windows\r\ndescription: Windows skill\r\n---\r\n\r\nBody",
                Some(skill("windows", "Windows skill")),
            ),
            // "unclosed frontmatter"
            ("---\nname: unclosed\ndescription: No closing\n\nBody", None),
            // "all optional fields"
            (
                "---\nname: full-skill\ndescription: A complete skill\nlicense: Apache-2.0\ncompatibility: Requires docker and git\nmetadata:\n  author: test-org\n  version: \"1.0\"\nallowed-tools:\n  - Bash(git:*)\n  - Read\n  - Write\n---\n\nBody",
                Some(full),
            ),
            // "allowed-tools as comma-separated string"
            (
                "---\nname: csv-skill\ndescription: Skill with comma-separated allowed tools\nallowed-tools: Read, Grep, Write\n---\n\nBody",
                Some(csv_tools),
            ),
            // "allowed-tools as single string without commas"
            (
                "---\nname: single-tool-skill\ndescription: Skill with a single allowed tool\nallowed-tools: Read\n---\n\nBody",
                Some(single_tool),
            ),
            // "context fork"
            (
                "---\nname: forked-skill\ndescription: A skill that runs as a sub-agent\ncontext: fork\n---\n\nBody",
                Some(Skill {
                    name: "forked-skill".to_string(),
                    description: "A skill that runs as a sub-agent".to_string(),
                    context: "fork".to_string(),
                    ..Default::default()
                }),
            ),
            // "context fork with allowed-tools"
            (
                "---\nname: scoped-fork\ndescription: Fork skill with tool restrictions\ncontext: fork\nallowed-tools: Read, Grep\n---\n\nBody",
                Some(fork_tools),
            ),
            // "context fork with toolsets"
            (
                "---\nname: tooled-fork\ndescription: Fork skill with assistive toolsets\ncontext: fork\ntoolsets:\n  - web\n  - db\n---\n\nBody",
                Some(fork_toolsets),
            ),
            // "toolsets as comma-separated string"
            (
                "---\nname: csv-toolsets\ndescription: Fork skill with comma-separated toolsets\ncontext: fork\ntoolsets: web, db\n---\n\nBody",
                Some(csv_toolsets),
            ),
            // "model override (named)"
            (
                "---\nname: model-skill\ndescription: A skill that overrides the model\ncontext: fork\nmodel: my_fast_model\n---\n\nBody",
                Some(model_skill),
            ),
            // "model override (inline provider/model)"
            (
                "---\nname: inline-model-skill\ndescription: Skill with inline provider/model override\ncontext: fork\nmodel: openai/gpt-4o-mini\n---\n\nBody",
                Some(inline_model),
            ),
            // "allowed-tools list with quoted items"
            (
                "---\nname: quoted-tools\ndescription: Skill with quoted tool items\nallowed-tools:\n  - \"Bash(git:*)\"\n  - 'Read'\n---\n\nBody",
                Some(quoted_tools),
            ),
            // "colon in description value"
            (
                "---\nname: node-webapp-scaffold\ndescription: scaffold a minimal Node.js project. Usage: run this\n---\n\nBody",
                Some(skill(
                    "node-webapp-scaffold",
                    "scaffold a minimal Node.js project. Usage: run this",
                )),
            ),
        ];
        for (content, want) in cases {
            assert_eq!(parse_frontmatter(content), want, "case: {content:?}");
        }
    }

    #[test]
    fn test_parse_frontmatter_multiline_blocks() {
        let content = "---\nname: n\nmetadata:\n  author: me\n  version: \"1.0\"\nallowed-tools:\n  - bash\n  - \"read file\"\ntoolsets: web, fetch\n---\n";
        let skill = parse_frontmatter(content).unwrap();
        assert_eq!(skill.metadata.get("author").map(String::as_str), Some("me"));
        assert_eq!(skill.metadata.get("version").map(String::as_str), Some("1.0"));
        assert_eq!(skill.allowed_tools, vec!["bash".to_string(), "read file".to_string()]);
        assert_eq!(skill.toolsets, vec!["web".to_string(), "fetch".to_string()]);
    }

    #[test]
    fn test_parse_frontmatter_inline_tools_quoted() {
        let skill =
            parse_frontmatter("---\nallowed-tools: \"a, b\", c\n---\n").unwrap();
        // Split on "," happens before unquote: items are `"a`, ` b"`, ` c`.
        // `"a` unquoted stays `"a` (no matching close quote on one end only).
        assert_eq!(skill.allowed_tools, vec!["\"a".to_string(), "b\"".to_string(), "c".to_string()]);
    }
}
