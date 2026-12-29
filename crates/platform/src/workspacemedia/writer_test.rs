//! Port of docker-agent `pkg/workspacemedia/writer_test.go`.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::writer::{claim_and_publish, write_from, Root};
use super::*;

const PNG_DATA: &[u8] = b"fake-png-bytes";

fn temp_dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn root_str(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn read_workspace_file(root: &Path, rel: &str) -> Vec<u8> {
    fs::read(root.join(rel)).unwrap()
}

fn entries(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn test_write_plain_name() {
    let root = temp_dir();
    let res = write(root_str(root.path()), "sunshine.png", PNG_DATA, "image/png").unwrap();
    assert_eq!("sunshine.png", res.rel_path);
    assert!(!res.extension_corrected);
    assert_eq!(PNG_DATA, read_workspace_file(root.path(), &res.rel_path));
}

#[test]
fn test_write_sanitizes_filename() {
    let root = temp_dir();
    let res = write(
        root_str(root.path()),
        r#"my <cool>: "image?".png"#,
        PNG_DATA,
        "image/png",
    )
    .unwrap();
    assert_eq!("my -cool-- -image--.png", res.rel_path);
    assert_eq!(PNG_DATA, read_workspace_file(root.path(), &res.rel_path));
}

#[test]
fn test_write_trims_windows_unsafe_trailing_chars() {
    let root = temp_dir();
    // Windows silently strips trailing dots/spaces; the writer trims them up
    // front so the returned path is exactly what exists on disk.
    let res = write(root_str(root.path()), "photo...png", PNG_DATA, "image/png").unwrap();
    assert_eq!("photo.png", res.rel_path);
}

#[test]
fn test_write_corrects_conflicting_extension() {
    let root = temp_dir();
    let res = write(root_str(root.path()), "sunshine.jpg", PNG_DATA, "image/png").unwrap();
    assert_eq!("sunshine.png", res.rel_path);
    assert!(res.extension_corrected);
    assert_eq!(".jpg", res.requested_extension);
    assert_eq!(PNG_DATA, read_workspace_file(root.path(), &res.rel_path));
}

#[test]
fn test_write_keeps_matching_extension_variant() {
    let root = temp_dir();
    for name in ["a.jpeg", "b.JPG"] {
        let res = write(root_str(root.path()), name, b"jpeg", "image/jpeg").unwrap();
        assert_eq!(name, res.rel_path);
        assert!(!res.extension_corrected);
    }
}

#[test]
fn test_write_normalizes_mime_parameters() {
    let root = temp_dir();
    let res = write(
        root_str(root.path()),
        "pic",
        PNG_DATA,
        "image/png; some=param",
    )
    .unwrap();
    assert_eq!("pic.png", res.rel_path);
}

#[test]
fn test_write_extensionless_name() {
    let root = temp_dir();
    let res = write(root_str(root.path()), "sunshine", PNG_DATA, "image/png").unwrap();
    assert_eq!("sunshine.png", res.rel_path);
    assert!(!res.extension_corrected);
}

#[test]
fn test_write_unknown_mime() {
    let root = temp_dir();
    let res = write(root_str(root.path()), "blob", b"data", "").unwrap();
    assert_eq!("blob.bin", res.rel_path);
    assert!(!res.extension_corrected);

    // An unknown MIME type cannot contradict a requested extension: keep it.
    let res = write(
        root_str(root.path()),
        "notes.dat",
        b"data",
        "application/x-mystery",
    )
    .unwrap();
    assert_eq!("notes.dat", res.rel_path);
    assert!(!res.extension_corrected);
}

#[test]
fn test_write_generic_fallback_name() {
    let root = temp_dir();
    for (i, want) in ["generated.png", "generated-1.png", "generated-2.png"]
        .iter()
        .enumerate()
    {
        let res = write(root_str(root.path()), "generated", PNG_DATA, "image/png")
            .unwrap_or_else(|e| panic!("write {i}: {e}"));
        assert_eq!(*want, res.rel_path);
    }
}

#[test]
fn test_write_nested_subdirs_created() {
    let root = temp_dir();
    let res = write(
        root_str(root.path()),
        "images/out/pic.png",
        PNG_DATA,
        "image/png",
    )
    .unwrap();
    assert_eq!("images/out/pic.png", res.rel_path);
    assert_eq!(PNG_DATA, read_workspace_file(root.path(), &res.rel_path));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(root.path().join("images/out"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(0, dir_mode & !0o755, "dir mode {dir_mode:o} exceeds 0755");
        let file_mode = fs::metadata(root.path().join("images/out/pic.png"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            0,
            file_mode & !0o644,
            "file mode {file_mode:o} exceeds 0644"
        );
    }
}

#[test]
fn test_write_current_dir_segments_ignored() {
    let root = temp_dir();
    let res = write(
        root_str(root.path()),
        "./images/./pic.png",
        PNG_DATA,
        "image/png",
    )
    .unwrap();
    assert_eq!("images/pic.png", res.rel_path);
}

#[test]
fn test_write_rejects_escaping_and_invalid_paths() {
    let root = temp_dir();
    for requested in [
        "/etc/passwd",
        r"\evil.png",
        r"C:\evil.png",
        "c:/evil.png",
        "..",
        "../pic.png",
        r"..\pic.png",
        "a/../pic.png",
        "a/../../pic.png",
        "",
        ".",
        "...",
        "   ",
        "a/.../b.png",
        "CON",
        "con.png",
        "images/NUL/pic.png",
        "lpt1.txt",
    ] {
        let err = write(root_str(root.path()), requested, PNG_DATA, "image/png").unwrap_err();
        assert!(err.is_path_escape(), "{requested:?}: {err}");
    }
    assert!(
        entries(root.path()).is_empty(),
        "rejected paths must not leave files behind"
    );
}

#[cfg(unix)]
#[test]
fn test_write_rejects_symlinked_dir_escape() {
    let root = temp_dir();
    let outside = temp_dir();
    std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();

    for requested in ["link/pic.png", "link/sub/pic.png"] {
        let err = write(root_str(root.path()), requested, PNG_DATA, "image/png").unwrap_err();
        assert!(err.is_path_escape(), "requested {requested:?}: {err}");
    }
    assert!(
        entries(outside.path()).is_empty(),
        "nothing may be written through the symlink"
    );
}

#[cfg(unix)]
#[test]
fn test_write_never_writes_through_symlink_at_leaf() {
    let root = temp_dir();
    let outside = temp_dir();
    let target = outside.path().join("target.png");
    std::os::unix::fs::symlink(&target, root.path().join("pic.png")).unwrap();

    // An existing symlink is "name taken": the write lands on the
    // dash-suffixed sibling and the symlink target is never created.
    let res = write(root_str(root.path()), "pic.png", PNG_DATA, "image/png").unwrap();
    assert_eq!("pic-1.png", res.rel_path);
    assert!(!target.exists());
}

#[test]
fn test_write_collision_gets_dash_suffix() {
    let root = temp_dir();
    let existing = b"do-not-touch";
    fs::write(root.path().join("sunshine.png"), existing).unwrap();

    let res = write(root_str(root.path()), "sunshine.png", PNG_DATA, "image/png").unwrap();
    assert_eq!("sunshine-1.png", res.rel_path);
    assert_eq!(
        existing,
        &read_workspace_file(root.path(), "sunshine.png")[..]
    );
    assert_eq!(PNG_DATA, read_workspace_file(root.path(), "sunshine-1.png"));
}

struct DestinationCreatingReader {
    target: PathBuf,
    created: Vec<u8>,
    data: Vec<u8>,
    done: bool,
}

impl Read for DestinationCreatingReader {
    fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        fs::write(&self.target, &self.created)?;
        self.done = true;
        let n = self.data.len().min(p.len());
        p[..n].copy_from_slice(&self.data[..n]);
        Ok(n)
    }
}

#[test]
fn test_write_destination_created_during_copy_is_preserved() {
    let root = temp_dir();
    let created = b"created-during-copy".to_vec();
    let generated = b"generated-content".to_vec();
    let r = DestinationCreatingReader {
        target: root.path().join("pic.png"),
        created: created.clone(),
        data: generated.clone(),
        done: false,
    };

    let res = write_from(root_str(root.path()), "pic.png", r, "image/png").unwrap();
    assert_eq!("pic-1.png", res.rel_path);
    assert_eq!(created, read_workspace_file(root.path(), "pic.png"));
    assert_eq!(generated, read_workspace_file(root.path(), "pic-1.png"));
    assert_eq!(
        2,
        entries(root.path()).len(),
        "publication must not leak its sibling temp file"
    );
}

#[test]
fn test_write_collision_after_extension_correction() {
    let root = temp_dir();
    fs::write(root.path().join("sunshine.png"), b"existing").unwrap();

    let res = write(root_str(root.path()), "sunshine.jpg", PNG_DATA, "image/png").unwrap();
    assert_eq!("sunshine-1.png", res.rel_path);
    assert!(res.extension_corrected);
}

#[test]
fn test_claim_and_publish_attempt_limit() {
    const ATTEMPTS: usize = 3;
    for taken in [ATTEMPTS - 1, ATTEMPTS] {
        let dir = temp_dir();
        let root = Root::open(dir.path()).unwrap();
        for n in 0..taken {
            let name = if n > 0 {
                format!("pic-{n}.png")
            } else {
                "pic.png".to_string()
            };
            fs::write(dir.path().join(name), b"existing").unwrap();
        }

        let result = claim_and_publish(&root, "", "pic", ".png", PNG_DATA, ATTEMPTS);
        let name = match result {
            Err(err) => {
                assert_eq!(taken, ATTEMPTS, "{taken} names taken: {err}");
                assert!(err.is_name_exhausted());
                assert!(err.to_string().contains("after 3 attempts"), "{err}");
                String::new()
            }
            Ok(name) => {
                assert_ne!(taken, ATTEMPTS, "{taken} names taken");
                assert_eq!("pic-2.png", name);
                assert_eq!(PNG_DATA, read_workspace_file(dir.path(), &name));
                name
            }
        };

        let names = entries(dir.path());
        assert_eq!(
            ATTEMPTS,
            names.len(),
            "publication must not leak its sibling temp file"
        );
        for entry in names {
            if entry != name {
                assert_eq!(b"existing", &read_workspace_file(dir.path(), &entry)[..]);
            }
        }
    }
}

#[test]
fn test_write_concurrent_same_name_writers() {
    let root = Arc::new(temp_dir());
    const WRITERS: usize = 16;

    let handles: Vec<_> = (0..WRITERS)
        .map(|i| {
            let root = Arc::clone(&root);
            std::thread::spawn(move || {
                write(
                    root_str(root.path()),
                    "pic.png",
                    format!("content-{i}").as_bytes(),
                    "image/png",
                )
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    let mut seen = std::collections::HashSet::new();
    for (i, res) in results.into_iter().enumerate() {
        let res = res.unwrap_or_else(|e| panic!("writer {i}: {e}"));
        assert!(
            seen.insert(res.rel_path.clone()),
            "writer {i} got duplicate path {:?}",
            res.rel_path
        );
        assert_eq!(
            format!("content-{i}").as_bytes(),
            &read_workspace_file(root.path(), &res.rel_path)[..]
        );
    }
    assert!(seen.contains("pic.png"));
    for i in 1..WRITERS {
        assert!(seen.contains(&format!("pic-{i}.png")));
    }
}

struct FailingReader;

impl Read for FailingReader {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("stream torn"))
    }
}

#[test]
fn test_write_failed_write_removes_temp_and_keeps_existing() {
    let root = temp_dir();
    let existing = b"keep-me";
    fs::write(root.path().join("pic.png"), existing).unwrap();

    let err = write_from(root_str(root.path()), "pic.png", FailingReader, "image/png").unwrap_err();
    assert!(err.to_string().contains("stream torn"), "{err}");

    // No final name exists until the complete temp is ready to publish.
    assert_eq!(existing, &read_workspace_file(root.path(), "pic.png")[..]);
    assert_eq!(vec!["pic.png".to_string()], entries(root.path()));

    let empty_root = temp_dir();
    let err = write_from(
        root_str(empty_root.path()),
        "pic.png",
        FailingReader,
        "image/png",
    )
    .unwrap_err();
    assert!(err.to_string().contains("stream torn"), "{err}");
    assert!(!empty_root.path().join("pic.png").exists());
    assert!(
        entries(empty_root.path()).is_empty(),
        "failed writes must not leave a final or temp file"
    );
}

#[test]
fn test_write_missing_workspace_root_fails() {
    let dir = temp_dir();
    let err = write(
        root_str(&dir.path().join("gone")),
        "pic.png",
        PNG_DATA,
        "image/png",
    )
    .unwrap_err();
    assert!(!err.is_path_escape());
}

#[test]
fn test_write_parent_dir_is_file_fails() {
    let root = temp_dir();
    fs::write(root.path().join("images"), b"file").unwrap();

    let err = write(
        root_str(root.path()),
        "images/pic.png",
        PNG_DATA,
        "image/png",
    )
    .unwrap_err();
    assert!(!err.is_path_escape());
}
