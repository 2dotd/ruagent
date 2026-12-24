//! Port of docker-agent `main.go`.

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    let mut io = ruagent_cli::Io {
        stdin: &mut stdin,
        stdout: &mut stdout,
        stderr: &mut stderr,
    };
    match ruagent_cli::execute(std::env::args().skip(1), &mut io) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // cobra prints "Error: <msg>" for every returned error.
            eprintln!("Error: {e}");
            ExitCode::from(u8::try_from(e.exit_code()).unwrap_or(1))
        }
    }
}
