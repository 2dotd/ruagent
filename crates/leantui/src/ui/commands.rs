//! Port of `pkg/leantui/ui/commands.go`: slash-command and argument
//! completion filtering.
//!
//! Deviation: Go's `MatchScore func(string) (int, bool)` becomes an
//! `Rc<dyn Fn>` field so the producers in `update.go` (which capture
//! per-item state) port unchanged later; a plain fn pointer would not.
//! `Command` equality compares every field except the matcher (Go's
//! `reflect.DeepEqual` rejects any non-nil func pair, and no ported test
//! compares matcher-bearing commands).

use std::rc::Rc;

/// `CommandKind`: distinguishes built-in lean-TUI commands (handled
/// locally) from agent-provided commands and skills (resolved and sent to
/// the agent). Go: `CmdBuiltin` / `CmdAgent` (iota order preserved).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum CommandKind {
    #[default]
    Builtin,
    Agent,
}

/// `Command.MatchScore`: Go's `func(string) (int, bool)`, boxed so the
/// `update.go` producers (which capture per-item state) can be ported as
/// closures.
pub type MatchScore = Rc<dyn Fn(&str) -> (i64, bool)>;

pub struct Command {
    pub name: String,
    pub desc: String,
    pub value: String,
    pub match_score: Option<MatchScore>,
    pub kind: CommandKind,
}

impl Command {
    /// Convenience constructor for the matcher-free commands most callers
    /// build.
    pub fn new(name: &str, desc: &str, value: &str, kind: CommandKind) -> Self {
        Self {
            name: name.to_string(),
            desc: desc.to_string(),
            value: value.to_string(),
            match_score: None,
            kind,
        }
    }
}

impl Clone for Command {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            desc: self.desc.clone(),
            value: self.value.clone(),
            match_score: self.match_score.clone(),
            kind: self.kind,
        }
    }
}

impl PartialEq for Command {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.desc == other.desc
            && self.value == other.value
            && self.kind == other.kind
    }
}

impl Eq for Command {}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Command")
            .field("name", &self.name)
            .field("desc", &self.desc)
            .field("value", &self.value)
            .field("match_score", &self.match_score.is_some())
            .field("kind", &self.kind)
            .finish()
    }
}

/// `FilterCommands`: returns the commands whose name has the given prefix,
/// built-in commands first, then agent commands, each group alphabetically
/// sorted (stable).
pub fn filter_commands(all: &[Command], prefix: &str) -> Vec<Command> {
    let prefix = prefix.to_lowercase();
    let mut out: Vec<Command> = Vec::new();
    for c in all {
        if c.name.to_lowercase().starts_with(&prefix) {
            out.push(c.clone());
        }
    }
    out.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.name.cmp(&b.name)));
    out
}

/// `FilterScopedCommands`: ranks argument completions with their configured
/// matcher (stable, highest score first).
pub fn filter_scoped_commands(all: &[Command], query: &str) -> Vec<Command> {
    let query = query.trim();
    let mut matches: Vec<(Command, i64)> = Vec::with_capacity(all.len());
    for command in all {
        let (score, ok) = match &command.match_score {
            Some(match_score) => (match_score)(query),
            None => (0, query.is_empty()),
        };
        if ok {
            matches.push((command.clone(), score));
        }
    }
    matches.sort_by_key(|(_, score)| std::cmp::Reverse(*score));

    matches.into_iter().map(|(command, _)| command).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    // TestFilterCommandsStableOrdering
    #[test]
    fn filter_commands_stable_ordering() {
        let all = vec![
            Command::new("alpha", "", "agent-first", CommandKind::Agent),
            Command::new("zulu", "", "builtin-zulu", CommandKind::Builtin),
            Command::new("alpha", "", "builtin-first", CommandKind::Builtin),
            Command::new("alpha", "", "agent-second", CommandKind::Agent),
            Command::new("alpha", "", "builtin-second", CommandKind::Builtin),
        ];
        assert_eq!(
            vec![all[2].clone(), all[4].clone(), all[1].clone(), all[0].clone(), all[3].clone()],
            filter_commands(&all, "")
        );
        assert_eq!(
            vec![all[2].clone(), all[4].clone(), all[0].clone(), all[3].clone()],
            filter_commands(&all, "AL")
        );
        // Go asserts a nil slice; the Rust equivalent is empty.
        assert!(filter_commands(&all, "missing").is_empty());
        assert_eq!("agent-first", all[0].value, "filtering must not reorder the input");
    }

    // Builds one of the test's capturing matchers: records the call order
    // and the fixed score/ok result (Go closure over `calls`, `name`,
    // `score`, `ok`).
    fn matcher(
        calls: Rc<RefCell<Vec<String>>>,
        name: &'static str,
        score: i64,
        ok: bool,
    ) -> MatchScore {
        Rc::new(move |query: &str| {
            assert_eq!("query", query);
            calls.borrow_mut().push(name.to_string());
            (score, ok)
        })
    }

    // TestFilterScopedCommandsStableRanking
    #[test]
    fn filter_scoped_commands_stable_ranking() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut all = vec![
            Command::new("low", "", "", CommandKind::Builtin),
            Command::new("first", "", "", CommandKind::Builtin),
            Command::new("filtered", "", "", CommandKind::Builtin),
            Command::new("middle", "", "", CommandKind::Builtin),
            Command::new("second", "", "", CommandKind::Builtin),
            Command::new("no matcher", "", "", CommandKind::Builtin),
        ];
        all[0].match_score = Some(matcher(calls.clone(), "low", i64::MIN, true));
        all[1].match_score = Some(matcher(calls.clone(), "first", i64::MAX, true));
        all[2].match_score = Some(matcher(calls.clone(), "filtered", i64::MAX, false));
        all[3].match_score = Some(matcher(calls.clone(), "middle", 0, true));
        all[4].match_score = Some(matcher(calls.clone(), "second", i64::MAX, true));

        let matches = filter_scoped_commands(&all, " query ");
        let names: Vec<&str> = matches.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(vec!["first", "second", "middle", "low"], names);
        assert_eq!(
            vec!["low", "first", "filtered", "middle", "second"],
            *calls.borrow()
        );
        assert_eq!("low", all[0].name, "filtering must not reorder the input");
    }

    // TestFilterScopedCommandsEmptyQueryPreservesOrder
    #[test]
    fn filter_scoped_commands_empty_query_preserves_order() {
        let all = vec![
            Command::new("second", "", "", CommandKind::Builtin),
            Command::new("first", "", "", CommandKind::Builtin),
        ];
        assert_eq!(all.clone(), filter_scoped_commands(&all, " "));
        assert!(filter_scoped_commands(&[], "query").is_empty());
    }
}