//! Port of docker-agent `pkg/session/title.go` (title provenance state
//! machine, [`TitleOrder`], conversation extraction for title generation).
//!
//! Deviations:
//! - Go guards these with `Session.mu`; here `Session` is a plain value and
//!   callers hold the `Arc<RwLock<Session>>` lock (see [`SharedSession`]).
//! - Go's `TitleMessageText` strips hidden tool-call markers via
//!   `chat.VisibleAssistantContent`; the cut is ported in
//!   [`crate::sessiontitle::title_message_text`] (plain string cut, no core
//!   support needed).

use serde::{Deserialize, Serialize};

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::Result;

use super::store::Store;
use super::{conversation_items, Session};

/// Go `session.MaxAutoTitleAttempts`: bounds total automatic title
/// generation and refinement attempts (including failures) per session.
pub const MAX_AUTO_TITLE_ATTEMPTS: i32 = 3;

/// Go `session.AutoTitleRefinementTurn`: the user-turn count at which an
/// automatically generated title is refined once.
pub const AUTO_TITLE_REFINEMENT_TURN: usize = 3;

/// Go `session.TitleSource`. Unknown wire values collapse to
/// [`TitleSource::Unset`], mirroring Go's zero value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TitleSource {
    /// Go `TitleSourceUnset` (`""`).
    #[default]
    Unset,
    /// Go `TitleSourceAuto` (`"auto"`).
    Auto,
    /// Go `TitleSourceManual` (`"manual"`).
    Manual,
}

impl TitleSource {
    pub fn as_str(self) -> &'static str {
        match self {
            TitleSource::Unset => "",
            TitleSource::Auto => "auto",
            TitleSource::Manual => "manual",
        }
    }

    pub fn is_unset(&self) -> bool {
        *self == TitleSource::Unset
    }

    /// Go `normalizeTitleSource`-adjacent parse: only the two known values
    /// map; everything else is unset (normalization then re-derives from the
    /// title text).
    pub fn parse(s: &str) -> Self {
        match s {
            "auto" => TitleSource::Auto,
            "manual" => TitleSource::Manual,
            _ => TitleSource::Unset,
        }
    }
}

impl Serialize for TitleSource {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TitleSource {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(Self::parse(&s))
    }
}

/// Go `session.TitleState`: a snapshot of a session's title and provenance.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TitleState {
    pub title: String,
    pub source: TitleSource,
    pub version: i64,
    pub auto_attempts: i32,
    pub refined: bool,
}

impl TitleState {
    /// Go `TitleState.AutoTitleTurn`: the first eligible user turn, or zero
    /// to skip history collection.
    pub fn auto_title_turn(&self, supports_refinement: bool) -> usize {
        if self.refined || self.auto_attempts >= MAX_AUTO_TITLE_ATTEMPTS {
            return 0;
        }
        if self.source == TitleSource::Unset && self.title.trim().is_empty() {
            return 1;
        }
        if self.source == TitleSource::Auto && supports_refinement {
            return AUTO_TITLE_REFINEMENT_TURN;
        }
        0
    }
}

/// Go `session.TitleChange`: runs under the store's write lock. Returning
/// false skips the write.
pub type TitleChange = Box<dyn FnOnce(&mut TitleState) -> bool + Send>;

/// Go `normalizeTitleSource`: a title with a non-manual source is manual by
/// provenance; an empty title is unset.
pub fn normalize_title_source(title: &str, source: TitleSource) -> TitleSource {
    match source {
        TitleSource::Auto | TitleSource::Manual => source,
        TitleSource::Unset => {
            if !title.trim().is_empty() {
                TitleSource::Manual
            } else {
                TitleSource::Unset
            }
        }
    }
}

/// Go `mergeTitleState`: manual ownership wins; otherwise the higher version
/// wins; attempt counts and refinement are monotonic.
pub fn merge_title_state(stored: &TitleState, incoming: &TitleState) -> TitleState {
    let mut merged = incoming.clone();
    // Manual ownership takes precedence even for legacy, unversioned titles.
    if stored.source != incoming.source
        && (stored.source == TitleSource::Manual || incoming.source == TitleSource::Manual)
    {
        if stored.source == TitleSource::Manual {
            merged = stored.clone();
        }
    } else if stored.version > incoming.version
        || (stored.version == incoming.version
            && stored.source == TitleSource::Manual
            && incoming.title.trim().is_empty())
    {
        merged = stored.clone();
    }
    merged.version = stored.version.max(incoming.version);
    merged.auto_attempts = stored.auto_attempts.max(incoming.auto_attempts);
    merged.refined = stored.refined || incoming.refined;
    merged
}

/// Go `session.TitleOrder`: tracks monotonic title updates so delayed or
/// lower-version auto updates cannot overwrite manual or newer titles.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TitleOrder {
    pub version: i64,
    pub source: TitleSource,
    pub title: String,
}

impl TitleOrder {
    /// Go `TitleOrder.Accept`: reports whether an incoming title update is
    /// accepted and advances `self`.
    pub fn accept(&mut self, title: &str, version: i64, source: TitleSource) -> bool {
        if title.trim().is_empty() {
            return false;
        }
        if self.source == TitleSource::Manual && source != TitleSource::Manual {
            return false;
        }
        if version > 0 {
            if version < self.version {
                return false;
            }
            if version == self.version
                && self.source == source
                && !self.title.is_empty()
                && self.title != title
            {
                return false;
            }
            self.version = version;
            if source != TitleSource::Unset {
                self.source = source;
            }
            self.title = title.into();
            return true;
        }
        if self.version > 0 {
            return false;
        }
        if source == TitleSource::Manual
            && self.source == TitleSource::Manual
            && !self.title.is_empty()
            && self.title != title
        {
            return false;
        }
        if source != TitleSource::Unset {
            self.source = source;
        }
        self.title = title.into();
        true
    }

    /// Go `TitleOrder.RecordManual`: records a confirmed or optimistic
    /// manual title edit.
    pub fn record_manual(&mut self, title: &str, version: i64) {
        if version > 0 {
            if version < self.version
                || (version == self.version && self.source == TitleSource::Manual)
            {
                return;
            }
            self.version = version;
        }
        self.source = TitleSource::Manual;
        self.title = title.into();
    }
}

impl Session {
    /// Go `Session.SetTitle`: manual title under the lock, bumping the
    /// version so in-flight auto title jobs cannot overwrite it.
    pub fn set_title(&mut self, title: &str) {
        self.title = title.into();
        self.title_source = TitleSource::Manual;
        self.title_version += 1;
    }

    /// Go `Session.TitleSnapshot`: the read-side counterpart to `set_title`
    /// (named `title_snapshot` because the field and method cannot share a
    /// name).
    pub fn title_snapshot(&self) -> String {
        self.title.clone()
    }

    /// Go `Session.TitleState` / `titleStateLocked`.
    pub fn title_state(&self) -> TitleState {
        TitleState {
            title: self.title.clone(),
            source: normalize_title_source(&self.title, self.title_source),
            version: self.title_version,
            auto_attempts: self.title_auto_attempts,
            refined: self.title_refined,
        }
    }

    /// Go `setTitleStateLocked`.
    pub(super) fn set_title_state(&mut self, st: TitleState) {
        self.title = st.title;
        self.title_source = normalize_title_source(&self.title, st.source);
        self.title_version = st.version;
        self.title_auto_attempts = st.auto_attempts;
        self.title_refined = st.refined;
    }

    /// Go `changeTitle`: apply `change` to a local copy of the title state;
    /// returning false leaves the session untouched.
    pub(super) fn change_title(&mut self, change: TitleChange) -> (TitleState, bool) {
        let mut state = self.title_state();
        if !change(&mut state) {
            return (self.title_state(), false);
        }
        self.set_title_state(state);
        (self.title_state(), true)
    }

    /// Go `updateTitle`: run `change` through the store when present (so
    /// concurrent writers serialize on the store lock), then merge the
    /// committed state back into this handle.
    pub async fn update_title(
        &mut self,
        store: Option<&dyn Store>,
        change: TitleChange,
    ) -> Result<(TitleState, bool)> {
        let (state, applied) = match store {
            None => self.change_title(change),
            Some(store) => {
                let (state, applied) = store
                    .update_title_state(&self.id, &self.origin, change)
                    .await?;
                // A newer commit may already have reached this handle.
                let merged = merge_title_state(&self.title_state(), &state);
                self.set_title_state(merged);
                (state, applied)
            }
        };
        Ok((state, applied))
    }

    /// Go `SaveManualTitle`: checks the starting version for regeneration;
    /// explicit edits pass -1.
    pub async fn save_manual_title(
        &mut self,
        store: Option<&dyn Store>,
        title: &str,
        expected_version: i64,
    ) -> Result<(TitleState, bool)> {
        let title = title.to_string();
        self.update_title(
            store,
            Box::new(move |st: &mut TitleState| {
                if expected_version >= 0 && st.version != expected_version {
                    return false;
                }
                st.title = title;
                st.source = TitleSource::Manual;
                st.version += 1;
                true
            }),
        )
        .await
    }

    /// Go `RenameTitle`: persists an explicit manual title. A session without
    /// messages can be named before its first turn creates the stored row.
    pub async fn rename_title(&mut self, store: &dyn Store, title: &str) -> Result<TitleState> {
        match self.save_manual_title(Some(store), title, -1).await {
            Ok((state, _)) => Ok(state),
            Err(e) => {
                if !super::store::is_not_found(&e) || self.own_message_count() != 0 {
                    return Err(e);
                }
                let mut initial = self.clone();
                initial.set_title(title);
                store.add_session(&initial).await?;
                self.set_title(title);
                Ok(self.title_state())
            }
        }
    }

    /// Go `ClaimAutoTitle`: spends one attempt before calling the provider,
    /// including failures.
    pub async fn claim_auto_title(
        &mut self,
        store: Option<&dyn Store>,
        start: TitleState,
    ) -> Result<(TitleState, bool)> {
        self.update_title(
            store,
            Box::new(move |st: &mut TitleState| {
                if *st != start || st.auto_title_turn(true) == 0 {
                    return false;
                }
                st.auto_attempts += 1;
                true
            }),
        )
        .await
    }

    /// Go `SaveAutoTitle`: accepts only the latest claim. An empty title
    /// completes refinement without renaming.
    pub async fn save_auto_title(
        &mut self,
        store: Option<&dyn Store>,
        claim: TitleState,
        title: &str,
    ) -> Result<(TitleState, bool)> {
        let title = title.trim().to_string();
        self.update_title(
            store,
            Box::new(move |st: &mut TitleState| {
                if *st != claim
                    || st.refined
                    || st.source == TitleSource::Manual
                    || st.auto_attempts == 0
                {
                    return false;
                }
                st.refined = st.source == TitleSource::Auto;
                if !title.is_empty() && title != st.title {
                    st.title = title;
                    st.source = TitleSource::Auto;
                    st.version += 1;
                }
                true
            }),
        )
        .await
    }

    /// Go `SetDerivedTitle`: sets the initial title of a cloned, branched, or
    /// forked session while preserving ownership semantics from the parent
    /// state.
    pub fn set_derived_title(&mut self, title: &str, parent: TitleState) {
        let mut state = TitleState::default();
        if !title.trim().is_empty() {
            state = TitleState {
                title: title.into(),
                source: TitleSource::Manual,
                version: 1,
                ..Default::default()
            };
            if parent.source == TitleSource::Auto {
                state.source = TitleSource::Auto;
                state.refined = parent.refined;
            }
        }
        self.set_title_state(state);
    }

    /// Go `ApplyRemoteManualTitle`: updates after a manual PATCH succeeds on
    /// a remote server, adopting `server_version` (> 0) or bumping locally
    /// for older servers.
    pub fn apply_remote_manual_title(&mut self, title: &str, server_version: i64) -> TitleState {
        if server_version > 0 {
            if server_version < self.title_version
                || (server_version == self.title_version
                    && self.title_source == TitleSource::Manual)
            {
                return self.title_state();
            }
            self.title = title.into();
            self.title_source = TitleSource::Manual;
            self.title_version = server_version;
            return self.title_state();
        }
        self.title = title.into();
        self.title_source = TitleSource::Manual;
        self.title_version += 1;
        self.title_state()
    }

    /// Go `TitleConversationMessages`: non-implicit, non-recall user and
    /// assistant messages stripped to plain visible text (tool outputs, tool
    /// calls, schemas, reasoning and tool-produced recalls excluded), plus
    /// the count of non-empty user turns.
    pub fn title_conversation_messages(&self) -> (Vec<ChatMessage>, usize) {
        let mut messages = Vec::new();
        let mut user_turns = 0;
        for item in conversation_items(&self.messages) {
            let Some(m) = item.message.as_ref() else {
                continue;
            };
            // Go: `item.Message.Implicit || item.Message.Message.Recall`.
            if m.implicit || m.message.recall {
                continue;
            }
            let role = m.message.role;
            if role != MessageRole::User && role != MessageRole::Assistant {
                continue;
            }
            let text = crate::sessiontitle::title_message_text(&m.message);
            if text.is_empty() {
                continue;
            }
            if role == MessageRole::User {
                user_turns += 1;
            }
            messages.push(ChatMessage {
                role,
                content: text,
                ..Default::default()
            });
        }
        (messages, user_turns)
    }
}

#[cfg(test)]
mod tests {
    use super::super::store::SqliteSessionStore;
    use super::super::Message;
    use super::*;
    use ruagent_core::chat::MessagePartType;
    use ruagent_core::tools::ToolCall;

    // Go TestTitleOrder_PreservesManualAndMonotonicVersions.
    #[test]
    fn title_order_preserves_manual_and_monotonic_versions() {
        // Restored version-0 manual title must reject unversioned and auto updates.
        let mut order = TitleOrder {
            source: TitleSource::Manual,
            title: "Legacy Manual".into(),
            ..Default::default()
        };
        assert!(!order.accept("Auto v1", 1, TitleSource::Auto));
        assert!(!order.accept("Unversioned", 0, TitleSource::Unset));
        assert!(order.accept("Manual v2", 2, TitleSource::Manual));
        assert_eq!(order.title, "Manual v2");
        assert_eq!(order.version, 2);

        // Lower version manual update is ignored; empty title is ignored.
        assert!(!order.accept("Stale Manual v1", 1, TitleSource::Manual));
        assert!(!order.accept("   ", 3, TitleSource::Manual));
        assert_eq!(order.title, "Manual v2");

        // Auto progression rejects lower version or conflicting same-version auto.
        let mut auto = TitleOrder::default();
        assert!(auto.accept("Initial", 1, TitleSource::Auto));
        assert!(!auto.accept("Conflicting", 1, TitleSource::Auto));
        assert!(auto.accept("Refined", 2, TitleSource::Auto));
        assert!(!auto.accept("Delayed v1", 1, TitleSource::Auto));
        assert!(!auto.accept("Unversioned", 0, TitleSource::Auto));
        assert_eq!(auto.title, "Refined");
    }

    // Go TestTitleOrder RecordManual paths (edge coverage).
    #[test]
    fn title_order_record_manual() {
        let mut o = TitleOrder::default();
        o.record_manual("Manual A", 3);
        assert_eq!(
            (o.title.as_str(), o.version, o.source),
            ("Manual A", 3, TitleSource::Manual)
        );
        // Stale version is ignored; equal version with manual source is ignored.
        o.record_manual("Stale", 2);
        assert_eq!(o.title, "Manual A");
        o.record_manual("Same version", 3);
        assert_eq!(o.title, "Manual A");
        // Unversioned record still marks manual ownership.
        let mut o2 = TitleOrder::default();
        o2.accept("auto1", 1, TitleSource::Auto);
        o2.record_manual("Picked", 0);
        assert_eq!(
            (o2.title.as_str(), o2.source),
            ("Picked", TitleSource::Manual)
        );
    }

    // Go TestTitleState_EligibilityAndConversationExtraction (eligibility part).
    #[test]
    fn title_state_eligibility() {
        let unset = TitleState::default();
        assert_eq!(unset.auto_title_turn(false), 1);
        let mut auto = TitleState {
            title: "Initial".into(),
            source: TitleSource::Auto,
            version: 1,
            auto_attempts: 1,
            ..Default::default()
        };
        assert_eq!(auto.auto_title_turn(true), 3);
        assert_eq!(auto.auto_title_turn(false), 0);
        auto.refined = true;
        assert_eq!(auto.auto_title_turn(true), 0);
        assert_eq!(
            TitleState {
                auto_attempts: MAX_AUTO_TITLE_ATTEMPTS,
                ..Default::default()
            }
            .auto_title_turn(true),
            0
        );
        assert_eq!(
            TitleState {
                source: TitleSource::Manual,
                ..Default::default()
            }
            .auto_title_turn(true),
            0
        );
    }

    // Go TestTitleState_EligibilityAndConversationExtraction (conversation part).
    #[test]
    fn title_conversation_extraction() {
        let mut sess = Session::new();
        sess.add_message(Message::system("sys"));
        sess.add_message(Message::implicit_user("implicit request"));
        sess.add_message(Message::user("real user 1"));
        sess.add_message(Message {
            message: ChatMessage {
                role: MessageRole::Assistant,
                content: "assistant reply<tool_call>{\"arguments\":\"secret\"}</tool_call>".into(),
                tool_calls: vec![ToolCall {
                    id: "1".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        });
        sess.add_message(Message {
            message: ChatMessage {
                role: MessageRole::Tool,
                content: "huge tool output".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        sess.add_message(Message {
            message: ChatMessage {
                role: MessageRole::User,
                multi_content: vec![
                    ruagent_core::chat::MessagePart {
                        kind: Some(MessagePartType::Text),
                        text: "second request".into(),
                        image_url: None,
                        file: None,
                        document: None,
                    },
                    ruagent_core::chat::MessagePart {
                        kind: Some(MessagePartType::ImageUrl),
                        text: String::new(),
                        image_url: None,
                        file: None,
                        document: None,
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        });

        let (msgs, turns) = sess.title_conversation_messages();
        assert_eq!(turns, 2);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0].content, "real user 1");
        assert_eq!(msgs[1].content, "assistant reply");
        assert!(msgs[1].tool_calls.is_empty());
        assert_eq!(msgs[2].content, "second request");
    }

    // Go mergeTitleState / normalizeTitleSource edge cases.
    #[test]
    fn merge_and_normalize() {
        // Manual ownership wins even for legacy unversioned titles.
        let stored = TitleState {
            title: "Manual".into(),
            source: TitleSource::Manual,
            ..Default::default()
        };
        let incoming = TitleState {
            title: "Auto".into(),
            source: TitleSource::Auto,
            version: 5,
            ..Default::default()
        };
        let merged = merge_title_state(&stored, &incoming);
        assert_eq!(merged.title, "Manual");
        assert_eq!(merged.source, TitleSource::Manual);
        assert_eq!(merged.version, 5);

        // Same source: higher version wins.
        let a = TitleState {
            title: "v1".into(),
            source: TitleSource::Auto,
            version: 1,
            auto_attempts: 1,
            refined: true,
        };
        let b = TitleState {
            title: "v3".into(),
            source: TitleSource::Auto,
            version: 3,
            auto_attempts: 2,
            ..Default::default()
        };
        let merged = merge_title_state(&a, &b);
        assert_eq!(
            (merged.title.as_str(), merged.version, merged.auto_attempts),
            ("v3", 3, 2)
        );
        assert!(merged.refined, "refinement is sticky");

        // Equal version, stored manual, empty incoming title: keep stored.
        let stored = TitleState {
            title: "Manual".into(),
            source: TitleSource::Manual,
            version: 2,
            ..Default::default()
        };
        let incoming = TitleState {
            title: "  ".into(),
            source: TitleSource::Manual,
            version: 2,
            ..Default::default()
        };
        assert_eq!(merge_title_state(&stored, &incoming).title, "Manual");

        // normalizeTitleSource.
        assert_eq!(
            normalize_title_source("name", TitleSource::Unset),
            TitleSource::Manual
        );
        assert_eq!(
            normalize_title_source("  ", TitleSource::Unset),
            TitleSource::Unset
        );
        assert_eq!(
            normalize_title_source("", TitleSource::Auto),
            TitleSource::Auto
        );
        assert_eq!(
            normalize_title_source("", TitleSource::Manual),
            TitleSource::Manual
        );
    }

    // Go TitleSource serde round-trip (wire compatibility with the store).
    #[test]
    fn title_source_serde() {
        assert_eq!(
            serde_json::to_string(&TitleSource::Auto).unwrap(),
            "\"auto\""
        );
        assert_eq!(serde_json::to_string(&TitleSource::Unset).unwrap(), "\"\"");
        let s: TitleSource = serde_json::from_str("\"manual\"").unwrap();
        assert_eq!(s, TitleSource::Manual);
        let s: TitleSource = serde_json::from_str("\"bogus\"").unwrap();
        assert_eq!(s, TitleSource::Unset);
    }

    // Go SetTitle / TitleSnapshot / ApplyRemoteManualTitle.
    #[test]
    fn set_title_and_remote_apply() {
        let mut s = Session::new();
        s.set_title("My Title");
        assert_eq!(s.title_snapshot(), "My Title");
        assert_eq!(s.title_state().source, TitleSource::Manual);
        assert_eq!(s.title_state().version, 1);

        // Older server version loses; equal version with manual source loses.
        let st = s.apply_remote_manual_title("Remote", 1);
        assert_eq!(st.title, "My Title");
        let st = s.apply_remote_manual_title("Remote", 0);
        assert_eq!((st.title.as_str(), st.version), ("Remote", 2));

        // Unversioned legacy server bump.
        let mut fresh = Session::new();
        let st = fresh.apply_remote_manual_title("Named", 7);
        assert_eq!(
            (st.title.as_str(), st.version, st.source),
            ("Named", 7, TitleSource::Manual)
        );
    }

    // Go SetDerivedTitle ownership.
    #[test]
    fn derived_title_ownership() {
        let parent_auto = TitleState {
            title: "Auto Parent".into(),
            source: TitleSource::Auto,
            refined: true,
            version: 1,
            ..Default::default()
        };
        let mut child = Session::new();
        child.set_derived_title("Auto Parent (branched)", parent_auto);
        let st = child.title_state();
        assert_eq!(st.source, TitleSource::Auto);
        assert!(st.refined);

        let mut child = Session::new();
        child.set_derived_title("Manual Parent (fork 1)", TitleState::default());
        let st = child.title_state();
        assert_eq!((st.source, st.version), (TitleSource::Manual, 1));

        // Empty derived title clears ownership entirely.
        let mut child = Session::new();
        child.set_title("x");
        child.set_derived_title("  ", TitleState::default());
        assert_eq!(child.title_state(), TitleState::default());
    }

    // Go TestTitleConversationMessages_SkipsStoredRecalls (title_test.go:74).
    #[tokio::test]
    async fn title_conversation_messages_skips_stored_recalls() {
        // Go uses a temp-file SQLite store; the in-memory SQLite store
        // exercises the same serde round-trip (message_json).
        let store = SqliteSessionStore::in_memory().unwrap();
        let mut sess = Session::new();
        sess.add_message(Message::user("fix the login bug"));
        let mut recall = Message::user("Background job job_1 finished with status completed.");
        recall.message.recall = true;
        sess.add_message(recall);
        store.add_session(&sess).await.unwrap();

        let loaded = store.get_session(&sess.id).await.unwrap();
        assert!(
            loaded.get_all_messages()[1].message.recall,
            "recall provenance must survive persistence"
        );
        let (messages, turns) = loaded.title_conversation_messages();
        assert_eq!(turns, 1, "a recall is not a user turn");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "fix the login bug");
    }
}
