//! What one run of the tests says about a mutation.

use std::time::Duration;

use super::choose::Place;
use super::text::first_five;
use crate::run::{Ended, Outcome, Ran};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Verdict {
    Noticed,
    /// No test failed, but the mutation broke the collection: the failing process compiled it and
    /// a control run without it collected.
    NoticedByCollection,
    Survived,
    /// No reliable answer.
    Unknown(Reason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reason {
    Timeout,
    /// What pytest could not collect.
    Collect(String),
    /// The last line pytest printed.
    Unfinished(String),
    NotRun,
    NotCompiled,
}

impl Reason {
    /// Whether one message says both: how pytest ended is an example, not a part of the reason.
    pub(super) fn is_like(&self, other: &Reason) -> bool {
        matches!(
            (self, other),
            (Reason::Unfinished(_), Reason::Unfinished(_))
        ) || self == other
    }

    pub(super) fn message(&self) -> String {
        match self {
            Reason::Timeout => "timed out".into(),
            Reason::Collect(files) => {
                format!("pytest could not collect {files}, perhaps not because of the mutation")
            }
            Reason::Unfinished(last) if last.is_empty() => {
                "pytest did not finish its session".into()
            }
            Reason::Unfinished(last) => {
                format!("pytest did not finish its session (the first ended with: {last})")
            }
            Reason::NotRun => "tests that passed before were skipped or did not run".into(),
            Reason::NotCompiled => "no test process loaded the mutated file".into(),
        }
    }
}

impl Verdict {
    /// The verdict as the verdicts file writes it.
    pub(super) fn word(&self) -> &'static str {
        match self {
            Verdict::Noticed => "noticed",
            Verdict::NoticedByCollection => "noticed collect",
            Verdict::Survived => "missed",
            Verdict::Unknown(Reason::Timeout) => "unknown timeout",
            Verdict::Unknown(Reason::Collect(_)) => "unknown collect",
            Verdict::Unknown(Reason::Unfinished(_)) => "unknown unfinished",
            Verdict::Unknown(Reason::NotRun) => "unknown not-run",
            Verdict::Unknown(Reason::NotCompiled) => "unknown not-compiled",
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Spent {
    pub(super) mapped: usize,
    pub(super) mapped_time: Duration,
    pub(super) confirmations: usize,
    pub(super) confirmation_time: Duration,
    /// The mutations a fork answered.
    pub(super) forks: usize,
}

impl Spent {
    pub(super) fn confirm(&mut self, time: Duration) {
        self.confirmations += 1;
        self.confirmation_time += time;
    }

    pub(super) fn add(&mut self, other: Spent) {
        self.forks += other.forks;
        self.mapped += other.mapped;
        self.mapped_time += other.mapped_time;
        self.confirmations += other.confirmations;
        self.confirmation_time += other.confirmation_time;
    }
}

pub(super) fn failures(ran: &Ran) -> impl Iterator<Item = &String> {
    // A hook of the project can make a name differ from the test's node id.
    ran.outcomes
        .iter()
        .filter(|(_, outcome)| **outcome == Outcome::Failed)
        .map(|(name, _)| name)
}

pub(super) struct Judged<'a> {
    pub(super) verdict: Verdict,
    /// The mapped tests that failed.
    pub(super) killed_by: Vec<&'a String>,
    /// Every test that failed in the run that `verdict` comes from, for the file next to the verdicts.
    pub(super) failed: Vec<String>,
    pub(super) spent: Spent,
}

impl<'a> Judged<'a> {
    pub(super) fn mapped(ran: &Ran, place: &Place<'a>) -> Judged<'a> {
        Judged {
            verdict: verdict(ran, &place.tests),
            failed: failures(ran).cloned().collect(),
            killed_by: failures(ran)
                .filter_map(|test| place.tests.binary_search(&test).ok())
                .map(|at| place.tests[at])
                .collect(),
            spent: Spent {
                mapped: 1,
                mapped_time: ran.elapsed,
                ..Spent::default()
            },
        }
    }
}

pub(super) fn verdict(ran: &Ran, expected: &[&String]) -> Verdict {
    if ran.ended == Some(Ended::TimedOut) {
        return Verdict::Unknown(Reason::Timeout);
    }
    if !ran.errors.is_empty() {
        return Verdict::Unknown(Reason::Collect(first_five(&ran.errors)));
    }
    if failures(ran).next().is_some() {
        return if ran.compiled {
            Verdict::Noticed
        } else {
            Verdict::Unknown(Reason::NotCompiled)
        };
    }
    if !ran.recorded || !ran.completed() {
        let mut lines = ran.output.lines().rev().map(str::trim);
        let last = lines.find(|line| !line.is_empty()).unwrap_or_default();
        return Verdict::Unknown(Reason::Unfinished(last.chars().take(120).collect()));
    }
    if !ran.passed(expected.iter().copied()) {
        return Verdict::Unknown(Reason::NotRun);
    }
    if !ran.compiled {
        return Verdict::Unknown(Reason::NotCompiled);
    }
    Verdict::Survived
}

#[cfg(test)]
mod tests {
    use super::super::tests::ran;
    use super::*;

    #[test]
    fn the_end_of_an_unfinished_session_is_cut_to_120_characters() {
        let ended = |output: &str| {
            let ran = Ran {
                output: output.into(),
                ..ran(&[], true, Ended::Exited(Some(3)))
            };
            match verdict(&ran, &[]) {
                Verdict::Unknown(reason) => reason.message(),
                other => panic!("{other:?}"),
            }
        };
        let start = "pytest did not finish its session";
        assert_eq!(ended(" \n"), start);
        assert_eq!(
            ended("a\n b \n\n"),
            format!("{start} (the first ended with: b)")
        );
        assert_eq!(
            ended(&"\u{e9}".repeat(121)),
            format!("{start} (the first ended with: {})", "\u{e9}".repeat(120))
        );
    }

    #[test]
    fn verdicts_follow_the_outcomes() {
        let expected = [&"a".to_owned(), &"b".to_owned()];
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
        let elsewhere = ran(&[("a", Outcome::Failed)], false, exited);
        assert_eq!(
            verdict(&elsewhere, &expected).word(),
            "unknown not-compiled",
            "a failure without the mutation is not its doing"
        );
        let collection = Ran {
            errors: vec!["tests/test_x.py".into()],
            ..ran(&[("a", pass), ("b", pass)], true, exited)
        };
        for (unreliable, word) in [
            (collection, "unknown collect"),
            (
                ran(&[("a", pass), ("b", pass)], true, Ended::Exited(Some(3))),
                "unknown unfinished",
            ),
            (
                ran(&[("a", pass), ("b", pass)], true, Ended::Exited(None)),
                "unknown unfinished",
            ),
            (
                ran(&[("a", pass), ("b", pass)], true, Ended::TimedOut),
                "unknown timeout",
            ),
            (
                ran(&[("a", pass), ("b", Outcome::Skipped)], true, exited),
                "unknown not-run",
            ),
            (ran(&[("a", pass)], true, exited), "unknown not-run"),
            (
                ran(&[("a", pass), ("b", pass)], false, exited),
                "unknown not-compiled",
            ),
        ] {
            assert_eq!(
                verdict(&unreliable, &expected).word(),
                word,
                "{unreliable:?}"
            );
        }
        assert_eq!(Verdict::Noticed.word(), "noticed");
        assert_eq!(Verdict::Survived.word(), "missed");
    }

    #[test]
    fn a_new_parameter_id_stands_for_one_that_is_gone_but_not_for_a_skipped_test() {
        use Outcome::{Passed, Skipped};
        let word = |expected: &[&str], outcomes: &[(&str, Outcome)]| {
            let expected: Vec<String> = expected.iter().map(ToString::to_string).collect();
            let expected: Vec<&String> = expected.iter().collect();
            verdict(&ran(outcomes, true, Ended::Exited(Some(0))), &expected).word()
        };
        assert_eq!(word(&["f[1]"], &[("f[2]", Passed)]), "missed");
        assert_eq!(word(&["f[1]"], &[("g[2]", Passed)]), "unknown not-run");
        assert_eq!(word(&["f[1]"], &[("f[2]", Skipped)]), "unknown not-run");
        assert_eq!(
            word(&["f[1]", "f[2]"], &[("f[1]", Passed)]),
            "unknown not-run",
            "one pass does not stand for two"
        );
        assert_eq!(
            word(&["f[1]"], &[("f[1]", Skipped), ("f[2]", Passed)]),
            "unknown not-run",
            "its id did not change"
        );
    }
}
