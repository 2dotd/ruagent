//! Port of `pkg/toolinstall/hosts.go`: package-host sets for sandbox
//! network allowlists. Hosts are bare (no scheme/port/path).

use super::registry::Package;
use super::resolver::lookup_package;
use super::{error::Result, registry::shared_registry};

const LOOKUP_HOSTS: &[&str] = &["raw.githubusercontent.com", "api.github.com"];

/// `go install` + GOTOOLCHAIN=auto bootstrap (go.dev/dl → dl.google.com →
/// storage.googleapis.com).
const GO_INSTALL_HOSTS: &[&str] =
    &["proxy.golang.org", "sum.golang.org", "go.dev", "dl.google.com", "storage.googleapis.com"];

const GITHUB_RELEASE_HOSTS: &[&str] = &["github.com", "objects.githubusercontent.com", "codeload.github.com"];

/// Union of every host any auto-install path might reach.
pub fn fallback_hosts() -> Vec<String> {
    merge_hosts(&[LOOKUP_HOSTS, GO_INSTALL_HOSTS, GITHUB_RELEASE_HOSTS])
}

impl Package {
    /// Hosts the auto-installer reaches for this package.
    pub fn install_hosts(&self) -> Vec<String> {
        if self.is_go_package() {
            merge_hosts(&[LOOKUP_HOSTS, GO_INSTALL_HOSTS])
        } else {
            merge_hosts(&[LOOKUP_HOSTS, GITHUB_RELEASE_HOSTS])
        }
    }
}

/// Hosts needed to install `command` at `version` (EnsureCommand version
/// convention). Registry failures propagate verbatim.
pub async fn resolve_hosts(command: &str, version: &str) -> Result<Vec<String>> {
    let (pkg, _) = lookup_package(shared_registry(), command, version).await?;
    Ok(pkg.install_hosts())
}

fn merge_hosts(sets: &[&[&str]]) -> Vec<String> {
    let mut out: Vec<String> = sets.iter().flat_map(|s| s.iter().map(|h| h.to_string())).collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(v: &[&str]) -> Vec<String> {
        let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
        v.sort();
        v
    }

    #[test]
    fn package_install_hosts_go_package() {
        let pkg = Package { kind: "go_install".into(), repo_owner: "golang".into(), repo_name: "tools".into(), ..Default::default() };
        let got = pkg.install_hosts();
        assert_eq!(
            sorted(&["raw.githubusercontent.com", "api.github.com", "proxy.golang.org", "sum.golang.org", "go.dev", "dl.google.com", "storage.googleapis.com"]),
            got
        );
        for h in ["github.com", "objects.githubusercontent.com", "codeload.github.com"] {
            assert!(!got.contains(&h.to_string()), "{h}");
        }
    }

    #[test]
    fn package_install_hosts_github_release() {
        let pkg = Package { kind: "github_release".into(), repo_owner: "junegunn".into(), repo_name: "fzf".into(), ..Default::default() };
        let got = pkg.install_hosts();
        assert_eq!(
            sorted(&["raw.githubusercontent.com", "api.github.com", "github.com", "objects.githubusercontent.com", "codeload.github.com"]),
            got
        );
        for h in ["proxy.golang.org", "go.dev", "dl.google.com"] {
            assert!(!got.contains(&h.to_string()), "{h}");
        }
    }

    #[test]
    fn package_install_hosts_sorted_and_deduped() {
        let got = Package { kind: "go_install".into(), ..Default::default() }.install_hosts();
        assert!(got.windows(2).all(|w| w[0] < w[1]), "{got:?}");
    }

    #[test]
    fn fallback_hosts_covers_both_paths() {
        let got = fallback_hosts();
        for want in [
            "raw.githubusercontent.com", "api.github.com", "proxy.golang.org", "sum.golang.org", "go.dev",
            "dl.google.com", "storage.googleapis.com", "github.com", "objects.githubusercontent.com", "codeload.github.com",
        ] {
            assert!(got.contains(&want.to_string()), "fallback must cover {want:?}");
        }
    }

    #[test]
    fn merge_hosts_dedup_and_sort() {
        assert_eq!(vec!["a", "b", "c"], merge_hosts(&[&["b", "a"], &["a", "c"]]));
        assert!(merge_hosts(&[]).is_empty());
    }
}
