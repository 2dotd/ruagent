//! Port of `pkg/toolinstall/versionoverride.go`.

use std::borrow::Cow;

use super::checksum::merge_checksum;
use super::expr::{self, Env, Value};
use super::mastersemver;
use super::registry::{Package, VersionOverride};

/// Returns a package view for `version` with the first matching aqua
/// `version_override` applied. aqua evaluates the base constraint first
/// (commonly "false"), then each override top-to-bottom; first match wins.
pub(crate) fn resolve_version_override<'a>(pkg: &'a Package, version: &str) -> Cow<'a, Package> {
    if pkg.version_overrides.is_empty() {
        return Cow::Borrowed(pkg);
    }
    if !pkg.version_constraint.is_empty()
        && eval_version_constraint(&pkg.version_constraint, version)
    {
        return Cow::Borrowed(pkg);
    }
    for vo in &pkg.version_overrides {
        if eval_version_constraint(&vo.version_constraint, version) {
            return Cow::Owned(apply_version_override(pkg, vo));
        }
    }
    Cow::Borrowed(pkg)
}

fn apply_version_override(base: &Package, vo: &VersionOverride) -> Package {
    let mut r = base.clone();
    r.version_overrides.clear();
    let set = |dst: &mut String, src: &String| {
        if !src.is_empty() {
            dst.clone_from(src);
        }
    };
    set(&mut r.kind, &vo.kind);
    set(&mut r.asset, &vo.asset);
    set(&mut r.format, &vo.format);
    set(&mut r.go_install_path, &vo.go_install_path);
    set(&mut r.version_prefix, &vo.version_prefix);
    if !vo.files.is_empty() {
        r.files.clone_from(&vo.files);
    }
    if !vo.overrides.is_empty() {
        r.overrides.clone_from(&vo.overrides);
    }
    if !vo.supported_envs.is_empty() {
        r.supported_envs.clone_from(&vo.supported_envs);
    }
    if vo.checksum.is_some() {
        r.checksum = merge_checksum(r.checksum.as_ref(), vo.checksum.as_ref());
    }
    if !vo.replacements.is_empty() {
        r.replacements
            .extend(vo.replacements.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    if let Some(no_asset) = vo.no_asset {
        r.no_asset = no_asset;
    }
    r
}

/// Evaluates an aqua `version_constraint`. Empty matches; compile/eval
/// errors are "no match" (logged) so one bad entry can't abort resolution.
pub(crate) fn eval_version_constraint(constraint: &str, version: &str) -> bool {
    let constraint = constraint.trim();
    if constraint.is_empty() {
        return true;
    }
    match expr::eval_str(constraint, &constraint_env(version)) {
        Ok(Value::Bool(b)) => b,
        Ok(_) => false,
        Err(error) => {
            tracing::warn!(
                constraint,
                version,
                error,
                "Failed to evaluate aqua version_constraint"
            );
            false
        }
    }
}

fn str_args<'a>(args: &'a [Value], n: usize, name: &str) -> Result<Vec<&'a str>, String> {
    if args.len() != n {
        return Err(format!(
            "{name}: expected {n} arguments, got {}",
            args.len()
        ));
    }
    args.iter()
        .map(|a| match a {
            Value::Str(s) => Ok(s.as_str()),
            other => Err(format!("{name}: expected string, got {other:?}")),
        })
        .collect()
}

fn constraint_env(version: &str) -> Env {
    let v = version.to_string();
    Env::default()
        .var("Version", Value::Str(version.to_string()))
        .func(
            "semver",
            Box::new(move |args| {
                let a = str_args(args, 1, "semver")?;
                Ok(Value::Bool(semver_satisfies(&v, a[0])))
            }),
        )
        .func(
            "semverWithVersion",
            Box::new(|args| {
                let a = str_args(args, 2, "semverWithVersion")?;
                Ok(Value::Bool(semver_satisfies(a[1], a[0])))
            }),
        )
        .func(
            "trimPrefix",
            Box::new(|args| {
                let a = str_args(args, 2, "trimPrefix")?;
                Ok(Value::Str(
                    a[0].strip_prefix(a[1]).unwrap_or(a[0]).to_string(),
                ))
            }),
        )
}

/// Reports whether `version` satisfies the semver `constraint`; anything
/// invalid is false so a malformed entry can never accidentally match.
pub(crate) fn semver_satisfies(version: &str, constraint: &str) -> bool {
    let (Some(c), Some(v)) = (
        mastersemver::parse_constraint(constraint),
        mastersemver::parse_version(version),
    ) else {
        return false;
    };
    c.check(&v)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn eval_version_constraint_table() {
        let cases = [
            ("empty matches", "", "v1.0.0", true),
            ("literal true", "true", "v1.0.0", true),
            ("literal false", "false", "v1.0.0", false),
            ("semver in range", r#"semver("<= 0.25.1")"#, "v0.20.0", true),
            (
                "semver out of range",
                r#"semver("<= 0.25.1")"#,
                "v0.30.0",
                false,
            ),
            (
                "semver with v prefix",
                r#"semver(">= 1.0.0")"#,
                "v1.2.3",
                true,
            ),
            ("equality match", r#"Version == "0.26.0""#, "0.26.0", true),
            (
                "equality no match",
                r#"Version == "0.26.0""#,
                "0.27.0",
                false,
            ),
            ("startsWith", r#"Version startsWith "v1.""#, "v1.4.0", true),
            (
                "in list",
                r#"Version in ["v1.0.0", "v1.1.0"]"#,
                "v1.1.0",
                true,
            ),
            (
                "or expression",
                r#"Version == "1.0.0" or semver(">= 2.0.0")"#,
                "v2.5.0",
                true,
            ),
            (
                "caret range excludes next major",
                r#"semver("^1.2.0")"#,
                "v2.0.0",
                false,
            ),
            (
                "invalid constraint is no match",
                "this is not valid (",
                "v1.0.0",
                false,
            ),
        ];
        for (name, c, v, want) in cases {
            assert_eq!(want, eval_version_constraint(c, v), "{name}");
        }
    }

    #[test]
    fn eval_version_constraint_edge_cases() {
        assert!(
            eval_version_constraint("   ", "v1"),
            "whitespace-only matches"
        );
        assert!(
            !eval_version_constraint(r#""a string""#, "v1"),
            "non-bool result"
        );
        assert!(eval_version_constraint(
            r#"semverWithVersion(">= 1.0.0", "v1.5.0")"#,
            "v0.1.0"
        ));
        assert!(eval_version_constraint(
            r#"trimPrefix(Version, "v") == "1.0.0""#,
            "v1.0.0"
        ));
        assert!(
            !eval_version_constraint(r#"semver(1)"#, "v1.0.0"),
            "wrong arg type"
        );
    }

    #[test]
    fn semver_satisfies_cases() {
        assert!(semver_satisfies("v1.2.3", ">= 1.0.0"));
        assert!(semver_satisfies("1.2", "< 2.0.0"));
        assert!(!semver_satisfies("v2.0.0", "<= 1.5.0"));
        assert!(!semver_satisfies("v1.0.0-rc1", ">= 0.1.0"));
        assert!(!semver_satisfies("not-a-version", ">= 0.1.0"));
        assert!(!semver_satisfies("v1.0.0", "not-a-constraint ("));
    }

    pub(crate) const FZF_REGISTRY_YAML: &str = r#"
type: github_release
repo_owner: junegunn
repo_name: fzf
version_constraint: "false"
version_overrides:
  - version_constraint: semver("<= 0.25.1")
    asset: fzf-{{.Version}}-{{.OS}}_{{.Arch}}.{{.Format}}
    format: tar.gz
    checksum:
      type: github_release
      asset: fzf_{{.Version}}_checksums.txt
      algorithm: sha256
    overrides:
      - goos: windows
        format: zip
  - version_constraint: "true"
    asset: fzf-{{trimV .Version}}-{{.OS}}_{{.Arch}}.{{.Format}}
    format: tar.gz
    overrides:
      - goos: windows
        format: zip
    checksum:
      type: github_release
      asset: fzf_{{trimV .Version}}_checksums.txt
      algorithm: sha256
"#;

    pub(crate) fn parse_package(y: &str) -> Package {
        serde_yaml::from_str(y).expect("valid package yaml")
    }

    #[test]
    fn resolve_version_override_fzf_newest() {
        let pkg = parse_package(FZF_REGISTRY_YAML);
        let r = resolve_version_override(&pkg, "v0.65.0");
        assert_eq!(
            "fzf-{{trimV .Version}}-{{.OS}}_{{.Arch}}.{{.Format}}",
            r.asset
        );
        assert_eq!("tar.gz", r.format);
        let c = r.checksum.as_ref().expect("checksum");
        assert_eq!("fzf_{{trimV .Version}}_checksums.txt", c.asset);
        assert_eq!("sha256", c.algorithm);
        assert_eq!("junegunn", r.repo_owner);
        assert_eq!("github_release", r.kind);
    }

    #[test]
    fn resolve_version_override_fzf_old() {
        let pkg = parse_package(FZF_REGISTRY_YAML);
        let r = resolve_version_override(&pkg, "v0.20.0");
        assert_eq!("fzf-{{.Version}}-{{.OS}}_{{.Arch}}.{{.Format}}", r.asset);
        assert_eq!(
            "fzf_{{.Version}}_checksums.txt",
            r.checksum.as_ref().unwrap().asset
        );
    }

    #[test]
    fn resolve_version_override_no_overrides() {
        let pkg = Package {
            repo_owner: "acme".into(),
            repo_name: "tool".into(),
            asset: "tool.tar.gz".into(),
            ..Default::default()
        };
        assert!(
            matches!(resolve_version_override(&pkg, "v1.0.0"), Cow::Borrowed(p) if std::ptr::eq(p, &pkg))
        );
    }

    #[test]
    fn resolve_version_override_checksum_disabled_per_os() {
        let y = r#"
type: github_release
repo_owner: acme
repo_name: tool
checksum:
  type: github_release
  asset: checksums.txt
  algorithm: sha256
version_constraint: "false"
version_overrides:
  - version_constraint: "true"
    asset: tool-{{.Version}}.tar.gz
    format: tar.gz
    checksum:
      enabled: false
"#;
        let pkg = parse_package(y);
        let r = resolve_version_override(&pkg, "v1.0.0");
        let c = r.checksum.as_ref().unwrap();
        assert!(!c.is_enabled());
        assert_eq!("checksums.txt", c.asset);
    }

    #[test]
    fn resolve_version_override_no_asset() {
        let y = r#"
type: github_release
repo_owner: acme
repo_name: tool
version_constraint: "false"
version_overrides:
  - version_constraint: Version == "v1.0.0"
    no_asset: true
  - version_constraint: "true"
    asset: tool-{{.Version}}.tar.gz
    format: tar.gz
"#;
        let pkg = parse_package(y);
        assert!(resolve_version_override(&pkg, "v1.0.0").no_asset);
        let ok = resolve_version_override(&pkg, "v2.0.0");
        assert!(!ok.no_asset);
        assert_eq!("tool-{{.Version}}.tar.gz", ok.asset);
    }

    #[test]
    fn resolve_version_override_type_change_per_version() {
        let y = r#"
type: github_release
repo_owner: acme
repo_name: tool
version_constraint: "false"
version_overrides:
  - version_constraint: semver("< 1.0.0")
    type: go_build
    path: github.com/acme/tool
  - version_constraint: "true"
    asset: tool-{{.Version}}.tar.gz
    format: tar.gz
"#;
        let pkg = parse_package(y);
        let old = resolve_version_override(&pkg, "v0.5.0");
        assert!(old.is_go_package());
        assert_eq!("github.com/acme/tool", old.go_install_path);
        assert!(!resolve_version_override(&pkg, "v1.2.0").is_go_package());
    }

    #[test]
    fn resolve_version_override_merges_replacements() {
        let y = r#"
repo_owner: acme
repo_name: tool
replacements: {amd64: x86_64}
version_overrides:
  - version_constraint: "true"
    replacements: {darwin: macOS}
"#;
        let pkg = parse_package(y);
        let r = resolve_version_override(&pkg, "v1");
        assert_eq!(
            r.replacements.get("amd64").map(String::as_str),
            Some("x86_64")
        );
        assert_eq!(
            r.replacements.get("darwin").map(String::as_str),
            Some("macOS")
        );
        assert!(r.version_overrides.is_empty());
        assert_eq!(pkg.replacements.len(), 1, "base not mutated");
    }

    #[test]
    fn resolve_version_override_base_constraint_matches() {
        let y = r#"
repo_owner: acme
repo_name: tool
asset: base
version_constraint: "true"
version_overrides:
  - version_constraint: "true"
    asset: override
"#;
        let pkg = parse_package(y);
        assert_eq!("base", resolve_version_override(&pkg, "v1").asset);
    }
}
