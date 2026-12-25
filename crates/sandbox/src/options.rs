//! Port of `pkg/sandbox/options.go`: launch options, kit flags and the
//! deterministic sandbox name.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::loginkit::login_kit_spec_path;
use crate::paths::go_json_string;

/// Go `Options`: the sandbox launch source. Kits are resolved and validated
/// by sbx, including v3 composition, permissions, arguments and caching.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    pub cloud: bool,
    pub template: String,
    pub workload: String,
    pub kits: Vec<String>,
    pub kit_args: Vec<String>,
    pub ttl: Duration,
}

impl Options {
    pub(crate) fn agent(&self) -> &str {
        if self.workload.is_empty() {
            "docker-agent"
        } else {
            &self.workload
        }
    }

    pub(crate) fn kit_flags(&self) -> Vec<String> {
        let mut args = Vec::new();
        for r in &self.kits {
            args.push("--kit".into());
            args.push(csv_value(r));
        }
        for a in &self.kit_args {
            args.push("--kit-arg".into());
            args.push(a.clone());
        }
        args
    }

    /// Go `json.Encode` of the struct (field names are the Go ones, `nil`
    /// slices are `null`, TTL is nanoseconds) so names match docker-agent's.
    fn go_json(&self) -> String {
        format!(
            r#"{{"Cloud":{},"Template":{},"Workload":{},"Kits":{},"KitArgs":{},"TTL":{}}}"#,
            self.cloud,
            go_json_string(&self.template),
            go_json_string(&self.workload),
            go_json_strings(Some(&self.kits).filter(|k| !k.is_empty())),
            go_json_strings(Some(&self.kit_args).filter(|k| !k.is_empty())),
            self.ttl.as_nanos(),
        )
    }
}

fn go_json_strings(v: Option<&Vec<String>>) -> String {
    match v {
        None => "null".into(),
        Some(v) => format!(
            "[{}]",
            v.iter()
                .map(|s| go_json_string(s))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

/// Go `csvValue`: one CSV field, as `encoding/csv` writes it, because sbx
/// parses `--kit` as a string slice.
pub(crate) fn csv_value(value: &str) -> String {
    let needs_quotes = !value.is_empty()
        && (value == r"\."
            || value.contains([',', '"', '\r', '\n'])
            || value.chars().next().is_some_and(char::is_whitespace));
    if !needs_quotes {
        return value.to_string();
    }
    format!("\"{}\"", value.replace('"', "\"\""))
}

/// Go `launchName`: a name keyed by the workspace, mounts, options and the
/// content of local kits and the login kit descriptor, so any edit yields a
/// fresh sandbox instead of silently reusing an old one. `extras = None`
/// encodes like Go's nil slice.
pub(crate) fn launch_name(
    wd: &str,
    extras: Option<&[String]>,
    login_kit: &str,
    opts: &Options,
) -> Result<String> {
    let mounts = extras.map(|e| {
        let mut m = e.to_vec();
        m.sort();
        m
    });
    let mut h = Sha256::new();
    writeln!(
        h,
        "[{},{},{}]",
        go_json_string(wd),
        go_json_strings(mounts.as_ref()),
        opts.go_json()
    )?;
    if !login_kit.is_empty() {
        let spec = login_kit_spec_path(Path::new(login_kit))?;
        hash_kit_file(&mut h, &spec)?;
    }
    for r in std::iter::once(&opts.workload).chain(&opts.kits) {
        if r.is_empty() {
            continue;
        }
        let info = match fs::metadata(r) {
            Ok(info) => info,
            Err(e) if is_not_exist(&e) && !Path::new(r).is_absolute() && !r.starts_with('.') => {
                continue; // Registry or git reference; pin a digest for reproducibility.
            }
            Err(e) => return Err(Error::from(e).wrap(format!("reading sandbox kit {r:?}"))),
        };
        if !info.is_dir() {
            hash_kit_file(&mut h, Path::new(r))?;
            continue;
        }
        walk_kit(&mut h, Path::new(r))
            .map_err(|e| e.wrap(format!("hashing sandbox kit {r:?}")))?;
    }
    Ok(format!("docker-agent-{}", hex::encode(&h.finalize()[..12])))
}

fn is_not_exist(e: &io::Error) -> bool {
    // A registry ref like "docker/kit:v1" is an invalid Windows file name.
    e.kind() == io::ErrorKind::NotFound || (cfg!(windows) && e.raw_os_error() == Some(123))
}

/// Go `filepath.WalkDir` in lexical order, skipping `.git`.
fn walk_kit(h: &mut dyn Write, dir: &Path) -> Result<()> {
    let mut entries: Vec<(String, PathBuf, fs::FileType)> = fs::read_dir(dir)?
        .map(|e| {
            let e = e?;
            Ok((
                e.file_name().to_string_lossy().into_owned(),
                e.path(),
                e.file_type()?,
            ))
        })
        .collect::<io::Result<_>>()?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path, ft) in entries {
        if name == ".git" {
            continue;
        }
        if ft.is_dir() {
            walk_kit(h, &path)?;
        } else {
            hash_kit_file(h, &path)?;
        }
    }
    Ok(())
}

/// Go `hashKitFile`: frames path, mode and content digest as one JSON line
/// so file content cannot impersonate another file's framing.
pub(crate) fn hash_kit_file(h: &mut dyn Write, path: &Path) -> Result<()> {
    let info = fs::symlink_metadata(path)?;
    if info.file_type().is_symlink() {
        // Do not follow a kit's links into arbitrary host directories.
        return Err(Error::msg(format!(
            "sandbox kit contains symlink {:?}; use a published kit instead",
            path.display().to_string()
        )));
    }
    if !info.is_file() {
        return Err(non_regular(path));
    }
    // std opens with FILE_SHARE_DELETE on Windows, so an atomic publisher can
    // replace this path while the old revision is still being hashed.
    let mut f = fs::File::open(path)?;
    let info = f.metadata()?;
    if !info.is_file() {
        return Err(non_regular(path));
    }
    let mut content = Sha256::new();
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    // Close before writing to `h` so a publisher replacing the path is
    // never blocked by our handle.
    drop(f);
    content.update(&buf);
    writeln!(
        h,
        r#"{{"Path":{},"Mode":{},"Digest":"{}"}}"#,
        go_json_string(&path.to_string_lossy()),
        go_file_mode(&info),
        base64::engine::general_purpose::STANDARD.encode(content.finalize()),
    )?;
    Ok(())
}

fn non_regular(path: &Path) -> Error {
    Error::msg(format!(
        "sandbox kit contains non-regular file {:?}",
        path.display().to_string()
    ))
}

/// Go `fs.FileMode` of a regular file.
#[cfg(unix)]
fn go_file_mode(info: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    info.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn go_file_mode(info: &fs::Metadata) -> u32 {
    if info.permissions().readonly() {
        0o444
    } else {
        0o666
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loginkit::login_kit;
    use crate::testutil::{lock_paths, CacheDirGuard};
    use regex::Regex;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn launch_name_is_keyed_by_inputs() {
        let kit_dir = tempfile::tempdir().unwrap();
        let file = kit_dir.path().join("workload.yaml");
        fs::write(&file, "first").unwrap();
        let kits = vec![kit_dir.path().to_string_lossy().into_owned()];
        let opts = Options {
            template: "image:v1".into(),
            kits: kits.clone(),
            kit_args: s(&["x=a,b"]),
            ..Default::default()
        };
        let name = launch_name("/work", Some(&s(&["/a", "/b"])), "", &opts).unwrap();
        assert!(Regex::new(r"^docker-agent-[a-f0-9]{24}$").unwrap().is_match(&name), "{name}");
        let reordered = launch_name("/work", Some(&s(&["/b", "/a"])), "", &opts).unwrap();
        assert_eq!(name, reordered);

        for change in [
            Options {
                template: "image:v2".into(),
                kits: kits.clone(),
                kit_args: opts.kit_args.clone(),
                ..Default::default()
            },
            Options {
                template: opts.template.clone(),
                kits: kits.clone(),
                kit_args: s(&["x=b,a"]),
                ..Default::default()
            },
            Options {
                workload: "docker/workload:v1".into(),
                kits: kits.clone(),
                kit_args: opts.kit_args.clone(),
                ..Default::default()
            },
        ] {
            let got = launch_name("/work", Some(&s(&["/a", "/b"])), "", &change).unwrap();
            assert_ne!(name, got);
        }
        fs::write(&file, "second").unwrap();
        let changed = launch_name("/work", Some(&s(&["/a", "/b"])), "", &opts).unwrap();
        assert_ne!(name, changed, "local kit edits must not silently reuse an old kit");
    }

    #[test]
    fn launch_name_matches_go_encoding() {
        // Pinned against Go: launchName("/work", nil, "", Options{Template: "image:v1"}).
        let opts = Options {
            template: "image:v1".into(),
            ..Default::default()
        };
        let mut h = Sha256::new();
        h.update(
            br#"["/work",null,{"Cloud":false,"Template":"image:v1","Workload":"","Kits":null,"KitArgs":null,"TTL":0}]
"#,
        );
        let want = format!("docker-agent-{}", hex::encode(&h.finalize()[..12]));
        assert_eq!(launch_name("/work", None, "", &opts).unwrap(), want);
    }

    #[test]
    fn same_workspaces_cases() {
        use crate::sandbox::same_workspaces;
        let wanted = s(&["/work", "/config:ro", "/kit:ro"]);
        assert!(same_workspaces(&s(&["/work", "/kit:ro", "/config:ro"]), &wanted));
        assert!(!same_workspaces(&s(&["/work", "/kit:ro", "/config"]), &wanted));
        assert!(!same_workspaces(
            &s(&["/work", "/kit:ro", "/config:ro", "/private"]),
            &wanted
        ));
        assert!(!same_workspaces(&[], &wanted));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_login_kit_identity() {
        let _lock = lock_paths().await;
        let _cache = CacheDirGuard::new();
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..32 {
            set.spawn_blocking(|| -> Result<String> {
                let dir = login_kit("https://api.docker.com", true)?;
                launch_name(
                    "/work",
                    Some(std::slice::from_ref(&dir)),
                    &dir,
                    &Options {
                        workload: "docker/workload:v3".into(),
                        ..Default::default()
                    },
                )
            });
        }
        let mut names = Vec::new();
        while let Some(r) = set.join_next().await {
            names.push(r.unwrap().unwrap());
        }
        assert_eq!(names.len(), 32);
        assert!(names.iter().all(|n| n == &names[0]));
    }

    #[test]
    fn launch_name_file_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::write(&a, "alpha").unwrap();
        fs::write(&b, "beta").unwrap();
        let opts = Options {
            kits: vec![dir.path().to_string_lossy().into_owned()],
            ..Default::default()
        };
        let before = launch_name("/work", None, "", &opts).unwrap();
        let mode = go_file_mode(&fs::metadata(&b).unwrap());
        fs::write(&a, format!("alpha{}\x00{mode}\x00beta", b.display())).unwrap();
        fs::remove_file(&b).unwrap();
        let after = launch_name("/work", None, "", &opts).unwrap();
        assert_ne!(before, after, "file content must not impersonate another file's framing");
    }

    #[test]
    fn launch_name_ignores_git_metadata() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("kit.yaml"), "kit").unwrap();
        let opts = Options {
            kits: vec![dir.path().to_string_lossy().into_owned()],
            ..Default::default()
        };
        let before = launch_name("/work", None, "", &opts).unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(dir.path().join(".git").join("HEAD"), "ref: refs/heads/main").unwrap();
        let after = launch_name("/work", None, "", &opts).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn launch_name_missing_local_kit_errors() {
        let opts = Options {
            kits: vec!["./does-not-exist-kit".into()],
            ..Default::default()
        };
        let err = launch_name("/work", None, "", &opts).unwrap_err();
        assert!(err.to_string().starts_with("reading sandbox kit \"./does-not-exist-kit\""), "{err}");
        assert!(err.is_not_found());
    }

    /// Minimal `encoding/csv` reader for one record (pflag StringSlice).
    fn parse_csv_record(s: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut chars = s.chars().peekable();
        let mut quoted = false;
        while let Some(c) = chars.next() {
            match (quoted, c) {
                (true, '"') if chars.peek() == Some(&'"') => {
                    chars.next();
                    cur.push('"');
                }
                (true, '"') => quoted = false,
                (false, '"') if cur.is_empty() => quoted = true,
                (false, ',') => out.push(std::mem::take(&mut cur)),
                (_, c) => cur.push(c),
            }
        }
        out.push(cur);
        out
    }

    #[test]
    fn kit_flags_csv_contract() {
        let opts = Options {
            kits: s(&["./mix,in", r#"./kit"quoted"#]),
            kit_args: s(&["list=a,b"]),
            ..Default::default()
        };
        let flags = opts.kit_flags();
        let mut kits = Vec::new();
        let mut args = Vec::new();
        for pair in flags.chunks(2) {
            match pair[0].as_str() {
                "--kit" => kits.extend(parse_csv_record(&pair[1])),
                "--kit-arg" => args.push(pair[1].clone()),
                other => panic!("unexpected flag {other}"),
            }
        }
        assert_eq!(kits, opts.kits);
        assert_eq!(args, opts.kit_args);
    }

    #[test]
    fn csv_value_quoting() {
        assert_eq!(csv_value(""), "");
        assert_eq!(csv_value("plain"), "plain");
        assert_eq!(csv_value("a,b"), r#""a,b""#);
        assert_eq!(csv_value(r#"a"b"#), r#""a""b""#);
        assert_eq!(csv_value(" lead"), r#"" lead""#);
        assert_eq!(csv_value(r"\."), r#""\.""#);
    }

    #[tokio::test]
    async fn launch_name_login_kit_v2_and_v3_with_default_workload() {
        let _lock = lock_paths().await;
        let _cache = CacheDirGuard::new();
        const GATEWAY: &str = "https://ai-backend-service-stage.docker.com/proxy";
        let v2 = login_kit(GATEWAY, false).unwrap();
        let v3 = login_kit(GATEWAY, true).unwrap();
        let opts = Options {
            template: "docker/docker-agent-sbx-templates:latest".into(),
            ..Default::default()
        };
        let name = |dir: &str, extras: &[&str]| {
            launch_name("/work", Some(&s(extras)), dir, &opts).unwrap()
        };
        let v2_name = name(&v2, &[&v2, "/cfg"]);
        let v3_name = name(&v3, &[&v3, "/cfg"]);
        assert_ne!(v2_name, v3_name, "v2 and v3 login kits must not collide on sandbox name");
        assert_eq!(v3_name, name(&v3, &["/cfg", &v3]));

        let gateway_file = Path::new(&v3).join("gateway.yaml");
        let mut orig = fs::read(&gateway_file).unwrap();
        orig.extend_from_slice(b"\n# edited\n");
        fs::write(&gateway_file, orig).unwrap();
        assert_ne!(v3_name, name(&v3, &[&v3, "/cfg"]));

        let spec_file = Path::new(&v2).join("spec.yaml");
        let mut orig = fs::read(&spec_file).unwrap();
        orig.extend_from_slice(b"\n# edited\n");
        fs::write(&spec_file, orig).unwrap();
        assert_ne!(v2_name, name(&v2, &[&v2, "/cfg"]));

        let empty = tempfile::tempdir().unwrap();
        let empty = empty.path().to_string_lossy().into_owned();
        let err = launch_name("/work", Some(&s(&[&empty])), &empty, &opts).unwrap_err();
        assert!(err.is_not_found(), "{err}");

        let both = tempfile::tempdir().unwrap();
        fs::write(both.path().join("spec.yaml"), "v2").unwrap();
        fs::write(both.path().join("gateway.yaml"), "v3").unwrap();
        let both = both.path().to_string_lossy().into_owned();
        let err = launch_name("/work", Some(&s(&[&both])), &both, &opts).unwrap_err();
        assert!(err.to_string().contains("ambiguous login kit"), "{err}");
    }

    #[test]
    fn hash_kit_file_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("t");
        fs::write(&target, "x").unwrap();
        let link = dir.path().join("l");
        if !crate::testutil::try_symlink(&target, &link) {
            return;
        }
        let err = hash_kit_file(&mut Vec::new(), &link).unwrap_err();
        assert!(err.to_string().contains("contains symlink"), "{err}");
        let err = hash_kit_file(&mut Vec::new(), dir.path()).unwrap_err();
        assert!(err.to_string().contains("non-regular file"), "{err}");
    }

    #[cfg(windows)]
    #[test]
    fn hash_kit_file_shares_deletion_with_publisher() {
        use std::os::windows::fs::OpenOptionsExt;
        const GENERIC_READ: u32 = 0x8000_0000;
        const DELETE: u32 = 0x0001_0000;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gateway.yaml");
        fs::write(&path, "old").unwrap();
        let _held = fs::OpenOptions::new()
            .read(true)
            .access_mode(GENERIC_READ | DELETE)
            .share_mode(1 | 2 | 4)
            .open(&path)
            .unwrap();
        let mut hash = Vec::new();
        hash_kit_file(&mut hash, &path).unwrap();
        assert!(!hash.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn hash_kit_file_allows_atomic_replacement_while_open() {
        struct ReplaceDuringHash {
            buf: Vec<u8>,
            path: PathBuf,
            err: Option<io::Error>,
        }
        impl Write for ReplaceDuringHash {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                if let Err(e) = ruagent_support::atomicfile::write(&self.path, &b"new"[..], 0o600) {
                    self.err = Some(e);
                }
                self.buf.write(data)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gateway.yaml");
        fs::write(&path, "old").unwrap();
        let mut old = Vec::new();
        hash_kit_file(&mut old, &path).unwrap();
        let mut w = ReplaceDuringHash {
            buf: Vec::new(),
            path: path.clone(),
            err: None,
        };
        hash_kit_file(&mut w, &path).unwrap();
        assert!(w.err.is_none(), "the hash reader must not block an atomic publisher: {:?}", w.err);
        assert_eq!(old, w.buf);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    }
}
