//! Ports of `pkg/path/*_test.go`. Tests touching HOME/USERPROFILE hold the
//! crate-wide env lock.

use std::path::Path;

use super::*;
use crate::paths::tests::lock;

fn j(parts: &[&str]) -> String {
    let mut p = std::path::PathBuf::new();
    for x in parts {
        p.push(x);
    }
    s(p)
}

fn parent(p: &str) -> String {
    s(Path::new(p).parent().unwrap())
}

fn base(p: &str) -> String {
    Path::new(p).file_name().unwrap().to_string_lossy().into_owned()
}

/// Sets HOME/USERPROFILE for the guard's lifetime.
struct Home {
    old: Vec<(&'static str, Option<String>)>,
}

impl Home {
    fn set(v: &str) -> Home {
        let old = ["HOME", "USERPROFILE"]
            .into_iter()
            .map(|k| (k, std::env::var(k).ok()))
            .collect();
        std::env::set_var("HOME", v);
        std::env::set_var("USERPROFILE", v);
        Home { old }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        for (k, v) in &self.old {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn tmp() -> (tempfile::TempDir, String) {
    let t = tempfile::tempdir().unwrap();
    let p = s(t.path());
    (t, p)
}

#[test]
fn relative_to_cases() {
    let (_t, b) = tmp();
    assert_eq!(relative_to(&j(&[&b, "dir", "file.txt"]), &b), j(&["dir", "file.txt"]));
    assert_eq!(relative_to(&j(&[&parent(&b), "sibling"]), &b), j(&["..", "sibling"]));
    assert_eq!(relative_to("relative/path", &b), clean("relative/path"));
    assert_eq!(relative_to(&j(&[&b, "file.txt"]), "relative/base"), j(&[&b, "file.txt"]));
}

#[test]
fn shorten_home_uses_platform_native_home() {
    let _g = lock();
    let (_t, home) = tmp();
    {
        let _h = Home::set(&home);
        assert_eq!(shorten_home(&j(&[&home, "file.txt"])), j(&["~", "file.txt"]));
    }
    let _h = Home::set("");
    assert_eq!(shorten_home("a/../b"), "a/../b");
}

#[test]
fn shorten_home_dir_cases() {
    let (_t, home) = tmp();
    assert_eq!(shorten_home_dir(&home, &home), "~");
    assert_eq!(
        shorten_home_dir(&j(&[&home, ".agents", "skills", "commit"]), &home),
        j(&["~", ".agents", "skills", "commit"])
    );
    let elsewhere = j(&[&parent(&home), "elsewhere"]);
    assert_eq!(shorten_home_dir(&elsewhere, &home), elsewhere);
}

#[test]
fn is_within_cases() {
    let (_t, b) = tmp();
    assert!(is_within(&b, &b));
    assert!(is_within(&j(&[&b, "child"]), &b));
    assert!(!is_within(&parent(&b), &b));
    assert!(!is_within(&j(&[&parent(&b), &format!("{}-suffix", base(&b))]), &b));
    assert!(!is_within("", &b));
}

#[test]
fn expand_path_cases() {
    let _g = lock();
    let (_h1, home) = tmp();
    let _h = Home::set(&home);
    let (_d, d) = tmp();
    let data_dir = j(&[&d, "testdata"]);
    let (_a, a) = tmp();
    let absolute = j(&[&a, "absolute", "path", "memory.db"]);
    type Case<'a> = (&'a str, String, Vec<(&'a str, &'a str)>, String);
    let cases: Vec<Case> = vec![
        ("empty path", "".into(), vec![], "".into()),
        ("tilde only", "~".into(), vec![], home.clone()),
        ("tilde with subpath", "~/data/memory.db".into(), vec![], j(&[&home, "data", "memory.db"])),
        ("env var", "${HOME}/.data/memory.db".into(), vec![], j(&[&home, ".data", "memory.db"])),
        (
            "custom env var",
            "${RU_PATH_DATA_DIR}/memory.db".into(),
            vec![("RU_PATH_DATA_DIR", &data_dir)],
            j(&[&data_dir, "memory.db"]),
        ),
        ("absolute path unchanged", absolute.clone(), vec![], absolute.clone()),
        ("relative path cleaned", "relative/path/memory.db".into(), vec![], clean("relative/path/memory.db")),
        (
            "tilde and env var combined",
            "~/${RU_PATH_SUBDIR}/memory.db".into(),
            vec![("RU_PATH_SUBDIR", "data")],
            j(&[&home, "data", "memory.db"]),
        ),
        ("js env ref", "${env.HOME}/.data/memory.db".into(), vec![], j(&[&home, ".data", "memory.db"])),
        (
            "js env ref custom var",
            "${env.RU_PATH_DATA_DIR}/memory.db".into(),
            vec![("RU_PATH_DATA_DIR", &data_dir)],
            j(&[&data_dir, "memory.db"]),
        ),
        (
            "js env ref with surrounding whitespace",
            "${ env.RU_PATH_DATA_DIR }/memory.db".into(),
            vec![("RU_PATH_DATA_DIR", &data_dir)],
            j(&[&data_dir, "memory.db"]),
        ),
        (
            "tilde and js env ref combined",
            "~/${env.RU_PATH_SUBDIR}/memory.db".into(),
            vec![("RU_PATH_SUBDIR", "data")],
            j(&[&home, "data", "memory.db"]),
        ),
        (
            "shell and js env refs mixed",
            "${RU_PATH_DATA_DIR}/${env.RU_PATH_SUBDIR}/memory.db".into(),
            vec![("RU_PATH_DATA_DIR", &data_dir), ("RU_PATH_SUBDIR", "data")],
            j(&[&data_dir, "data", "memory.db"]),
        ),
        (
            "undefined js env ref expands to empty",
            "/base/${env.RU_PATH_UNDEFINED}/memory.db".into(),
            vec![],
            clean("/base/memory.db"),
        ),
    ];
    for (name, input, env, want) in cases {
        for (k, v) in &env {
            std::env::set_var(k, v);
        }
        assert_eq!(expand_path(&input), want, "{name}");
        for (k, _) in &env {
            std::env::remove_var(k);
        }
    }
}

#[test]
fn expand_env_refs_cases() {
    let _g = lock();
    type Case<'a> = (&'a str, &'a str, Vec<(&'a str, &'a str)>, &'a str);
    let cases: Vec<Case> = vec![
        ("empty string", "", vec![], ""),
        ("strict js env ref", "Bearer ${env.RU_PATH_TOKEN}", vec![("RU_PATH_TOKEN", "secret")], "Bearer secret"),
        (
            "shell forms are kept literal",
            "$RU_PATH_TOKEN and ${RU_PATH_TOKEN}",
            vec![("RU_PATH_TOKEN", "secret")],
            "$RU_PATH_TOKEN and ${RU_PATH_TOKEN}",
        ),
        ("literal dollar untouched", "pa$$word${", vec![], "pa$$word${"),
        (
            "rich js expression untouched",
            "${env.RU_PATH_TOKEN || 'fallback'}",
            vec![("RU_PATH_TOKEN", "secret")],
            "${env.RU_PATH_TOKEN || 'fallback'}",
        ),
        ("undefined var expands to empty", "x${env.RU_PATH_UNDEFINED}y", vec![], "xy"),
        ("multiple refs", "${env.RU_PATH_A}:${env.RU_PATH_B}", vec![("RU_PATH_A", "1"), ("RU_PATH_B", "2")], "1:2"),
    ];
    for (name, input, env, want) in cases {
        for (k, v) in &env {
            std::env::set_var(k, v);
        }
        assert_eq!(expand_env_refs(input), want, "{name}");
        for (k, _) in &env {
            std::env::remove_var(k);
        }
    }
}

// Go TestExpandEnvRefsLogsUnset asserts slog output; the tracing debug event
// is not captured here (no subscriber in this crate's tests).

#[test]
fn expand_working_dir_cases() {
    let _g = lock();
    let (_t, d) = tmp();
    let wd = j(&[&d, "wd"]);
    std::env::set_var("RU_PATH_WD", &wd);
    assert_eq!(expand_working_dir("test", "${env.RU_PATH_WD}"), wd);
    assert_eq!(expand_working_dir("test", ""), "");
    assert_eq!(expand_working_dir("test", "${env.RU_PATH_WD_UNSET}"), "");
    std::env::remove_var("RU_PATH_WD");
}

#[test]
fn expand_home_dir_cases() {
    let _g = lock();
    let (_t, home) = tmp();
    let _h = Home::set(&home);
    for (name, input, want) in [
        ("tilde only", "~", home.clone()),
        ("expands tilde prefix", "~/session.db", j(&[&home, "session.db"])),
        ("expands tilde with nested path", "~/.cagent/session.db", j(&[&home, ".cagent", "session.db"])),
        ("expands tilde with deep path", "~/path/to/some/file.db", j(&[&home, "path", "to", "some", "file.db"])),
        ("absolute path unchanged", "/absolute/path/session.db", "/absolute/path/session.db".into()),
        ("relative path unchanged", "relative/path/session.db", "relative/path/session.db".into()),
        ("tilde in middle unchanged", "/some/~/path/session.db", "/some/~/path/session.db".into()),
        ("tilde without separator unchanged", "~something", "~something".into()),
        ("tilde slash expands", "~/", home.clone()),
        ("empty string unchanged", "", "".into()),
        ("dot path unchanged", "./session.db", "./session.db".into()),
    ] {
        assert_eq!(expand_home_dir(input).unwrap(), want, "{name}");
    }
}

#[test]
fn validate_path_in_directory_cases() {
    let (_t, tmpd) = tmp();
    std::fs::write(j(&[&tmpd, "test.yaml"]), "test: value").unwrap();
    let cases: Vec<(&str, String, Option<&str>)> = vec![
        ("valid path within directory", j(&[&tmpd, "test.yaml"]), None),
        ("valid relative path", "test.yaml".into(), None),
        ("path traversal attempt with ../", "../../../etc/passwd".into(), Some("path outside allowed directory")),
        (
            "path traversal attempt with subdirectory",
            j(&[&tmpd, "..", "..", "..", "etc", "passwd"]),
            Some("path outside allowed directory"),
        ),
        ("path with .. in middle", "subdir/../test.yaml".into(), None),
        ("file name starting with two dots", "..env".into(), None),
        ("directory name starting with two dots", j(&["..config", "agent.yaml"]), None),
        ("parent directory itself", "..".into(), Some("path outside allowed directory")),
        (
            "sibling directory sharing the prefix",
            j(&["..", &format!("{}-other", base(&tmpd)), "test.yaml"]),
            Some("path outside allowed directory"),
        ),
    ];
    for (name, p, want_err) in cases {
        let r = validate_path_in_directory(&p, &tmpd);
        match want_err {
            Some(msg) => assert!(r.as_ref().is_err_and(|e| e.contains(msg)), "{name}: {r:?}"),
            None => {
                let got = r.unwrap_or_else(|e| panic!("{name}: {e}"));
                assert!(is_within(&got, &abs(&tmpd).unwrap()), "{name}: {got}");
            }
        }
    }
}

#[test]
fn validate_path_in_directory_without_allowed_dir() {
    let (_t, tmpd) = tmp();
    let root = s(Path::new(&tmpd).ancestors().last().unwrap());
    let sep = std::path::MAIN_SEPARATOR.to_string();
    let cases: Vec<(&str, String, bool)> = vec![
        ("relative path", "agent.yaml".into(), false),
        ("relative name starting with two dots", "..env".into(), false),
        ("relative directory starting with two dots", j(&["..config", "agent.yaml"]), false),
        ("relative parent traversal", j(&["..", "agent.yaml"]), true),
        ("relative parent directory", "..".into(), true),
        ("absolute path", j(&[&root, "opt", "agent.yaml"]), false),
        ("absolute name containing two dots", j(&[&root, "opt", "app..v2", "agent.yaml"]), false),
        (
            "absolute parent traversal",
            format!("{root}{}", ["opt", "..", "etc", "passwd"].join(&sep)),
            true,
        ),
    ];
    for (name, p, want_err) in cases {
        let r = validate_path_in_directory(&p, "");
        if want_err {
            assert!(r.as_ref().is_err_and(|e| e.contains("directory traversal")), "{name}: {r:?}");
        } else {
            assert_eq!(r.unwrap(), clean(&p), "{name}");
        }
    }
}

#[test]
fn expand_env_handles_unicode_and_lone_dollar() {
    let _g = lock();
    std::env::set_var("RU_PATH_U", "ü");
    assert_eq!(expand_env("é$RU_PATH_U/$/x"), "éü/$/x");
    std::env::remove_var("RU_PATH_U");
}
