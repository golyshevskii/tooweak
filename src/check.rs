//! `tooweak check`: the baseline run, the choice of mutations, one verdict per mutation, the report.
//!
//! A mutation is first run against the tests that executed its span in the baseline. If they all
//! pass, the full test command runs with the same mutation, and only a mutation that survives
//! both, compiled by some test process, is reported.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::cli;
use crate::config::{self, Config};
use crate::diff::{self, FileChanges};
use crate::mutate::{self, Mutation};
use crate::run::{Ended, Mode, Outcome, Ran, Runner, Stop, TestInfo, Workspace};

/// The verdict on one mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Noticed,
    Survived,
    Unknown(String),
}

/// A mutation chosen for checking, with the tests that executed its span.
struct Place {
    path: PathBuf,
    /// The text the mutation's offsets refer to, shared by the places of one file.
    source: Rc<str>,
    mutation: Mutation,
    tests: Vec<String>,
}

/// The passing tests of the baseline and the lines each executed, by file.
type Coverage<'a> = BTreeMap<&'a Path, Vec<(&'a String, &'a BTreeSet<u32>)>>;

/// Runs the command and returns the exit code: `0`, `1` or `2`.
pub(crate) fn check(
    args: &cli::Check,
    interrupted: Arc<AtomicBool>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> u8 {
    match run(args, interrupted, out, err) {
        Ok(code) => code,
        Err(message) => {
            let _ = writeln!(err, "error: {message}");
            2
        }
    }
}

fn run(
    args: &cli::Check,
    interrupted: Arc<AtomicBool>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<u8, String> {
    let started = Instant::now();
    let dir = std::env::current_dir()
        .and_then(|dir| dir.canonicalize())
        .map_err(|error| format!("cannot read the current directory: {error}"))?;
    let config = config::load(&dir)?;
    let changes = match &args.diff {
        Some(rev) => {
            let changes = diff::changes(&dir, rev)?;
            if changes.is_empty() {
                writeln!(out, "nothing to check: no Python file changed since {rev}")
                    .map_err(|error| error.to_string())?;
                return Ok(0);
            }
            Some(changes)
        }
        None => None,
    };
    let files = candidates(&dir, &args.paths, &config)?;
    let workspace = Workspace::new()
        .map_err(|error| format!("cannot create a temporary directory: {error}"))?;
    let runner = Runner {
        command: &config.pytest,
        dir: &dir,
        workspace: &workspace,
        interrupted,
    };
    let baseline = runner
        .run(&Mode::Map { files: &files }, None)
        .map_err(stopped)?;
    let passed = baseline_tests(&baseline)?;
    let (places, unexecuted) = choose(&dir, &files, &baseline, &passed, changes.as_ref(), err)?;
    let timeout = timeout(baseline.elapsed);
    let everything: Vec<String> = passed.iter().cloned().collect();
    let progress = std::io::stderr().is_terminal();
    let (mut noticed, mut missed, mut unknown) = (0, 0, 0);
    for (index, place) in places.iter().enumerate() {
        let text = place.mutation.apply(&place.source);
        let label = format!(
            "{}:{}: {}",
            shown(&dir, &place.path),
            place.mutation.line,
            place.mutation.rule
        );
        if progress {
            let _ = writeln!(err, "[{}/{}] {label}", index + 1, places.len());
        }
        match judge(&runner, place, &text, timeout, &everything)? {
            Verdict::Noticed => noticed += 1,
            Verdict::Survived => {
                missed += 1;
                writeln!(out, "{}", finding(&label, &text, place))
                    .map_err(|error| error.to_string())?;
            }
            Verdict::Unknown(reason) => {
                unknown += 1;
                let _ = writeln!(err, "{label} no reliable answer: {reason}");
            }
        }
    }
    writeln!(
        out,
        "checked {} mutations: {noticed} noticed by the tests, {missed} not noticed, {unknown} \
         without a reliable answer; {unexecuted} not executed by any test; baseline {:.1}s, \
         total {:.1}s",
        places.len(),
        baseline.elapsed.as_secs_f64(),
        started.elapsed().as_secs_f64()
    )
    .map_err(|error| error.to_string())?;
    if runner.interrupted.load(Ordering::Relaxed) {
        return Err(stopped(Stop::Interrupted));
    }
    exit_code(noticed, missed, unknown)
}

/// `1` with a finding, `0` without; an error when every checked mutation went without an answer.
fn exit_code(noticed: usize, missed: usize, unknown: usize) -> Result<u8, String> {
    if unknown > 0 && noticed + missed == 0 {
        return Err("no checked mutation got a reliable answer".into());
    }
    Ok(u8::from(missed > 0))
}

/// The mapped tests first; only a mutation they all pass with meets the full command.
fn judge(
    runner: &Runner<'_>,
    place: &Place,
    text: &str,
    timeout: Duration,
    everything: &[String],
) -> Result<Verdict, String> {
    let mapped = runner
        .run(
            &mutant(&place.path, text, Some(&place.tests)),
            Some(timeout),
        )
        .map_err(stopped)?;
    let first = verdict(&mapped, &place.tests);
    if first != Verdict::Survived {
        return Ok(first);
    }
    let full = runner
        .run(&mutant(&place.path, text, None), Some(timeout))
        .map_err(stopped)?;
    Ok(verdict(&full, everything))
}

/// The mutations to check, with the tests that executed each, and how many no test executed.
///
/// With `changes`, only a mutation on a changed line or executed by a changed test is chosen.
fn choose(
    dir: &Path,
    files: &[PathBuf],
    baseline: &Ran,
    passed: &BTreeSet<String>,
    changes: Option<&BTreeMap<PathBuf, FileChanges>>,
    err: &mut impl Write,
) -> Result<(Vec<Place>, usize), String> {
    let tests_changed = changes.map(|changes| changed_tests(&baseline.tests, changes));
    let mut coverage: Coverage<'_> = BTreeMap::new();
    for (test, files) in baseline
        .lines
        .iter()
        .filter(|(test, _)| passed.contains(*test))
    {
        for (path, lines) in files {
            coverage.entry(path).or_default().push((test, lines));
        }
    }
    let mut places = Vec::new();
    let mut unexecuted = 0;
    let code_files = files.iter().filter(|file| {
        !baseline.tests.values().any(|test| &test.path == *file)
            && !baseline.testpaths.iter().any(|root| file.starts_with(root))
    });
    for path in code_files {
        let executed = coverage.get(path.as_path()).map_or(&[][..], Vec::as_slice);
        if let (Some(changes), Some(tests_changed)) = (changes, &tests_changed) {
            let touched = executed
                .iter()
                .any(|(test, _)| tests_changed.contains(*test));
            if !changes.contains_key(path) && !touched {
                continue;
            }
        }
        let source: Rc<str> = match fs::read(path).map(String::from_utf8) {
            Ok(Ok(source)) => source.into(),
            Ok(Err(_)) => {
                let _ = writeln!(err, "warning: {} skipped: not UTF-8", shown(dir, path));
                continue;
            }
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        let found = match mutate::mutations(&source) {
            Ok(found) => found,
            Err(error) => {
                let _ = writeln!(err, "warning: {} skipped: {error}", shown(dir, path));
                continue;
            }
        };
        for mutation in found {
            let tests = covering(executed, mutation.span);
            let chosen = match (changes, &tests_changed) {
                (Some(changes), Some(tests_changed)) => {
                    changes
                        .get(path)
                        .is_some_and(|file| file.touches(mutation.span, false))
                        || tests.iter().any(|test| tests_changed.contains(test))
                }
                _ => true,
            };
            if chosen && tests.is_empty() {
                unexecuted += 1;
            } else if chosen {
                places.push(Place {
                    path: path.clone(),
                    source: Rc::clone(&source),
                    mutation,
                    tests,
                });
            }
        }
    }
    Ok((places, unexecuted))
}

/// The limit on one mutant run: ten seconds plus twice the baseline.
fn timeout(baseline: Duration) -> Duration {
    Duration::from_secs(10) + baseline * 2
}

fn mutant<'a>(path: &'a Path, text: &'a str, select: Option<&'a [String]>) -> Mode<'a> {
    Mode::Mutant {
        target: path,
        text,
        select,
    }
}

fn stopped(stop: Stop) -> String {
    match stop {
        Stop::Interrupted => "interrupted; the test processes were killed".into(),
        Stop::Failed(message) => message,
    }
}

/// The tests that passed without any mutation.
///
/// # Errors
///
/// A message with the reason and the command's last output lines when the baseline is not green.
fn baseline_tests(baseline: &Ran) -> Result<BTreeSet<String>, String> {
    let ended = match baseline.ended {
        Some(Ended::Exited(Some(code))) => format!("exit code {code}"),
        _ => "a signal".into(),
    };
    if !baseline.recorded {
        let unreadable = baseline
            .unreadable
            .as_ref()
            .map(|reason| format!("; the plugin's record did not parse: {reason}"))
            .unwrap_or_default();
        return Err(format!(
            "the test command ended with {ended} before pytest finished a session{unreadable}:\n{}",
            baseline.output
        ));
    }
    if baseline.outcomes.is_empty() {
        return Err(format!("pytest collected no tests:\n{}", baseline.output));
    }
    if !completed(baseline) {
        return Err(format!(
            "the test command ended with {ended}, not as a finished pytest session:\n{}",
            baseline.output
        ));
    }
    if !baseline.errors.is_empty() {
        return Err(format!(
            "pytest could not collect {}:\n{}",
            baseline.errors.join(", "),
            baseline.output
        ));
    }
    let failed: Vec<&str> = baseline
        .outcomes
        .iter()
        .filter(|(_, outcome)| **outcome == Outcome::Failed)
        .map(|(test, _)| test.as_str())
        .collect();
    if !failed.is_empty() {
        return Err(format!(
            "{} tests fail without any mutation, so no mutation can be judged: {}",
            failed.len(),
            failed
                .iter()
                .take(5)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let passed: BTreeSet<String> = baseline
        .outcomes
        .iter()
        .filter(|(_, outcome)| **outcome == Outcome::Passed)
        .map(|(test, _)| test.clone())
        .collect();
    if passed.is_empty() {
        return Err("no test passed: every collected test was skipped".into());
    }
    Ok(passed)
}

/// The tests in `executed` that ran a line of `span`, in node id order.
fn covering(executed: &[(&String, &BTreeSet<u32>)], span: (u32, u32)) -> Vec<String> {
    executed
        .iter()
        .filter(|(_, lines)| lines.range(span.0..=span.1).next().is_some())
        .map(|(test, _)| (*test).clone())
        .collect()
}

/// Tests whose function a change touches, and every test of a file changed outside its tests.
fn changed_tests(
    tests: &BTreeMap<String, TestInfo>,
    changes: &BTreeMap<PathBuf, FileChanges>,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (path, file) in changes {
        let here: Vec<(&String, Option<(u32, u32)>)> = tests
            .iter()
            .filter(|(_, test)| &test.path == path)
            .map(|(id, test)| (id, test.span))
            .collect();
        let inside = |first: u32, last: u32| {
            here.iter()
                .any(|(_, span)| span.is_some_and(|span| span.0 <= first && last <= span.1))
        };
        let outside = file.lines.iter().any(|&(first, last)| !inside(first, last))
            || file
                .deleted_after
                .iter()
                .any(|&line| !inside(line.max(1), line.max(1)));
        for (id, span) in &here {
            if outside || span.is_some_and(|span| file.touches(span, true)) {
                found.insert((*id).clone());
            }
        }
    }
    found
}

/// Whether pytest ended on its own with exit code `0` or `1`: tests ran, some may have failed.
fn completed(ran: &Ran) -> bool {
    matches!(ran.ended, Some(Ended::Exited(Some(0 | 1))))
}

/// The verdict of one run that expected every test in `expected` to run.
fn verdict(ran: &Ran, expected: &[String]) -> Verdict {
    if ran.ended == Some(Ended::TimedOut) {
        return Verdict::Unknown("timed out, the test processes were killed".into());
    }
    if !ran.errors.is_empty() {
        return Verdict::Unknown(format!(
            "pytest could not collect {}",
            ran.errors.join(", ")
        ));
    }
    if ran
        .outcomes
        .values()
        .any(|outcome| *outcome == Outcome::Failed)
    {
        return Verdict::Noticed;
    }
    if !completed(ran) {
        let last = ran.output.lines().last().unwrap_or_default();
        return Verdict::Unknown(format!("pytest did not finish its session: {last}"));
    }
    let missing = expected
        .iter()
        .filter(|test| ran.outcomes.get(*test) != Some(&Outcome::Passed))
        .count();
    if missing > 0 {
        let last = ran.output.lines().last().unwrap_or_default();
        return Verdict::Unknown(format!(
            "{missing} expected tests did not pass or run: {last}"
        ));
    }
    if !ran.compiled {
        return Verdict::Unknown("no test process compiled the mutated file".into());
    }
    Verdict::Survived
}

fn finding(label: &str, mutated: &str, place: &Place) -> String {
    let index = place.mutation.line as usize - 1;
    let before = place.source.lines().nth(index).unwrap_or_default().trim();
    let after = mutated.lines().nth(index).unwrap_or_default().trim();
    let mut text =
        format!("{label} the tests passed with this change\n  - {before}\n  + {after}\n");
    let shown = place.tests.len().min(3);
    let _ = write!(text, "  executed by: {}", place.tests[..shown].join(", "));
    if place.tests.len() > shown {
        let _ = write!(text, " and {} more", place.tests.len() - shown);
    }
    text
}

fn shown(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir).unwrap_or(path).display().to_string()
}

/// The Python files under `paths` that may be mutated, canonical and sorted.
///
/// # Errors
///
/// A message naming a path that does not exist.
fn candidates(dir: &Path, paths: &[PathBuf], config: &Config) -> Result<Vec<PathBuf>, String> {
    let exclude: Vec<PathBuf> = config
        .exclude
        .iter()
        .map(|path| {
            dir.join(path)
                .canonicalize()
                .unwrap_or_else(|_| dir.join(path))
        })
        .collect();
    let roots = if paths.is_empty() {
        vec![dir.to_path_buf()]
    } else {
        paths
            .iter()
            .map(|path| {
                dir.join(path)
                    .canonicalize()
                    .map_err(|error| format!("{}: {error}", path.display()))
            })
            .collect::<Result<_, _>>()?
    };
    let mut found = BTreeSet::new();
    for root in roots {
        walk(&root, &mut found, true);
    }
    Ok(found
        .into_iter()
        .filter(|file| !exclude.iter().any(|excluded| file.starts_with(excluded)))
        .filter(|file| !is_test_file(file.strip_prefix(dir).unwrap_or(file)))
        .collect())
}

/// Skips hidden directories, `__pycache__`, `node_modules` and virtual environments below `root`.
fn walk(path: &Path, found: &mut BTreeSet<PathBuf>, root: bool) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if path.is_file() {
        if let (true, Ok(real)) = (
            path.extension().is_some_and(|ext| ext == "py"),
            path.canonicalize(),
        ) {
            found.insert(real);
        }
        return;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let skipped = name.starts_with('.')
        || name == "__pycache__"
        || name == "node_modules"
        || path.join("pyvenv.cfg").exists();
    if !meta.is_dir() || (skipped && !root) {
        return;
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            walk(&entry.path(), found, false);
        }
    }
}

/// `conftest.py`, pytest's default test file names, and anything under `tests/` or `test/`.
fn is_test_file(relative: &Path) -> bool {
    let name = relative.file_name().unwrap_or_default().to_string_lossy();
    name == "conftest.py"
        || name.starts_with("test_")
        || name.ends_with("_test.py")
        || relative
            .parent()
            .into_iter()
            .flat_map(Path::components)
            .any(|part| part.as_os_str() == "tests" || part.as_os_str() == "test")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(outcomes: &[(&str, Outcome)], compiled: bool, ended: Ended) -> Ran {
        Ran {
            ended: Some(ended),
            recorded: true,
            outcomes: outcomes
                .iter()
                .map(|(test, outcome)| ((*test).to_owned(), *outcome))
                .collect(),
            compiled,
            ..Ran::default()
        }
    }

    #[test]
    fn a_finding_names_three_tests_and_counts_the_rest() {
        let place = Place {
            path: PathBuf::from("a.py"),
            source: "x = a or b\n".into(),
            mutation: mutate::mutations("x = a or b\n").expect("parses").remove(0),
            tests: ["t1", "t2", "t3", "t4", "t5"].map(String::from).to_vec(),
        };
        assert_eq!(
            finding("a.py:1: TWK004", "x = b\n", &place),
            "a.py:1: TWK004 the tests passed with this change\n  - x = a or b\n  + x = b\n  executed by: t1, t2, t3 and 2 more"
        );
    }

    #[test]
    fn unanswered_mutations_change_the_exit_code_only_when_nothing_else_answered() {
        assert_eq!(exit_code(0, 1, 9), Ok(1));
        assert_eq!(exit_code(9, 0, 1), Ok(0));
        assert!(exit_code(0, 0, 3).is_err());
        assert_eq!(exit_code(0, 0, 0), Ok(0));
    }

    #[test]
    fn the_mutant_limit_is_ten_seconds_plus_twice_the_baseline() {
        assert_eq!(timeout(Duration::from_secs(3)), Duration::from_secs(16));
    }

    #[test]
    fn verdicts_follow_the_outcomes() {
        let expected = ["a".to_owned(), "b".to_owned()];
        let exited = Ended::Exited(Some(1));
        let pass = Outcome::Passed;
        assert_eq!(
            verdict(&ran(&[("a", pass), ("b", pass)], true, exited), &expected),
            Verdict::Survived
        );
        assert_eq!(
            verdict(
                &ran(&[("a", pass), ("c", Outcome::Failed)], true, exited),
                &expected
            ),
            Verdict::Noticed
        );
        let collection = Ran {
            errors: vec!["tests/test_x.py".into()],
            ..ran(&[("a", pass), ("b", pass)], true, exited)
        };
        for unreliable in [
            collection,
            ran(&[("a", pass), ("b", pass)], true, Ended::Exited(Some(3))),
            ran(&[("a", pass), ("b", pass)], true, Ended::Exited(None)),
            ran(&[("a", pass), ("b", pass)], true, Ended::TimedOut),
            ran(&[("a", pass), ("b", Outcome::Skipped)], true, exited),
            ran(&[("a", pass)], true, exited),
            ran(&[("a", pass), ("b", pass)], false, exited),
        ] {
            assert!(
                matches!(verdict(&unreliable, &expected), Verdict::Unknown(_)),
                "{unreliable:?}"
            );
        }
    }

    #[test]
    fn test_files_are_recognised_by_name_and_directory() {
        for test in [
            "conftest.py",
            "src/conftest.py",
            "test_a.py",
            "a_test.py",
            "tests/helpers.py",
            "src/test/data.py",
        ] {
            assert!(is_test_file(Path::new(test)), "{test}");
        }
        for code in [
            "a.py",
            "src/testing.py",
            "contest.py",
            "tests.py",
            "attest/a.py",
        ] {
            assert!(!is_test_file(Path::new(code)), "{code}");
        }
    }

    #[test]
    fn the_walk_skips_tests_caches_hidden_and_virtual_environment_directories() {
        let root = tempfile::tempdir().expect("a temp dir");
        let dir = root.path().join(".project");
        for file in [
            "src/a.py",
            "src/b.txt",
            "src/gen/g.py",
            "src/__pycache__/c.py",
            "src/.hidden/d.py",
            "node_modules/e.py",
            "venv/lib/f.py",
            "tests/test_h.py",
        ] {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().expect("a parent")).expect("created");
            fs::write(path, "").expect("written");
        }
        fs::write(dir.join("venv/pyvenv.cfg"), "").expect("written");
        let config = Config {
            exclude: vec!["src/gen".into()],
            ..Config::default()
        };
        let dir = dir.canonicalize().expect("canonical");
        let found = candidates(&dir, &[], &config).expect("walked");
        assert_eq!(found, [dir.join("src/a.py")]);
        assert_eq!(
            candidates(&dir, &["src/gen/g.py".into()], &Config::default()).expect("walked"),
            [dir.join("src/gen/g.py")]
        );
        assert!(candidates(&dir, &["missing".into()], &config).is_err());
    }
}
