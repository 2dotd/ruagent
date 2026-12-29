//! Port of `pkg/toolinstall/installer.go`: `go install` and GitHub-release
//! installation with checksum verification, bounded spooling, sandboxed
//! extraction (Go `*os.Root` → cap-std `Dir`) and bin-dir publication.

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use bytes::Bytes;
use cap_std::fs::Dir;
use futures::{Stream, TryStreamExt};

use super::archive::{render_template, safe_path, Limits, TemplateData};
use super::checksum::{checksum_enabled, merge_checksum, Checksum};
use super::error::{Error, Result, ResultExt};
use super::paths::{bin_dir, package_dir};
use super::platform::{executable_name, goarch, goos};
use super::publish;
use super::registry::{Package, PackageFile, Registry};
use super::versionoverride::resolve_version_override;

/// Go `platformConfig`: all platform-resolved package fields needed for
/// downloading, verifying, and extracting a release asset.
pub(crate) struct PlatformConfig {
    pub format: String,
    pub asset: String,
    pub files: Vec<PackageFile>,
    pub checksum: Option<Checksum>,
    pub template_data: TemplateData,
}

/// Go `resolveForPlatform`: applies platform-specific overrides from
/// `pkg.overrides` in a single pass and returns a fully merged view for the
/// current OS/arch. Copy-on-write replacements: the package's shared map is
/// never mutated.
pub(crate) fn resolve_for_platform(pkg: &Package, version: &str) -> PlatformConfig {
    let mut format = pkg.format.clone();
    let mut asset = pkg.asset.clone();
    let mut files = pkg.files.clone();
    // Cloning up front is the copy-on-write Go does lazily: the base map is
    // never mutated in place.
    let mut replacements = pkg.replacements.clone();
    let mut checksum = pkg.checksum.clone();

    for o in &pkg.overrides {
        if !o.goos.is_empty() && o.goos != goos() {
            continue;
        }
        if !o.goarch.is_empty() && o.goarch != goarch() {
            continue;
        }
        if !o.format.is_empty() {
            format.clone_from(&o.format);
        }
        if !o.asset.is_empty() {
            asset.clone_from(&o.asset);
        }
        if !o.files.is_empty() {
            files.clone_from(&o.files);
        }
        if o.checksum.is_some() {
            checksum = merge_checksum(checksum.as_ref(), o.checksum.as_ref());
        }
        if !o.replacements.is_empty() {
            replacements.extend(o.replacements.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }

    let mut os_name = goos().to_string();
    let mut arch_name = goarch().to_string();
    if let Some(r) = replacements.get(goos()) {
        os_name = r.clone();
    }
    if let Some(r) = replacements.get(goarch()) {
        arch_name = r.clone();
    }

    let mut template_version = version.to_string();
    if pkg.version_prefix.is_empty() {
        if let Some(stripped) = template_version.strip_prefix('v') {
            template_version = stripped.to_string();
        }
    }

    let template_data = TemplateData {
        version: template_version,
        os: os_name,
        arch: arch_name,
        format: format.clone(),
    };

    PlatformConfig {
        format,
        asset,
        files,
        checksum,
        template_data,
    }
}

impl Registry {
    /// Go `Registry.Install`: downloads and installs a package at the
    /// specified version. Returns the path to the installed binary.
    pub async fn install(&self, pkg: &Package, version: &str) -> Result<String> {
        // Apply the aqua version_override matching this version before
        // deciding how to install (asset, format, checksum, and even type
        // can differ between versions).
        let pkg = resolve_version_override(pkg, version);
        let pkg = pkg.as_ref();
        if pkg.is_go_package() {
            return install_go_package(pkg, version).await;
        }
        self.install_github_release(pkg, version).await
    }

    /// Go `Registry.installGitHubRelease`.
    async fn install_github_release(&self, pkg: &Package, version: &str) -> Result<String> {
        if pkg.no_asset {
            return Err(Error::msg(format!(
                "{}/{} has no downloadable asset for version {version}",
                pkg.repo_owner, pkg.repo_name
            )));
        }

        let binary_name = executable_name(pkg.binary_name());
        if binary_name.is_empty() {
            return Err(Error::msg(format!(
                "cannot determine binary name for {}/{}",
                pkg.repo_owner, pkg.repo_name
            )));
        }

        let pkg_dir = package_dir(&pkg.repo_owner, &pkg.repo_name, version);
        // Go's filepath.Join cleans; "sub/../tool" must collapse to "tool".
        let binary_path = ruagent_support::paths::clean(pkg_dir.join(&binary_name));

        // Already installed?
        if binary_path.exists() {
            publish::publish_binary(&binary_name, &binary_path)?;
            return Ok(display_path(&binary_path));
        }

        let pc = resolve_for_platform(pkg, version);

        let asset_name = render_template(&pc.asset, &pc.template_data)
            .ctx(|| "rendering asset template".to_string())?;
        if asset_name.is_empty() {
            return Err(Error::msg(format!(
                "{}/{} has no asset configured for version {version}",
                pkg.repo_owner, pkg.repo_name
            )));
        }

        let download_url = format!(
            "https://github.com/{}/{}/releases/download/{version}/{asset_name}",
            pkg.repo_owner, pkg.repo_name
        );

        let body = self
            .download(&download_url)
            .await
            .ctx(|| format!("downloading {download_url}"))?;

        // Spool the asset to disk so its checksum can be verified before any
        // of its bytes are extracted and made executable.
        let asset = spool_to_temp(&self.limits, body)
            .await
            .ctx(|| format!("downloading {download_url}"))?;

        if checksum_enabled(pc.checksum.as_ref()) {
            // Go: `pc.Checksum.isEnabled()` — nil receiver means disabled.
            let checksum = pc.checksum.as_ref().expect("enabled checksum");
            self.verify_asset_checksum(
                pkg,
                version,
                &asset_name,
                asset.path(),
                checksum,
                &pc.template_data,
            )
            .await?;
        }

        std::fs::create_dir_all(&pkg_dir).ctx(|| "creating package directory".to_string())?;

        let root = Dir::open_ambient_dir(&pkg_dir, cap_std::ambient_authority())
            .ctx(|| "opening package directory".to_string())?;

        {
            let mut reader = asset
                .as_file()
                .try_clone()
                .ctx(|| "opening spooled asset".to_string())?;
            if pc.format.is_empty() || pc.format == "raw" {
                // Single-binary download — write the asset directly.
                self.limits
                    .write_raw_binary(&mut reader, &root, &binary_name)?;
            } else {
                self.limits.extract_release(
                    &mut reader,
                    &root,
                    &pc.format,
                    &pc.files,
                    &pc.template_data,
                )?;
            }
        }

        // Chmod the opened file so a concurrent symlink replacement cannot
        // redirect it.
        let relative_binary = safe_path(&binary_name)?;
        let mut binary = root
            .open(&relative_binary)
            .ctx(|| "opening installed binary".to_string())?;
        set_executable(&mut binary).ctx(|| "setting executable permissions".to_string())?;

        publish::publish_binary(&binary_name, &binary_path)?;

        Ok(display_path(&binary_path))
    }
}

/// Go `installGoPackage`: installs a Go package using "go install".
async fn install_go_package(pkg: &Package, version: &str) -> Result<String> {
    let logical_name = pkg.binary_name();
    if logical_name.is_empty() {
        return Err(Error::msg(format!(
            "cannot determine binary name for {}/{}",
            pkg.repo_owner, pkg.repo_name
        )));
    }
    let binary_name = executable_name(logical_name);

    let bin_dir = bin_dir();
    let binary_path = bin_dir.join(&binary_name);

    // Already installed?
    if binary_path.exists() {
        return Ok(display_path(&binary_path));
    }

    // Determine the Go module path.
    let go_path = if pkg.go_install_path.is_empty() {
        if pkg.repo_owner == "golang" {
            format!("golang.org/x/{}/{}", pkg.repo_name, logical_name)
        } else {
            format!("github.com/{}/{}", pkg.repo_owner, pkg.repo_name)
        }
    } else {
        pkg.go_install_path.clone()
    };

    // Strip multi-module tag prefix: "gopls/v0.21.1" → "v0.21.1".
    let install_version = version
        .rsplit_once('/')
        .map_or(version, |(_, after)| after)
        .to_string();
    let install_version = if !install_version.starts_with('v') && install_version != "latest" {
        format!("v{install_version}")
    } else {
        install_version
    };

    std::fs::create_dir_all(&bin_dir).ctx(|| "creating bin directory".to_string())?;

    let install_arg = format!("{go_path}@{install_version}");
    // Deviation: Go wires cmd.Stdout/Stderr to os.Stderr; tokio's inherit
    // does the same without buffering.
    let status = tokio::process::Command::new("go")
        .arg("install")
        .arg(&install_arg)
        .env("GOBIN", &bin_dir)
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .await
        .ctx(|| format!("go install {install_arg}"))?;
    if !status.success() {
        return Err(Error::msg(format!("go install {install_arg}: {status}")));
    }

    if !binary_path.exists() {
        return Err(Error::msg(format!(
            "binary {binary_name:?} not found after go install {install_arg}"
        )));
    }

    Ok(display_path(&binary_path))
}

/// Go `limits.spoolToTemp`: copies an asset stream to a temporary file so it
/// can be checksum-verified before extraction. The returned file is positioned
/// at the start; the caller must drop it (removes the file). The copy is
/// bounded by `max_archive_compressed` to defend against an attacker-
/// controlled release streaming an unbounded body.
///
/// Deviation: Go's version takes an `io.Reader`; the Rust download seam
/// yields a [`Stream`] of chunks, so the bound is checked per chunk.
pub(crate) async fn spool_to_temp(
    limits: &Limits,
    body: impl Stream<Item = std::io::Result<Bytes>> + Unpin,
) -> Result<tempfile::NamedTempFile> {
    let tmp = tempfile::Builder::new()
        .prefix("cagent-asset-")
        .tempfile()
        .ctx(|| "creating temp file".to_string())?;
    let mut writer = tmp
        .as_file()
        .try_clone()
        .ctx(|| "buffering asset".to_string())?;
    let mut body = body;
    let mut size: u64 = 0;
    while let Some(chunk) = body
        .try_next()
        .await
        .ctx(|| "buffering asset".to_string())?
    {
        size += chunk.len() as u64;
        if size > limits.max_archive_compressed {
            return Err(Error::ExtractTooLarge.context("buffering asset".to_string()));
        }
        writer
            .write_all(&chunk)
            .ctx(|| "buffering asset".to_string())?;
    }
    tmp.as_file()
        .seek(SeekFrom::Start(0))
        .ctx(|| "buffering asset".to_string())?;
    Ok(tmp)
}

/// Go `binary.Chmod(0o755)` through the open (sandboxed) file handle.
fn set_executable(binary: &mut cap_std::fs::File) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use cap_std::fs::PermissionsExt;
        binary.set_permissions(cap_std::fs::Permissions::from_mode(0o755))
    }
    #[cfg(not(unix))]
    {
        // Windows has no unix permission bits; publication still hard-links.
        let _ = binary;
        Ok(())
    }
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testenv;
    use crate::toolinstall::archive::tests::{build_tar_gz, build_zip};
    use crate::toolinstall::registry::tests::fn_registry;
    use crate::toolinstall::registry::{HttpResponse, Override};
    use futures::stream::{self, BoxStream};
    use futures::StreamExt as _;
    use std::collections::HashMap;

    /// Go `assertExecutable` (installer_test.go).
    fn assert_executable(path: &Path) {
        let info = std::fs::metadata(path).unwrap();
        assert!(
            super::super::platform::is_executable(&info),
            "binary should be executable"
        );
    }

    /// Go `assertPublishedBinary`.
    fn assert_published_binary(binary_name: &str, target: &Path) {
        let published = bin_dir().join(executable_name(binary_name));
        let info = std::fs::metadata(&published).unwrap();
        assert!(super::super::platform::is_executable(&info));
        #[cfg(unix)]
        {
            let link_target = std::fs::read_link(&published).unwrap();
            assert_eq!(target, link_target);
        }
    }

    /// Go `assertInstalledBinary`.
    fn assert_installed_binary(binary_path: &str, expected_content: &str, binary_name: &str) {
        let data = std::fs::read(binary_path).unwrap();
        assert_eq!(expected_content.as_bytes(), data.as_slice());
        assert_executable(Path::new(binary_path));
        assert_published_binary(binary_name, Path::new(binary_path));
    }

    /// Go `mockRegistry`: a Registry whose HTTP transport returns the given
    /// body for every request.
    fn mock_registry(body: Vec<u8>) -> Registry {
        fn_registry(move |_, _| HttpResponse::from_bytes(200, body.clone()))
    }

    /// A transport that must never be reached (already-installed paths).
    fn no_http_registry() -> Registry {
        fn_registry(|_, _| panic!("already-installed path must not download"))
    }

    #[test]
    fn resolve_for_platform_replacements() {
        // Go TestResolveForPlatform_Replacements.
        let pkg = Package {
            replacements: [("darwin", "macOS"), ("linux", "linux"), ("amd64", "x86_64")]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Default::default()
        };
        let pc = resolve_for_platform(&pkg, "v2.50.0");
        assert_eq!("2.50.0", pc.template_data.version);
        assert!(!pc.template_data.os.is_empty());
        assert!(!pc.template_data.arch.is_empty());
    }

    #[test]
    fn resolve_for_platform_version_prefix_preserves_v() {
        // Go TestResolveForPlatform_VersionPrefixPreservesV.
        let pc = resolve_for_platform(
            &Package {
                version_prefix: "v".into(),
                ..Default::default()
            },
            "v2.50.0",
        );
        assert_eq!("v2.50.0", pc.template_data.version);
    }

    #[test]
    fn resolve_for_platform_defaults() {
        // Go TestResolveForPlatform_Defaults.
        let pkg = Package {
            format: "tar.gz".into(),
            asset: "tool_{{.Version}}.tar.gz".into(),
            files: vec![PackageFile {
                name: "tool".into(),
                src: "tool".into(),
            }],
            ..Default::default()
        };
        let pc = resolve_for_platform(&pkg, "v1.0.0");
        assert_eq!("tar.gz", pc.format);
        assert_eq!("tool_{{.Version}}.tar.gz", pc.asset);
        assert_eq!(1, pc.files.len());
        assert_eq!("1.0.0", pc.template_data.version);
        assert_eq!("tar.gz", pc.template_data.format);
        assert!(!pc.template_data.os.is_empty());
        assert!(!pc.template_data.arch.is_empty());
    }

    #[test]
    fn resolve_for_platform_does_not_mutate_shared_replacements() {
        // Go TestResolveForPlatform_DoesNotMutateSharedReplacements:
        // resolveForPlatform must never mutate the package's shared
        // Replacements map when a matching platform override adds
        // replacements.
        let pkg = Package {
            format: "tar.gz".into(),
            asset: "tool_{{.OS}}_{{.Arch}}.tar.gz".into(),
            replacements: [("amd64".to_string(), "x86_64".to_string())]
                .into_iter()
                .collect::<HashMap<_, _>>(),
            overrides: vec![Override {
                goos: goos().to_string(),
                replacements: [("linux".to_string(), "unknown-linux-gnu".to_string())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let _ = resolve_for_platform(&pkg, "v1.0.0");
        assert_eq!(
            1,
            pkg.replacements.len(),
            "base Replacements map must remain unmodified"
        );
        assert_eq!(
            Some("x86_64"),
            pkg.replacements.get("amd64").map(String::as_str)
        );
        assert!(!pkg.replacements.contains_key("linux"));
    }

    #[test]
    fn ensure_symlink() {
        // Go TestEnsureSymlink.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary_path = tmp
            .path()
            .join("packages")
            .join("cli")
            .join("cli")
            .join("v1")
            .join(executable_name("gh"));
        std::fs::create_dir_all(binary_path.parent().unwrap()).unwrap();
        std::fs::write(&binary_path, "#!/bin/sh\necho test").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&binary_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        publish::publish_binary(&executable_name("gh"), &binary_path).unwrap();
        assert_published_binary("gh", &binary_path);

        // Idempotent.
        publish::publish_binary(&executable_name("gh"), &binary_path).unwrap();
    }

    #[tokio::test]
    async fn install_already_installed_github_release() {
        // Go TestInstall_AlreadyInstalled_GitHubRelease.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let pkg = Package {
            repo_owner: "cli".into(),
            repo_name: "cli".into(),
            files: vec![PackageFile {
                name: "gh".into(),
                src: String::new(),
            }],
            ..Default::default()
        };

        let pkg_dir = package_dir("cli", "cli", "v2.50.0");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        let binary_path = pkg_dir.join(executable_name("gh"));
        std::fs::write(&binary_path, "binary").unwrap();

        let result = no_http_registry().install(&pkg, "v2.50.0").await.unwrap();
        assert_eq!(display_path(&binary_path), result);
    }

    #[tokio::test]
    async fn install_already_installed_go_package() {
        // Go TestInstall_AlreadyInstalled_GoPackage.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let pkg = Package {
            kind: "go_install".into(),
            repo_owner: "golang".into(),
            repo_name: "tools".into(),
            go_install_path: "golang.org/x/tools/gopls".into(),
            files: vec![PackageFile {
                name: "gopls".into(),
                src: String::new(),
            }],
            ..Default::default()
        };

        std::fs::create_dir_all(bin_dir()).unwrap();
        let binary_path = bin_dir().join(executable_name("gopls"));
        std::fs::write(&binary_path, "binary").unwrap();

        let result = no_http_registry().install(&pkg, "v0.21.1").await.unwrap();
        assert_eq!(display_path(&binary_path), result);
    }

    #[tokio::test]
    async fn install_raw_format() {
        // Go TestInstall_RawFormat.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary_content = "#!/bin/sh\necho hello";

        let pkg = Package {
            repo_owner: "test".into(),
            repo_name: "raw-tool".into(),
            format: "raw".into(),
            asset: "raw-tool".into(),
            files: vec![PackageFile {
                name: "raw-tool".into(),
                src: String::new(),
            }],
            ..Default::default()
        };

        let registry = mock_registry(binary_content.as_bytes().to_vec());

        let result = registry.install(&pkg, "v1.0.0").await.unwrap();

        let data = std::fs::read(&result).unwrap();
        assert_eq!(binary_content.as_bytes(), data.as_slice());

        assert_executable(Path::new(&result));
        assert_published_binary("raw-tool", Path::new(&result));
    }

    #[tokio::test]
    async fn install_e2e_tar_gz() {
        // Go TestInstallE2E_TarGz: full download → extract → symlink flow.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary_content = "#!/bin/sh\necho hello from mytool";

        // Build a real tar.gz archive containing the binary at the expected
        // path. The asset template is "mytool_{{.Version}}_{{.OS}}_{{.Arch}}.tar.gz"
        // and the src template is "mytool_{{.Version}}_{{.OS}}_{{.Arch}}/mytool".
        let entry_name = format!("mytool_1.0.0_{}/{}/mytool", goos(), goarch());
        let archive = build_tar_gz(&entry_name, binary_content.as_bytes());

        let pkg = Package {
            repo_owner: "acme".into(),
            repo_name: "mytool".into(),
            format: "tar.gz".into(),
            asset: "mytool_{{.Version}}_{{.OS}}_{{.Arch}}.tar.gz".into(),
            files: vec![PackageFile {
                name: "mytool".into(),
                src: "mytool_{{.Version}}_{{.OS}}_{{.Arch}}/mytool".into(),
            }],
            ..Default::default()
        };

        let result = mock_registry(archive)
            .install(&pkg, "v1.0.0")
            .await
            .unwrap();
        assert_installed_binary(&result, binary_content, "mytool");
    }

    #[tokio::test]
    async fn install_e2e_zip() {
        // Go TestInstallE2E_Zip.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary_content = "#!/bin/sh\necho hello from ziptool";

        let entry_name = "ziptool_1.0.0/ziptool";
        let archive = build_zip(entry_name, binary_content.as_bytes());

        let pkg = Package {
            repo_owner: "acme".into(),
            repo_name: "ziptool".into(),
            format: "zip".into(),
            asset: "ziptool_{{.Version}}.zip".into(),
            files: vec![PackageFile {
                name: "ziptool".into(),
                src: "ziptool_{{.Version}}/ziptool".into(),
            }],
            ..Default::default()
        };

        let result = mock_registry(archive)
            .install(&pkg, "v1.0.0")
            .await
            .unwrap();
        assert_installed_binary(&result, binary_content, "ziptool");
    }

    #[tokio::test]
    async fn install_e2e_raw() {
        // Go TestInstallE2E_Raw.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary_content = "#!/bin/sh\necho hello from rawtool";

        let pkg = Package {
            repo_owner: "acme".into(),
            repo_name: "rawtool".into(),
            format: "raw".into(),
            asset: "rawtool".into(),
            files: vec![PackageFile {
                name: "rawtool".into(),
                src: String::new(),
            }],
            ..Default::default()
        };

        let result = mock_registry(binary_content.as_bytes().to_vec())
            .install(&pkg, "v1.0.0")
            .await
            .unwrap();
        assert_installed_binary(&result, binary_content, "rawtool");
    }

    #[tokio::test]
    async fn install_e2e_tar_gz_no_files_list() {
        // Go TestInstallE2E_TarGz_NoFilesList: when Files is empty,
        // extractTarGz extracts all entries by basename.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary_content = "#!/bin/sh\necho hello from notool";
        let archive = build_tar_gz("anytool", binary_content.as_bytes());

        let pkg = Package {
            repo_owner: "acme".into(),
            repo_name: "anytool".into(),
            format: "tar.gz".into(),
            asset: "anytool.tar.gz".into(),
            // No Files — the repo name is used as binary name.
            ..Default::default()
        };

        let result = mock_registry(archive)
            .install(&pkg, "v1.0.0")
            .await
            .unwrap();
        assert_installed_binary(&result, binary_content, "anytool");
    }

    #[tokio::test]
    async fn install_e2e_download_failure() {
        // Go TestInstallE2E_DownloadFailure.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let pkg = Package {
            repo_owner: "acme".into(),
            repo_name: "badtool".into(),
            format: "tar.gz".into(),
            asset: "badtool.tar.gz".into(),
            files: vec![PackageFile {
                name: "badtool".into(),
                src: String::new(),
            }],
            ..Default::default()
        };

        let registry = fn_registry(|_, _| HttpResponse::from_bytes(404, "not found"));
        let err = registry.install(&pkg, "v1.0.0").await.unwrap_err();
        assert!(err.to_string().contains("HTTP 404"), "{err}");
    }

    #[tokio::test]
    async fn install_e2e_idempotent_reinstall() {
        // Go TestInstallE2E_IdempotentReinstall: calling Install twice
        // returns the same path without error.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary_content = "#!/bin/sh\necho idempotent";
        let archive = build_tar_gz("idem", binary_content.as_bytes());

        let pkg = Package {
            repo_owner: "acme".into(),
            repo_name: "idem".into(),
            format: "tar.gz".into(),
            asset: "idem.tar.gz".into(),
            ..Default::default()
        };

        let registry = mock_registry(archive);

        let result1 = registry.install(&pkg, "v1.0.0").await.unwrap();

        // Second install should hit the "already installed" path.
        let result2 = registry.install(&pkg, "v1.0.0").await.unwrap();
        assert_eq!(result1, result2);
    }

    #[tokio::test]
    async fn install_cleaned_binary_name() {
        // Go TestInstall_CleanedBinaryName: publication still accepts the
        // configured name through a path-based API.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        std::fs::create_dir_all(bin_dir().join("sub")).unwrap();
        let pkg = Package {
            repo_owner: "test".into(),
            repo_name: "raw-tool".into(),
            format: "raw".into(),
            asset: "tool".into(),
            files: vec![PackageFile {
                name: "sub/../tool".into(),
                src: String::new(),
            }],
            ..Default::default()
        };
        let binary = mock_registry(b"binary".to_vec())
            .install(&pkg, "v1")
            .await
            .unwrap();
        assert_installed_binary(&binary, "binary", "tool");
    }

    #[tokio::test]
    async fn install_no_asset_error() {
        // Go installGitHubRelease no-asset branch.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let pkg = Package {
            repo_owner: "acme".into(),
            repo_name: "noasset".into(),
            no_asset: true,
            ..Default::default()
        };
        let err = no_http_registry()
            .install(&pkg, "v1.0.0")
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("acme/noasset has no downloadable asset for version v1.0.0"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn install_empty_asset_error() {
        // Go installGitHubRelease empty-rendered-asset branch.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let pkg = Package {
            repo_owner: "acme".into(),
            repo_name: "noasset2".into(),
            asset: String::new(), // renders to ""
            ..Default::default()
        };
        let err = no_http_registry()
            .install(&pkg, "v1.0.0")
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("acme/noasset2 has no asset configured for version v1.0.0"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn spool_to_temp_bounds_and_content() {
        // Go limits.spoolToTemp: bounded copy + positioned at start.
        let body: BoxStream<std::io::Result<Bytes>> = stream::iter(vec![
            Ok(Bytes::from_static(b"hello ")),
            Ok(Bytes::from_static(b"world")),
        ])
        .boxed();
        let tmp = spool_to_temp(&Limits::default_limits(), body)
            .await
            .unwrap();
        let mut s = String::new();
        let mut f = tmp.as_file().try_clone().unwrap();
        std::io::Read::read_to_string(&mut f, &mut s).unwrap();
        assert_eq!("hello world", s);

        let limits = Limits {
            max_archive_compressed: 4,
            ..Limits::default_limits()
        };
        let body: BoxStream<std::io::Result<Bytes>> =
            stream::iter(vec![Ok(Bytes::from_static(b"too big"))]).boxed();
        let err = spool_to_temp(&limits, body).await.unwrap_err();
        assert!(
            err.is(super::super::error::Sentinel::ExtractTooLarge),
            "{err}"
        );
    }

    /// Go `urlRegistry`: serves bodies keyed by the trailing path segment of
    /// the request URL (404 otherwise), so an asset and its checksum file
    /// are served distinctly.
    fn url_registry(responses: &[(&str, &[u8])]) -> Registry {
        let responses: Vec<(String, Vec<u8>)> = responses
            .iter()
            .map(|(n, b)| (format!("/{n}"), b.to_vec()))
            .collect();
        fn_registry(move |url, _| {
            let path = url.split('?').next().unwrap_or(url);
            responses
                .iter()
                .find(|(suffix, _)| path.ends_with(suffix.as_str()))
                .map_or_else(
                    || HttpResponse::from_bytes(404, "not found"),
                    |(_, body)| HttpResponse::from_bytes(200, body.clone()),
                )
        })
    }

    fn sha256_hex(b: &[u8]) -> String {
        use sha2::Digest as _;
        hex::encode(sha2::Sha256::digest(b))
    }

    fn rawtool_package(checksum: Checksum) -> Package {
        Package {
            repo_owner: "acme".into(),
            repo_name: "rawtool".into(),
            format: "raw".into(),
            asset: "rawtool".into(),
            files: vec![PackageFile {
                name: "rawtool".into(),
                src: String::new(),
            }],
            checksum: Some(checksum),
            ..Default::default()
        }
    }

    fn github_release_checksum() -> Checksum {
        Checksum {
            kind: "github_release".into(),
            asset: "checksums.txt".into(),
            algorithm: "sha256".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn install_e2e_checksum_verified() {
        // Go TestInstallE2E_ChecksumVerified.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary = b"#!/bin/sh\necho verified";
        let manifest = format!("{}  rawtool\n", sha256_hex(binary));
        let registry = url_registry(&[("rawtool", binary), ("checksums.txt", manifest.as_bytes())]);

        let result = registry
            .install(&rawtool_package(github_release_checksum()), "v1.0.0")
            .await
            .unwrap();
        assert_installed_binary(&result, "#!/bin/sh\necho verified", "rawtool");
    }

    #[tokio::test]
    async fn install_e2e_checksum_mismatch() {
        // Go TestInstallE2E_ChecksumMismatch.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary = b"#!/bin/sh\necho tampered";
        // Manifest advertises a digest for different content.
        let manifest = format!("{}  rawtool\n", sha256_hex(b"original"));
        let registry = url_registry(&[("rawtool", binary), ("checksums.txt", manifest.as_bytes())]);

        let err = registry
            .install(&rawtool_package(github_release_checksum()), "v1.0.0")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"), "{err}");
        assert!(
            !bin_dir().join(executable_name("rawtool")).exists(),
            "binary must not be installed on checksum failure"
        );
    }

    #[tokio::test]
    async fn install_e2e_checksum_disabled() {
        // Go TestInstallE2E_ChecksumDisabled: no checksum file is required.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary = b"#!/bin/sh\necho nocheck";
        let checksum = Checksum {
            kind: "github_release".into(),
            asset: "checksums.txt".into(),
            enabled: Some(false),
            ..Default::default()
        };
        let result = url_registry(&[("rawtool", binary)])
            .install(&rawtool_package(checksum), "v1.0.0")
            .await
            .unwrap();
        assert_installed_binary(&result, "#!/bin/sh\necho nocheck", "rawtool");
    }

    #[tokio::test]
    async fn install_e2e_checksum_file_missing_fails_closed() {
        // Go TestInstallE2E_ChecksumFileMissing_FailsClosed.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let err = url_registry(&[("rawtool", b"#!/bin/sh\necho x")])
            .install(&rawtool_package(github_release_checksum()), "v1.0.0")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("downloading checksum file"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn install_e2e_unsupported_checksum_type_skips() {
        // Go TestInstallE2E_UnsupportedChecksumType_Skips.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let checksum = Checksum {
            kind: "http".into(),
            url: "https://example.com/sum".into(),
            algorithm: "sha256".into(),
            ..Default::default()
        };
        let result = url_registry(&[("rawtool", b"#!/bin/sh\necho skip")])
            .install(&rawtool_package(checksum), "v1.0.0")
            .await
            .unwrap();
        assert_installed_binary(&result, "#!/bin/sh\necho skip", "rawtool");
    }

    #[tokio::test]
    async fn install_e2e_version_override_selects_asset() {
        // Go TestInstallE2E_VersionOverride_SelectsAsset.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let binary = b"#!/bin/sh\necho overridden";
        let manifest = format!("{}  tool\n", sha256_hex(binary));
        let pkg = crate::toolinstall::versionoverride::tests::parse_package(
            r#"
type: github_release
repo_owner: acme
repo_name: tool
version_constraint: "false"
version_overrides:
  - version_constraint: "true"
    asset: tool
    format: raw
    files:
      - name: tool
    checksum:
      type: github_release
      asset: checksums.txt
      algorithm: sha256
"#,
        );
        let result = url_registry(&[("tool", binary), ("checksums.txt", manifest.as_bytes())])
            .install(&pkg, "v1.0.0")
            .await
            .unwrap();
        assert_installed_binary(&result, "#!/bin/sh\necho overridden", "tool");
    }

    #[tokio::test]
    async fn install_e2e_version_override_no_asset_fails() {
        // Go TestInstallE2E_VersionOverride_NoAssetFails.
        let mut env = testenv::lock();
        let tmp = tempfile::tempdir().unwrap();
        env.set("DOCKER_AGENT_TOOLS_DIR", tmp.path());

        let pkg = crate::toolinstall::versionoverride::tests::parse_package(
            r#"
type: github_release
repo_owner: acme
repo_name: tool
version_constraint: "false"
version_overrides:
  - version_constraint: "true"
    no_asset: true
"#,
        );
        let err = url_registry(&[]).install(&pkg, "v1.0.0").await.unwrap_err();
        assert!(err.to_string().contains("no downloadable asset"), "{err}");
    }
}
