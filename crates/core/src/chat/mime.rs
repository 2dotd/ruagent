//! Port of docker-agent `pkg/chat/chat.go:318-516` (MIME/text helpers) plus
//! the Go stdlib `net/http.DetectContentType` algorithm (`sniff.go`) that
//! `DetectMimeTypeByContent` relies on.

use std::io::Read;

use thiserror::Error;

use super::image_metadata::detect_mime_type_by_content;

/// Go `chat.DetectMimeType`: returns the MIME type for a file by reading its
/// first 512 bytes and inspecting the content (magic bytes). For text-based
/// files that the content sniffer cannot distinguish (e.g. source code vs
/// plain text), it falls back to extension matching. This is the canonical
/// implementation used across all packages for consistency.
pub fn detect_mime_type(file_path: &str) -> String {
    // Content sniffing — reliably detects images, PDF, etc.
    let ct = detect_mime_type_from_file(file_path);
    if ct != "application/octet-stream" {
        return ct;
    }

    // The sniffer returns "application/octet-stream" for text files it can't
    // classify, so fall back to extension for those.
    if is_text_extension(&file_ext(file_path).to_lowercase()) {
        return "text/plain".to_string();
    }
    "application/octet-stream".to_string()
}

/// Go `detectMimeTypeFromFile` (private): reads the first 512 bytes of a file
/// and uses content-based detection (magic bytes) to determine the MIME type.
fn detect_mime_type_from_file(file_path: &str) -> String {
    let mut f = match std::fs::File::open(file_path) {
        Ok(f) => f,
        Err(_) => return "application/octet-stream".to_string(),
    };

    let mut buf = [0u8; 512];
    // Go ignores the read error; a short/failed read yields no content.
    let n = f.read(&mut buf).unwrap_or(0);
    if n == 0 {
        return "application/octet-stream".to_string();
    }
    detect_mime_type_by_content(&buf[..n])
}

/// Go `filepath.Ext`: the suffix beginning at the final dot in the final
/// element of the path; empty if there is no dot.
fn file_ext(path: &str) -> &str {
    let name = match path.rfind('/') {
        Some(idx) => &path[idx + 1..],
        None => path,
    };
    match name.rfind('.') {
        Some(dot) => &name[dot..],
        None => "",
    }
}

/// Go `chat.IsImageMimeType`: true if the MIME type is a supported image type.
pub fn is_image_mime_type(mime_type: &str) -> bool {
    matches!(
        mime_type,
        "image/jpeg" | "image/png" | "image/gif" | "image/webp"
    )
}

/// Go `chat.IsImageFile`: true if the file at the given path is a supported
/// image based on its content/extension. Supported formats: JPEG, PNG, GIF,
/// WebP.
pub fn is_image_file(file_path: &str) -> bool {
    is_image_mime_type(&detect_mime_type(file_path))
}

/// Go `chat.IsSupportedMimeType`: true if the MIME type is supported for file
/// attachments. Supported types include images (jpeg, png, gif, webp) and
/// documents (pdf, text, markdown).
pub fn is_supported_mime_type(mime_type: &str) -> bool {
    matches!(
        mime_type,
        "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "application/pdf" | "text/plain"
    )
}

/// Go `chat.IsTextFile`: determines if a file at the given path is a text
/// file that should be inlined into the message rather than uploaded via a
/// provider's file API. It first checks the file extension against a broad
/// allowlist of known text extensions. For unknown extensions, it falls back
/// to reading the first 8KB and checking if the content is valid UTF-8 with
/// no null bytes.
pub fn is_text_file(file_path: &str) -> bool {
    let ext = file_ext(file_path).to_lowercase();
    if is_text_extension(&ext) {
        return true;
    }
    // For unknown extensions, try byte-sniffing.
    is_text_by_content(file_path)
}

/// Error from [`read_file_for_inline`]. Go wraps the `os.ReadFile` error with
/// "failed to read file: %w".
#[derive(Debug, Error)]
#[error("failed to read file: {source}")]
pub struct ReadFileForInlineError {
    #[source]
    pub(crate) source: std::io::Error,
}

/// Go `chat.ReadFileForInline`: reads a text file and wraps it in an XML-like
/// tag with the file path for context. Returns the formatted content and any
/// error.
///
/// Deviation: Go formats the raw bytes as a Go string (invalid UTF-8 passes
/// through); Rust strings must be valid UTF-8, so the conversion is lossy.
/// Only reached for text files in the attach pipeline.
pub fn read_file_for_inline(file_path: &str) -> Result<String, ReadFileForInlineError> {
    let data = std::fs::read(file_path).map_err(|source| ReadFileForInlineError { source })?;
    Ok(format!(
        "<attached_file path={:?}>\n{}\n</attached_file>",
        file_path,
        String::from_utf8_lossy(&data)
    ))
}

/// Go `isTextExtension` (private): true for file extensions known to be text
/// based. This includes programming languages, config files, markup, and data
/// formats.
fn is_text_extension(ext: &str) -> bool {
    matches!(
        ext,
        // Plain text and documentation
        ".txt" | ".text" | ".log"
            // Web
            | ".md" | ".markdown" | ".mdown" | ".mkd" | ".mdx"
            | ".rst" | ".adoc" | ".asciidoc"
            | ".org" | ".wiki" | ".tex" | ".latex"
            | ".html" | ".htm" | ".xhtml" | ".css" | ".scss" | ".sass" | ".less"
            | ".js" | ".jsx" | ".mjs" | ".cjs"
            | ".ts" | ".tsx" | ".mts" | ".cts"
            | ".vue" | ".svelte" | ".astro"
            // Programming languages
            | ".go" | ".py" | ".pyi" | ".pyw"
            | ".rb" | ".rbw"
            | ".rs"
            | ".java" | ".kt" | ".kts" | ".groovy" | ".scala" | ".clj" | ".cljs"
            | ".c" | ".h" | ".cpp" | ".cc" | ".cxx" | ".hpp" | ".hxx" | ".hh"
            | ".cs" | ".fs" | ".fsx"
            | ".swift" | ".m" | ".mm"
            // Go lists ".R" too; callers lowercase the extension first, so it
            // is unreachable — kept for parity.
            | ".r"
            | ".lua"
            | ".pl" | ".pm" | ".perl"
            | ".php"
            | ".ex" | ".exs"
            | ".erl" | ".hrl"
            | ".hs" | ".lhs"
            | ".ml" | ".mli"
            | ".nim"
            | ".zig"
            | ".v" | ".sv"
            | ".dart"
            | ".jl"
            | ".d"
            | ".pas" | ".pp"
            | ".lisp" | ".cl" | ".el"
            | ".tcl"
            | ".awk"
            | ".sql"
            // Shell and scripting
            | ".sh" | ".bash" | ".zsh" | ".fish" | ".ksh" | ".csh"
            | ".ps1" | ".psm1" | ".psd1"
            | ".bat" | ".cmd"
            // Data and config formats
            | ".json" | ".jsonl" | ".ndjson" | ".json5" | ".jsonc"
            | ".yaml" | ".yml"
            | ".toml"
            | ".xml" | ".xsl" | ".xslt" | ".xsd" | ".dtd"
            | ".csv" | ".tsv"
            | ".ini" | ".cfg" | ".conf" | ".config"
            | ".env" | ".envrc"
            | ".properties"
            | ".plist"
            | ".hcl" | ".tf" | ".tfvars"
            // Build and project files
            | ".makefile" | ".mk"
            | ".cmake"
            | ".gradle"
            | ".sbt"
            | ".cabal"
            | ".gemspec"
            | ".podspec"
            // Docker and container
            | ".dockerfile"
            | ".containerfile"
            // Git
            | ".gitignore" | ".gitattributes" | ".gitmodules"
            // Editor and IDE config
            | ".editorconfig"
            | ".eslintrc" | ".prettierrc" | ".stylelintrc"
            // Other
            | ".proto" | ".thrift" | ".avsc"
            | ".graphql" | ".gql"
            | ".svg"
            | ".diff" | ".patch"
    )
}

/// Go `isTextByContent` (private): reads the first 8KB of a file and checks if
/// it looks like text. A file is considered text if it's valid UTF-8 and
/// contains no null bytes.
fn is_text_by_content(file_path: &str) -> bool {
    let mut f = match std::fs::File::open(file_path) {
        Ok(f) => f,
        Err(_) => return false,
    };

    // Read far enough past the sniffed block to complete a rune that starts
    // inside it (Go: utf8.UTFMax - 1 == 3).
    const SNIFF_LEN: usize = 8 * 1024;
    let mut buf = vec![0u8; SNIFF_LEN + 3];
    let n = read_full(&mut f, &mut buf);
    let data = &buf[..n];

    // Empty files are treated as text.
    let mut i = 0;
    while i < n.min(SNIFF_LEN) {
        let (r, size) = decode_rune(&data[i..]);
        // Null bytes are a strong binary indicator.
        if r == '\0' || (r == char::REPLACEMENT_CHARACTER && size == 1) {
            return false;
        }
        i += size;
    }
    true
}

/// Go `io.ReadFull` with the error ignored: fills `buf` or stops at EOF/error,
/// returning however many bytes were read.
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> usize {
    let mut total = 0;
    while total < buf.len() {
        match r.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            // Go's ReadFull stops on error too, keeping the partial count.
            Err(_) => break,
        }
    }
    total
}

/// Go `utf8.DecodeRune` semantics: the first rune of `data` and its size.
/// Invalid or truncated leading sequences yield `(RuneError, 1)`.
fn decode_rune(data: &[u8]) -> (char, usize) {
    if data.is_empty() {
        return (char::REPLACEMENT_CHARACTER, 0);
    }
    match std::str::from_utf8(data) {
        Ok(s) => {
            let c = s.chars().next().unwrap_or(char::REPLACEMENT_CHARACTER);
            (c, c.len_utf8())
        }
        Err(e) => {
            if e.valid_up_to() > 0 {
                // The first rune lies within the valid prefix.
                let prefix = &data[..e.valid_up_to()];
                let c = std::str::from_utf8(prefix)
                    .ok()
                    .and_then(|s| s.chars().next())
                    .unwrap_or(char::REPLACEMENT_CHARACTER);
                (c, c.len_utf8())
            } else {
                (char::REPLACEMENT_CHARACTER, 1)
            }
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────
// Port of Go stdlib net/http/sniff.go (http.DetectContentType), the algorithm
// described at https://mimesniff.spec.whatwg.org/. Signature table order
// matters and must match Go exactly.
// ────────────────────────────────────────────────────────────────────────────

/// The algorithm uses at most sniff_len bytes to make its decision (Go
/// `sniffLen`).
const SNIFF_LEN: usize = 512;

fn is_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

fn is_tt(b: u8) -> bool {
    matches!(b, b' ' | b'>')
}

enum SniffSig<'a> {
    Html(&'a [u8]),
    Exact(&'a [u8], &'static str),
    Masked {
        mask: &'a [u8],
        pat: &'a [u8],
        skip_ws: bool,
        ct: &'static str,
    },
    Mp4,
    Text,
}

impl SniffSig<'_> {
    /// Go `sniffSig.match`: the MIME type of the data, or `None` if unknown.
    fn sniff(&self, data: &[u8], first_non_ws: usize) -> Option<&'static str> {
        match self {
            Self::Html(h) => {
                let data = &data[first_non_ws..];
                if data.len() < h.len() + 1 {
                    return None;
                }
                for (i, &b) in h.iter().enumerate() {
                    let mut db = data[i];
                    if b.is_ascii_uppercase() {
                        db &= 0xDF;
                    }
                    if b != db {
                        return None;
                    }
                }
                // Next byte must be a tag-terminating byte (0xTT).
                if !is_tt(data[h.len()]) {
                    return None;
                }
                Some("text/html; charset=utf-8")
            }
            Self::Exact(sig, ct) => {
                if data.starts_with(sig) {
                    Some(ct)
                } else {
                    None
                }
            }
            Self::Masked {
                mask,
                pat,
                skip_ws,
                ct,
            } => {
                // Pattern matching algorithm, section 6:
                // https://mimesniff.spec.whatwg.org/#pattern-matching-algorithm
                let data = if *skip_ws {
                    &data[first_non_ws..]
                } else {
                    data
                };
                if pat.len() != mask.len() || data.len() < pat.len() {
                    return None;
                }
                for (i, &pb) in pat.iter().enumerate() {
                    if data[i] & mask[i] != pb {
                        return None;
                    }
                }
                Some(ct)
            }
            Self::Mp4 => {
                // https://mimesniff.spec.whatwg.org/#signature-for-mp4
                if data.len() < 12 {
                    return None;
                }
                let box_size = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
                if data.len() < box_size || !box_size.is_multiple_of(4) {
                    return None;
                }
                if &data[4..8] != b"ftyp" {
                    return None;
                }
                // st stays <= box_size - 4, so st + 3 is in bounds.
                let mut st = 8;
                while st < box_size {
                    if st != 12 {
                        // Ignores the four bytes that correspond to the version
                        // number of the "major brand".
                        if &data[st..st + 3] == b"mp4" {
                            return Some("video/mp4");
                        }
                    }
                    st += 4;
                }
                None
            }
            Self::Text => {
                // Section 5, step 4.
                for &b in &data[first_non_ws..] {
                    if b <= 0x08
                        || b == 0x0B
                        || (0x0E..=0x1A).contains(&b)
                        || (0x1C..=0x1F).contains(&b)
                    {
                        return None;
                    }
                }
                Some("text/plain; charset=utf-8")
            }
        }
    }
}

/// 34 NULL bytes followed by "LP" (mask ignores the trailing two bytes).
const FONT_PAT: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00LP";
const FONT_MASK: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xFF\xFF";
const _: () = assert!(FONT_PAT.len() == 36);
const _: () = assert!(FONT_MASK.len() == 36);

/// Data matching the table in section 6. Order mirrors Go `sniffSignatures`.
const SNIFF_SIGNATURES: &[SniffSig<'_>] = &[
    SniffSig::Html(b"<!DOCTYPE HTML"),
    SniffSig::Html(b"<HTML"),
    SniffSig::Html(b"<HEAD"),
    SniffSig::Html(b"<SCRIPT"),
    SniffSig::Html(b"<IFRAME"),
    SniffSig::Html(b"<H1"),
    SniffSig::Html(b"<DIV"),
    SniffSig::Html(b"<FONT"),
    SniffSig::Html(b"<TABLE"),
    SniffSig::Html(b"<A"),
    SniffSig::Html(b"<STYLE"),
    SniffSig::Html(b"<TITLE"),
    SniffSig::Html(b"<B"),
    SniffSig::Html(b"<BODY"),
    SniffSig::Html(b"<BR"),
    SniffSig::Html(b"<P"),
    SniffSig::Html(b"<!--"),
    SniffSig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\xFF",
        pat: b"<?xml",
        skip_ws: true,
        ct: "text/xml; charset=utf-8",
    },
    SniffSig::Exact(b"%PDF-", "application/pdf"),
    SniffSig::Exact(b"%!PS-Adobe-", "application/postscript"),
    // UTF BOMs.
    SniffSig::Masked {
        mask: b"\xFF\xFF\x00\x00",
        pat: b"\xFE\xFF\x00\x00",
        skip_ws: false,
        ct: "text/plain; charset=utf-16be",
    },
    SniffSig::Masked {
        mask: b"\xFF\xFF\x00\x00",
        pat: b"\xFF\xFE\x00\x00",
        skip_ws: false,
        ct: "text/plain; charset=utf-16le",
    },
    SniffSig::Masked {
        mask: b"\xFF\xFF\xFF\x00",
        pat: b"\xEF\xBB\xBF\x00",
        skip_ws: false,
        ct: "text/plain; charset=utf-8",
    },
    // Image types.
    SniffSig::Exact(b"\x00\x00\x01\x00", "image/x-icon"),
    SniffSig::Exact(b"\x00\x00\x02\x00", "image/x-icon"),
    SniffSig::Exact(b"BM", "image/bmp"),
    SniffSig::Exact(b"GIF87a", "image/gif"),
    SniffSig::Exact(b"GIF89a", "image/gif"),
    SniffSig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF\xFF\xFF",
        pat: b"RIFF\x00\x00\x00\x00WEBPVP",
        skip_ws: false,
        ct: "image/webp",
    },
    SniffSig::Exact(b"\x89PNG\x0D\x0A\x1A\x0A", "image/png"),
    SniffSig::Exact(b"\xFF\xD8\xFF", "image/jpeg"),
    // Audio and Video types (order prescribed by the mimesniff spec).
    SniffSig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        pat: b"FORM\x00\x00\x00\x00AIFF",
        skip_ws: false,
        ct: "audio/aiff",
    },
    SniffSig::Masked {
        mask: b"\xFF\xFF\xFF",
        pat: b"ID3",
        skip_ws: false,
        ct: "audio/mpeg",
    },
    SniffSig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\xFF",
        pat: b"OggS\x00",
        skip_ws: false,
        ct: "application/ogg",
    },
    SniffSig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF",
        pat: b"MThd\x00\x00\x00\x06",
        skip_ws: false,
        ct: "audio/midi",
    },
    SniffSig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        pat: b"RIFF\x00\x00\x00\x00AVI ",
        skip_ws: false,
        ct: "video/avi",
    },
    SniffSig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        pat: b"RIFF\x00\x00\x00\x00WAVE",
        skip_ws: false,
        ct: "audio/wave",
    },
    SniffSig::Mp4,
    SniffSig::Exact(b"\x1A\x45\xDF\xA3", "video/webm"),
    // Font types.
    SniffSig::Masked {
        mask: FONT_MASK,
        pat: FONT_PAT,
        skip_ws: false,
        ct: "application/vnd.ms-fontobject",
    },
    SniffSig::Exact(b"\x00\x01\x00\x00", "font/ttf"),
    SniffSig::Exact(b"OTTO", "font/otf"),
    SniffSig::Exact(b"ttcf", "font/collection"),
    SniffSig::Exact(b"wOFF", "font/woff"),
    SniffSig::Exact(b"wOF2", "font/woff2"),
    // Archive types.
    SniffSig::Exact(b"\x1F\x8B\x08", "application/x-gzip"),
    SniffSig::Exact(b"PK\x03\x04", "application/zip"),
    // RAR's signatures are incorrectly defined by the MIME spec, so this uses
    // the definition from RAR Labs (as Go does).
    SniffSig::Exact(b"Rar!\x1A\x07\x00", "application/x-rar-compressed"), // RAR v1.5-v4.0
    SniffSig::Exact(b"Rar!\x1A\x07\x01\x00", "application/x-rar-compressed"), // RAR v5+
    SniffSig::Exact(b"\x00\x61\x73\x6D", "application/wasm"),
    SniffSig::Text, // should be last
];

/// Port of `http.DetectContentType`: implements the algorithm described at
/// https://mimesniff.spec.whatwg.org/ to determine the Content-Type of the
/// given data. It considers at most the first 512 bytes of data. Always
/// returns a valid MIME type: if it cannot determine a more specific one, it
/// returns "application/octet-stream".
pub(crate) fn detect_content_type(data: &[u8]) -> String {
    let data = if data.len() > SNIFF_LEN {
        &data[..SNIFF_LEN]
    } else {
        data
    };

    // Index of the first non-whitespace byte in data.
    let first_non_ws = data.iter().position(|&b| !is_ws(b)).unwrap_or(data.len());

    for sig in SNIFF_SIGNATURES {
        if let Some(ct) = sig.sniff(data, first_non_ws) {
            return ct.to_string();
        }
    }

    "application/octet-stream".to_string() // fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_mime_type_cases() {
        // Go TestDetectMimeType (chat_test.go). Files do not exist, so the
        // extension fallback decides every case.
        let cases = [
            // Text files (detected by extension fallback) - all map to text/plain
            ("readme.txt", "text/plain"),
            ("readme.md", "text/plain"),
            ("readme.markdown", "text/plain"),
            ("data.json", "text/plain"),
            ("data.csv", "text/plain"),
            ("main.go", "text/plain"),
            ("script.py", "text/plain"),
            ("config.yaml", "text/plain"),
            ("Makefile.mk", "text/plain"),
            ("page.html", "text/plain"),
            ("style.css", "text/plain"),
            ("app.ts", "text/plain"),
            ("app.tsx", "text/plain"),
            ("lib.rs", "text/plain"),
            ("Main.java", "text/plain"),
            ("script.sh", "text/plain"),
            ("config.toml", "text/plain"),
            ("schema.sql", "text/plain"),
            ("Dockerfile.dockerfile", "text/plain"),
            ("query.graphql", "text/plain"),
            ("icon.svg", "text/plain"),
            ("changes.diff", "text/plain"),
            // Unknown binary (no file to sniff, unknown extension)
            ("archive.tar.gz", "application/octet-stream"),
            ("program.exe", "application/octet-stream"),
            ("movie.mp4", "application/octet-stream"),
        ];
        for (path, expected) in cases {
            assert_eq!(detect_mime_type(path), expected, "{path}");
        }
    }

    #[test]
    fn is_supported_mime_type_cases() {
        // Go TestIsSupportedMimeType.
        let cases = [
            ("image/jpeg", true),
            ("image/png", true),
            ("image/gif", true),
            ("image/webp", true),
            ("application/pdf", true),
            ("text/plain", true),
            ("text/markdown", false),
            ("application/octet-stream", false),
            ("video/mp4", false),
        ];
        for (mime_type, expected) in cases {
            assert_eq!(is_supported_mime_type(mime_type), expected, "{mime_type}");
        }
    }

    #[test]
    fn is_text_file_known_extensions() {
        // Go TestIsTextFile_KnownExtensions.
        let text_files = [
            "main.go",
            "script.py",
            "app.ts",
            "lib.rs",
            "Main.java",
            "readme.md",
            "doc.txt",
            "data.json",
            "config.yaml",
            "style.css",
            "page.html",
            "query.sql",
            "script.sh",
            "config.toml",
            "schema.xml",
            "data.csv",
            "notes.org",
            "code.cpp",
            "header.h",
            "module.ex",
            "func.hs",
            "app.swift",
            "code.kt",
            "app.dart",
            "code.zig",
            ".gitignore",
            "Makefile.mk",
            "query.graphql",
        ];
        for f in text_files {
            assert!(is_text_file(f), "expected {f} to be detected as text");
        }
    }

    #[test]
    fn is_text_file_known_binary_extensions() {
        // Go TestIsTextFile_KnownBinaryExtensions: binary extensions are not in
        // the text allowlist and won't match byte-sniffing if the file doesn't
        // exist (IsTextFile returns false for unreadable files).
        let binary_files = ["archive.tar.gz", "program.exe", "movie.mp4", "image.png"];
        for f in binary_files {
            // These files don't exist, so byte-sniffing can't run either.
            assert!(!is_text_file(f), "expected {f} to not be detected as text");
        }
    }

    #[test]
    fn is_text_file_rune_split_at_sniff_boundary() {
        // Go TestIsTextFile_RuneSplitAtSniffBoundary.
        let dir = tempfile::tempdir().unwrap();
        let prefix = "a".repeat(8 * 1024 - 1);

        let cases = [
            (
                "2-byte rune across boundary",
                [prefix.as_bytes(), b"\xc3\xb1 and more text"].concat(),
                true,
            ),
            (
                "4-byte rune across boundary",
                [&prefix.as_bytes()[2..], b"\xf0\x9f\x90\xb3 and more text"].concat(),
                true,
            ),
            (
                "invalid byte at boundary",
                [prefix.as_bytes(), b"\xff and more text"].concat(),
                false,
            ),
            (
                "file ending in a truncated rune",
                [prefix.as_bytes(), b"\xc3"].concat(),
                false,
            ),
            (
                "invalid continuation past boundary",
                [prefix.as_bytes(), b"\xc3\x00"].concat(),
                false,
            ),
            (
                "crossing rune truncated at EOF",
                [prefix.as_bytes(), b"\xe2\x82"].concat(),
                false,
            ),
        ];
        for (name, content, want) in cases {
            let file = dir
                .path()
                .join(format!("{}.custom", name.replace(' ', "_")));
            std::fs::write(&file, &content).unwrap();
            assert_eq!(is_text_file(file.to_str().unwrap()), want, "{name}");
        }
    }

    #[test]
    fn is_text_file_byte_sniffing() {
        // Go TestIsTextFile_ByteSniffing.
        let dir = tempfile::tempdir().unwrap();

        // File with unknown extension but text content.
        let text_file = dir.path().join("data.custom");
        std::fs::write(
            &text_file,
            b"This is plain text content\nwith multiple lines\n",
        )
        .unwrap();
        assert!(
            is_text_file(text_file.to_str().unwrap()),
            "text content with unknown extension should be detected as text"
        );

        // File with unknown extension and binary content (null bytes).
        let bin_file = dir.path().join("data.custom2");
        std::fs::write(&bin_file, [0x00, 0x01, 0x02, 0x03, 0xFF]).unwrap();
        assert!(
            !is_text_file(bin_file.to_str().unwrap()),
            "binary content should not be detected as text"
        );

        // Empty file should be treated as text.
        let empty_file = dir.path().join("empty.custom");
        std::fs::write(&empty_file, []).unwrap();
        assert!(
            is_text_file(empty_file.to_str().unwrap()),
            "empty file should be treated as text"
        );
    }

    #[test]
    fn read_file_for_inline_wraps_path() {
        // Go TestReadFileForInline.
        let dir = tempfile::tempdir().unwrap();
        let test_file = dir.path().join("example.go");
        let content = "package main\n\nfunc main() {}\n";
        std::fs::write(&test_file, content).unwrap();
        let path = test_file.to_str().unwrap();

        let result = read_file_for_inline(path).unwrap();

        assert!(result.contains(&format!("<attached_file path={path:?}>")));
        assert!(result.contains(content));
        assert!(result.contains("</attached_file>"));
    }

    #[test]
    fn read_file_for_inline_not_found() {
        // Go TestReadFileForInline_NotFound.
        assert!(read_file_for_inline("/nonexistent/file.txt").is_err());
    }

    #[test]
    fn detect_mime_type_content_sniffing() {
        // Go TestDetectMimeType_ContentSniffing.
        let cases = [
            (
                "png with unknown extension",
                "image.bin",
                vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0],
                "image/png",
            ),
            (
                "jpeg with unknown extension",
                "photo.dat",
                vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0],
                "image/jpeg",
            ),
            (
                "webp with unknown extension",
                "anim.unknown",
                [b"RIFF".to_vec(), vec![0, 0, 0, 0], b"WEBP".to_vec()].concat(),
                "image/webp",
            ),
            (
                "plain text with unknown extension",
                "data.xyz",
                b"just some text content here".to_vec(),
                "text/plain; charset=utf-8",
            ),
        ];
        for (name, filename, content, want) in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(filename);
            std::fs::write(&path, &content).unwrap();
            let got = detect_mime_type(path.to_str().unwrap());
            assert_eq!(got, want, "{name}");
        }
    }
}
