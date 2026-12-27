//! The runs without a mutation: the first one, and those that show the mutations damaged nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use super::report::Tally;
use super::stopped;
use super::text::{counted, first_five, function};
use crate::fork::Server;
use crate::run::{Ended, Mode, Outcome, Ran, Runner};

/// The process to fork from after the changed lines, if every test of the baseline passes in its fork.
pub(super) fn later_server<'a>(
    runner: &'a Runner<'a>,
    files: &[PathBuf],
    passed: &BTreeSet<String>,
    tally: &mut Tally,
) -> Result<Option<Server<'a>>, String> {
    let select: Vec<String> = passed.iter().cloned().collect();
    let (ran, server) = runner
        .serve(files, Some(&select), SILENCE)
        .map_err(stopped)?;
    tally.spent.confirmations += 1;
    tally.spent.confirmation_time += ran.elapsed;
    if ran.refused.is_some() {
        tally.fast_off = ran.refused;
        return Ok(server);
    }
    if ran.passed(&select) {
        return Ok(server);
    }
    if let Some(server) = server {
        server.finish();
    }
    tally.fast_off = Some(ONLY_WITHOUT.into());
    Ok(None)
}

pub(super) fn last_control(
    runner: &Runner<'_>,
    passed: &BTreeSet<String>,
    timeout: Duration,
    tally: &mut Tally,
) -> Result<(), String> {
    if tally.states.noticed == 0 {
        return Ok(());
    }
    // If a mutation, or anything else, broke what the tests need, they notice every later mutation,
    // whatever they check.
    let ran = runner
        .run(&Mode::Map { files: &[] }, Some(timeout))
        .map_err(stopped)?;
    tally.spent.confirmations += 1;
    tally.spent.confirmation_time += ran.elapsed;
    still_pass(passed, &ran).map(|_| ())
}

/// The tests that passed in `ran`, a run without a mutation after others with one, if none of `before`
/// is missing.
pub(super) fn still_pass(before: &BTreeSet<String>, ran: &Ran) -> Result<BTreeSet<String>, String> {
    let after = match baseline_tests(ran) {
        Err(NoBaseline::NonePassed) => BTreeSet::new(),
        after => after.map_err(|why| why.message(Some(before)))?,
    };
    none_lost(before, &after)?;
    Ok(after)
}

/// Whether as many tests of each function pass `after` mutations ran as `before`: one that is
/// skipped or no longer collected fails nothing.
fn none_lost(before: &BTreeSet<String>, after: &BTreeSet<String>) -> Result<(), String> {
    // Parameters are only counted, as an id may hold a value that is new in every run.
    let mut left: BTreeMap<&str, usize> = BTreeMap::new();
    for test in after {
        *left.entry(function(test)).or_default() += 1;
    }
    let mut lost = Vec::new();
    for test in before.intersection(after).chain(before.difference(after)) {
        match left.get_mut(function(test)) {
            Some(count) if *count > 0 => *count -= 1,
            _ => lost.push(test.as_str()),
        }
    }
    if lost.is_empty() {
        return Ok(());
    }
    let was = if lost.len() == 1 { "was" } else { "were" };
    Err(format!(
        "{NO_COUNT}: {} passed before it but {was} skipped or did not run after it: {}{DAMAGE}",
        counted(lost.len(), "test"),
        first_five(&lost)
    ))
}

const NO_COUNT: &str = "the check does not count";
const DAMAGE: &str = "; a mutation may have damaged a file or a database the tests need";

/// How long the baseline may print nothing in a fork.
// A test that hangs only there must not stop the check; one that is just slow costs this time once, and
// the baseline starts again without forks.
const SILENCE: Duration = Duration::from_secs(300);

/// The baseline and, with `forks` when they are safe, the process it was forked from.
pub(super) fn first_run<'a>(
    runner: &'a Runner<'a>,
    files: &[PathBuf],
    forks: bool,
    tally: &mut Tally,
) -> Result<(Ran, Option<Server<'a>>), String> {
    if forks {
        let (ran, server) = runner.serve(files, None, SILENCE).map_err(stopped)?;
        tally.fast_off.clone_from(&ran.refused);
        if ran.refused.is_some() || baseline_tests(&ran).is_ok() {
            return Ok((ran, server));
        }
        if let Some(server) = server {
            server.finish();
        }
    }
    let ran = runner.run(&Mode::Map { files }, None).map_err(stopped)?;
    if forks && baseline_tests(&ran).is_ok() {
        tally.fast_off = Some(ONLY_WITHOUT.into());
    }
    Ok((ran, None))
}

const ONLY_WITHOUT: &str = "the tests pass only without it";

/// Why a run without a mutation has no list of passing tests.
pub(super) enum NoBaseline {
    /// tooweak's own code in the test process refused to go on.
    Refused(String),
    TimedOut,
    /// What pytest did, and the lines of its output to print above.
    Pytest(String, String),
    /// These tests.
    Failed(Vec<String>),
    NonePassed,
}

impl NoBaseline {
    /// The error: with `before`, the tests that passed before the mutations ran, it says what changed.
    pub(super) fn message(self, before: Option<&BTreeSet<String>>) -> String {
        let start = match before {
            None => "nothing was checked".into(),
            Some(_) => format!("{NO_COUNT}: the tests passed before it but not after it"),
        };
        match self {
            NoBaseline::Refused(why) => format!("{start}: {why}"),
            NoBaseline::TimedOut if before.is_none() => format!("{start}: the tests timed out"),
            NoBaseline::TimedOut => format!(
                "{NO_COUNT}: the tests passed before it but timed out after it, without any mutation"
            ),
            NoBaseline::Pytest(why, above) if above.is_empty() => format!("{start}: {why}"),
            NoBaseline::Pytest(why, above) => {
                format!("{above}\n{start}: {why} (its output is above)")
            }
            NoBaseline::Failed(tests) => {
                let fail = if tests.len() == 1 { "fails" } else { "fail" };
                let (count, named) = (counted(tests.len(), "test"), first_five(&tests));
                let Some(before) = before else {
                    return format!("{start}: {count} {fail} without any mutation: {named}");
                };
                // Another one may have been skipped before, or have a new id.
                let passed = if tests.iter().all(|test| before.contains(test)) {
                    " passed before it but"
                } else {
                    ""
                };
                format!(
                    "{NO_COUNT}: {count}{passed} {fail} after it, without any mutation: \
                     {named}{DAMAGE}"
                )
            }
            NoBaseline::NonePassed => {
                format!("{start}: no test passed, each was skipped or expected to fail")
            }
        }
    }
}

/// The lines of pytest's `output` that say the most: at most five, its errors if it shows any.
fn excerpt(output: &str) -> String {
    let lines: Vec<&str> = output.lines().map(str::trim_end).collect();
    let mut told: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.starts_with("E "))
        .collect();
    if told.is_empty() {
        told = lines.into_iter().filter(|line| !line.is_empty()).collect();
    }
    told[told.len().saturating_sub(5)..].join("\n")
}

/// The tests that passed without any mutation.
pub(super) fn baseline_tests(baseline: &Ran) -> Result<BTreeSet<String>, NoBaseline> {
    let ended = match baseline.ended {
        Some(Ended::TimedOut) => return Err(NoBaseline::TimedOut),
        Some(Ended::Exited(Some(code))) => format!("exit code {code}"),
        _ => "a signal".into(),
    };
    let pytest = |why: String| Err(NoBaseline::Pytest(why, excerpt(&baseline.output)));
    if !baseline.recorded {
        // The plugin's own words are `tooweak needs ...` and `tooweak: ...`.
        let refused = baseline.output.lines().find_map(|line| {
            let why = line.strip_prefix("ERROR: ")?;
            let told = why.strip_prefix("tooweak: ");
            told.or_else(|| why.starts_with("tooweak needs ").then_some(why))
        });
        if let Some(why) = refused {
            return Err(NoBaseline::Refused(why.to_owned()));
        }
        let unreadable = baseline
            .unreadable
            .as_ref()
            .map(|reason| format!("; the plugin's record did not parse: {reason}"))
            .unwrap_or_default();
        return pytest(format!(
            "the test command ended with {ended} before pytest finished a session{unreadable}"
        ));
    }
    // Before the empty outcomes: by default, one file that cannot be collected stops the session.
    if !baseline.errors.is_empty() {
        return pytest(format!(
            "pytest could not collect {}",
            first_five(&baseline.errors)
        ));
    }
    if baseline.outcomes.is_empty() {
        // `--collect-only`, for one, runs none.
        return pytest(if baseline.tests.is_empty() {
            "pytest collected no tests".into()
        } else {
            "pytest collected tests but ran none".into()
        });
    }
    if !baseline.completed() {
        return pytest(format!(
            "the test command ended with {ended}, not as a finished pytest session"
        ));
    }
    let ended_as = |wanted: Outcome| {
        let tests = baseline.outcomes.iter();
        tests
            .filter(move |(_, outcome)| **outcome == wanted)
            .map(|(test, _)| test.clone())
    };
    let failed: Vec<String> = ended_as(Outcome::Failed).collect();
    if !failed.is_empty() {
        return Err(NoBaseline::Failed(failed));
    }
    let passed: BTreeSet<String> = ended_as(Outcome::Passed).collect();
    if passed.is_empty() {
        return Err(NoBaseline::NonePassed);
    }
    Ok(passed)
}

#[cfg(test)]
mod tests {
    use super::super::tests::ran;
    use super::*;

    /// The error of a run without a mutation that is no baseline, or none after mutations ran.
    fn no_baseline(ran: &Ran, before: Option<&[&str]>) -> String {
        let before = before.map(|tests| tests.iter().map(ToString::to_string).collect());
        match before {
            Some(before) => still_pass(&before, ran).expect_err("an error"),
            None => match baseline_tests(ran) {
                Ok(_) => panic!("a baseline"),
                Err(why) => why.message(None),
            },
        }
    }

    #[test]
    fn an_error_names_what_happened_before_and_after_the_mutations() {
        use Outcome::{Failed, Passed, Skipped};
        let exited = |code| Ended::Exited(Some(code));
        let unrecorded = |output: &str, ended| Ran {
            recorded: false,
            output: output.into(),
            ..ran(&[], false, ended)
        };
        let old = "Reading\nERROR: tooweak needs Python 3.12 or newer, found 3.11.9\n";
        let taken = "ERROR: tooweak: every sys.monitoring tool id is taken\n";
        let uncollected = Ran {
            errors: ["a", "b", "c", "d", "e", "f"].map(String::from).to_vec(),
            ..ran(&[], false, exited(2))
        };
        let six = ["a", "b", "c", "d", "e", "f"].map(|name| (name, Failed));
        for (ran, first, then) in [
            (
                unrecorded(old, exited(4)),
                "tooweak needs Python 3.12 or newer, found 3.11.9",
                None,
            ),
            (
                unrecorded(taken, exited(4)),
                "every sys.monitoring tool id is taken",
                None,
            ),
            (
                unrecorded("", Ended::Exited(None)),
                "the test command ended with a signal before pytest finished a session",
                None,
            ),
            (
                uncollected,
                "pytest could not collect a, b, c, d, e and 1 more",
                None,
            ),
            (
                ran(&[], false, exited(5)),
                "pytest collected no tests",
                None,
            ),
            (
                ran(&[("a", Passed)], false, exited(7)),
                "the test command ended with exit code 7, not as a finished pytest session",
                None,
            ),
            (
                ran(&six, false, exited(1)),
                "6 tests fail without any mutation: a, b, c, d, e and 1 more",
                Some("6 tests fail after it, without any mutation: a, b, c, d, e and 1 more"),
            ),
            (
                ran(&[("a", Failed)], false, exited(1)),
                "1 test fails without any mutation: a",
                Some("1 test passed before it but fails after it, without any mutation: a"),
            ),
            (
                ran(&[("a", Skipped)], false, exited(0)),
                "no test passed, each was skipped or expected to fail",
                Some("2 tests passed before it but were skipped or did not run after it: a, b"),
            ),
        ] {
            assert_eq!(
                no_baseline(&ran, None),
                format!("nothing was checked: {first}")
            );
            let then = then.map_or(
                format!("the tests passed before it but not after it: {first}"),
                |then| format!("{then}{DAMAGE}"),
            );
            assert_eq!(
                no_baseline(&ran, Some(&["a", "b"])),
                format!("the check does not count: {then}")
            );
        }
    }

    #[test]
    fn a_run_without_a_mutation_that_timed_out_is_not_called_a_signal() {
        let ran = ran(&[], false, Ended::TimedOut);
        assert_eq!(
            no_baseline(&ran, None),
            "nothing was checked: the tests timed out"
        );
        assert_eq!(
            no_baseline(&ran, Some(&["a"])),
            "the check does not count: the tests passed before it but timed out after it, without \
             any mutation"
        );
    }

    #[test]
    fn at_most_five_lines_of_pytest_are_shown_its_errors_first() {
        for (output, shown) in [
            ("", ""),
            ("\n \n", ""),
            ("a\n\n b  \nc\nd\ne\nf\n", " b\nc\nd\ne\nf"),
            ("E   one\nEnd\n\nE   two \nlast\n", "E   one\nE   two"),
            (
                "E 1\nE 2\nE 3\nE 4\nE 5\nE 6\nlast",
                "E 2\nE 3\nE 4\nE 5\nE 6",
            ),
        ] {
            assert_eq!(excerpt(output), shown, "{output:?}");
            let ran = Ran {
                output: output.into(),
                ..ran(&[], false, Ended::Exited(Some(5)))
            };
            let above = if shown.is_empty() {
                String::new()
            } else {
                format!("{shown}\n")
            };
            let end = if shown.is_empty() {
                ""
            } else {
                " (its output is above)"
            };
            assert_eq!(
                no_baseline(&ran, None),
                format!("{above}nothing was checked: pytest collected no tests{end}")
            );
        }
    }

    #[test]
    fn a_test_is_lost_when_fewer_parameters_of_its_function_pass() {
        let tests = |names: &[&str]| names.iter().map(ToString::to_string).collect();
        let lost = |before: &[&str], after: &[&str]| {
            none_lost(&tests(before), &tests(after))
                .err()
                .and_then(|error| {
                    let (_, named) = error.split_once(" after it: ")?;
                    Some(named.strip_suffix(DAMAGE)?.to_owned())
                })
        };
        assert_eq!(lost(&["a", "b[1]"], &["a", "b[1]", "c"]), None);
        assert_eq!(lost(&["a", "b[0.1]"], &["a", "b[0.7]"]), None);
        assert_eq!(lost(&["a", "b[1]"], &["a", "c"]), Some("b[1]".into()));
        assert_eq!(
            lost(&["b[0.1]", "b[x]", "z"], &["b[0.7]", "b[x]"]),
            Some("z".into())
        );
        assert_eq!(lost(&["b[1]", "b[2]"], &["b[2]"]), Some("b[1]".into()));
    }
}
