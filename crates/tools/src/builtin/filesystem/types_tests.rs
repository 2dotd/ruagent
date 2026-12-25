//! Ports of `types/editdiff_test.go`, `editdiff_limit_test.go`, `editfile_test.go`.

use super::*;

fn edit(o: &str, n: &str) -> Edit {
    Edit { old_text: o.into(), new_text: n.into() }
}

#[test]
fn edit_file_meta_rows() {
    let rows = [
        ("middle deletion", "a\nb\nc\n", "a\nc\n", 0, 1),
        ("whole deletion", "a\nb\n", "", 0, 2),
        ("insertion", "a\nc\n", "a\nb\nc\n", 1, 0),
        ("replacement", "a\nb\nc\n", "a\nx\nc\n", 1, 1),
        ("no trailing newline", "a\nb", "a\n", 0, 1),
        ("unicode and CRLF", "α\r\nβ\r\nγ\r\n", "α\r\nγ\r\n", 0, 1),
        ("no op", "a\n", "a\n", 0, 0),
    ];
    for (name, before, after, added, removed) in rows {
        let meta = new_edit_file_meta("file.txt", before, after).unwrap();
        let (mut b, mut a, mut ad, mut rm) = (String::new(), String::new(), 0, 0);
        for l in meta.hunks.iter().flatten().flat_map(|h| &h.lines) {
            match l.kind {
                OpKind::Equal => {
                    b.push_str(&l.content);
                    a.push_str(&l.content);
                }
                OpKind::Delete => {
                    b.push_str(&l.content);
                    rm += 1;
                }
                OpKind::Insert => {
                    a.push_str(&l.content);
                    ad += 1;
                }
            }
        }
        if before != after {
            assert_eq!(b, before, "{name}");
            assert_eq!(a, after, "{name}");
        }
        assert_eq!((ad, rm), (added, removed), "{name}");
        assert_eq!((meta.added, meta.removed), (added, removed), "{name}");
        let v = serde_json::to_value(&meta).unwrap();
        assert_eq!(decode_edit_file_meta(Some(&v)).unwrap(), meta, "{name}");
    }
}

#[test]
fn hunks_use_go_udiff_wire_names_and_line_numbers() {
    let meta = new_edit_file_meta("f", "1\n2\n3\n4\n5\n6\n7\n8\n9\n", "1\n2\n3\n4\nX\n6\n7\n8\n9\n").unwrap();
    let v = serde_json::to_value(&meta).unwrap();
    let h = &v["hunks"][0];
    assert_eq!(h["FromLine"], 2);
    assert_eq!(h["ToLine"], 2);
    assert_eq!(h["Lines"][0], serde_json::json!({"Kind": 2, "Content": "2\n"}));
    assert_eq!(h["Lines"].as_array().unwrap().len(), 8, "3 context + del + ins + 3 context");
}

#[test]
fn distant_edits_make_separate_hunks() {
    let before: String = (1..=30).map(|i| format!("{i}\n")).collect();
    let after: String = (1..=30).map(|i| match i { 2 => "two\n".to_string(), 28 => "twenty-eight\n".to_string(), _ => format!("{i}\n") }).collect();
    let meta = new_edit_file_meta("f", &before, &after).unwrap();
    assert_eq!(meta.hunks.as_ref().unwrap().len(), 2);
}

#[test]
fn apply_edits_rows() {
    assert_eq!(
        apply_edits("first\nsecond\nthird\n", &[edit("second\n", "intermediate\n"), edit("intermediate\n", "")]).unwrap(),
        "first\nthird\n"
    );
    assert_eq!(apply_edits("same\nsame\n", &[edit("same\nsame\n", "same\n")]).unwrap(), "same\n");
    let ambiguous = "Edit 1 failed: old text matches more than once; include more surrounding context so it matches exactly once";
    assert_eq!(apply_edits("same\nsame\n", &[edit("same\n", "")]).unwrap_err(), ambiguous);
    assert_eq!(apply_edits("header\nsame\nsame\nfooter\n", &[edit("\nsame\n", "\nother\n")]).unwrap_err(), ambiguous);
    assert_eq!(apply_edits("original", &[edit("", "injected")]).unwrap_err(), "Edit 1 failed: oldText must not be empty");
    assert_eq!(
        apply_edits("original", &[edit("original", "updated"), edit("absent", "")]).unwrap_err(),
        "Edit 2 failed: old text not found"
    );
}

#[test]
fn apply_edits_retries_with_crlf() {
    let got = apply_edits("a\r\nb\r\nc\r\n", &[edit("a\nb\n", "x\ny\n")]).unwrap();
    assert_eq!(got, "x\r\ny\r\nc\r\n");
}

#[test]
fn decode_rejects_missing_metadata() {
    for v in [serde_json::json!(null), serde_json::json!({}), serde_json::json!("invalid")] {
        assert!(decode_edit_file_meta(Some(&v)).is_none());
    }
    assert!(decode_edit_file_meta(None).is_none());
}

#[test]
fn count_matches_up_to_rows() {
    let rows = [
        ("abc", "x", 2, 0),
        ("abc", "b", 2, 1),
        ("a\nsame\nsame\nb", "\nsame\n", 2, 2),
        ("aaaa", "aa", 2, 2),
        ("aaaa", "aa", 10, 3),
        ("aaaa", "a", 1, 1),
        ("ééé", "éé", 10, 2),
    ];
    for (s, sub, limit, want) in rows {
        assert_eq!(count_matches_up_to(s, sub, limit), want, "{sub:?} in {s:?}");
    }
}

#[test]
fn densely_overlapping_rejected_quickly() {
    let content = "abc\n".repeat(4 << 20);
    let old = &content[..32 << 10];
    let start = std::time::Instant::now();
    assert!(apply_edits(&content, &[edit(old, "x")]).unwrap_err().contains("more than once"));
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn meta_bounds_serialized_diff() {
    let huge = "x".repeat(MAX_EDIT_FILE_META_BYTES);
    let before = format!("{huge}\nsmall\n");
    let after = format!("{huge}\nchanged\n");
    let meta = new_edit_file_meta("f", &before, &after).unwrap();
    assert!(meta.truncated);
    assert!(serde_json::to_vec(&meta).unwrap().len() <= MAX_EDIT_FILE_META_BYTES);
    assert_eq!((meta.added, meta.removed), (1, 1));
    assert!(meta.hunks.unwrap().iter().all(|h| h.lines.iter().all(|l| l.kind != OpKind::Equal)));
}

#[test]
fn meta_bounds_many_hunks() {
    let line = "y".repeat(1024);
    let before: String = (0..2000).map(|i| format!("{line}{i}\n\n\n\n\n\n\n")).collect();
    let after: String = (0..2000).map(|i| format!("{line}{i}!\n\n\n\n\n\n\n")).collect();
    let meta = new_edit_file_meta("f", &before, &after).unwrap();
    assert!(meta.truncated);
    assert!(serde_json::to_vec(&meta).unwrap().len() <= MAX_EDIT_FILE_META_BYTES);
}

#[test]
fn validate_read_file_range_rows() {
    assert!(validate_read_file_range(None, None).is_ok());
    assert!(validate_read_file_range(Some(1), Some(1)).is_ok());
    assert_eq!(validate_read_file_range(Some(0), None).unwrap_err(), "invalid line 0: line numbers are 1-based and must be >= 1");
    assert_eq!(validate_read_file_range(None, Some(-1)).unwrap_err(), "invalid limit -1: limit must be >= 1");
}

// Port of TestParseEditFileArgs.
#[test]
fn parse_edit_file_args_rows() {
    let ok = |input: &str, path: &str, edits: Vec<Edit>| {
        let got = parse_edit_file_args(input.as_bytes()).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(got.path, path, "{input}");
        assert_eq!(got.edits, edits, "{input}");
    };
    let err = |input: &str, want: &str| {
        let e = parse_edit_file_args(input.as_bytes()).unwrap_err();
        assert!(e.contains(want), "{input}: {e}");
    };
    let ab = || vec![edit("a", "b")];
    ok(r#"{"path": "test.txt", "edits": [{"oldText": "hello", "newText": "world"}]}"#, "test.txt", vec![edit("hello", "world")]);
    ok(r#"{"path": "test.txt", "edits": "[{\"oldText\": \"hello\", \"newText\": \"world\"}]"}"#, "test.txt", vec![edit("hello", "world")]);
    ok(r#"{"path": "f.go", "edits": "[{\"oldText\": \"a\", \"newText\": \"b\"}, {\"oldText\": \"c\", \"newText\": \"d\"}]"}"#, "f.go", vec![edit("a", "b"), edit("c", "d")]);
    // Go's message reads "invalid character"; serde's differs, the prefix is kept.
    err("not json at all", "failed to parse edit_file arguments");
    err(r#"{"path": "test.txt", "edits": 42}"#, "edits field is neither an array nor a JSON string");
    err(r#"{"path": "test.txt", "edits": "not valid json"}"#, "failed to parse double-serialized edits string");
    ok(r#"{"edits": "[{\"oldText\": \"a\", \"newText\": \"b\"}}]", "path": "docker-compose.yml"}"#, "docker-compose.yml", ab());
    ok(r#"{"path": "f.go", "edits": "[{\"oldText\": \"a\", \"newText\": \"b\"}]]"}"#, "f.go", ab());
    ok(r#"{"path": "f.go", "edits": "[{\"oldText\": \"a\", \"newText\": \"b\"}}, {\"oldText\": \"c\", \"newText\": \"d\"}]"}"#, "f.go", vec![edit("a", "b"), edit("c", "d")]);
    err(r#"{"path": "f.go", "edits": "[{\"oldText\": \"a\"}}, {\"newText\": \"b\"}]"}"#, "empty oldText");
    ok(r#"{"path": "/tmp/test.txt"}"#, "/tmp/test.txt", vec![]);
    ok(r#"{"path": "test.txt", "edits": null}"#, "test.txt", vec![]);
    ok(r#"{"edits": "[{\"oldText\": \"a\", \"newText\": \"b\"}]"}"#, "", ab());
    ok(r#"{"edits": [{"oldText": "a", "newText": "b"}]}"#, "", ab());
    ok(r#"{"path": "ci.yml", "edits": [{"oldText": "old", "newText": "new"}}]}"#, "ci.yml", vec![edit("old", "new")]);
    ok("{\"path\": \"ci.yml\", \"edits\": [{\"oldText\": \"old\", \"newText\": \"new\"}}]\n}", "ci.yml", vec![edit("old", "new")]);
    ok(r#"{"path": "build.sh", "edits": [{"oldText": "a", "newText": "b"}]]}"#, "build.sh", ab());
    ok("{\"path\": \"Dockerfile\", \"edits\": [{\"oldText\": \"a\", \"newText\": \"b\"}\\n]}", "Dockerfile", ab());
    ok(r#"{"path": "f.go", "edits": [{"oldText": "a", "newText": "b"},{\"oldText": "c", "newText": "d"}]}"#, "f.go", vec![edit("a", "b"), edit("c", "d")]);
    err(r#"{totally broken <<<>>>"#, "failed to parse edit_file arguments");
    err(r#"{"path": "target.txt", "edits": [{"oldText":\"", "newText": "INJECTED"}]}"#, "empty oldText");
    err(r#"{"path": "target.txt", "edits": "[{\"oldText\":\\\"\",\"newText\":\"INJECTED\"}]"}"#, "empty oldText");
    ok(r#"{"path": "target.txt", "edits": [{"oldText": "", "newText": "x"}]}"#, "target.txt", vec![edit("", "x")]);
}
