//! Port of `pkg/ahphost/files/resources.go`: reads of the host's file
//! system. A client holding the host's token can already have an agent
//! read any file, so reads are not limited to trusted folders.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use base64::Engine as _;

use super::{Empty, Files};
use crate::ahphost::protocol::{errorf, invalid_params, Error};
use crate::ahphost::types::{
    ContentEncoding, DirectoryEntry, ResourceListParams, ResourceListResult, ResourceReadParams,
    ResourceReadResult, ResourceRequestParams, ResourceResolveParams, ResourceResolveResult,
    ResourceType, ERROR_CODE_NOT_FOUND, ERROR_CODE_PERMISSION_DENIED,
};
use crate::ahphost::wire::{self, WireError};

/// Go `maxReadBytes`: bounds one resourceRead answer, to stay within a
/// message. Larger reads are answered as a range, with the total size.
pub(super) const MAX_READ_BYTES: i64 = 4 << 20;

pub(super) fn resource_list(p: ResourceListParams) -> Result<ResourceListResult, Error> {
    let dir = wire::file_path(&p.uri).map_err(|e| invalid_params(e.to_string()))?;
    let entries = std::fs::read_dir(&dir).map_err(|e| fs_error(&p.uri, &e))?;
    let mut result = ResourceListResult::default();
    for e in entries {
        let e = e.map_err(|e| fs_error(&p.uri, &e))?;
        let name = e.file_name().to_string_lossy().into_owned();
        // Entries are files or directories: a link counts as its target.
        let kind = match std::fs::metadata(dir.join(&name)) {
            Ok(info) if info.is_dir() => ResourceType::Directory,
            _ => ResourceType::File,
        };
        result.entries.push(DirectoryEntry {
            name,
            r#type: kind.as_wire().to_string(),
        });
    }
    result.entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(result)
}

pub(super) fn resource_resolve(p: ResourceResolveParams) -> Result<ResourceResolveResult, Error> {
    let path = wire::file_path(&p.uri).map_err(|e| invalid_params(e.to_string()))?;
    let follow = p.follow_symlinks.unwrap_or(true);
    let (resolved, info) = if follow {
        let resolved = std::fs::canonicalize(&path).map_err(|e| fs_error(&p.uri, &e))?;
        let info = std::fs::metadata(&resolved).map_err(|e| fs_error(&p.uri, &e))?;
        (resolved, info)
    } else {
        let info = std::fs::symlink_metadata(&path).map_err(|e| fs_error(&p.uri, &e))?;
        (path.clone(), info)
    };

    let mut result = ResourceResolveResult {
        uri: p.uri.clone(),
        mtime: info
            .modified()
            .ok()
            .map(|t| wire::timestamp(chrono::DateTime::<chrono::Utc>::from(t))),
        ..Default::default()
    };
    if resolved != path {
        result.uri = wire::file_uri(&resolved.to_string_lossy());
    }
    if info.file_type().is_symlink() {
        result.r#type = ResourceType::Symlink;
    } else if info.is_dir() {
        result.r#type = ResourceType::Directory;
    } else {
        result.r#type = ResourceType::File;
        result.size = Some(info.len() as i64);
        result.etag = Some(etag(&info));
        result.content_type = type_by_extension(&resolved).map(str::to_string);
    }
    Ok(result)
}

pub(super) fn resource_read(p: ResourceReadParams) -> Result<ResourceReadResult, Error> {
    let path = wire::file_path(&p.uri).map_err(|e| invalid_params(e.to_string()))?;
    let mut f = wire::open_regular(&path).map_err(|e| wire_error(&p.uri, e))?;
    let info = f.metadata().map_err(|e| fs_error(&p.uri, &e))?;

    let size = info.len() as i64;
    let position = p.position.unwrap_or(0).clamp(0, size);
    let mut length = size - position;
    if let Some(l) = p.length {
        length = l.max(0).min(length);
    }
    let ranged = p.position.is_some() || p.length.is_some() || length > MAX_READ_BYTES;
    length = length.min(MAX_READ_BYTES);

    // Short when the file shrank since the stat.
    let mut data = Vec::with_capacity(length as usize);
    f.seek(SeekFrom::Start(position as u64))
        .and_then(|_| (&mut f).take(length as u64).read_to_end(&mut data))
        .map_err(|e| fs_error(&p.uri, &e))?;
    let length = data.len() as i64;

    let mut result = ResourceReadResult {
        content_type: Some(content_type(&path, &data)),
        size: ranged.then_some(size),
        ..Default::default()
    };
    let mut text: &[u8] = &data;
    if ranged && position + length < size {
        // A range must not split a UTF-8 sequence.
        text = wire::trim_partial_rune(&data);
    }
    let wants_base64 = p.encoding == Some(ContentEncoding::Base64);
    // A range holding only part of a character comes as base64, so a
    // reader paging by what it gets always moves on.
    match std::str::from_utf8(text) {
        Ok(s) if !wants_base64 && (!s.is_empty() || data.is_empty()) => {
            result.data = s.to_string();
            result.encoding = ContentEncoding::Utf8;
        }
        _ => {
            result.data = base64::engine::general_purpose::STANDARD.encode(&data);
            result.encoding = ContentEncoding::Base64;
        }
    }
    Ok(result)
}

impl Files {
    /// Go `resourceRequest`: grants read access to anything, and write
    /// access where writes are allowed.
    pub(super) fn resource_request(&self, p: ResourceRequestParams) -> Result<Empty, Error> {
        if p.write == Some(true) {
            self.writable_path(&p.uri)?;
        }
        Ok(Empty {})
    }
}

/// Go `mime.TypeByExtension`, over Go's built-in table (F-2).
pub(super) fn type_by_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "avif" => "image/avif",
        "css" => "text/css; charset=utf-8",
        "gif" => "image/gif",
        "htm" | "html" => "text/html; charset=utf-8",
        "jpeg" | "jpg" => "image/jpeg",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "wasm" => "application/wasm",
        "webp" => "image/webp",
        "xml" => "text/xml; charset=utf-8",
        _ => return None,
    })
}

/// Go `contentType`: by extension, else sniffed (`http.DetectContentType`).
fn content_type(path: &Path, data: &[u8]) -> String {
    if let Some(ct) = type_by_extension(path) {
        return ct.to_string();
    }
    if data.is_empty() {
        // http.DetectContentType's answer for no data.
        return "text/plain; charset=utf-8".to_string();
    }
    ruagent_core::chat::detect_mime_type_by_content(data)
}

/// Go `fsError`.
pub(super) fn fs_error(uri: &str, err: &io::Error) -> Error {
    match err.kind() {
        io::ErrorKind::NotFound => errorf(ERROR_CODE_NOT_FOUND, format!("{uri} does not exist")),
        io::ErrorKind::PermissionDenied => errorf(
            ERROR_CODE_PERMISSION_DENIED,
            format!("{uri} cannot be accessed"),
        ),
        _ => invalid_params(format!("{uri}: {err}")),
    }
}

/// Go `fsError` over the errors of `wire.OpenRegular`.
pub(super) fn wire_error(uri: &str, err: WireError) -> Error {
    match err {
        WireError::Io(_, e) | WireError::LocalDirStat(_, e) => fs_error(uri, &e),
        WireError::NotRegular(_) => invalid_params(format!("{uri}: {}", wire::ERR_NOT_REGULAR)),
        other => invalid_params(other.to_string()),
    }
}

/// Go `etag`: identifies a version of a file, for resourceWrite's ifMatch.
pub(super) fn etag(info: &std::fs::Metadata) -> String {
    let nanos = info
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    format!("{nanos:x}-{:x}", info.len())
}
