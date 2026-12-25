//! Port of `theme_test.go`.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use crate::styles::theme::*;
use crate::styles::{apply_theme, current_theme, test_lock};

fn map_fs(files: &[(&str, &str)]) -> Option<Arc<dyn ThemeFs>> {
    Some(Arc::new(MapFs::new(files.iter().map(|(k, v)| (*k, v.as_bytes().to_vec())))))
}

fn embedder_fs() -> Option<Arc<dyn ThemeFs>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/styles/testdata");
    Some(Arc::new(DirFs(root)))
}

#[test]
fn register_builtin_themes_integration() {
    let _g = test_lock();
    let registry = ThemeRegistry::new();
    let original = current_theme();

    registry.register_builtin_themes(embedder_fs()).unwrap();
    let refs = registry.list_theme_refs().unwrap();
    assert!(refs.contains(&"embedder".to_string()));
    assert!(registry.is_builtin_theme("embedder"));

    let applied = registry.load_theme("embedder").unwrap();
    apply_theme(Some(applied.clone()));
    assert_eq!(applied.r#ref, "embedder");
    assert_eq!(applied.name, "Embedder");
    assert_eq!(applied.colors.accent, "#FF00AA");
    assert_eq!(applied.colors.background, default_theme().colors.background);
    assert_eq!(current_theme().r#ref, "embedder");
    apply_theme(Some(original));
}

#[test]
fn register_builtin_themes_package_api() {
    let _g = test_lock();
    let previous = swap_default_registry(Arc::new(ThemeRegistry::new()));
    register_builtin_themes(map_fs(&[("themes/package-api.yaml", "name: Package API\n")])).unwrap();
    let refs = list_theme_refs().unwrap();
    assert!(refs.contains(&"package-api".to_string()));
    assert!(is_builtin_theme("package-api"));
    let theme = load_theme("package-api").unwrap();
    assert_eq!(theme.name, "Package API");
    assert_eq!(theme.r#ref, "package-api");
    swap_default_registry(previous);
}

#[test]
fn register_builtin_themes_core() {
    let registry = ThemeRegistry::new();
    let def = default_theme();
    registry
        .register_builtin_themes(map_fs(&[(
            "themes/branded.yaml",
            "name: Branded\ncolors:\n  accent: \"#FF0000\"\n",
        )]))
        .unwrap();
    assert!(registry.list_theme_refs().unwrap().contains(&"branded".to_string()));
    assert!(registry.is_builtin_theme("branded"));
    let theme = registry.load_theme("branded").unwrap();
    assert_eq!(theme.name, "Branded");
    assert_eq!(theme.r#ref, "branded");
    assert_eq!(theme.colors.accent, "#FF0000");
    assert_eq!(theme.colors.background, def.colors.background);
    assert_eq!(theme.markdown.heading, def.markdown.heading);
}

#[test]
fn register_builtin_themes_multiple_sources() {
    let registry = ThemeRegistry::new();
    registry
        .register_builtin_themes(map_fs(&[
            ("themes/alpha.yaml", "name: Alpha\n"),
            ("themes/shared.yaml", "name: First\n"),
        ]))
        .unwrap();
    registry
        .register_builtin_themes(map_fs(&[
            ("themes/beta.yaml", "name: Beta\n"),
            ("themes/shared.yaml", "name: Second\n"),
        ]))
        .unwrap();
    let refs = registry.list_theme_refs().unwrap();
    assert!(refs.contains(&"alpha".to_string()));
    assert!(refs.contains(&"beta".to_string()));
    assert_eq!(refs.iter().filter(|r| *r == "shared").count(), 1);
    assert_eq!(registry.load_theme("shared").unwrap().name, "Second");
}

#[test]
fn register_builtin_themes_overrides_builtin() {
    let registry = ThemeRegistry::new();
    registry
        .register_builtin_themes(map_fs(&[(
            "themes/nord.yaml",
            "name: NotNord\ncolors:\n  accent: \"#123456\"\n",
        )]))
        .unwrap();
    let got = registry.load_theme("nord").unwrap();
    assert_eq!(got.colors.accent, "#123456");
    assert_eq!(got.name, "NotNord");
}

#[test]
fn register_builtin_themes_masks_default() {
    let registry = ThemeRegistry::new();
    let cagent_default = default_theme();
    registry
        .register_builtin_themes(map_fs(&[(
            "themes/default.yaml",
            "name: Branded Default\ncolors:\n  accent: \"#ABCDEF\"\n",
        )]))
        .unwrap();
    let got = registry.load_theme(DEFAULT_THEME_REF).unwrap();
    assert_eq!(got.colors.accent, "#ABCDEF");
    assert_eq!(got.name, "Branded Default");
    assert_eq!(got.colors.background, cagent_default.colors.background);
    assert_eq!(default_theme().name, "Default");
}

#[test]
fn register_builtin_themes_override_after_load() {
    let registry = ThemeRegistry::new();
    assert_ne!(registry.load_theme("nord").unwrap().colors.accent, "#123456");
    assert_ne!(registry.load_theme(DEFAULT_THEME_REF).unwrap().colors.accent, "#ABCDEF");
    registry
        .register_builtin_themes(map_fs(&[
            ("themes/nord.yaml", "name: NotNord\ncolors:\n  accent: \"#123456\"\n"),
            (
                "themes/default.yaml",
                "name: Branded Default\ncolors:\n  accent: \"#ABCDEF\"\n",
            ),
        ]))
        .unwrap();
    let nord = registry.load_theme("nord").unwrap();
    assert_eq!(nord.colors.accent, "#123456");
    assert_eq!(nord.name, "NotNord");
    let def = registry.load_theme(DEFAULT_THEME_REF).unwrap();
    assert_eq!(def.colors.accent, "#ABCDEF");
    assert_eq!(def.name, "Branded Default");
}

/// Blocks the first read of `themes/nord.yaml` until released.
struct BlockingFs {
    inner: MapFs,
    opened: Mutex<Option<mpsc::Sender<()>>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl ThemeFs for BlockingFs {
    fn read_dir(&self, dir: &str) -> std::io::Result<Vec<(String, bool)>> {
        self.inner.read_dir(dir)
    }

    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        if path == "themes/nord.yaml" {
            if let Some(tx) = self.opened.lock().unwrap().take() {
                tx.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
            }
        }
        self.inner.read_file(path)
    }
}

#[test]
fn register_builtin_themes_concurrent_load_does_not_repopulate_stale_cache() {
    let registry = Arc::new(ThemeRegistry::new());
    let (opened_tx, opened_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let old = BlockingFs {
        inner: MapFs::new([(
            "themes/nord.yaml",
            b"name: Stale Nord\ncolors:\n  accent: \"#111111\"\n".to_vec(),
        )]),
        opened: Mutex::new(Some(opened_tx)),
        release: Mutex::new(release_rx),
    };
    registry.register_builtin_themes(Some(Arc::new(old))).unwrap();

    let r = registry.clone();
    let loader = std::thread::spawn(move || r.load_theme("nord"));
    opened_rx.recv().unwrap();
    registry
        .register_builtin_themes(map_fs(&[(
            "themes/nord.yaml",
            "name: Fresh Nord\ncolors:\n  accent: \"#222222\"\n",
        )]))
        .unwrap();
    release_tx.send(()).unwrap();

    let theme = loader.join().unwrap().unwrap();
    assert_eq!(theme.name, "Fresh Nord");
    assert_eq!(theme.colors.accent, "#222222");
    let cached = registry.load_theme("nord").unwrap();
    assert_eq!(cached.name, "Fresh Nord");
    assert_eq!(cached.colors.accent, "#222222");
}

#[test]
fn register_builtin_themes_errors() {
    let registry = ThemeRegistry::new();
    assert!(registry.register_builtin_themes(None).is_err());
    assert!(registry
        .register_builtin_themes(map_fs(&[("other/x.yaml", "{}")]))
        .is_err());
}

#[test]
fn default_theme_ref_value() {
    assert_eq!(DEFAULT_THEME_REF, "default");
}

#[test]
fn default_theme_contents() {
    let theme = default_theme();
    assert_eq!(theme.version, 1);
    assert_eq!(theme.name, "Default");
    assert_eq!(theme.r#ref, DEFAULT_THEME_REF);
    assert!(!theme.colors.text_bright.is_empty());
    assert!(!theme.colors.accent.is_empty());
    assert!(!theme.colors.background.is_empty());
    assert!(!theme.colors.success.is_empty());
    assert!(!theme.chroma.keyword.is_empty());
    assert!(!theme.markdown.heading.is_empty());
}

#[test]
fn list_theme_refs_empty_dir() {
    let dir = tempfile::tempdir().unwrap();
    assert!(list_theme_refs_from(dir.path()).unwrap().is_empty());
}

#[test]
fn list_theme_refs_nonexistent_dir() {
    let refs = list_theme_refs_from(std::path::Path::new("/nonexistent/path/that/does/not/exist")).unwrap();
    assert!(refs.is_empty());
}

#[test]
fn list_theme_refs_with_themes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("dark.yaml"), "version: 1\n").unwrap();
    std::fs::write(dir.path().join("light.yml"), "version: 1\n").unwrap();
    std::fs::write(dir.path().join("notatheme.txt"), "").unwrap();
    std::fs::create_dir(dir.path().join("dir.yaml")).unwrap();
    let refs = list_theme_refs_from(dir.path()).unwrap();
    assert!(refs.contains(&"dark".to_string()));
    assert!(refs.contains(&"light".to_string()));
    assert!(!refs.contains(&"notatheme".to_string()));
    assert_eq!(refs.len(), 2);
}

#[test]
fn load_theme_default() {
    let theme = load_theme(DEFAULT_THEME_REF).unwrap();
    assert_eq!(theme.name, "Default");
    assert_eq!(theme.r#ref, DEFAULT_THEME_REF);
    assert!(!theme.colors.text_bright.is_empty());
}

#[test]
fn load_theme_empty_ref_error() {
    let e = load_theme("").unwrap_err();
    assert!(e.to_string().contains("empty ref"), "{e}");
}

#[test]
fn validate_theme_ref_table() {
    for (name, r, want_err) in [
        ("empty is valid", "", false),
        ("default is valid", "default", false),
        ("simple name is valid", "tokyo-night", false),
        ("path separator rejected", "foo/bar", true),
        ("backslash rejected", "foo\\bar", true),
        ("traversal rejected", "..", true),
        ("hidden traversal rejected", "foo..bar", true),
    ] {
        assert_eq!(validate_theme_ref(r).is_err(), want_err, "{name}");
    }
    assert!(load_theme("user:../x").is_err());
}

#[test]
fn load_theme_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let e = load_theme_from("nonexistent", dir.path()).unwrap_err();
    assert!(e.to_string().contains("not found"), "{e}");
}

#[test]
fn load_theme_partial_override() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("custom.yaml"),
        "version: 1\nname: Custom Theme\ncolors:\n  accent: \"#FF0000\"\n  background: \"#000000\"\n",
    )
    .unwrap();
    let theme = load_theme_from("custom", dir.path()).unwrap();
    assert_eq!(theme.name, "Custom Theme");
    assert_eq!(theme.r#ref, "custom");
    assert_eq!(theme.colors.accent, "#FF0000");
    assert_eq!(theme.colors.background, "#000000");
    assert_eq!(theme.colors.text_bright, default_theme().colors.text_bright);
    assert_eq!(theme.colors.success, default_theme().colors.success);
}

#[test]
fn load_theme_yml_extension() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ymltheme.yml"), "version: 1\nname: YML Theme\n").unwrap();
    assert_eq!(load_theme_from("ymltheme", dir.path()).unwrap().name, "YML Theme");
}

#[test]
fn load_theme_malformed_yaml_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("bad.yaml"), "colors: [not: valid").unwrap();
    let e = load_theme_from("bad", dir.path()).unwrap_err();
    assert!(e.to_string().contains("parsing theme \"bad\""), "{e}");
    // An empty file is a valid (empty) override: the default name is kept, as in Go.
    std::fs::write(dir.path().join("empty.yaml"), "").unwrap();
    assert_eq!(load_theme_from("empty", dir.path()).unwrap().name, "Default");
}

#[test]
fn user_themes_are_cached_by_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let registry = ThemeRegistry::with_themes_dir(dir.path());
    let path = dir.path().join("mine.yaml");
    std::fs::write(&path, "name: One\n").unwrap();
    assert_eq!(registry.load_theme("mine").unwrap().name, "One");
    std::fs::write(&path, "name: Two\n").unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(later)
        .unwrap();
    assert_eq!(registry.load_theme("mine").unwrap().name, "Two");
    assert_eq!(registry.load_theme("user:mine").unwrap().name, "Two");
    assert!(registry.load_theme("absent").unwrap_err().to_string().contains("not found"));
}

#[test]
fn apply_theme_sets_current() {
    let _g = test_lock();
    let mut theme = default_theme();
    theme.colors.accent = "#123456".into();
    theme.name = "Test Theme".into();
    theme.r#ref = "test".into();
    apply_theme(Some(Arc::new(theme)));
    let current = current_theme();
    assert_eq!(current.name, "Test Theme");
    assert_eq!(current.r#ref, "test");
    apply_theme(None);
}

#[test]
fn merge_theme_all_fields() {
    let base = default_theme();
    let over = Theme {
        version: 2,
        name: "Override".into(),
        colors: ThemeColors {
            text_bright: "#FFFFFF".into(),
            accent: "#0000FF".into(),
            ..Default::default()
        },
        chroma: ChromaColors {
            keyword: "#FF00FF".into(),
            ..Default::default()
        },
        markdown: MarkdownTheme {
            heading: "#00FF00".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let merged = merge_theme(&base, &over);
    assert_eq!(merged.version, 2);
    assert_eq!(merged.name, "Override");
    assert_eq!(merged.colors.text_bright, "#FFFFFF");
    assert_eq!(merged.colors.accent, "#0000FF");
    assert_eq!(merged.chroma.keyword, "#FF00FF");
    assert_eq!(merged.markdown.heading, "#00FF00");
    assert_eq!(merged.colors.background, default_theme().colors.background);
    assert_eq!(merged.chroma.comment, default_theme().chroma.comment);
    assert_eq!(merged.markdown.link, default_theme().markdown.link);
}

/// serde stands in for Go's reflection: every string field of a struct.
fn string_fields<T: serde::Serialize>(v: &T) -> Vec<(String, serde_json::Value)> {
    match serde_json::to_value(v).unwrap() {
        serde_json::Value::Object(m) => m.into_iter().collect(),
        _ => unreachable!(),
    }
}

fn set_all<T: serde::Serialize + serde::de::DeserializeOwned>(v: &T, s: &str) -> T {
    let mut value = serde_json::to_value(v).unwrap();
    for (_, field) in value.as_object_mut().unwrap().iter_mut() {
        if field.is_string() {
            *field = serde_json::Value::String(s.into());
        }
    }
    serde_json::from_value(value).unwrap()
}

#[test]
fn default_theme_all_colors_populated() {
    let theme = default_theme();
    for (name, value) in string_fields(&theme.colors) {
        match value {
            serde_json::Value::String(s) => assert!(!s.is_empty(), "DefaultTheme().Colors.{name} is empty"),
            serde_json::Value::Array(a) => assert!(!a.is_empty(), "DefaultTheme().Colors.{name} is empty"),
            _ => {}
        }
    }
    for (name, value) in string_fields(&theme.chroma) {
        assert_ne!(value, "", "DefaultTheme().Chroma.{name} is empty");
    }
    for (name, value) in string_fields(&theme.markdown) {
        assert_ne!(value, "", "DefaultTheme().Markdown.{name} is empty");
    }
}

#[test]
fn merge_colors_handles_all_fields() {
    let mut base: ThemeColors = set_all(&ThemeColors::default(), "BASE");
    base.agent_hues = vec![10.0, 20.0];
    let mut over: ThemeColors = set_all(&ThemeColors::default(), "OVERRIDE");
    over.agent_hues = vec![30.0, 40.0, 50.0];
    let merged = merge_colors(&base, &over);
    for (name, value) in string_fields(&merged) {
        if value.is_string() {
            assert_eq!(value, "OVERRIDE", "mergeColors() doesn't handle ThemeColors.{name}");
        }
    }
    assert_eq!(merged.agent_hues, vec![30.0, 40.0, 50.0]);
}

#[test]
fn merge_chroma_colors_handles_all_fields() {
    let base: ChromaColors = set_all(&ChromaColors::default(), "BASE");
    let over: ChromaColors = set_all(&ChromaColors::default(), "OVERRIDE");
    for (name, value) in string_fields(&merge_chroma_colors(&base, &over)) {
        assert_eq!(value, "OVERRIDE", "mergeChromaColors() doesn't handle ChromaColors.{name}");
    }
}

#[test]
fn merge_markdown_theme_handles_all_fields() {
    let base: MarkdownTheme = set_all(&MarkdownTheme::default(), "BASE");
    let over: MarkdownTheme = set_all(&MarkdownTheme::default(), "OVERRIDE");
    for (name, value) in string_fields(&merge_markdown_theme(&base, &over)) {
        assert_eq!(value, "OVERRIDE", "mergeMarkdownTheme() doesn't handle MarkdownTheme.{name}");
    }
}

#[test]
fn merge_colors_derives_editor_bg() {
    let base = default_theme().colors;
    let over = ThemeColors {
        background: "#000000".into(),
        ..Default::default()
    };
    assert_eq!(merge_colors(&base, &over).editor_bg, "#0d0d0d");
    let over = ThemeColors {
        tab_bg: "#111111".into(),
        ..Default::default()
    };
    assert_eq!(merge_colors(&base, &over).editor_bg, "#111111");
}

#[test]
fn all_builtin_themes_load_successfully() {
    let refs = list_builtin_theme_refs().unwrap();
    assert!(!refs.is_empty());
    for r in refs {
        let theme = load_builtin_theme(&r).unwrap_or_else(|e| panic!("{r}: {e}"));
        assert_eq!(theme.r#ref, r);
        assert!(!theme.name.is_empty(), "built-in theme {r:?} has no name");
    }
}

#[test]
fn all_builtin_themes_have_core_colors() {
    for r in ThemeRegistry::new().list_builtin_theme_refs().unwrap() {
        let raw = builtin_theme_raw(&r).unwrap();
        let c = &raw.colors;
        for (field, value) in [
            ("TextPrimary", &c.text_primary),
            ("TextSecondary", &c.text_secondary),
            ("Background", &c.background),
            ("BackgroundAlt", &c.background_alt),
            ("Accent", &c.accent),
            ("Success", &c.success),
            ("Error", &c.error),
        ] {
            assert!(!value.is_empty(), "built-in theme {r:?} should define Colors.{field}");
        }
    }
}
