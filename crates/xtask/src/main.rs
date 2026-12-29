//! `cargo xtask <command>`: repo automation ported from docker-agent
//! `lint/` and `scripts/*`. See `docs/port/xtask.md`.

mod gotestreport;
mod lint;

use std::path::PathBuf;
use std::process::ExitCode;

fn usage() -> ExitCode {
    eprintln!("usage: cargo xtask <lint [--strict] [path...] | gotestreport -out FILE>");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    let result = match cmd.as_str() {
        "lint" => run_lint(&args[1..]),
        "gotestreport" => run_gotestreport(&args[1..]),
        _ => return usage(),
    };
    match result {
        Ok(code) => code,
        Err(err) => {
            eprintln!("xtask {cmd}: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// Go `go run ./lint [path...]`: prints every offense; exits 1 when one is
/// not in `lint-baseline.txt` (or on any offense with `--strict`).
fn run_lint(args: &[String]) -> anyhow::Result<ExitCode> {
    let root = lint::repo_root();
    let strict = args.iter().any(|a| a == "--strict");
    let args: Vec<&String> = args.iter().filter(|a| *a != "--strict").collect();
    let paths: Vec<PathBuf> = if args.is_empty() {
        vec![PathBuf::from("crates")]
    } else {
        args.iter().map(PathBuf::from).collect()
    };
    let offenses = lint::run(&root, &paths, &lint::cops())?;
    for o in &offenses {
        println!("{o}");
    }
    let failing = if strict {
        offenses.len()
    } else {
        lint::new_offenses(&offenses, lint::BASELINE).len()
    };
    Ok(if failing == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Go `gotestreport -out FILE` (stdin: `go test -json` events).
fn run_gotestreport(args: &[String]) -> anyhow::Result<ExitCode> {
    let mut out = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.trim_start_matches('-').split_once('=') {
            Some(("out", v)) => out = Some(v.to_string()),
            None if a.trim_start_matches('-') == "out" => out = it.next().cloned(),
            _ => anyhow::bail!("flag provided but not defined: {a}"),
        }
    }
    let Some(out) = out.filter(|o| !o.is_empty()) else {
        eprintln!("gotestreport: -out is required");
        return Ok(ExitCode::from(2));
    };
    let summary = std::env::var_os("GITHUB_STEP_SUMMARY")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    gotestreport::run(
        &mut std::io::stdin().lock(),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
        std::path::Path::new(&out),
        summary.as_deref(),
    )?;
    Ok(ExitCode::SUCCESS)
}
