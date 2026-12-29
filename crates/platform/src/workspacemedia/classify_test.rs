//! Port of docker-agent `pkg/workspacemedia/classify_test.go`.

use super::*;

#[test]
fn test_classify_requested_path() {
    let tests: &[(&str, PathClass, &str)] = &[
        ("cat.png", PathClass::WorkspaceRelative, "cat.png"),
        (
            "images/cat.png",
            PathClass::WorkspaceRelative,
            "images/cat.png",
        ),
        (
            r"images\cat.png",
            PathClass::WorkspaceRelative,
            "images/cat.png",
        ),
        (
            "./images/cat.png",
            PathClass::WorkspaceRelative,
            "images/cat.png",
        ),
        ("a/../b.png", PathClass::WorkspaceRelative, "b.png"),
        ("a/b/../../c.png", PathClass::WorkspaceRelative, "c.png"),
        ("/abs/cat.png", PathClass::Escaping, ""),
        (r"\abs\cat.png", PathClass::Escaping, ""),
        (r"C:\abs\cat.png", PathClass::Escaping, ""),
        ("../cat.png", PathClass::Escaping, ""),
        ("a/../../cat.png", PathClass::Escaping, ""),
        ("~/cat.png", PathClass::Escaping, ""),
        ("~", PathClass::Escaping, ""),
        ("~user/cat.png", PathClass::Escaping, ""),
        ("//", PathClass::Escaping, ""),
        ("", PathClass::Invalid, ""),
        (".", PathClass::Invalid, ""),
        ("a/..", PathClass::Invalid, ""),
        ("CON.png", PathClass::Invalid, ""),
        ("...", PathClass::Invalid, ""),
    ];
    for (requested, class, cleaned) in tests {
        let (got_class, got_cleaned) = classify_requested_path(requested);
        assert_eq!(*class, got_class, "class of {requested:?}");
        assert_eq!(*cleaned, got_cleaned, "cleaned form of {requested:?}");
    }
}

#[test]
fn test_requested_basename() {
    let tests: &[(&str, &str)] = &[
        ("cat.png", "cat.png"),
        ("/abs/dir/cat.png", "cat.png"),
        ("../outside/cat.png", "cat.png"),
        (r"C:\dir\cat.png", "cat.png"),
        ("dir/name/..", "name"),
        ("", ""),
        ("/", ""),
        ("../..", ""),
        ("./.", ""),
    ];
    for (requested, want) in tests {
        assert_eq!(
            *want,
            requested_basename(requested),
            "basename of {requested:?}"
        );
    }
}
