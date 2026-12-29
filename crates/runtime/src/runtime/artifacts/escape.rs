//! Port of docker-agent `pkg/runtime/artifacts/escape.go`: prompt-directed
//! path handling and workspace redirection for escaping targets.

use ruagent_core::chat::truncate_utf8_bytes;
use ruagent_platform::workspacemedia::{self, PathClass, WriteResult};

use super::display::MAX_WARNING_BYTES;
use super::Service;

/// Go `generatedMediaItem`.
pub(super) struct GeneratedMediaItem<'a> {
    pub(super) workspace_root: &'a str,
    /// The prompt-directed target (untrusted marker or user-prompt input);
    /// empty when nothing named the blob explicitly.
    pub(super) requested_path: &'a str,
    pub(super) provider_name: &'a str,
    pub(super) generic_name: String,
    pub(super) data: &'a [u8],
    pub(super) mime_type: &'a str,
    pub(super) index: usize,
    pub(super) total: usize,
}

type WriteOutcome = Result<WriteResult, workspacemedia::Error>;

impl Service {
    fn write_item(&self, item: &GeneratedMediaItem<'_>, requested: &str) -> WriteOutcome {
        (self.write)(item.workspace_root, requested, item.data, item.mime_type)
    }

    /// Go `writeGeneratedMedia`.
    pub(super) fn write_generated_media(
        &self,
        item: &GeneratedMediaItem<'_>,
        warn: Option<&(dyn Fn(String) + Send + Sync)>,
    ) -> WriteOutcome {
        if item.requested_path.is_empty() {
            return self.write_provider_named_media(item);
        }

        let (class, cleaned) = workspacemedia::classify_requested_path(item.requested_path);
        if class == PathClass::WorkspaceRelative {
            match self.write_item(item, &cleaned) {
                Err(e) if e.is_path_escape() => {}
                res => return res,
            }
        }
        self.redirect_escaped_media(item, warn)
    }

    /// Go `writeProviderNamedMedia`.
    fn write_provider_named_media(&self, item: &GeneratedMediaItem<'_>) -> WriteOutcome {
        let requested = if item.provider_name.is_empty() {
            item.generic_name.as_str()
        } else {
            item.provider_name
        };
        match self.write_item(item, requested) {
            Err(e) if requested != item.generic_name && e.is_path_escape() => {
                self.write_item(item, &item.generic_name)
            }
            res => res,
        }
    }

    /// Go `redirectEscapedMedia`.
    fn redirect_escaped_media(
        &self,
        item: &GeneratedMediaItem<'_>,
        warn: Option<&(dyn Fn(String) + Send + Sync)>,
    ) -> WriteOutcome {
        let mut base = workspacemedia::requested_basename(item.requested_path);
        if base.is_empty() {
            base = item.generic_name.clone();
        }
        let res = match self.write_item(item, &base) {
            Err(e) if base != item.generic_name && e.is_path_escape() => {
                self.write_item(item, &item.generic_name)
            }
            res => res,
        }?;
        if let Some(warn) = warn {
            let warning = format!(
                "Requested save location for generated media item {}/{} is outside the workspace or unusable; saved as {} in the workspace instead",
                item.index, item.total, res.rel_path
            );
            warn(truncate_utf8_bytes(&warning, MAX_WARNING_BYTES).to_string());
        }
        Ok(res)
    }
}
