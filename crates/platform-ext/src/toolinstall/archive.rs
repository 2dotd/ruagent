//! Port of `pkg/toolinstall/archive.go`: extraction bounds (zip-bomb /
//! tar-bomb defenses), aqua asset template rendering, tar.gz/zip extraction
//! into a sandboxed root (Go `*os.Root` → cap-std `Dir`), and Zip Slip /
//! Tar Slip path defenses.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use cap_std::fs::{Dir, OpenOptions};

use super::error::{Error, Result, ResultExt};
use super::gotemplate::Data;
use super::platform::executable_name;
use super::registry::PackageFile;

/// Conservative bounds that defend against zip-bomb / tar-bomb attacks
/// (Go `limits`). Carried in a value so each caller — and each test —
/// owns an independent copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_archive_compressed: u64,
    pub max_archive_uncompressed: u64,
    pub max_file_uncompressed: u64,
    pub max_archive_entries: usize,
}

impl Limits {
    /// Go `defaultLimits`: production extraction bounds. Deliberately
    /// generous for legitimate CLI releases (single-digit MB compressed).
    pub fn default_limits() -> Self {
        Self {
            max_archive_compressed: 1 << 30,   // 1 GiB
            max_archive_uncompressed: 2 << 30, // 2 GiB
            max_file_uncompressed: 500 << 20,  // 500 MiB
            max_archive_entries: 100_000,
        }
    }

    /// Go `limits.extractRelease`: dispatch on format. For tar.gz the
    /// stream is piped through gzip → tar; for zip the body is spooled to
    /// a temporary file (zip requires random access). Raw/single-binary
    /// formats are handled by the caller before reaching here.
    pub fn extract_release(
        &self,
        body: impl Read,
        root: &Dir,
        format: &str,
        files: &[PackageFile],
        data: &TemplateData,
    ) -> Result<()> {
        match format {
            "tar.gz" | "tgz" => self.extract_tar_gz(body, root, files, data),
            "zip" => self.extract_zip_from_stream(body, root, files, data),
            other => Err(Error::msg(format!("unsupported archive format: {other}"))),
        }
    }

    /// Go `limits.writeRawBinary`: writes a raw (non-archived) binary
    /// stream beneath root with executable permissions. Bounded by
    /// `max_file_uncompressed` so an attacker-controlled release asset
    /// cannot fill the disk.
    pub fn write_raw_binary(&self, r: impl Read, root: &Dir, name: &str) -> Result<()> {
        let dest_path = safe_path(name)?;
        let mut f = root
            .open_with(&dest_path, &create_write_truncate())
            .ctx(|| format!("creating raw binary {}", dest_path.display()))?;
        let n = std::io::copy(&mut r.take(self.max_file_uncompressed + 1), &mut f).ctx(|| {
            format!("writing raw binary {}", dest_path.display())
        })?;
        if n > self.max_file_uncompressed {
            return Err(Error::ExtractTooLarge
                .context(format!("writing raw binary {}", dest_path.display())));
        }
        Ok(())
    }

    /// Go `limits.extractTarGz`: reads in a streaming fashion (gzip → tar)
    /// without buffering the entire archive in memory.
    pub fn extract_tar_gz(
        &self,
        r: impl Read,
        root: &Dir,
        files: &[PackageFile],
        data: &TemplateData,
    ) -> Result<()> {
        let gz = flate2::read::GzDecoder::new(r);
        let mut archive = tar::Archive::new(gz);
        let file_map = build_file_map(files, data)?;

        let mut total_bytes: u64 = 0;
        let mut entries: usize = 0;
        let mut entries_iter =
            archive.entries().ctx(|| "extracting tar.gz".to_string())?;
        while let Some(entry) = entries_iter
            .next()
            .transpose()
            .ctx(|| "extracting tar.gz".to_string())?
        {
            entries += 1;
            if entries > self.max_archive_entries {
                return Err(Error::ExtractTooLarge);
            }

            let header = entry.header();
            if header.entry_type() != tar::EntryType::Regular {
                continue;
            }

            let entry_path = entry.path().ctx(|| "extracting tar.gz".to_string())?;
            let entry_name = entry_path.to_string_lossy();
            let Some(dest_name) = match_file(&entry_name, &file_map) else {
                continue;
            };

            // header.size is attacker-controlled: a header that already
            // advertises a too-large size lets us fail without spending CPU
            // on decompression. The take() below guards against lying headers.
            let header_size = header.size().ctx(|| "extracting tar.gz".to_string())?;
            if header_size > self.max_file_uncompressed {
                return Err(Error::ExtractTooLarge);
            }

            let dest_path = safe_path(&dest_name)?;
            ensure_parent_dir(root, &dest_path)?;
            let mut f = root.open_with(&dest_path, &create_write_truncate()).ctx(|| {
                format!("extracting tar.gz: creating {}", dest_path.display())
            })?;
            let n = std::io::copy(&mut entry.take(self.max_file_uncompressed + 1), &mut f)?;
            if n > self.max_file_uncompressed {
                return Err(Error::ExtractTooLarge);
            }
            total_bytes += n;
            if total_bytes > self.max_archive_uncompressed {
                return Err(Error::ExtractTooLarge);
            }
        }
        Ok(())
    }

    /// Go `limits.extractZip`: requires random access (Go `io.ReaderAt`);
    /// callers provide a spooled temp file or an in-memory cursor.
    pub fn extract_zip(
        &self,
        r: impl Read + Seek,
        root: &Dir,
        files: &[PackageFile],
        data: &TemplateData,
    ) -> Result<()> {
        let mut archive = zip::ZipArchive::new(r).ctx(|| "extracting zip".to_string())?;

        if archive.len() > self.max_archive_entries {
            return Err(Error::ExtractTooLarge);
        }

        let file_map = build_file_map(files, data)?;

        let mut total_bytes: u64 = 0;
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).ctx(|| "extracting zip".to_string())?;
            if f.is_dir() {
                continue;
            }
            let Some(dest_name) = match_file(f.name(), &file_map) else {
                continue;
            };

            // size() comes from the central directory and is
            // attacker-controlled, but lets us reject obvious bombs without
            // spending CPU on decompression first.
            if f.size() > self.max_file_uncompressed {
                return Err(Error::ExtractTooLarge);
            }

            let dest_path = safe_path(&dest_name)?;
            let n = self.extract_zip_file(root, &mut f, &dest_path)?;
            total_bytes += n;
            if total_bytes > self.max_archive_uncompressed {
                return Err(Error::ExtractTooLarge);
            }
        }
        Ok(())
    }

    /// Go `limits.extractZipFile`.
    fn extract_zip_file<R: Read + Seek>(
        &self,
        root: &Dir,
        f: &mut zip::read::ZipFile<'_, R>,
        dest_path: &Path,
    ) -> Result<u64> {
        ensure_parent_dir(root, dest_path)?;
        let mut out = root.open_with(dest_path, &create_write_truncate()).ctx(|| {
            format!("extracting zip: creating {}", dest_path.display())
        })?;
        let n = std::io::copy(&mut f.take(self.max_file_uncompressed + 1), &mut out)?;
        if n > self.max_file_uncompressed {
            return Err(Error::ExtractTooLarge);
        }
        Ok(n)
    }

    /// Go `limits.extractZipFromStream`: spools the stream to a temporary
    /// file (bounded by `max_archive_compressed`) then extracts, satisfying
    /// zip's random-access requirement without holding the archive in memory.
    pub fn extract_zip_from_stream(
        &self,
        r: impl Read,
        root: &Dir,
        files: &[PackageFile],
        data: &TemplateData,
    ) -> Result<()> {
        let tmp = tempfile::Builder::new()
            .prefix("cagent-zip-")
            .suffix(".zip")
            .tempfile()
            .ctx(|| "creating temp file for zip".to_string())?;
        {
            let mut tmp_file = tmp.as_file().try_clone()?;
            let mut limited = r.take(self.max_archive_compressed + 1);
            let mut buf = vec![0u8; 64 * 1024];
            let mut size: u64 = 0;
            loop {
                let n = limited.read(&mut buf).ctx(|| "spooling zip to temp file".to_string())?;
                if n == 0 {
                    break;
                }
                tmp_file
                    .write_all(&buf[..n])
                    .ctx(|| "spooling zip to temp file".to_string())?;
                size += n as u64;
                if size > self.max_archive_compressed {
                    return Err(Error::ExtractTooLarge);
                }
            }
        }
        tmp.as_file()
            .seek(SeekFrom::Start(0))
            .ctx(|| "seeking temp file".to_string())?;
        self.extract_zip(tmp.as_file().try_clone()?, root, files, data)
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::default_limits()
    }
}

/// Go `templateData`: variables available in aqua asset name templates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TemplateData {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub format: String,
}

impl Data for TemplateData {
    fn field(&self, name: &str) -> Option<String> {
        match name {
            "Version" => Some(self.version.clone()),
            "OS" => Some(self.os.clone()),
            "Arch" => Some(self.arch.clone()),
            "Format" => Some(self.format.clone()),
            _ => None,
        }
    }
}

/// Renders an aqua asset template (Go `renderTemplate`).
pub fn render_template(tmpl: &str, data: &TemplateData) -> Result<String> {
    let parsed = super::gotemplate::Template::parse(tmpl)
        .map_err(|e| Error::msg(format!("parsing template {tmpl:?}: {e}")))?;
    parsed
        .execute(data)
        .map_err(|e| Error::msg(format!("executing template {tmpl:?}: {e}")))
}

/// Go `buildFileMap`: maps rendered src paths to destination binary names.
pub(crate) fn build_file_map(files: &[PackageFile], data: &TemplateData) -> Result<HashMap<String, String>> {
    let mut m = HashMap::with_capacity(files.len());
    for f in files {
        let mut src = f.src.clone();
        if !src.is_empty() {
            src = render_template(&src, data).ctx(|| "rendering file src template".to_string())?;
        }
        let mut name = f.name.clone();
        if name.is_empty() {
            name = file_base(&src).to_string();
        }
        m.insert(src, executable_name(&name));
    }
    Ok(m)
}

/// Go `matchFile`: checks whether an archive entry matches any expected
/// file. An empty fileMap means extract everything.
pub(crate) fn match_file(entry_name: &str, file_map: &HashMap<String, String>) -> Option<String> {
    if file_map.is_empty() {
        return Some(executable_name(file_base(entry_name)));
    }
    for (src, dest) in file_map {
        if entry_name == src || file_base(entry_name) == file_base(src) {
            return Some(dest.clone());
        }
    }
    None
}

/// Go `safePath` (destDir-relative form): validates that `name` stays
/// inside the extraction root, returning the cleaned root-relative path.
/// Go's `filepath.Join(destDir, name)` + `Clean` + prefix check reduces to
/// a lexical clean of `name` that rejects `..`, absolute paths and ".".
pub(crate) fn safe_path(name: &str) -> Result<PathBuf> {
    let traversal = || Error::PathTraversal(format!("{name:?} resolves outside the package directory"));
    if name.is_empty() {
        return Err(traversal());
    }
    let cleaned = ruagent_support::paths::clean(name);
    if cleaned == Path::new(".")
        || cleaned
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Err(traversal());
    }
    Ok(cleaned)
}

/// Go `filepath.Base` for entry names: last separator-delimited segment,
/// trailing separators stripped, "." for empty.
pub(crate) fn file_base(p: &str) -> &str {
    #[cfg(windows)]
    let trimmed = p.trim_end_matches(['/', '\\']);
    #[cfg(not(windows))]
    let trimmed = p.trim_end_matches('/');
    let idx = if cfg!(windows) {
        trimmed.rfind(['/', '\\'])
    } else {
        trimmed.rfind('/')
    };
    match idx {
        Some(i) => {
            let rest = &trimmed[i + 1..];
            if rest.is_empty() {
                "."
            } else {
                rest
            }
        }
        None => {
            if trimmed.is_empty() {
                "."
            } else {
                trimmed
            }
        }
    }
}

/// `os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o755` in cap-std terms.
fn create_write_truncate() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.mode(0o755);
    }
    opts
}

/// Go `root.MkdirAll(filepath.Dir(destPath), 0o755)`.
fn ensure_parent_dir(root: &Dir, dest_path: &Path) -> Result<()> {
    if let Some(parent) = dest_path.parent() {
        if !parent.as_os_str().is_empty() && parent != Path::new(".") {
            root.create_dir_all(parent)
                .ctx(|| format!("creating directory {}", parent.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    fn data() -> TemplateData {
        TemplateData {
            version: "v1.2.3".into(),
            os: "linux".into(),
            arch: "amd64".into(),
            format: "tar.gz".into(),
        }
    }

    /// Go `openExtractionRoot`.
    fn open_extraction_root(dir: &Path) -> Dir {
        Dir::open_ambient_dir(dir, cap_std::ambient_authority()).unwrap()
    }

    /// Go `buildTarGz` (installer_test.go).
    pub(crate) fn build_tar_gz(entry_name: &str, content: &[u8]) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut tw = tar::Builder::new(&mut gz);
            let mut header = tar::Header::new_gnu();
            header.set_path(entry_name).unwrap();
            header.set_mode(0o755);
            header.set_size(content.len() as u64);
            header.set_cksum();
            tw.append(&header, content).unwrap();
            tw.into_inner().unwrap();
        }
        gz.finish().unwrap()
    }

    /// Go `buildZip` (installer_test.go).
    pub(crate) fn build_zip(entry_name: &str, content: &[u8]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            zw.start_file(entry_name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(content).unwrap();
            zw.finish().unwrap();
        }
        buf.into_inner()
    }

    /// Go `limitsWithFileCap`.
    fn limits_with_file_cap(n: u64) -> Limits {
        Limits {
            max_file_uncompressed: n,
            ..Limits::default_limits()
        }
    }

    fn tmp_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// Go `extractionSymlink` (unix; the Go tests skip Windows).
    #[cfg(unix)]
    fn extraction_symlink(target: &str, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    /// Go `extractTestBinary`.
    fn extract_test_binary(root: &Dir, format: &str, name: &str) -> Result<()> {
        const CONTENT: &str = "new binary";
        let files = [PackageFile {
            name: name.to_string(),
            src: "tool".into(),
        }];
        let td = TemplateData::default();
        match format {
            "tar.gz" | "zip" => {
                let body = if format == "tar.gz" {
                    build_tar_gz("tool", CONTENT.as_bytes())
                } else {
                    build_zip("tool", CONTENT.as_bytes())
                };
                Limits::default_limits().extract_release(Cursor::new(body), root, format, &files, &td)
            }
            _ => Limits::default_limits().write_raw_binary(CONTENT.as_bytes(), root, &executable_name(name)),
        }
    }

    /// Go `assertExecutable` (installer_test.go).
    fn assert_executable(path: &Path) {
        let info = std::fs::metadata(path).unwrap();
        assert!(
            super::super::platform::is_executable(&info),
            "binary should be executable"
        );
    }

    #[test]
    fn render_template_table() {
        // Go TestRenderTemplate.
        let cases = [
            (
                "basic template",
                "tool_{{.Version}}_{{.OS}}_{{.Arch}}.{{.Format}}",
                TemplateData { version: "1.0.0".into(), os: "linux".into(), arch: "amd64".into(), format: "tar.gz".into() },
                "tool_1.0.0_linux_amd64.tar.gz",
            ),
            (
                "with macOS replacement",
                "gh_{{.Version}}_{{.OS}}_{{.Arch}}.{{.Format}}",
                TemplateData { version: "2.50.0".into(), os: "macOS".into(), arch: "arm64".into(), format: "tar.gz".into() },
                "gh_2.50.0_macOS_arm64.tar.gz",
            ),
            (
                "trimV function",
                "tool_{{trimV .Version}}_{{.OS}}.{{.Format}}",
                TemplateData { version: "v1.2.3".into(), os: "linux".into(), arch: "amd64".into(), format: "tar.gz".into() },
                "tool_1.2.3_linux.tar.gz",
            ),
            (
                "no template markers",
                "static-name.tar.gz",
                TemplateData { version: "1.0.0".into(), os: "linux".into(), arch: "amd64".into(), format: "tar.gz".into() },
                "static-name.tar.gz",
            ),
        ];
        for (name, tmpl, td, expected) in cases {
            assert_eq!(expected, render_template(tmpl, &td).unwrap(), "{name}");
        }
    }

    #[test]
    fn render_template_invalid() {
        // Go TestRenderTemplate_Invalid + parse/exec error paths.
        assert!(render_template("{{.Invalid", &TemplateData::default()).is_err());
        let err = render_template("{{.Nope}}", &data()).unwrap_err();
        assert!(err.to_string().contains("executing template"), "{err}");
        let err = render_template("{{.Version", &data()).unwrap_err();
        assert!(err.to_string().contains("parsing template"), "{err}");
    }

    #[test]
    fn write_raw_binary_works() {
        // Go TestWriteRawBinary.
        let dir = tmp_dir();
        let dest_path = dir.path().join(executable_name("mytool"));
        let content = "#!/bin/sh\necho hello";
        Limits::default_limits()
            .write_raw_binary(content.as_bytes(), &open_extraction_root(dir.path()), &executable_name("mytool"))
            .unwrap();
        let got = std::fs::read(&dest_path).unwrap();
        assert_eq!(content.as_bytes(), got.as_slice());
        assert_executable(&dest_path);
    }

    #[test]
    fn write_raw_binary_error_on_bad_path() {
        // Go TestWriteRawBinary_ErrorOnBadPath: safePath succeeds (no
        // traversal) but the parent dir does not exist, so create fails.
        let dir = tmp_dir();
        let err = Limits::default_limits()
            .write_raw_binary(&b"data"[..], &open_extraction_root(dir.path()), "nonexistent/dir/binary")
            .unwrap_err();
        assert!(err.to_string().contains("creating raw binary"), "{err}");
    }

    #[test]
    fn extract_tar_gz_works() {
        // Go TestExtractTarGz.
        let body = build_tar_gz("tool_1.0.0_linux/bin/mytool", b"#!/bin/sh\necho hello");
        let dir = tmp_dir();
        let files = [PackageFile {
            name: "mytool".into(),
            src: "tool_{{.Version}}_{{.OS}}/bin/mytool".into(),
        }];
        let td = TemplateData {
            version: "1.0.0".into(),
            os: "linux".into(),
            ..Default::default()
        };
        Limits::default_limits()
            .extract_tar_gz(Cursor::new(body), &open_extraction_root(dir.path()), &files, &td)
            .unwrap();
        let extracted = std::fs::read(dir.path().join(executable_name("mytool"))).unwrap();
        assert_eq!(b"#!/bin/sh\necho hello".to_vec(), extracted);
    }

    #[test]
    fn extract_zip_works() {
        // Go TestExtractZip.
        let body = build_zip("tool_1.0.0/bin/mytool", b"#!/bin/sh\necho hello");
        let dir = tmp_dir();
        let files = [PackageFile {
            name: "mytool".into(),
            src: "tool_{{.Version}}/bin/mytool".into(),
        }];
        let td = TemplateData {
            version: "1.0.0".into(),
            os: "linux".into(),
            ..Default::default()
        };
        Limits::default_limits()
            .extract_zip(Cursor::new(body), &open_extraction_root(dir.path()), &files, &td)
            .unwrap();
        let extracted = std::fs::read(dir.path().join(executable_name("mytool"))).unwrap();
        assert_eq!(b"#!/bin/sh\necho hello".to_vec(), extracted);
    }

    #[test]
    fn extract_release_rejects_unknown_format() {
        // Go extractRelease default branch.
        let dir = tmp_dir();
        let err = Limits::default_limits()
            .extract_release(
                Cursor::new(b"x"),
                &open_extraction_root(dir.path()),
                "rar",
                &[],
                &TemplateData::default(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("unsupported archive format: rar"), "{err}");
    }

    #[test]
    fn build_file_map_works() {
        // Go TestBuildFileMap.
        let files = [PackageFile {
            name: "gh".into(),
            src: "gh_{{.Version}}_{{.OS}}/bin/gh".into(),
        }];
        let td = TemplateData {
            version: "2.50.0".into(),
            os: "macOS".into(),
            arch: "arm64".into(),
            ..Default::default()
        };
        let m = build_file_map(&files, &td).unwrap();
        assert_eq!(Some(&executable_name("gh")), m.get("gh_2.50.0_macOS/bin/gh"));
    }

    #[test]
    fn build_file_map_rejects_bad_template() {
        // Go buildFileMap "rendering file src template" error path.
        let files = [PackageFile {
            name: "gh".into(),
            src: "gh_{{.Nope}}".into(),
        }];
        let err = build_file_map(&files, &TemplateData::default()).unwrap_err();
        assert!(err.to_string().contains("rendering file src template"), "{err}");
    }

    #[test]
    fn build_file_map_empty_name_uses_base_of_src() {
        // Go buildFileMap: empty Name falls back to filepath.Base(src).
        let files = [PackageFile {
            name: String::new(),
            src: "dist/bin/tool".into(),
        }];
        let m = build_file_map(&files, &TemplateData::default()).unwrap();
        assert_eq!(Some(&executable_name("tool")), m.get("dist/bin/tool"));
    }

    #[test]
    fn match_file_table() {
        // Go TestMatchFile.
        let m: HashMap<String, String> =
            [("a/b/gh".to_string(), "gh".to_string())].into_iter().collect();
        let cases = [
            ("exact match", "a/b/gh", &m, Some("gh".to_string())),
            ("basename match", "other/path/gh", &m, Some("gh".to_string())),
            ("no match", "other", &m, None),
        ];
        for (name, entry, map, want) in cases {
            assert_eq!(want, match_file(entry, map), "{name}");
        }
        // empty map extracts all
        assert_eq!(
            Some(executable_name("binary")),
            match_file("some/binary", &HashMap::new())
        );
    }

    #[test]
    fn safe_path_table() {
        // Go TestSafePath.
        let cases = [
            ("simple name", "mytool", false),
            ("nested path", "bin/mytool", false),
            ("dot-dot traversal", "../../etc/passwd", true),
            ("hidden traversal", "foo/../../etc/passwd", true),
            ("dot prefix", "../mytool", true),
        ];
        for (name, input, want_err) in cases {
            let result = safe_path(input);
            if want_err {
                let err = result.unwrap_err();
                assert!(
                    err.is(super::super::error::Sentinel::PathTraversal),
                    "{name}: {err}"
                );
                continue;
            }
            let got = result.unwrap();
            assert_eq!(ruagent_support::paths::clean(input), got, "{name}");
        }
    }

    #[test]
    fn safe_path_rejects_empty_and_dot() {
        // Go safePath: Join(destDir, "") == destDir fails the prefix check;
        // "." likewise cleans to destDir itself.
        assert!(safe_path("").is_err());
        assert!(safe_path(".").is_err());
        assert!(safe_path("/etc/passwd").is_err());
    }

    #[test]
    fn extract_tar_gz_path_traversal() {
        // Go TestExtractTarGz_PathTraversal.
        let body = build_tar_gz("evil", b"malicious");
        let dir = tmp_dir();
        // Map entry to a traversal dest name.
        let files = [PackageFile {
            name: "../../etc/passwd".into(),
            src: "evil".into(),
        }];
        let err = Limits::default_limits()
            .extract_tar_gz(Cursor::new(body), &open_extraction_root(dir.path()), &files, &TemplateData::default())
            .unwrap_err();
        assert!(err.is(super::super::error::Sentinel::PathTraversal), "{err}");
    }

    #[test]
    fn extract_zip_path_traversal() {
        // Go TestExtractZip_PathTraversal.
        let body = build_zip("evil", b"malicious");
        let dir = tmp_dir();
        let files = [PackageFile {
            name: "../../etc/passwd".into(),
            src: "evil".into(),
        }];
        let err = Limits::default_limits()
            .extract_zip(Cursor::new(body), &open_extraction_root(dir.path()), &files, &TemplateData::default())
            .unwrap_err();
        assert!(err.is(super::super::error::Sentinel::PathTraversal), "{err}");
    }

    #[test]
    fn extract_tar_gz_too_large() {
        // Go TestExtractTarGz_TooLarge: header advertises a small size but
        // the body is larger; the take()-based check must catch it.
        let body = build_tar_gz("tool/bin/mytool", &vec![b'A'; 1024]);
        let dir = tmp_dir();
        let files = [PackageFile {
            name: "mytool".into(),
            src: "tool/bin/mytool".into(),
        }];
        let err = limits_with_file_cap(32)
            .extract_tar_gz(Cursor::new(body), &open_extraction_root(dir.path()), &files, &TemplateData::default())
            .unwrap_err();
        assert!(err.is(super::super::error::Sentinel::ExtractTooLarge), "{err}");
    }

    #[test]
    fn extract_zip_too_large() {
        // Go TestExtractZip_TooLarge.
        let body = build_zip("tool/bin/mytool", &vec![b'A'; 1024]);
        let dir = tmp_dir();
        let files = [PackageFile {
            name: "mytool".into(),
            src: "tool/bin/mytool".into(),
        }];
        let err = limits_with_file_cap(32)
            .extract_zip(Cursor::new(body), &open_extraction_root(dir.path()), &files, &TemplateData::default())
            .unwrap_err();
        assert!(err.is(super::super::error::Sentinel::ExtractTooLarge), "{err}");
    }

    #[test]
    fn write_raw_binary_too_large() {
        // Go TestWriteRawBinary_TooLarge.
        let dir = tmp_dir();
        let err = limits_with_file_cap(32)
            .write_raw_binary(&vec![b'A'; 1024][..], &open_extraction_root(dir.path()), "big")
            .unwrap_err();
        assert!(err.is(super::super::error::Sentinel::ExtractTooLarge), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn extraction_rejects_escaping_symlinks() {
        // Go TestExtractionRejectsEscapingSymlinks: a symlink at the write
        // target that escapes the root must fail without touching the victim.
        for format in ["tar.gz", "zip", "raw"] {
            for parent in [false, true] {
                for relative in [false, true] {
                    let label = format!("{format}/parent={parent}/relative={relative}");
                    let base = tmp_dir();
                    let dest = base.path().join("dest");
                    let outside = base.path().join("outside");
                    std::fs::create_dir_all(&dest).unwrap();
                    std::fs::create_dir_all(&outside).unwrap();
                    let victim = outside.join(executable_name("tool"));
                    std::fs::write(&victim, "untouched").unwrap();
                    let mut tool_name = "tool".to_string();
                    let mut target = victim.to_string_lossy().into_owned();
                    let link = dest.join(executable_name("tool"));
                    if parent {
                        tool_name = "sub/tool".into();
                        target = outside.to_string_lossy().into_owned();
                        // Link the parent dir itself: dest/sub -> outside.
                        let link = dest.join("sub");
                        extraction_symlink_rel(&target, &link, relative, parent);
                        let err = extract_test_binary(&open_extraction_root(&dest), format, &tool_name).unwrap_err();
                        let _ = err;
                        let got = std::fs::read_to_string(&victim).unwrap();
                        assert_eq!("untouched", got, "{label}");
                        continue;
                    }
                    extraction_symlink_rel(&target, &link, relative, parent);
                    let err = extract_test_binary(&open_extraction_root(&dest), format, &tool_name).unwrap_err();
                    let _ = err;
                    let got = std::fs::read_to_string(&victim).unwrap();
                    assert_eq!("untouched", got, "{label}");
                }
            }
        }
    }

    #[cfg(unix)]
    fn extraction_symlink_rel(target: &str, link: &Path, relative: bool, parent: bool) {
        // Go computes filepath.Rel(dir(link), target); the fixture layout
        // (base/dest, base/outside) makes it deterministic.
        let t = if relative {
            if parent {
                "../outside".to_string()
            } else {
                "../outside/tool".to_string()
            }
        } else {
            target.to_string()
        };
        std::os::unix::fs::symlink(&t, link).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn extraction_allows_contained_symlinks() {
        // Go TestExtractionAllowsContainedSymlinks.
        for format in ["tar.gz", "zip", "raw"] {
            let dest = tmp_dir();
            std::fs::create_dir(dest.path().join("real")).unwrap();
            extraction_symlink("real", &dest.path().join("sub"));
            extraction_symlink(
                &executable_name("target"),
                &dest.path().join("real").join(executable_name("tool")),
            );
            extract_test_binary(&open_extraction_root(dest.path()), format, "sub/tool").unwrap();
            let got =
                std::fs::read_to_string(dest.path().join("real").join(executable_name("target")))
                    .unwrap();
            assert_eq!("new binary", got, "{format}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn extraction_retains_root_after_replacement() {
        // Go TestExtractionRetainsRootAfterReplacement: renaming the root
        // out from under the open Dir and replacing it with a symlink must
        // not redirect writes. Go skips Windows (renaming an open dir).
        for format in ["tar.gz", "zip", "raw"] {
            let base = tmp_dir();
            let dest = base.path().join("dest");
            let moved = base.path().join("moved");
            let outside = base.path().join("outside");
            std::fs::create_dir(&dest).unwrap();
            std::fs::create_dir(&outside).unwrap();
            let root = open_extraction_root(&dest);
            std::fs::rename(&dest, &moved).unwrap();
            extraction_symlink(&outside.to_string_lossy(), &dest);

            extract_test_binary(&root, format, "tool").unwrap();
            let got = std::fs::read_to_string(moved.join(executable_name("tool"))).unwrap();
            assert_eq!("new binary", got, "{format}");
            let entries: Vec<_> = std::fs::read_dir(&outside).unwrap().collect();
            assert!(entries.is_empty(), "{format}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn extraction_does_not_create_outside_directories() {
        // Go TestExtractionDoesNotCreateOutsideDirectories.
        for format in ["tar.gz", "zip"] {
            let dest = tmp_dir();
            let outside = tmp_dir();
            extraction_symlink(&outside.path().to_string_lossy(), &dest.path().join("sub"));
            let err = extract_test_binary(&open_extraction_root(dest.path()), format, "sub/new/tool")
                .unwrap_err();
            let _ = err;
            let entries: Vec<_> = std::fs::read_dir(&outside).unwrap().collect();
            assert!(entries.is_empty(), "{format}");
        }
    }

    #[test]
    fn file_base_table() {
        // Go filepath.Base semantics used by matchFile/buildFileMap.
        let cases = [
            ("a/b/gh", "gh"),
            ("gh", "gh"),
            ("a/b/", "b"),
            ("", "."),
            ("./x/y", "y"),
        ];
        for (input, want) in cases {
            assert_eq!(want, file_base(input), "{input:?}");
        }
    }
}