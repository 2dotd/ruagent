//! Port of `docker-agent/pkg/tui/components/sidebar/plans.go`.

use ruagent_runtime::plans::{shared_ref, Plan};

use crate::components::{notification, toolcommon};
use crate::core::cmd_handler;
use crate::messages::{EditSidebarPlanMsg, PlanSidebarDataMsg};
use crate::styles;
use crate::tea::Cmd;

use super::{ClickResult, Sidebar};

pub(crate) const RECENT_PLAN_LIMIT: usize = 5;

#[derive(Debug, Clone, Default)]
pub(crate) struct PlanClickZone {
    pub kind: ClickResult,
    pub name: String,
}

impl Sidebar {
    pub(crate) fn set_plans(&mut self, data: PlanSidebarDataMsg) {
        let mut recent = data.result.plans.clone();
        recent.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.name.cmp(&b.name))
        });
        recent.truncate(RECENT_PLAN_LIMIT);
        self.recent_plans = recent;
        self.plan_data = Some(data);
        self.invalidate_cache();
    }

    pub fn edit_plan(&self, name: &str, tab_id: &str) -> Cmd {
        for p in &self.recent_plans {
            if p.name == name {
                if let Some(version) = p.version {
                    return cmd_handler(EditSidebarPlanMsg {
                        tab_id: tab_id.to_string(),
                        plan_ref: shared_ref(&p.name),
                        expected_version: version,
                    });
                }
            }
        }
        notification::warning_cmd(
            "Plan is no longer available for editing. Refresh plans and retry.",
        )
    }

    pub(crate) fn plans_section(&self, width: usize) -> (String, Vec<PlanClickZone>) {
        let st = styles::current();
        let mut lines = Vec::new();
        let mut zones = Vec::new();
        let mut add = |text: String, zone: PlanClickZone| {
            let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
            lines.push(toolcommon::truncate_text(&normalized, width.max(1) as isize));
            zones.push(zone);
        };

        let Some(data) = &self.plan_data else {
            add(
                st.muted_style.render("No plans"),
                PlanClickZone::default(),
            );
            add(
                st.muted_style.render("All plans (0)"),
                PlanClickZone {
                    kind: ClickResult::PlanBrowser,
                    name: String::new(),
                },
            );
            add(
                st.muted_style.render("Refresh plans"),
                PlanClickZone {
                    kind: ClickResult::PlanRefresh,
                    name: String::new(),
                },
            );
            return (self.render_tab("Plans", &lines.join("\n"), width), zones);
        };

        if data.err.is_some() {
            let label = if self.recent_plans.is_empty() {
                "Plans unavailable; refresh to retry"
            } else {
                "Plans unavailable; showing stale data"
            };
            add(st.muted_style.render(label), PlanClickZone::default());
        } else if data.loading {
            add(
                st.muted_style.render("Loading plans"),
                PlanClickZone::default(),
            );
        } else if self.recent_plans.is_empty() {
            add(
                st.muted_style.render("No plans"),
                PlanClickZone::default(),
            );
        }

        if !data.result.warnings.is_empty() {
            add(
                st.muted_style.render(&format!(
                    "{} plan(s) could not be read",
                    data.result.warnings.len()
                )),
                PlanClickZone::default(),
            );
        }

        for p in &self.recent_plans {
            let zone = PlanClickZone {
                kind: ClickResult::Plan,
                name: p.name.clone(),
            };
            add(st.base_style.render(&p.name), zone.clone());
            if !p.title.is_empty() {
                add(st.muted_style.render(&p.title), zone.clone());
            }
            if !p.status.is_empty() {
                add(st.muted_style.render(&p.status), zone);
            }
        }

        add(
            st.muted_style
                .render(&format!("All plans ({})", data.result.plans.len())),
            PlanClickZone {
                kind: ClickResult::PlanBrowser,
                name: String::new(),
            },
        );
        add(
            st.muted_style.render("Refresh plans"),
            PlanClickZone {
                kind: ClickResult::PlanRefresh,
                name: String::new(),
            },
        );

        (self.render_tab("Plans", &lines.join("\n"), width), zones)
    }

    pub(crate) fn plans_summary(&self) -> String {
        if !self.section_visibility.show_plans {
            return String::new();
        }
        let st = styles::current();
        let Some(data) = &self.plan_data else {
            return st.muted_style.render("Plans (0) - open /plans");
        };
        let mut label = if data.err.is_some() {
            "Plans unavailable - open /plans".to_string()
        } else if data.loading {
            "Loading plans - open /plans".to_string()
        } else {
            format!("Plans ({}) - open /plans", data.result.plans.len())
        };
        if !data.result.warnings.is_empty() {
            label.push_str(" (warnings)");
        }
        st.muted_style.render(&label)
    }
}

#[allow(dead_code)]
fn _plan_type_check(_: &Plan) {}
