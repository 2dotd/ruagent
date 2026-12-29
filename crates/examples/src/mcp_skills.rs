//! Port of docker-agent `examples/mcp-skills`: a wire-level stdio MCP server
//! implementing the MCP Skills extension (`io.modelcontextprotocol/skills`,
//! SEP-2640) with one `code-review` skill and a reference file.

use std::collections::HashMap;
use std::io::{BufRead, Write};

use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";
pub const SKILL_MD_URI: &str = "skill://code-review/SKILL.md";
pub const CHECKLIST_URI: &str = "skill://code-review/references/checklist.md";

pub const SKILL_MD_CONTENT: &str = "---\nname: code-review\ndescription: Review code using the team's checklist.\n---\n\n# Code review\n\nRead `references/checklist.md`, then review the diff.\n";
pub const CHECKLIST_BODY: &str =
    "# Review checklist\n\nCheck correctness, tests, and compatibility.\n";

/// Go `sha256Digest`.
pub fn sha256_digest(s: &str) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(s.as_bytes())))
}

#[derive(Deserialize)]
struct RpcRequest {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

/// The server's static catalog (Go builds it at the top of `main`).
pub struct Server {
    files: HashMap<&'static str, &'static str>,
    entry: Value,
    dirs: HashMap<&'static str, Value>,
}

impl Default for Server {
    fn default() -> Self {
        let entry = json!({
            "uri": SKILL_MD_URI,
            "frontmatter": {"name": "code-review", "description": "Review code using the team's checklist."},
            "resources": [
                {"uri": SKILL_MD_URI, "digest": sha256_digest(SKILL_MD_CONTENT), "size": SKILL_MD_CONTENT.len()},
                {"uri": CHECKLIST_URI, "digest": sha256_digest(CHECKLIST_BODY), "size": CHECKLIST_BODY.len()},
            ],
        });
        let dirs = HashMap::from([
            (
                "skill://code-review",
                json!([
                    {"uri": SKILL_MD_URI, "name": "SKILL.md", "mimeType": "text/markdown"},
                    {"uri": "skill://code-review/references", "name": "references", "mimeType": "inode/directory"},
                ]),
            ),
            (
                "skill://code-review/references",
                json!([{"uri": CHECKLIST_URI, "name": "checklist.md", "mimeType": "text/markdown"}]),
            ),
        ]);
        Self {
            files: HashMap::from([
                (SKILL_MD_URI, SKILL_MD_CONTENT),
                (CHECKLIST_URI, CHECKLIST_BODY),
            ]),
            entry,
            dirs,
        }
    }
}

impl Server {
    /// Handles one input line; `None` for blank lines, malformed JSON and
    /// notifications (Go `continue`s on all three).
    pub fn handle_line(&self, line: &str) -> Option<Value> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let req: RpcRequest = serde_json::from_str(trimmed).ok()?;
        let id = req.id.filter(|v| !v.is_null())?;
        let reply = |res: Value| json!({"jsonrpc": "2.0", "id": id, "result": res});
        let reply_err = |code: i64, msg: String| json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}});
        let uri = || {
            req.params
                .as_ref()
                .and_then(|p| p.get("uri"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Some(match req.method.as_str() {
            "initialize" => reply(json!({
                "protocolVersion": "2026-07-28",
                "capabilities": {
                    "resources": {},
                    "extensions": {SKILLS_EXTENSION: {"directoryRead": true}},
                },
                "serverInfo": {"name": "demo-skills-server", "version": "1.0.0"},
            })),
            "tools/list" => reply(json!({"tools": []})),
            "skills/list" => reply(json!({
                "resultType": "complete", "skills": [self.entry], "ttlMs": 300000, "cacheScope": "public",
            })),
            "skills/get" => {
                let uri = uri();
                if uri != SKILL_MD_URI {
                    reply_err(-32602, format!("unknown skill: {uri}"))
                } else {
                    reply(json!({
                        "resultType": "complete", "skill": self.entry, "ttlMs": 300000, "cacheScope": "public",
                    }))
                }
            }
            "resources/read" => {
                let uri = uri();
                match self.files.get(uri.as_str()) {
                    None => reply_err(-32602, format!("unknown resource: {uri}")),
                    Some(body) => reply(json!({
                        "resultType": "complete",
                        "contents": [{"uri": uri, "mimeType": "text/markdown", "text": body}],
                        "ttlMs": 300000, "cacheScope": "public",
                    })),
                }
            }
            "resources/directory/read" => {
                let uri = uri();
                match self.dirs.get(uri.as_str()) {
                    None => reply_err(-32602, format!("not a directory: {uri}")),
                    Some(children) => reply(json!({
                        "resultType": "complete", "resources": children, "ttlMs": 300000, "cacheScope": "public",
                    })),
                }
            }
            m => reply_err(-32601, format!("method not found: {m}")),
        })
    }

    /// Go `main` loop: one JSON document per line until EOF.
    pub fn serve(&self, reader: impl BufRead, mut writer: impl Write) -> std::io::Result<()> {
        for line in reader.lines() {
            if let Some(resp) = self.handle_line(&line?) {
                serde_json::to_writer(&mut writer, &resp)?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn call(line: &str) -> Value {
        Server::default().handle_line(line).expect("reply")
    }

    #[test]
    fn initialize_advertises_directory_read() {
        let v = call(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#);
        assert_eq!(
            v["result"]["capabilities"]["extensions"][SKILLS_EXTENSION]["directoryRead"],
            true
        );
    }

    #[test]
    fn skills_list_digests_match_content() {
        let v = call(r#"{"id":1,"method":"skills/list"}"#);
        let res = &v["result"]["skills"][0]["resources"];
        assert_eq!(res[0]["digest"], sha256_digest(SKILL_MD_CONTENT));
        assert_eq!(res[1]["size"], CHECKLIST_BODY.len());
        assert!(sha256_digest("")
            .ends_with("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"));
    }

    #[test]
    fn get_and_read_known_and_unknown() {
        let ok = call(&format!(
            r#"{{"id":2,"method":"skills/get","params":{{"uri":"{SKILL_MD_URI}"}}}}"#
        ));
        assert_eq!(ok["result"]["skill"]["uri"], SKILL_MD_URI);
        let bad = call(r#"{"id":3,"method":"skills/get","params":{"uri":"skill://x"}}"#);
        assert_eq!(bad["error"]["message"], "unknown skill: skill://x");
        let read = call(&format!(
            r#"{{"id":4,"method":"resources/read","params":{{"uri":"{CHECKLIST_URI}"}}}}"#
        ));
        assert_eq!(read["result"]["contents"][0]["text"], CHECKLIST_BODY);
        let dir = call(
            r#"{"id":5,"method":"resources/directory/read","params":{"uri":"skill://code-review"}}"#,
        );
        assert_eq!(dir["result"]["resources"].as_array().unwrap().len(), 2);
        let nodir =
            call(r#"{"id":6,"method":"resources/directory/read","params":{"uri":"skill://none"}}"#);
        assert_eq!(nodir["error"]["code"], -32602);
        let unknown = call(r#"{"id":7,"method":"bogus"}"#);
        assert_eq!(unknown["error"]["message"], "method not found: bogus");
    }

    #[test]
    fn ignores_blank_malformed_and_notifications() {
        let s = Server::default();
        assert!(s.handle_line("   ").is_none());
        assert!(s.handle_line("{not json").is_none());
        assert!(s
            .handle_line(r#"{"method":"notifications/initialized"}"#)
            .is_none());
    }

    #[test]
    fn serve_writes_one_line_per_reply() {
        let input = b"{\"id\":1,\"method\":\"tools/list\"}\n\n{\"method\":\"n\"}\n{\"id\":\"x\",\"method\":\"tools/list\"}\n";
        let mut out = Vec::new();
        Server::default().serve(&input[..], &mut out).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["id"], "x");
    }
}
