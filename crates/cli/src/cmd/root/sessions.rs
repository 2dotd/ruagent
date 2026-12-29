//! Port of `cmd/root/sessions.go`: `sessions diff` over the sqlite session
//! store and `ruagent_app::replay`.

use clap::{Args, Subcommand};

use std::io::Write;

use ruagent_app::replay::{self, CompareResult};
use ruagent_runtime::session::store::{SqliteSessionStore, Store};
use ruagent_runtime::session::Session;

use super::flags::session_db_path;
use super::Ctx;
use crate::error::{CliError, Result};

#[derive(Args, Debug)]
#[command(
    about = "Inspect recorded sessions",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct SessionsCmd {
    #[command(subcommand)]
    pub command: SessionsSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum SessionsSubcommand {
    Diff(SessionsDiffCmd),
}

#[derive(Args, Debug, Clone)]
#[command(about = "Compare the behaviour of two recorded sessions")]
pub struct SessionsDiffCmd {
    #[arg(value_name = "session-a")]
    pub session_a: String,
    #[arg(value_name = "session-b")]
    pub session_b: String,
    /// Path to the session database (default: <data-dir>/session.db)
    #[arg(
        short = 's',
        long = "session-db",
        value_name = "string",
        default_value = "",
        hide_default_value = true
    )]
    pub session_db: String,
    /// Emit the comparison as JSON
    #[arg(long)]
    pub json: bool,
    /// Exit non-zero when the two sessions diverge
    #[arg(long = "fail-on-divergence")]
    pub fail_on_divergence: bool,
}

impl SessionsCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let SessionsSubcommand::Diff(f) = self.command;
        f.run(ctx.out())
    }
}

impl SessionsDiffCmd {
    /// Go `sessionsDiffFlags.run`.
    pub fn run(&self, out: &mut dyn Write) -> Result<()> {
        let db = session_db_path(&self.session_db);
        let db = crate::compat::path::expand_home_dir(&db.to_string_lossy())
            .map_err(|e| CliError::Runtime(e.to_string()))?;
        let store = SqliteSessionStore::open(&db)
            .map_err(|e| CliError::Runtime(format!("opening session store: {e}")))?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = rt.block_on(async {
            let a = load_session_ref(&store, &self.session_a).await?;
            let b = load_session_ref(&store, &self.session_b).await?;
            Ok::<_, CliError>(replay::compare_sessions(Some(&a), Some(&b)))
        })?;
        render_replay(out, &result, &self.session_a, &self.session_b, self.json)?;
        if self.fail_on_divergence && !result.identical() {
            return Err(CliError::Runtime("sessions diverged".into()));
        }
        Ok(())
    }
}

/// Go `loadSessionRef`: relative refs ("-1") and unambiguous ID prefixes.
async fn load_session_ref(store: &dyn Store, r: &str) -> Result<Session> {
    let id = super::run_exec::resolve_session_id(store, r)
        .await
        .map_err(CliError::Runtime)?;
    if let Ok(sess) = store.get_session(&id).await {
        return Ok(sess);
    }
    let summaries = store
        .get_session_summaries()
        .await
        .map_err(|e| CliError::Runtime(format!("listing sessions: {e}")))?;
    let matches: Vec<&str> = summaries
        .iter()
        .map(|s| s.id.as_str())
        .filter(|sid| sid.starts_with(&id))
        .collect();
    match matches.as_slice() {
        [one] => store
            .get_session(one)
            .await
            .map_err(|e| CliError::Runtime(format!("reading session {r:?}: {e}"))),
        [] => Err(CliError::Runtime(format!("no session matches {r:?}"))),
        many => Err(CliError::Runtime(format!(
            "{r:?} matches {} sessions; use more characters",
            many.len()
        ))),
    }
}

/// Go `renderReplay`.
fn render_replay(
    w: &mut dyn Write,
    result: &CompareResult,
    name_a: &str,
    name_b: &str,
    json: bool,
) -> Result<()> {
    if json {
        let s = serde_json::to_string_pretty(result).map_err(|e| CliError::Other(e.into()))?;
        writeln!(w, "{s}")?;
        return Ok(());
    }
    write!(w, "{}", replay::format_result(result, name_a, name_b))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::chat::{Message as ChatMessage, MessageRole};
    use ruagent_core::tools::{FunctionCall, ToolCall};
    use ruagent_runtime::session::{Item, Message};

    fn assistant_call(args: &str) -> Item {
        Item::message(Message {
            agent_name: "root".into(),
            message: ChatMessage {
                role: MessageRole::Assistant,
                content: "working".into(),
                tool_calls: vec![ToolCall {
                    function: FunctionCall {
                        name: "read_file".into(),
                        arguments: args.into(),
                    },
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        })
    }

    async fn seed(store: &SqliteSessionStore, id: &str, args: &str) {
        let mut s = Session::new();
        s.id = id.into();
        s.messages = vec![assistant_call(args)];
        store.add_session(&s).await.unwrap();
    }

    /// Go sessions_test key path: prefix refs resolve, the text/JSON
    /// renderings report the divergence, and --fail-on-divergence exits
    /// non-zero only when the tool calls differ.
    #[test]
    fn sessions_diff_end_to_end() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = dir.path().join("session.db");
        let store = SqliteSessionStore::open(&db).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            seed(&store, "aaaa-1111", r#"{"path":"a"}"#).await;
            seed(&store, "bbbb-2222", r#"{"path":"a"}"#).await;
            seed(&store, "cccc-3333", r#"{"path":"b"}"#).await;
        });
        drop(store);
        let diff = |a: &str, b: &str, json: bool, fail: bool| {
            let cmd = SessionsDiffCmd {
                session_a: a.into(),
                session_b: b.into(),
                session_db: db.to_string_lossy().into_owned(),
                json,
                fail_on_divergence: fail,
            };
            let mut out = Vec::new();
            let res = cmd.run(&mut out);
            (String::from_utf8(out).unwrap(), res)
        };

        let (_, res) = diff("aaaa", "bbbb", false, true);
        res.expect("identical tool calls never fail");

        let (json, res) = diff("aaaa-1111", "cccc", true, false);
        res.unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["divergence"]["turn_index"], 0, "{json}");

        let (_, res) = diff("aaaa", "cccc", false, true);
        assert_eq!(res.unwrap_err().to_string(), "sessions diverged");

        let (_, res) = diff("zzzz", "aaaa", false, false);
        assert_eq!(res.unwrap_err().to_string(), r#"no session matches "zzzz""#);
    }
}
