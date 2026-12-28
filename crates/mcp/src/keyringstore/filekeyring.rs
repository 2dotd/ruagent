//! Go `openFileKeyring` + the `99designs/keyring` file backend it opens:
//! a file-backed keyring rooted in `dir`, used when no OS-native credential
//! store is available. It persists the encryption key to disk so OAuth
//! tokens survive a restart inside a sandbox, where the in-memory store
//! would force a fresh login on every run.
//!
//! Deviations from Go (docs/port/keyringstore.md):
//! - Item files are AES-256-GCM sealed with SHA-256(passphrase) instead of
//!   the library's PBES2-HS256-A128KW + A256GCM (jose2go) — same
//!   guarantee: items are never plaintext on disk, the passphrase file is
//!   the only secret and it lives behind the same owner-only directory.
//! - Item filenames hex-encode the key instead of percent-encoding: any
//!   key (legacy per-token keys embed full URLs with `/` and `:`) round-
//!   trips, and no filename can escape the directory.
//! - `Keys()` skips the passphrase file (it is never valid hex); Go's file
//!   backend would surface it as a key named "passphrase". keyringstore
//!   ignores non-`oauth:` keys either way.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;

use super::{
    ensure_private_dir, open, seal, Item, KeyNotFound, Keyring, ENCRYPTION_KEY_SIZE,
    FALLBACK_PASSPHRASE_FILE,
};

/// Go `openFileKeyring`: returns a file-backed keyring rooted in `dir`.
pub(super) fn open_file_keyring(dir: &Path) -> anyhow::Result<Option<Arc<dyn Keyring>>> {
    ensure_private_dir(dir)?;
    let passphrase = file_keyring_passphrase(dir)?;
    Ok(Some(Arc::new(FileKeyring::new(dir, &passphrase))))
}

/// Go `fileKeyringPassphrase`: returns the passphrase sealing the
/// file-backed keyring, generating and persisting a random per-install
/// value on first use.
///
/// A random secret rather than a hardcoded constant means reading the
/// source code alone is not enough to decrypt the keyring: an attacker also
/// needs read access to the passphrase file, which lives behind the same
/// owner-only directory as the tokens. The directory remains the real
/// security boundary; this just removes the "public constant" foot-gun so
/// each install is unique.
pub(super) fn file_keyring_passphrase(dir: &Path) -> anyhow::Result<String> {
    let path = dir.join(FALLBACK_PASSPHRASE_FILE);
    match std::fs::read(&path) {
        Ok(data) => {
            if data.is_empty() {
                anyhow::bail!("file keyring passphrase is empty: {}", path.display());
            }
            String::from_utf8(data)
                .map_err(|err| anyhow::anyhow!("failed to read file keyring passphrase: {err}"))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut secret = vec![0u8; ENCRYPTION_KEY_SIZE];
            use ring::rand::{SecureRandom, SystemRandom};
            SystemRandom::new().fill(&mut secret).map_err(|err| {
                anyhow::anyhow!("failed to generate file keyring passphrase: {err}")
            })?;
            let encoded = hex::encode(secret);
            ruagent_support::atomicfile::write(&path, encoded.as_bytes(), 0o600).map_err(
                |err| anyhow::anyhow!("failed to persist file keyring passphrase: {err}"),
            )?;
            Ok(encoded)
        }
        Err(err) => Err(anyhow::anyhow!(
            "failed to read file keyring passphrase: {err}"
        )),
    }
}

/// The file backend: encrypted item files under `dir`, sealed with
/// SHA-256(passphrase).
pub(super) struct FileKeyring {
    dir: PathBuf,
    key: [u8; ENCRYPTION_KEY_SIZE],
}

impl FileKeyring {
    fn new(dir: &Path, passphrase: &str) -> Self {
        // Go's file backend derives its PBES2 key from the passphrase
        // string; SHA-256 is the same job for AES-256-GCM.
        let digest = ring::digest::digest(&ring::digest::SHA256, passphrase.as_bytes());
        let mut key = [0u8; ENCRYPTION_KEY_SIZE];
        key.copy_from_slice(digest.as_ref());
        Self {
            dir: dir.to_path_buf(),
            key,
        }
    }

    /// Go `filenameEscape(key)`: hex keeps any key (URLs contain `/` and
    /// `:`) reversible and never lets a filename escape the directory.
    fn item_path(&self, key: &str) -> PathBuf {
        self.dir.join(hex::encode(key))
    }
}

impl Keyring for FileKeyring {
    /// Go `fileKeyring.Get`: decrypt + unmarshal; missing file →
    /// `KeyNotFound`.
    fn get(&self, key: &str) -> anyhow::Result<Item> {
        let path = self.item_path(key);
        let data = match std::fs::read(&path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(anyhow::Error::new(KeyNotFound));
            }
            Err(err) => {
                return Err(anyhow::anyhow!(
                    "failed to read keyring item {}: {err}",
                    path.display()
                ));
            }
        };
        let plaintext = open(&self.key, &data)?;
        serde_json::from_slice(&plaintext)
            .map_err(|err| anyhow::anyhow!("failed to unmarshal keyring item: {err}"))
    }

    /// Go `fileKeyring.Set`: encrypt the item, write 0600.
    fn set(&self, item: Item) -> anyhow::Result<()> {
        ensure_private_dir(&self.dir)?;
        let blob = serde_json::to_vec(&item).context("marshaling keyring item")?;
        let sealed = seal(&self.key, &blob)?;
        let path = self.item_path(&item.key);

        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&path)
            .with_context(|| format!("opening keyring item {}", path.display()))?;
        file.write_all(&sealed).context("writing keyring item")?;
        Ok(())
    }

    /// Go `fileKeyring.Remove`.
    fn remove(&self, key: &str) -> anyhow::Result<()> {
        let path = self.item_path(key);
        std::fs::remove_file(&path)
            .with_context(|| format!("removing keyring item {}", path.display()))
    }

    /// Go `fileKeyring.Keys`: every item file in the directory. The
    /// passphrase file is never valid hex and is skipped by the decode.
    fn keys(&self) -> anyhow::Result<Vec<String>> {
        // Go ignores ReadDir errors (returns an empty key list).
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(_) => return Ok(Vec::new()),
        };
        let mut keys = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Ok(bytes) = hex::decode(&name) {
                if let Ok(key) = String::from_utf8(bytes) {
                    keys.push(key);
                }
            }
        }
        Ok(keys)
    }
}
