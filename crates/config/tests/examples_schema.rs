//! Every docker-agent example (copied to testdata/examples) and
//! golang_developer.yaml must strictly parse and validate against `latest`.
//! The full Go `TestParseExamples` (through `Load`) lives in ruagent-configload.

use std::path::{Path, PathBuf};

use ruagent_config::latest;

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "node_modules") {
                collect(&p, out);
            }
        } else if p.extension().is_some_and(|e| e == "yaml" || e == "yml") {
            out.push(p);
        }
    }
}

fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

#[test]
fn every_example_parses_against_latest() {
    let mut files = Vec::new();
    collect(&testdata().join("examples"), &mut files);
    files.push(testdata().join("golang_developer.yaml"));
    files.sort();
    assert!(files.len() > 200, "examples not copied: {}", files.len());

    let mut failures = Vec::new();
    for f in &files {
        let data = std::fs::read(f).unwrap();
        match latest::parse(&data) {
            Ok(cfg) => {
                if cfg.agents.is_empty() {
                    failures.push(format!("{}: no agents", f.display()));
                    continue;
                }
                for a in cfg.agents.iter() {
                    if a.instruction.is_empty() && a.instruction_file.is_empty() {
                        failures.push(format!(
                            "{}: agent {} has no instruction",
                            f.display(),
                            a.name
                        ));
                    }
                }
            }
            Err(e) => failures.push(format!("{}: {e}", f.display())),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} failed:\n{}",
        failures.len(),
        files.len(),
        failures.join("\n")
    );
}

#[test]
fn examples_round_trip_through_yaml() {
    let mut files = Vec::new();
    collect(&testdata().join("examples"), &mut files);
    let mut failures = Vec::new();
    for f in &files {
        let cfg = latest::parse(&std::fs::read(f).unwrap()).unwrap();
        let out = serde_yaml::to_string(&cfg).unwrap();
        match latest::parse(out.as_bytes()) {
            Ok(back) if back == cfg => {}
            Ok(_) => failures.push(format!("{}: round-trip changed the config", f.display())),
            Err(e) => failures.push(format!("{}: re-parse failed: {e}\n{out}", f.display())),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Callers that bypass `latest::parse` and use serde_yaml directly must still
/// get merge keys resolved inside agents (ru-qa-unit itest).
#[test]
fn merge_keys_resolved_via_plain_serde_yaml() {
    let data = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/examples/yaml-anchors.yaml"),
    )
    .unwrap();
    let cfg: ruagent_config::latest::Config = serde_yaml::from_str(&data).unwrap();
    assert!(cfg.agents.lookup("documenter").is_some());
}
