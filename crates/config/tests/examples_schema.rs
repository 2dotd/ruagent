//! Every docker-agent example (copied to testdata/examples) and
//! golang_developer.yaml must strictly parse and validate against `latest`.
//! The full Go `TestParseExamples` (through `Load`) lives in ruagent-configload.

use std::path::{Path, PathBuf};

use ruagent_config::{hcl, latest};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "node_modules") {
                collect(&p, out);
            }
        } else if p
            .extension()
            .is_some_and(|e| e == "yaml" || e == "yml" || e == "hcl")
        {
            out.push(p);
        }
    }
}

/// Go `Load(hcl.NewSource(NewFileSource(file)))`'s read step: `.hcl`
/// examples are converted to YAML before parsing.
fn read_example(f: &Path) -> Vec<u8> {
    let data = std::fs::read(f).unwrap();
    hcl::read_source(&f.display().to_string(), data)
        .unwrap_or_else(|e| panic!("{}: {e}", f.display()))
}

fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

#[test]
fn every_example_parses_against_latest() {
    let mut files = Vec::new();
    collect(&testdata().join("examples"), &mut files);
    files.sort();
    assert!(files.len() > 200, "examples not copied: {}", files.len());

    let mut failures = Vec::new();
    for f in &files {
        let data = read_example(f);
        match latest::parse(&data) {
            Ok(cfg) => {
                if cfg.agents.is_empty() {
                    failures.push(format!("{}: no agents", f.display()));
                    continue;
                }
                // Go: `require.NotEmpty(t, cfg.Agents.First().Description)`.
                if cfg.agents.first().description.is_empty() {
                    failures.push(format!("{}: first agent has no description", f.display()));
                }
                for a in cfg.agents.iter() {
                    // Go: agents without a harness must declare a model.
                    if a.harness.is_none() && a.model.is_empty() {
                        failures.push(format!("{}: agent {} has no model", f.display(), a.name));
                    }
                    if a.instruction.is_empty() && a.instruction_file.is_empty() {
                        failures.push(format!(
                            "{}: agent {} has no instruction",
                            f.display(),
                            a.name
                        ));
                    }
                }
                // Go: every model must declare provider/model, except
                // first_available selectors resolved from credentials at load.
                for (name, m) in &cfg.models {
                    if m.is_first_available() {
                        continue;
                    }
                    if m.provider.is_empty() || m.model.is_empty() {
                        failures.push(format!(
                            "{}: model {name} has no provider/model",
                            f.display()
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

    // golang_developer.yaml is an extra Rust pin (Go's collectExamples only
    // walks examples/), so it keeps the original lighter checks: its
    // `extramax` entry is a comma-separated model composition resolved at
    // Load time, which parse-level provider/model checks cannot see.
    let dev = testdata().join("golang_developer.yaml");
    let cfg = latest::parse(&std::fs::read(&dev).unwrap()).unwrap();
    assert!(!cfg.agents.is_empty(), "golang_developer.yaml: no agents");
    for a in cfg.agents.iter() {
        assert!(
            !a.instruction.is_empty() || !a.instruction_file.is_empty(),
            "golang_developer.yaml: agent {} has no instruction",
            a.name
        );
    }
}

#[test]
fn examples_round_trip_through_yaml() {
    let mut files = Vec::new();
    collect(&testdata().join("examples"), &mut files);
    let mut failures = Vec::new();
    for f in &files {
        let cfg = latest::parse(&read_example(f)).unwrap();
        let out = serde_yaml::to_string(&cfg).unwrap();
        match latest::parse(out.as_bytes()) {
            Ok(back) if back == cfg => {}
            Ok(_) => failures.push(format!("{}: round-trip changed the config", f.display())),
            Err(e) => failures.push(format!("{}: re-parse failed: {e}\n{out}", f.display())),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// TestHCLExamplesMatchYAML — every `.hcl` example must produce the same
/// config as its `.yaml` sibling. Adapted: Go compares `Load` results; the
/// schema crate compares `latest::parse` results (the HCL → YAML step is the
/// only difference between the two inputs).
#[test]
fn hcl_examples_match_yaml() {
    let mut files = Vec::new();
    collect(&testdata().join("examples"), &mut files);
    files.sort();
    let mut compared = 0;
    for f in files
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "hcl"))
    {
        let yaml_file = f.with_extension("yaml");
        if !yaml_file.exists() {
            continue;
        }
        let from_hcl = latest::parse(&read_example(f)).unwrap();
        let from_yaml = latest::parse(&std::fs::read(&yaml_file).unwrap()).unwrap();
        pretty_assertions::assert_eq!(
            from_yaml,
            from_hcl,
            "HCL config {} differs from YAML sibling",
            f.display()
        );
        compared += 1;
    }
    assert!(
        compared >= 2,
        "expected gopher/pirate HCL examples, compared {compared}"
    );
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

/// Go `Load(ctx, NewBytesSource(name, data), WithVersions(legacy.Register))`:
/// versioned strict parse → ordered migrations → latest-config validation.
fn load_with_versions(data: &str) -> ruagent_config::Result<latest::Config> {
    let (parsers, upgraders) =
        ruagent_config::versions::versions(Some(ruagent_config::legacy::register));
    let version = ruagent_config::strict::parse_document(data.as_bytes())
        .ok()
        .and_then(|d| {
            d.get("version")
                .and_then(|v| v.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| latest::VERSION.to_string());
    let mut parsed = parsers[&version](data.as_bytes())?;
    for upgrade in &upgraders {
        parsed = upgrade(parsed, data.as_bytes())?;
    }
    let cfg = match parsed {
        ruagent_config::versions::Parsed::Latest(c) => *c,
        ruagent_config::versions::Parsed::Legacy { version, .. } => {
            panic!("stuck at v{version}")
        }
    };
    cfg.validate()?;
    Ok(cfg)
}

// Port of Go TestLoadOpenAPIMaxOutputBytes (pkg/config/schema_test.go), all 5
// rows: the openapi toolset's `max_output_bytes` survives Load (latest and
// legacy v15) with its value, and a negative value is rejected with Go's
// message. The schema-file assertions of the neighbouring
// TestJsonSchemaOpenAPIMaxOutputBytes are blocked on the unported
// agent-schema.json validator (see docs/port/config.md).
#[test]
fn load_openapi_max_output_bytes() {
    let cases: &[(&str, &str, Option<i64>, Option<&str>)] = &[
        // (name, extra yaml, expected value, expected error substring)
        ("latest omitted", "", None, None),
        ("legacy omitted", "version: \"15\"\n", None, None),
        ("disabled", "        max_output_bytes: 0\n", Some(0), None),
        (
            "positive",
            "        max_output_bytes: 1024\n",
            Some(1024),
            None,
        ),
        (
            "negative",
            "        max_output_bytes: -1\n",
            None,
            Some("max_output_bytes must not be negative"),
        ),
    ];
    for (name, extra, want, want_err) in cases {
        let mut data = String::from(
            "agents:\n  root:\n    model: openai/gpt-4o\n    toolsets:\n      - type: openapi\n        url: https://api.example.com/spec.yaml\n",
        );
        data.push_str(extra);
        match load_with_versions(&data) {
            Ok(cfg) => {
                assert!(
                    want_err.is_none(),
                    "{name}: unexpected error would have been expected"
                );
                assert_eq!(cfg.agents.len(), 1, "{name}");
                assert_eq!(cfg.agents[0].toolsets.len(), 1, "{name}");
                assert_eq!(cfg.agents[0].toolsets[0].max_output_bytes, *want, "{name}");
            }
            Err(e) => {
                let want_err = want_err.unwrap_or_else(|| panic!("{name}: unexpected error: {e}"));
                assert!(e.to_string().contains(want_err), "{name}: {e}");
            }
        }
    }
}

// Adapted port of Go TestJsonSchemaRejectsNonPositiveContextWindow
// (pkg/config/schema_test.go). Go enforces the bounds through
// agent-schema.json; ruagent has no JSON-schema layer, so the same
// accept/reject behavior is pinned through `latest::parse` validation
// (context_window must be a positive integer).
#[test]
fn context_window_non_positive_rejected_via_parse() {
    let base =
        "models:\n  m:\n    provider: openai\n    model: gpt-4o\n    context_window: {value}\n\
agents:\n  root:\n    model: m\n    instruction: hi\n";
    for (value, valid) in [
        ("32768", true),
        ("0", false),
        ("-1", false),
        ("\"big\"", false),
    ] {
        let src = base.replace("{value}", value);
        let result = latest::parse(src.as_bytes());
        assert_eq!(result.is_ok(), valid, "context_window {value}: {result:?}");
    }
}
