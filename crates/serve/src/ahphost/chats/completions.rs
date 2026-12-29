//! Port of `pkg/ahphost/chats/completions.go`.

use std::path::{Path, PathBuf};

use super::Chats;
use crate::ahphost::protocol::{errorf, Error};
use crate::ahphost::types::{
    CompletionItem, CompletionItemKind, CompletionsParams, CompletionsResult, MessageAttachment,
    MessageAttachmentKind, MessageResourceAttachment, ERROR_CODE_NOT_FOUND,
};
use crate::ahphost::wire;

pub(crate) const MENTION_TRIGGER: &str = "@";
/// maxCompletions bounds one answer.
const MAX_COMPLETIONS: usize = 50;
/// maxScanned bounds the files a completion looks at.
const MAX_SCANNED: usize = 20000;

impl Chats {
    /// Go `completions`: completes "@" file mentions in a chat's message,
    /// with files of the chat's session folder.
    pub(crate) fn completions(&self, p: CompletionsParams) -> Result<CompletionsResult, Error> {
        let mut result = CompletionsResult::default();
        if p.kind != CompletionItemKind::UserMessage {
            return Ok(result);
        }
        let Some(session) = self.store.chat_session(&p.channel) else {
            return Err(errorf(
                ERROR_CODE_NOT_FOUND,
                format!("no chat {}", p.channel),
            ));
        };
        let Some(offset) = byte_index(&p.text, p.offset) else {
            return Ok(result);
        };
        let Some((start, end, query)) = mention_at(&p.text, offset) else {
            return Ok(result);
        };
        let range_start = utf16_len(&p.text[..start]);
        let range_end = utf16_len(&p.text[..end]);

        // Go's WalkDir does not follow a link given as its root: walk where
        // it leads, and name files under the session's folder.
        let dir = PathBuf::from(self.session_dir(&session));
        let root = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        let query = query.to_lowercase();
        let mut walk = Walk {
            root: &root,
            scanned: 0,
            items: &mut result.items,
            visit: &|rel: &str| {
                rel.to_lowercase().contains(&query).then(|| CompletionItem {
                    insert_text: format!("{MENTION_TRIGGER}{rel}"),
                    range_start: Some(range_start),
                    range_end: Some(range_end),
                    attachment: MessageAttachment::Resource(MessageResourceAttachment {
                        r#type: MessageAttachmentKind::Resource,
                        label: rel.to_string(),
                        uri: wire::file_uri(&dir.join(rel).to_string_lossy()),
                        ..MessageResourceAttachment::default()
                    }),
                })
            },
        };
        walk.scanned += 1; // the root itself, as WalkDir visits it first
        walk.dir(&root);
        Ok(result)
    }
}

/// Go `filepath.WalkDir` with the completion callback: lexical order,
/// hidden entries skipped, unreadable entries ignored.
struct Walk<'a> {
    root: &'a Path,
    scanned: usize,
    items: &'a mut Vec<CompletionItem>,
    visit: &'a dyn Fn(&str) -> Option<CompletionItem>,
}

impl Walk<'_> {
    /// Returns false once the walk must stop (Go `filepath.SkipAll`).
    fn dir(&mut self, dir: &Path) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return true;
        };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if self.items.len() >= MAX_COMPLETIONS || self.scanned >= MAX_SCANNED {
                return false;
            }
            self.scanned += 1;
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if is_dir {
                if !self.dir(&path) {
                    return false;
                }
                continue;
            }
            let rel = path
                .strip_prefix(self.root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            if let Some(item) = (self.visit)(&rel) {
                self.items.push(item);
            }
        }
        true
    }
}

/// Go `byteIndex`: converts an offset in UTF-16 code units, which the
/// protocol measures text in, to an index of text.
pub(crate) fn byte_index(text: &str, units: i64) -> Option<usize> {
    let mut n: i64 = 0;
    for (i, r) in text.char_indices() {
        if n >= units {
            // Past it: the offset splits a surrogate pair.
            return (n == units).then_some(i);
        }
        n += r.len_utf16() as i64;
    }
    (n == units).then_some(text.len())
}

fn utf16_len(s: &str) -> i64 {
    s.chars().map(|r| r.len_utf16() as i64).sum()
}

/// Go `mentionAt`: finds the "@" mention the cursor, a byte index, is in —
/// its range in bytes and what follows the "@".
pub(crate) fn mention_at(text: &str, offset: usize) -> Option<(usize, usize, &str)> {
    if offset > text.len() {
        return None;
    }
    let is_space = |c: char| c == ' ' || c == '\t' || c == '\n';
    let start = text[..offset].rfind(is_space).map(|i| i + 1).unwrap_or(0);
    if !text[start..offset].starts_with(MENTION_TRIGGER) {
        return None;
    }
    let end = match text[offset..].find(is_space) {
        Some(i) => offset + i,
        None => text.len(),
    };
    Some((start, end, &text[start + MENTION_TRIGGER.len()..offset]))
}
