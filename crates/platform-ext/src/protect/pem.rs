//! The subset of Go `encoding/pem.Decode` that `protect` relies on: find the
//! first well-formed block that starts at the beginning of the input or of a
//! line, with its headers and base64 body.

use base64::Engine as _;

pub(super) struct Block {
    pub typ: String,
    pub headers: Vec<(String, String)>,
    pub bytes: Vec<u8>,
}

const BEGIN: &str = "-----BEGIN ";
const DASHES: &str = "-----";

/// Go `pem.Decode`: returns the first decodable block, skipping candidates
/// that are malformed (as Go does by retrying after a failed candidate).
pub(super) fn decode(data: &[u8]) -> Option<Block> {
    let text = String::from_utf8_lossy(data);
    let mut search_from = 0;
    loop {
        let start = if search_from == 0 && text.starts_with(BEGIN) {
            0
        } else {
            search_from + text[search_from..].find(&format!("\n{BEGIN}"))? + 1
        };
        if let Some(block) = decode_at(&text[start..]) {
            return Some(block);
        }
        search_from = start + 1;
        if search_from >= text.len() {
            return None;
        }
    }
}

fn decode_at(s: &str) -> Option<Block> {
    let rest = s.strip_prefix(BEGIN)?;
    let (type_line, mut rest) = rest.split_once('\n').unwrap_or((rest, ""));
    let typ = type_line.trim_end_matches('\r').strip_suffix(DASHES)?;

    let mut headers = Vec::new();
    loop {
        let (line, next) = rest.split_once('\n').unwrap_or((rest, ""));
        let Some((k, v)) = line.split_once(':') else {
            break;
        };
        if line.starts_with(DASHES) {
            break;
        }
        headers.push((k.trim().to_string(), v.trim().to_string()));
        rest = next;
    }

    let end_marker = format!("{DASHES}END {typ}{DASHES}");
    let end = if rest.starts_with(&end_marker) {
        0
    } else {
        rest.find(&format!("\n{end_marker}"))? + 1
    };
    let trailer = &rest[end + end_marker.len()..];
    let trailer_line = trailer.split('\n').next().unwrap_or("");
    if !trailer_line.trim().is_empty() {
        return None;
    }
    let body: String = rest[..end]
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body)
        .ok()?;
    Some(Block {
        typ: typ.to_string(),
        headers,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_block_after_leading_lines() {
        let b = decode(b"junk\n-----BEGIN X-----\nAAEC\n-----END X-----\n").unwrap();
        assert_eq!(b.typ, "X");
        assert_eq!(b.bytes, vec![0, 1, 2]);
    }

    #[test]
    fn rejects_mid_line_and_truncated_blocks() {
        assert!(decode(b"garbage-----BEGIN X-----\nAAEC\n-----END X-----\n").is_none());
        assert!(decode(b"-----BEGIN X-----\nAAEC\n").is_none());
        assert!(decode(b"-----BEGIN X-----\nAAEC\n-----END Y-----\n").is_none());
    }

    #[test]
    fn reads_headers() {
        let b = decode(
            b"-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: x\n\nAAEC\n-----END RSA PRIVATE KEY-----\n",
        )
        .unwrap();
        assert_eq!(b.headers[0], ("Proc-Type".into(), "4,ENCRYPTED".into()));
    }
}
