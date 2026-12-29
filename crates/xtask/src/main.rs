//! `cargo xtask <command>`: repo automation ported from docker-agent
//! `lint/` and `scripts/*`. See `docs/port/xtask.md`.

mod lint;

use std::path::PathBuf;
use std::process::ExitCode;

fn usage() -> ExitCode {
    eprintln!("usage: cargo xtask <lint [--strict] [path...]>");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    let result = match cmd.as_str() {
        "lint" => run_lint(&args[1..]),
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
