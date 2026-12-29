//! Port of docker-agent `pkg/plans/json_test.go`: the host-facing JSON wire
//! contract. Field names are stable snake_case, absent values are omitted,
//! and an unknown `updated_at` is dropped (Go `omitzero`).

use chrono::{TimeZone, Utc};
use serde_json::json;

use super::*;

fn release_plan() -> Plan {
    Plan {
        scope: Scope::shared(),
        name: "release".into(),
        title: "Release plan".into(),
        author: "alice".into(),
        status: "draft".into(),
        content: "body".into(),
        version: Some(3),
        updated_at: Some(Utc.with_ymd_and_hms(2024, 5, 6, 7, 8, 9).unwrap()),
    }
}

// Go TestPlanJSON_SharedShape.
#[test]
fn plan_json_shared_shape() {
    assert_eq!(
        serde_json::to_value(release_plan()).unwrap(),
        json!({
            "scope": "shared",
            "name": "release",
            "title": "Release plan",
            "author": "alice",
            "status": "draft",
            "content": "body",
            "version": 3,
            "updated_at": "2024-05-06T07:08:09Z"
        })
    );
}

// Go TestPlanJSON_ZeroValuesOmitted.
#[test]
fn plan_json_zero_values_omitted() {
    let p = Plan {
        scope: Scope::shared(),
        name: "p".into(),
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_value(p).unwrap(),
        json!({"scope": "shared", "name": "p"})
    );
}

// Go TestPlanJSON_RoundTrip.
#[test]
fn plan_json_round_trip() {
    let p = release_plan();
    let got: Plan = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(got, p);
}

// Go TestExportResultJSON_Shapes.
#[test]
fn export_result_json_shapes() {
    let with_version = ExportResult {
        scope: Scope::shared(),
        name: "p".into(),
        path: "/out/plan.md".into(),
        version: Some(2),
        bytes_written: 5,
    };
    assert_eq!(
        serde_json::to_value(with_version).unwrap(),
        json!({
            "scope": "shared",
            "name": "p",
            "path": "/out/plan.md",
            "version": 2,
            "bytes_written": 5
        })
    );

    // A missing version is omitted from the wire shape.
    let without_version = ExportResult {
        scope: Scope::shared(),
        name: "p".into(),
        path: "/out/plan.md".into(),
        version: None,
        bytes_written: 0,
    };
    assert_eq!(
        serde_json::to_value(without_version).unwrap(),
        json!({
            "scope": "shared",
            "name": "p",
            "path": "/out/plan.md",
            "bytes_written": 0
        })
    );
}
