//! The command line: `tooweak check [--diff <rev> [--diff-only]] [--jobs <n>] [PATH...]`, `--help`
//! and `--version`.

use std::ffi::{OsStr, OsString};
use std::num::NonZeroUsize;
use std::path::PathBuf;

pub(crate) const USAGE: &str = "\
Usage: tooweak check [--diff <rev> [--diff-only]] [--jobs <n>] [PATH...]

Changes one expression at a time in the Python code under PATH (default: the current
directory), reruns the tests that executed it, and reports each change after which every
test still passed. Test files, conftest.py and `exclude` paths are never changed.

Options:
      --diff <rev>  Check only the changed lines since the merge base of <rev> and HEAD, then
                    the code that changed or new tests execute
      --diff-only
                    With --diff, stop after the changed lines; the exit code is about them alone
      --jobs <n>    Check <n> mutations at once, each in its own test run (default: 1); the
                    tests must not share ports or files between runs
  -h, --help        Print this help
  -V, --version     Print the version

Settings: [tool.tooweak] in ./pyproject.toml
  pytest     the test command as a list (default: [\"python\", \"-m\", \"pytest\"])
  exclude    files and directories that are never changed; each must exist
  fast-mode  start pytest once and check each change in a copy of it (default: true)
  diff-only  add --diff-only to every check with --diff (default: false)

A line ending in `# !TWK0NN`, or below a comment line holding it, is not changed by rule TWK0NN.

Exit codes: 0 no change went unnoticed, 1 at least one did,
2 the check failed or no change got a reliable answer (the reason is on stderr).";

/// Every option the parser accepts; the help text must name each.
#[cfg(test)]
pub(crate) const OPTIONS: [&str; 7] = [
    "--diff",
    "--diff-only",
    "--jobs",
    "-h",
    "--help",
    "-V",
    "--version",
];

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
    /// Whether to leave out the code that only changed tests execute.
    pub(crate) diff_only: bool,
    /// How many mutations to check at once; `None` means one.
    pub(crate) jobs: Option<NonZeroUsize>,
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
            _ if let Some(value) = text.strip_prefix("--diff=") => {
                check.diff = Some(diff(check.diff.is_some(), Some(OsStr::new(value)))?);
            }
            "--jobs" => check.jobs = Some(jobs(check.jobs.is_some(), args.next().as_deref())?),
            _ if let Some(value) = text.strip_prefix("--jobs=") => {
                check.jobs = Some(jobs(check.jobs.is_some(), Some(OsStr::new(value)))?);
            }
            "--diff-only" => check.diff_only = true,
            _ if text.starts_with('-') => {
                return Err(format!("unknown option `{}`", arg.display()));
            }
            _ => check.paths.push(arg.into()),
        }
    }
    if !command {
        return Err("a command is required".into());
    }
    if check.diff_only && check.diff.is_none() {
        return Err("`--diff-only` needs `--diff`".into());
    }
    Ok(Command::Check(check))
}

fn diff(repeated: bool, value: Option<&OsStr>) -> Result<String, String> {
    match value.and_then(OsStr::to_str) {
        _ if repeated => Err("`--diff` given twice".into()),
        Some(rev) if !rev.is_empty() && !rev.starts_with('-') => Ok(rev.to_owned()),
        _ => Err("`--diff` needs a revision".into()),
    }
}

fn jobs(repeated: bool, value: Option<&OsStr>) -> Result<NonZeroUsize, String> {
    if repeated {
        return Err("`--jobs` given twice".into());
    }
    value
        .and_then(OsStr::to_str)
        .and_then(|number| number.parse().ok())
        .ok_or_else(|| "`--jobs` needs a whole number of at least 1".into())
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
                ..Check::default()
            }))
        );
        assert_eq!(
            parsed(&["check", "check"]),
            Ok(Command::Check(Check {
                paths: vec!["check".into()],
                ..Check::default()
            }))
        );
        assert_eq!(
            parsed(&["check", "src", "--diff=origin/main"]),
            Ok(Command::Check(Check {
                diff: Some("origin/main".into()),
                paths: vec!["src".into()],
                ..Check::default()
            }))
        );
    }

    #[test]
    fn diff_only_goes_with_diff_in_any_order() {
        let whole = Command::Check(Check {
            diff: Some("main".into()),
            diff_only: true,
            paths: vec!["src".into()],
            jobs: NonZeroUsize::new(2),
        });
        for args in [
            &["check", "--diff", "main", "--diff-only", "--jobs=2", "src"][..],
            &["check", "--diff-only", "src", "--jobs", "2", "--diff=main"],
            &[
                "check",
                "--diff-only",
                "src",
                "--jobs=2",
                "--diff-only",
                "--diff=main",
            ],
        ] {
            assert_eq!(parsed(args).as_ref(), Ok(&whole), "{args:?}");
        }
        let error = parsed(&["check", "--diff-only"]).expect_err("an error");
        assert_eq!(error, "`--diff-only` needs `--diff`");
    }

    #[test]
    fn check_takes_a_number_of_jobs() {
        let jobs = |args: &[&str]| match parsed(args) {
            Ok(Command::Check(check)) => check.jobs,
            other => panic!("{other:?}"),
        };
        assert_eq!(jobs(&["check"]), None);
        assert_eq!(jobs(&["check", "--jobs", "4"]), NonZeroUsize::new(4));
        assert_eq!(jobs(&["check", "src", "--jobs=2"]), NonZeroUsize::new(2));
    }

    #[test]
    fn mistakes_name_the_argument() {
        for (args, named) in [
            (&["check", "--nope"][..], "`--nope`"),
            (&["check", "--diff"], "`--diff`"),
            (&["check", "--diff="], "`--diff`"),
            (&["check", "--diff=--octopus"], "`--diff`"),
            (&["check", "--diff", "a", "--diff", "b"], "`--diff`"),
            (&["check", "--jobs"], "`--jobs`"),
            (&["check", "--jobs", "0"], "`--jobs`"),
            (&["check", "--jobs=x"], "`--jobs`"),
            (&["check", "--jobs=--jobs=1"], "`--jobs`"),
            (&["check", "--diff=--diff=main"], "`--diff`"),
            (&["check", "--jobs", "-1"], "`--jobs`"),
            (&["check", "--jobs", "2", "--jobs", "3"], "`--jobs`"),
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
            let mut words = USAGE.split_ascii_whitespace();
            assert!(
                words.any(|word| word.trim_end_matches(',') == option),
                "{option}"
            );
        }
        for key in ["pytest", "exclude", "# !TWK0NN"] {
            assert!(USAGE.contains(key), "{key}");
        }
    }
}
