//! Port of `deepcopy_test.go`.

use pretty_assertions::assert_eq;
use serde_json::{json, Value};

use super::*;

/// Adapted: a JSON tree has no named Go types, typed nils, arrays of
/// pointers or structs; the number kinds (`i64`/`u64`/`f64`), null, empty
/// containers and shared sub-trees are checked.
#[test]
fn value_preserves_types_and_isolates_references() {
    let shared = json!({"items": [9007199254740993_i64]});
    let source = json!({
        "int64": 9007199254740993_i64, "uint64": u64::MAX,
        "int8": -7_i8, "float32": 0.1_f32,
        "first": shared, "second": shared, "nil": null,
        "nilMap": {}, "empty": [],
    });
    let mut copied = value(&source).unwrap();
    assert_eq!(copied, source);
    for (key, v) in source.as_object().unwrap() {
        let c = &copied[key];
        assert_eq!(
            (v.is_i64(), v.is_u64(), v.is_f64(), v.is_null()),
            (c.is_i64(), c.is_u64(), c.is_f64(), c.is_null()),
            "{key}"
        );
    }
    copied["first"]["items"][0] = json!(0);
    assert_eq!(source["first"]["items"][0], json!(9007199254740993_i64));
    assert_eq!(copied["second"]["items"][0], json!(9007199254740993_i64));

    // Go copies an absent (nil interface) value to nil.
    assert_eq!(value(&Value::Null).unwrap(), Value::Null);
}

/// Adapted: JSON numbers cannot hold NaN or ±Inf (`serde_json` maps them to
/// null), so only the negative-zero row is representable.
#[test]
fn value_preserves_non_finite_bits() {
    let bits = (-0.0_f64).to_bits();
    let source = json!({"value": f64::from_bits(bits)});
    let copied = value(&source).unwrap();
    assert_eq!(copied["value"].as_f64().unwrap().to_bits(), bits);
}

// TestValueRejectsUnsupportedValues and TestValueRejectsCycles: not
// applicable. A `serde_json::Value` cannot hold funcs, channels, unsafe
// pointers or unexported fields, and an owned tree cannot be cyclic.

#[test]
fn value_bounds_depth_and_breadth() {
    let mut deep = json!("end");
    for _ in 0..130 {
        deep = json!([deep]);
    }
    let err = value(&deep).unwrap_err();
    assert!(
        err.to_string()
            .starts_with("configuration copy limit exceeded at $"),
        "{err}"
    );

    let mut diamond = json!("end");
    for _ in 0..18 {
        diamond = json!([diamond, diamond]);
    }
    assert!(value(&diamond).is_err());
}

#[test]
fn value_limit_error_carries_path() {
    let mut deep = json!("end");
    for _ in 0..130 {
        deep = json!({"k": deep});
    }
    let err = value(&deep).unwrap_err();
    assert!(err.path.starts_with("$[k][k]"), "{}", err.path);
}
