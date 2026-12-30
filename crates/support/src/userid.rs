//! Port of docker-agent `pkg/userid` (`pkg/userid/userid.go`).
//!
//! Exposes the persistent UUID identifying this installation. The value is
//! stored in `$configDir/user-uuid`, generated lazily on first use, and
//! shared across runs on the same machine.
//!
//! It is consumed both by telemetry (as the `user_uuid` event property) and
//! by the HTTP transport (as the `X-Cagent-Id` header on gateway-bound
//! requests) so that the gateway can correlate calls made by the same
//! install without having to invent a new identifier.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use crate::paths;

/// Basename of the file holding the persistent UUID, stored under the
/// resolver's directory.
const FILE_NAME: &str = "user-uuid";

/// Resolver owns the directory it reads from and the in-memory cache of the
/// resolved UUID. Each instance is fully independent, so tests can create
/// one per temp dir and run in parallel without sharing any global state.
pub struct Resolver {
    dir_fn: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    cached: Mutex<Option<String>>,
}

impl Resolver {
    /// Returns a Resolver that reads and writes the UUID file in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self::with_dir_fn(move || dir.clone())
    }

    /// Resolver whose directory is resolved lazily (used by the default
    /// resolver to honour config-dir overrides in effect at call time).
    pub fn with_dir_fn(f: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self {
            dir_fn: Arc::new(f),
            cached: Mutex::new(None),
        }
    }

    /// Returns the persistent UUID identifying this installation.
    ///
    /// On the first call it tries to read the value from
    /// `<dir>/user-uuid`; if the file does not exist, is empty, contains an
    /// invalid UUID, or cannot be read, a fresh UUID is generated and
    /// persisted (best effort). The result is cached in memory for the
    /// lifetime of the resolver so subsequent calls do not touch the
    /// filesystem.
    pub fn get(&self) -> String {
        let mut cached = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(id) = cached.as_ref() {
            return id.clone();
        }

        let file = (self.dir_fn)().join(FILE_NAME);

        if let Ok(data) = fs::read(&file) {
            let existing = String::from_utf8_lossy(&data).trim().to_string();
            if !existing.is_empty() {
                // Validate that the stored value is actually a valid UUID.
                // If the file was manually edited or corrupted, regenerate
                // rather than propagating invalid data to telemetry and the
                // gateway.
                if valid_stored_uuid(&existing) {
                    *cached = Some(existing.clone());
                    return existing;
                }
                // File contains invalid UUID — fall through and regenerate.
            }
            // File exists but is empty/whitespace — fall through and
            // regenerate so we always return a valid UUID.
        }

        let id = new_uuid_v4();
        // Best-effort persistence: even if we cannot save the value to disk
        // we still cache it in memory so the same identifier is used for the
        // rest of this process.
        let _ = save(&file, &id);
        *cached = Some(id.clone());
        id
    }
}

/// Default resolver: resolves its directory lazily through [`paths::get_config_dir`]
/// so it always honours the config-dir override in effect at call time.
static DEFAULT_RESOLVER: LazyLock<Resolver> =
    LazyLock::new(|| Resolver::with_dir_fn(paths::get_config_dir));

/// Returns the persistent UUID using the default resolver, which reads from
/// [`paths::get_config_dir`].
pub fn get() -> String {
    DEFAULT_RESOLVER.get()
}

/// Preserves the formats accepted by the former Google UUID parser:
/// 38-char strings may carry any one wrapping char on each side (braces,
/// brackets, junk), 45-char strings may carry a case-insensitive `urn:uuid:`
/// prefix; the remainder must be a loose 36-char (hyphenated) or 32-char
/// (bare) hex UUID.
fn valid_stored_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    let core: &[u8] = if bytes.len() == 38 {
        &bytes[1..37]
    } else if bytes.len() == 45 && bytes.get(..9).is_some_and(|p| p.eq_ignore_ascii_case(b"urn:uuid:"))
    {
        &bytes[9..]
    } else {
        bytes
    };
    match core.len() {
        36 => core
            .iter()
            .enumerate()
            .all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { *b == b'-' } else { b.is_ascii_hexdigit() }),
        32 => core.iter().all(|b| b.is_ascii_hexdigit()),
        _ => false,
    }
}

/// Generates a random (v4) UUID in canonical form.
fn new_uuid_v4() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // RFC 4122 variant
    format_uuid(&b)
}

fn format_uuid(b: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn save(file: &Path, id: &str) -> io::Result<()> {
    // Use 0700 on the directory to match the 0600 protection on the file
    // itself: the per-install UUID is forwarded as `X-Cagent-Id` on every
    // gateway request, so even directory-level enumeration on a shared host
    // is a mild privacy leak we'd like to avoid.
    if let Some(parent) = file.parent() {
        ensure_private_dir(parent)?;
    }
    write_private(file, id)
}

/// Creates `dir` (and parents) with 0700 permissions when newly created;
/// pre-existing directories are left untouched (Go `os.MkdirAll` semantics).
fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_variables))]
    let existed = dir.is_dir();
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    if !existed {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(unix)]
fn write_private(file: &Path, id: &str) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(file)?;
    f.write_all(id.as_bytes())
}

#[cfg(not(unix))]
fn write_private(file: &Path, id: &str) -> io::Result<()> {
    fs::write(file, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses a canonical-form UUID into its 16 bytes (test helper).
    fn parse_uuid(s: &str) -> Option<[u8; 16]> {
        let hex: String = s.chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let mut b = [0u8; 16];
        for (i, byte) in b.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(b)
    }

    #[test]
    fn test_get_generates_and_persists_uuid() {
        let dir = tempfile::tempdir().unwrap();
        let r = Resolver::new(dir.path());

        let id = r.get();

        assert!(!id.is_empty());
        let parsed = parse_uuid(&id).expect("Get must return a valid UUID");
        assert_eq!(parsed[6] >> 4, 4, "Get must generate a v4 UUID");
        assert_eq!(parsed[8] & 0xc0, 0x80);

        let data = fs::read(dir.path().join(FILE_NAME)).unwrap();
        assert_eq!(id, String::from_utf8_lossy(&data), "Get must persist the UUID to disk");
    }

    #[test]
    fn test_get_returns_existing_uuid() {
        const CANONICAL: &str = "f81d4fae-7dec-11d0-a765-00a0c91e6bf6";
        let cases: Vec<String> = vec![
            CANONICAL.to_string(),
            "F81D4FAE-7DEC-11D0-A765-00A0C91E6BF6".to_string(),
            "f81d4fae7dec11d0a76500a0c91e6bf6".to_string(),
            format!("{{{CANONICAL}}}"),
            format!("urn:uuid:{CANONICAL}"),
            format!("URN:UUID:{CANONICAL}"),
            format!("UrN:UuId:{CANONICAL}"),
            format!("[{CANONICAL}]"),
            format!("x{CANONICAL}y"),
        ];
        for stored in &cases {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join(FILE_NAME);
            fs::write(&file, format!("{stored}\n")).unwrap();

            assert_eq!(
                Resolver::new(dir.path()).get(),
                *stored,
                "Get must return the persisted UUID, trimmed"
            );
            let data = fs::read(&file).unwrap();
            assert_eq!(
                format!("{stored}\n"),
                String::from_utf8_lossy(&data),
                "Get must not rewrite existing IDs"
            );
        }
    }

    #[test]
    fn test_get_regenerates_on_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE_NAME), "   \n").unwrap();

        let id = Resolver::new(dir.path()).get();
        assert!(!id.is_empty());
        assert!(parse_uuid(&id).is_some(), "Get must regenerate when the existing file is blank");
    }

    #[test]
    fn test_get_caches_across_calls() {
        let dir = tempfile::tempdir().unwrap();
        let r = Resolver::new(dir.path());

        let first = r.get();

        // Mutating the file on disk after the first call must not change the
        // value returned by subsequent calls (served from the in-memory cache).
        fs::write(dir.path().join(FILE_NAME), "changed-on-disk").unwrap();

        assert_eq!(r.get(), first, "Get must return the cached value on subsequent calls");
    }

    #[test]
    fn test_get_regenerates_on_invalid_uuid() {
        let cases = [
            "not-a-valid-uuid".to_string(),
            "{f81d4fae-7dec-11d0-a765-00a0c91e6bfg}".to_string(),
            "URN:UUID:f81d4fae-7dec-11d0-a765-00a0c91e6bfg".to_string(),
            "bad:uuid:f81d4fae-7dec-11d0-a765-00a0c91e6bf6".to_string(),
        ];
        for stored in &cases {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join(FILE_NAME);
            fs::write(&file, stored).unwrap();

            let id = Resolver::new(dir.path()).get();
            assert!(
                parse_uuid(&id).is_some(),
                "Get must regenerate when the existing file contains an invalid UUID"
            );
            assert_ne!(id.as_str(), stored.as_str());

            let data = fs::read(&file).unwrap();
            assert_eq!(
                id,
                String::from_utf8_lossy(&data),
                "Get must persist the regenerated UUID"
            );
        }
    }

    #[test]
    fn test_valid_stored_uuid_formats() {
        const C: &str = "f81d4fae-7dec-11d0-a765-00a0c91e6bf6";
        assert!(valid_stored_uuid(C));
        assert!(valid_stored_uuid(&C.to_uppercase()));
        assert!(valid_stored_uuid("f81d4fae7dec11d0a76500a0c91e6bf6"));
        assert!(valid_stored_uuid(&format!("{{{C}}}")));
        assert!(valid_stored_uuid(&format!("urn:uuid:{C}")));
        assert!(valid_stored_uuid(&format!("URN:UUID:{C}")));
        assert!(valid_stored_uuid(&format!("[{C}]")));
        assert!(valid_stored_uuid(&format!("x{C}y")));
        assert!(!valid_stored_uuid("not-a-valid-uuid"));
        assert!(!valid_stored_uuid("{f81d4fae-7dec-11d0-a765-00a0c91e6bfg}"));
        assert!(!valid_stored_uuid("bad:uuid:f81d4fae-7dec-11d0-a765-00a0c91e6bf6"));
        assert!(!valid_stored_uuid(""));
    }
}
