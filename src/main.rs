//! The `tooweak` executable.

#[cfg(not(unix))]
compile_error!("tooweak runs on macOS and Linux only");

mod check;
mod cli;
mod config;
mod diff;
mod fork;
mod mutate;
mod run;

use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use cli::Command;

/// Exit codes: `0` and `1` from `check`, `0` for `--help` and `--version`, `2` for any error.
///
/// SIGINT, SIGTERM or SIGHUP stops the check and kills its tests; a second one changes nothing.
fn main() -> ExitCode {
    let text = match cli::parse(std::env::args_os().skip(1)) {
        Ok(Command::Help) => format!("{}\n", cli::USAGE),
        Ok(Command::Version) => format!("tooweak {}\n", env!("CARGO_PKG_VERSION")),
        Ok(Command::Check(args)) => {
            // `timeout` and a wrapper like `uv run` can send two signals at once, and an exit before the
            // kill would leave the tests running.
            let interrupted = Arc::new(AtomicBool::new(false));
            for signal in [
                signal_hook::consts::SIGINT,
                signal_hook::consts::SIGTERM,
                signal_hook::consts::SIGHUP,
            ] {
                if let Err(error) = signal_hook::flag::register(signal, Arc::clone(&interrupted)) {
                    eprintln!("error: cannot handle signal {signal}: {error}");
                    return ExitCode::from(2);
                }
            }
            let code = check::check(
                &args,
                &interrupted,
                &mut io::stdout().lock(),
                &mut io::stderr().lock(),
            );
            return ExitCode::from(code);
        }
        Err(error) => {
            eprintln!("error: {error}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => ExitCode::SUCCESS,
        // The reader went away, as in `tooweak --help | head -0`.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: cannot write to stdout: {error}");
            ExitCode::from(2)
        }
    }
}
