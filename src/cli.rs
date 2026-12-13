//! The command line: `tooweak check [--diff <rev>] [PATH...]`, `--help` and `--version`.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

pub(crate) const USAGE: &str = "\
Usage: tooweak check [--diff <rev>] [PATH...]

Changes one expression at a time in the Python code under PATH (default: the current
directory), reruns the tests that executed it, and reports each change after which every
test still passed. Test files, conftest.py and `exclude` paths are never changed.

Options:
      --diff <rev>  Check only the changed lines since the merge base of <rev> and HEAD, and
                    the code that changed or new tests execute
  -h, --help        Print this help
  -V, --version     Print the version

Settings: [tool.tooweak] in ./pyproject.toml
  pytest   the test command as a list (default: [\"python\", \"-m\", \"pytest\"])
  exclude  paths that are never changed

A line ending in `# !TWK00N`, or below a comment line holding it, is not changed by rule TWK00N.

Exit codes: 0 the tests noticed every checked change, 1 they missed at least one,
2 no reliable answer (the reason is on stderr).";

/// Every option the parser accepts; the help text must name each.
#[cfg(test)]
pub(crate) const OPTIONS: [&str; 5] = ["--diff", "-h", "--help", "-V", "--version"];

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    Version,
    Check(Check),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Check {
    pub(crate) diff: Option<String>,
    pub(crate) paths: Vec<PathBuf>,
}

/// Parses the arguments after the program name.
///
/// # Errors
///
/// A message naming the argument that is unknown, misplaced or missing its value.
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut check = Check::default();
    let mut command = false;
    while let Some(arg) = args.next() {
        let text = arg.to_str().unwrap_or_default();
        match text {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "check" if !command => command = true,
            _ if !command => return Err(format!("unknown command `{}`", arg.display())),
            "--diff" => check.diff = Some(diff(check.diff.is_some(), args.next().as_deref())?),
            _ if text.starts_with("--diff=") => {
                let value = text.trim_start_matches("--diff=");
                check.diff = Some(diff(check.diff.is_some(), Some(OsStr::new(value)))?);
            }
            _ if text.starts_with('-') => {
                return Err(format!("unknown option `{}`", arg.display()));
            }
            _ => check.paths.push(arg.into()),
        }
    }
    if command {
        Ok(Command::Check(check))
    } else {
        Err("a command is required".into())
    }
}

fn diff(repeated: bool, value: Option<&OsStr>) -> Result<String, String> {
    match value.and_then(OsStr::to_str) {
        _ if repeated => Err("`--diff` given twice".into()),
        Some(rev) if !rev.is_empty() && !rev.starts_with('-') => Ok(rev.to_owned()),
        _ => Err("`--diff` needs a revision".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn help_and_version_anywhere_before_the_command() {
        assert_eq!(parsed(&["--help"]), Ok(Command::Help));
        assert_eq!(parsed(&["-h"]), Ok(Command::Help));
        assert_eq!(parsed(&["check", "--help"]), Ok(Command::Help));
        assert_eq!(parsed(&["-V"]), Ok(Command::Version));
        assert_eq!(parsed(&["--version"]), Ok(Command::Version));
    }

    #[test]
    fn check_takes_a_diff_and_paths() {
        assert_eq!(parsed(&["check"]), Ok(Command::Check(Check::default())));
        assert_eq!(
            parsed(&["check", "--diff", "main", "src/a.py", "src/b"]),
            Ok(Command::Check(Check {
                diff: Some("main".into()),
                paths: vec!["src/a.py".into(), "src/b".into()],
            }))
        );
        assert_eq!(
            parsed(&["check", "check"]),
            Ok(Command::Check(Check {
                diff: None,
                paths: vec!["check".into()],
            }))
        );
        assert_eq!(
            parsed(&["check", "src", "--diff=origin/main"]),
            Ok(Command::Check(Check {
                diff: Some("origin/main".into()),
                paths: vec!["src".into()],
            }))
        );
    }

    #[test]
    fn mistakes_name_the_argument() {
        for (args, named) in [
            (&["check", "--nope"][..], "`--nope`"),
            (&["check", "--diff"], "`--diff`"),
            (&["check", "--diff="], "`--diff`"),
            (&["check", "--diff=--octopus"], "`--diff`"),
            (&["check", "--diff", "a", "--diff", "b"], "`--diff`"),
            (&["run"], "`run`"),
            (&[], "command"),
        ] {
            let error = parsed(args).expect_err("an error");
            assert!(error.contains(named), "{args:?}: {error}");
        }
    }

    #[test]
    fn the_help_names_every_option() {
        for option in OPTIONS {
            assert!(USAGE.contains(option), "{option}");
        }
        for key in ["pytest", "exclude", "# !TWK00N"] {
            assert!(USAGE.contains(key), "{key}");
        }
    }
}
