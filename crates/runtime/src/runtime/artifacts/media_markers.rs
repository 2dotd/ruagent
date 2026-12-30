//! Port of docker-agent `pkg/runtime/generated_media_markers.go`: a model
//! names the file it generates with a `[media-file: path]` line, which is
//! stripped from the streamed text and applied to the media in order.

use ruagent_core::chat::MediaDelta;

/// Go `mediaFileMarkerPrefix` / `mediaFileMarkerSuffix`.
pub const MEDIA_FILE_MARKER_PREFIX: &str = "[media-file: ";
pub const MEDIA_FILE_MARKER_SUFFIX: &str = "]";
/// Go `maxMediaFileMarkerLineBytes`.
pub const MAX_MEDIA_FILE_MARKER_LINE_BYTES: usize = 512;

/// Go `parseMediaFileMarkerLine`: the path of a whole marker line.
pub fn parse_media_file_marker_line(line: &str) -> Option<&str> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.len() > MAX_MEDIA_FILE_MARKER_LINE_BYTES {
        return None;
    }
    let path = line
        .strip_prefix(MEDIA_FILE_MARKER_PREFIX)?
        .strip_suffix(MEDIA_FILE_MARKER_SUFFIX)?;
    if path.is_empty() || path.trim() != path {
        return None;
    }
    if path.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f) {
        return None;
    }
    Some(path)
}

/// Go `canBecomeMediaFileMarker`: whether a partial line may still be one.
fn can_become_media_file_marker(line: &[u8]) -> bool {
    if line.len() > MAX_MEDIA_FILE_MARKER_LINE_BYTES + 1 {
        return false;
    }
    let prefix = MEDIA_FILE_MARKER_PREFIX.as_bytes();
    if line.len() <= prefix.len() {
        return line == &prefix[..line.len()];
    }
    if !line.starts_with(prefix) {
        return false;
    }
    for (i, &b) in line.iter().enumerate().skip(prefix.len()) {
        if b == b'\r' {
            return i == line.len() - 1;
        }
        if b < 0x20 || b == 0x7f {
            return false;
        }
    }
    true
}

/// Go `mediaFileMarkerFilter`: strips marker lines from streamed text,
/// passing every other byte through unchanged.
#[derive(Debug, Default)]
pub struct MediaFileMarkerFilter {
    candidate: Vec<u8>,
    passthrough: bool,
    pub paths: Vec<String>,
}

impl MediaFileMarkerFilter {
    /// Go `Push`.
    pub fn push(&mut self, chunk: &str) -> String {
        let mut out: Vec<u8> = Vec::with_capacity(chunk.len());
        for &b in chunk.as_bytes() {
            if self.passthrough {
                out.push(b);
                if b == b'\n' {
                    self.passthrough = false;
                }
                continue;
            }
            self.candidate.push(b);
            if b == b'\n' {
                self.flush_line(&mut out);
                continue;
            }
            if !can_become_media_file_marker(&self.candidate) {
                out.append(&mut self.candidate);
                self.passthrough = true;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Go `flushLine`.
    fn flush_line(&mut self, out: &mut Vec<u8>) {
        let line = String::from_utf8_lossy(&self.candidate).into_owned();
        match parse_media_file_marker_line(line.strip_suffix('\n').unwrap_or(&line)) {
            Some(path) => self.paths.push(path.to_string()),
            None => out.extend_from_slice(&self.candidate),
        }
        self.candidate.clear();
    }

    /// Go `Finish`: a trailing partial line.
    pub fn finish(&mut self) -> String {
        if self.candidate.is_empty() {
            return String::new();
        }
        let line = String::from_utf8_lossy(&std::mem::take(&mut self.candidate)).into_owned();
        match parse_media_file_marker_line(&line) {
            Some(path) => {
                self.paths.push(path.to_string());
                String::new()
            }
            None => line,
        }
    }
}

/// Go `applyMediaFileRequestedPaths`: marker paths name the media in order.
pub fn apply_media_file_requested_paths(media: &mut [MediaDelta], paths: &[String]) {
    for (m, p) in media.iter_mut().zip(paths) {
        m.requested_path = p.clone();
    }
}
