//! Port of `cmd/root/run_user_settings_test.go`: user settings and alias
//! options are defaults layered onto [`RunFlags`], and the user-owned safety
//! resolution precedence.

use ruagent_config::latest::SafetyMode;
use ruagent_runtime::session::SafetyPolicy;

use super::run_state::RunFlags;
use crate::userconfig::{Alias, Settings};

#[test]
fn apply_user_settings_lean() {
    // rows: (name, lean, lean_changed, want_lean)
    for (name, lean, lean_changed, want_lean) in [
        ("applies lean default", false, false, true),
        ("keeps explicit lean false", false, true, false),
        ("keeps explicit lean true", true, true, true),
    ] {
        let mut flags = RunFlags {
            lean,
            lean_changed,
            ..Default::default()
        };
        flags.apply_user_settings(&Settings {
            lean: true,
            ..Default::default()
        });
        assert_eq!(flags.lean, want_lean, "{name}");
    }
}

#[test]
fn apply_user_settings_safety() {
    type Row = (&'static str, Settings, RunFlags, SafetyPolicy, bool);
    let rows: Vec<Row> = vec![
        (
            "settings safety becomes the default",
            Settings {
                safety: SafetyMode::new(SafetyMode::BALANCED),
                ..Default::default()
            },
            RunFlags::default(),
            SafetyPolicy::Balanced,
            false,
        ),
        (
            "legacy YOLO maps to autonomous",
            Settings {
                yolo: true,
                ..Default::default()
            },
            RunFlags::default(),
            SafetyPolicy::Autonomous,
            true,
        ),
        (
            "safety wins over legacy YOLO at the same scope",
            Settings {
                yolo: true,
                safety: SafetyMode::new(SafetyMode::STRICT),
                ..Default::default()
            },
            RunFlags::default(),
            SafetyPolicy::Strict,
            true,
        ),
        (
            // Both the auto-approve mutation and the yolo-derived safety
            // default are suppressed by the explicit flag; a typed
            // settings.safety would still apply.
            "explicit --yolo=false suppresses the legacy YOLO flag",
            Settings {
                yolo: true,
                ..Default::default()
            },
            RunFlags {
                yolo_changed: true,
                ..Default::default()
            },
            SafetyPolicy::Legacy,
            false,
        ),
        (
            "explicit --yolo=false keeps a typed safety default",
            Settings {
                yolo: true,
                safety: SafetyMode::new(SafetyMode::BALANCED),
                ..Default::default()
            },
            RunFlags {
                yolo_changed: true,
                ..Default::default()
            },
            SafetyPolicy::Balanced,
            false,
        ),
    ];
    for (name, settings, base, want_default, want_auto_approve) in rows {
        let mut flags = base;
        flags.apply_user_settings(&settings);
        assert_eq!(flags.default_safety, want_default, "{name}");
        assert_eq!(flags.auto_approve, want_auto_approve, "{name}");
    }
}

/// Alias options are applied after user settings and outrank them; within
/// the alias, safety wins over the legacy yolo flag.
#[test]
fn apply_alias_options_safety() {
    type Row = (&'static str, Alias, RunFlags, SafetyPolicy);
    let rows: Vec<Row> = vec![
        (
            "alias safety overrides the settings default",
            Alias {
                path: "x".into(),
                safety: SafetyMode::new(SafetyMode::STRICT),
                ..Default::default()
            },
            RunFlags {
                default_safety: SafetyPolicy::Autonomous,
                ..Default::default()
            },
            SafetyPolicy::Strict,
        ),
        (
            "alias legacy yolo maps to autonomous",
            Alias {
                path: "x".into(),
                yolo: true,
                ..Default::default()
            },
            RunFlags {
                default_safety: SafetyPolicy::Balanced,
                ..Default::default()
            },
            SafetyPolicy::Autonomous,
        ),
        (
            "alias safety wins over alias yolo",
            Alias {
                path: "x".into(),
                yolo: true,
                safety: SafetyMode::new(SafetyMode::BALANCED),
                ..Default::default()
            },
            RunFlags::default(),
            SafetyPolicy::Balanced,
        ),
        (
            "alias without safety keeps the settings default",
            Alias {
                path: "x".into(),
                hide_tool_results: true,
                ..Default::default()
            },
            RunFlags {
                default_safety: SafetyPolicy::Balanced,
                ..Default::default()
            },
            SafetyPolicy::Balanced,
        ),
    ];
    for (name, alias, base, want_default) in rows {
        let mut flags = base;
        flags.apply_alias_options(&alias);
        assert_eq!(flags.default_safety, want_default, "{name}");
    }
}

/// `userSafetyPolicy` resolves the user-owned mode: explicit CLI flags first
/// (--safety over --yolo), then the alias/settings default.
#[test]
fn user_safety_policy_rows() {
    type Row = (&'static str, RunFlags, SafetyPolicy, bool);
    let rows: Vec<Row> = vec![
        ("nothing set resolves to empty", RunFlags::default(), SafetyPolicy::Legacy, false),
        (
            "explicit --safety wins over everything",
            RunFlags {
                safety: "strict".into(),
                safety_changed: true,
                auto_approve: true,
                yolo_changed: true,
                default_safety: SafetyPolicy::Autonomous,
                ..Default::default()
            },
            SafetyPolicy::Strict,
            true,
        ),
        (
            "explicit --yolo wins over defaults",
            RunFlags {
                auto_approve: true,
                yolo_changed: true,
                default_safety: SafetyPolicy::Balanced,
                ..Default::default()
            },
            SafetyPolicy::Autonomous,
            true,
        ),
        (
            "defaults apply without explicit flags",
            RunFlags {
                auto_approve: true,
                default_safety: SafetyPolicy::Balanced,
                ..Default::default()
            },
            SafetyPolicy::Balanced,
            false,
        ),
        (
            "explicit --yolo=false is not an explicit mode",
            RunFlags {
                yolo_changed: true,
                default_safety: SafetyPolicy::Balanced,
                ..Default::default()
            },
            SafetyPolicy::Balanced,
            false,
        ),
    ];
    for (name, flags, want, want_explicit) in rows {
        assert_eq!(flags.user_safety_policy(), want, "{name}");
        assert_eq!(
            !flags.explicit_cli_safety().is_legacy(),
            want_explicit,
            "{name}"
        );
    }
}