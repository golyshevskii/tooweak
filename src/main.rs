//! The `tooweak` executable.

use std::io::{self, Write};
use std::process::ExitCode;

const USAGE: &str = "\
Usage: tooweak [OPTIONS]

Options:
  -h, --help     Print this help
  -V, --version  Print the version

No commands exist yet: `tooweak check` is in development.";

/// Exit codes: `0` for `--help` and `--version`, `2` for anything the executable cannot do.
///
/// A stdout whose reader went away (`tooweak --help | head -0`) is success, not a panic.
fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let text = match first.as_deref().and_then(|arg| arg.to_str()) {
        Some("-h" | "--help") => format!("{USAGE}\n"),
        Some("-V" | "--version") => format!("tooweak {}\n", env!("CARGO_PKG_VERSION")),
        _ => {
            if let Some(arg) = first {
                eprintln!("error: unexpected argument `{}`\n", arg.display());
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: cannot write to stdout: {error}");
            ExitCode::from(2)
        }
    }
}
