//! Port of `pkg/toolinstall/publish_other.go` and `publish_windows.go`:
//! publish an installed package binary into the bin dir so PATH lookups find
//! it. Unix symlinks; Windows hard links (symlinks need privileges there).
//! Both write a uniquely-named temp link and rename it into place so
//! concurrent installs cannot expose a half-published binary.

use std::path::Path;

use super::error::{Result, ResultExt};
use super::paths::bin_dir;
use super::platform::executable_name;

/// Go `publishBinary` (non-Windows): symlink `binDir/<name>` → `target`.
#[cfg(not(windows))]
pub(crate) fn publish_binary(name: &str, target: &Path) -> Result<()> {
    let bin_dir = bin_dir();
    std::fs::create_dir_all(&bin_dir).ctx(|| "creating bin directory".to_string())?;

    let link = bin_dir.join(executable_name(name));
    let tmp_link = temp_link_path(&link);
    let _ = std::fs::remove_file(&tmp_link);
    std::os::unix::fs::symlink(target, &tmp_link).ctx(|| {
        format!(
            "creating temp symlink {} -> {}",
            tmp_link.display(),
            target.display()
        )
    })?;
    std::fs::rename(&tmp_link, &link).ctx(|| {
        format!(
            "renaming symlink {} -> {}",
            tmp_link.display(),
            link.display()
        )
    })?;
    Ok(())
}

/// Go `publishBinary` (Windows): hard link `binDir/<name>` → `target`.
#[cfg(windows)]
pub(crate) fn publish_binary(name: &str, target: &Path) -> Result<()> {
    let bin_dir = bin_dir();
    std::fs::create_dir_all(&bin_dir).ctx(|| "creating bin directory".to_string())?;

    let link = bin_dir.join(executable_name(name));
    let tmp_link = temp_link_path(&link);
    let _ = std::fs::remove_file(&tmp_link);
    std::fs::hard_link(target, &tmp_link).ctx(|| {
        format!(
            "creating temp hard link {} -> {}",
            tmp_link.display(),
            target.display()
        )
    })?;
    std::fs::rename(&tmp_link, &link).ctx(|| {
        format!(
            "renaming hard link {} -> {}",
            tmp_link.display(),
            link.display()
        )
    })?;
    Ok(())
}

/// Go `link + ".tmp." + strconv.Itoa(os.Getpid())`.
fn temp_link_path(link: &Path) -> std::path::PathBuf {
    use std::path::PathBuf;
    let mut s = link.as_os_str().to_os_string();
    s.push(format!(".tmp.{}", std::process::id()));
    PathBuf::from(s)
}
