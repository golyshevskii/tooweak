//! What a check says: the findings, the progress, the mutations without an answer, the last line and
//! the exit code.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use super::choose::{Chosen, Place, Scope};
use super::text::{at_lines, at_rules, counted, five_files, function, key, shown};
use super::verdict::{Judged, Reason, Spent, Verdict};
use crate::mutate::Rule;

/// How many mutations ended in each way.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct States {
    pub(super) missed: usize,
    /// Those in functions only.
    pub(super) unexecuted: usize,
    unknown: usize,
    pub(super) noticed: usize,
}

impl States {
    pub(super) fn all(self) -> usize {
        self.unexecuted + self.checked()
    }

    fn checked(self) -> usize {
        self.missed + self.unknown + self.noticed
    }

    /// The states with a mutation, the problems first.
    pub(super) fn list(self, missed: &str, unexecuted: &str) -> String {
        let states = [
            (self.missed, missed),
            (self.unexecuted, unexecuted),
            (self.unknown, "without a reliable answer"),
            (self.noticed, "noticed"),
        ];
        let named = states.iter().filter(|(count, _)| *count > 0);
        let named: Vec<String> = named
            .map(|(count, what)| format!("{count} {what}"))
            .collect();
        named.join(", ")
    }
}

/// Everything a check says and what it counted.
pub(super) struct Report<'a> {
    pub(super) tally: Tally,
    counter: Counter,
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
}

impl<'a> Report<'a> {
    pub(super) fn new(out: &'a mut dyn Write, err: &'a mut dyn Write) -> Report<'a> {
        Report {
            tally: Tally::default(),
            counter: Counter::new(0),
            out,
            err,
        }
    }

    /// Starts the progress and says on a terminal how much there is to check.
    pub(super) fn start(&mut self, places: &[Place<'_>], scope: Scope<'_>, baseline: Duration) {
        if std::io::stderr().is_terminal() && !places.is_empty() {
            let changed = if scope.rev.is_some() {
                let count = places.iter().filter(|place| place.changed).count();
                format!(", {count} of them in changed code")
            } else {
                String::new()
            };
            self.say(&format!(
                "checking {}{changed}; one run of the tests took {:.1}s",
                counted(places.len(), "mutation"),
                baseline.as_secs_f64()
            ));
        }
        self.counter = Counter::new(places.len());
    }

    /// Counts the place at `index` as tried.
    pub(super) fn tried(&mut self, index: usize) {
        self.counter.name(index, Instant::now(), self.err);
    }

    /// Starts the progress over for the places from `first` on.
    pub(super) fn forget(&mut self, first: usize) {
        self.counter.forget(first);
    }

    /// Says a line that is no result.
    pub(super) fn say(&mut self, line: &str) {
        let _ = writeln!(self.err, "{line}");
    }

    pub(super) fn say_rest(&mut self) {
        self.tally.say_rest(self.err);
    }

    pub(super) fn print(&mut self, text: &str) -> Result<(), String> {
        writeln!(self.out, "{text}").map_err(|error| format!("cannot write to stdout: {error}"))
    }

    /// Prints the unnoticed mutations of one line as one finding and forgets them.
    pub(super) fn finding(
        &mut self,
        dir: &Path,
        scope: Scope<'_>,
        line: &mut Vec<&Place<'_>>,
    ) -> Result<(), String> {
        let Some(first) = line.first() else {
            return Ok(());
        };
        let rule = first.mutation.rule;
        let text = finding(
            &shown(dir, &first.path),
            line,
            scope.both() && first.changed,
        );
        line.clear();
        self.print(&text)?;
        self.tally.first.get_or_insert(rule);
        Ok(())
    }

    /// The answer, on the last line.
    pub(super) fn answer(
        &mut self,
        chosen: &Chosen<'_>,
        scope: Scope<'_>,
        started: Instant,
    ) -> Result<u8, String> {
        let code = exit_code(self.tally.states)?;
        if let Some(rule) = self.tally.first {
            self.say(&format!(
                "hint: write a test that fails with the mutation, or, if the difference does not matter, put \
                 `# !{rule}` at the end of the line or alone on the line above"
            ));
        }
        self.print(&self.tally.result(chosen, scope, started.elapsed()))?;
        Ok(code)
    }
}

pub(super) const OTHER_CODE: &str = "other code that new or changed tests run";

/// The progress: the number of places with a first answer, at most once in `gap`. A fork's answer may not
/// count in the end, see [`forked`](super::judge::forked).
struct Counter {
    gap: Duration,
    named: BTreeSet<usize>,
    places: usize,
    /// The start, then the time of the last line.
    said: Instant,
}

impl Counter {
    fn new(places: usize) -> Counter {
        let terminal = std::io::stderr().is_terminal();
        Counter {
            gap: Duration::from_secs(if terminal { 10 } else { 60 }),
            named: BTreeSet::new(),
            places,
            said: Instant::now(),
        }
    }

    fn name(&mut self, index: usize, now: Instant, err: &mut dyn Write) {
        if self.named.insert(index) && now.duration_since(self.said) >= self.gap {
            self.said = now;
            let _ = writeln!(
                err,
                "tried {} of {}",
                self.named.len(),
                counted(self.places, "mutation")
            );
        }
    }

    /// Starts over for the places from `first` on.
    fn forget(&mut self, first: usize) {
        self.named.retain(|&index| index < first);
    }
}

fn exit_code(states: States) -> Result<u8, String> {
    match states.unknown {
        0 => {}
        count if count < states.checked() => {}
        1 => return Err("the only mutation got no reliable answer".into()),
        count => {
            return Err(format!(
                "none of the {count} mutations got a reliable answer"
            ));
        }
    }
    Ok(u8::from(states.missed > 0))
}

/// The mutations that got no answer for one reason, with their places by file in the report's order.
struct Unanswered {
    reason: Reason,
    count: usize,
    files: Vec<(String, BTreeSet<(u32, Rule)>)>,
}

impl Unanswered {
    /// Every place that timed out: each costs the whole limit again in the next check unless a
    /// `# !TWK001` skips it. Of the others, at most five lines in five files.
    fn places(&self) -> String {
        let files = self.files.iter();
        if self.reason == Reason::Timeout {
            let files: Vec<String> = files.map(|(file, at)| at_rules(file, at)).collect();
            return files.join("; ");
        }
        let lines = |at: &BTreeSet<(u32, Rule)>| at.iter().map(|(line, _)| *line).collect();
        let files: Vec<String> = files.map(|(file, at)| at_lines(file, &lines(at))).collect();
        five_files(&files)
    }
}

#[derive(Default)]
pub(super) struct Tally {
    pub(super) states: States,
    /// Of the missed ones, those in the changed code.
    pub(super) missed_in_changed: usize,
    /// The rule that the first printed finding starts with.
    pub(super) first: Option<Rule>,
    unanswered: Vec<Unanswered>,
    pub(super) warnings: Vec<String>,
    pub(super) spent: Spent,
    /// Why no fork checked the rest of the mutations.
    pub(super) fast_off: Option<String>,
    /// One line of the verdicts file per reported place.
    verdicts: Vec<String>,
    /// `path:line:column RULE test` for each test that noticed a mutation.
    pub(super) tests: String,
}

impl Tally {
    /// Counts one verdict and returns whether the tests missed the mutation.
    pub(super) fn count(&mut self, dir: &Path, place: &Place<'_>, judged: Judged<'_>) -> bool {
        self.spent.add(judged.spent);
        let (key, word) = (
            key(dir, &place.path, &place.mutation),
            judged.verdict.word(),
        );
        self.verdicts.push(format!("{key} {word}\n"));
        if judged.verdict == Verdict::Noticed {
            for test in &judged.failed {
                let _ = writeln!(self.tests, "{key} {test}");
            }
        }
        match judged.verdict {
            Verdict::Noticed | Verdict::NoticedByCollection => self.states.noticed += 1,
            Verdict::Survived => {
                self.states.missed += 1;
                return true;
            }
            Verdict::Unknown(reason) => {
                let mutation = &place.mutation;
                self.no_answer(
                    reason,
                    shown(dir, &place.path),
                    mutation.line,
                    mutation.rule,
                );
            }
        }
        false
    }

    fn no_answer(&mut self, reason: Reason, path: String, line: u32, rule: Rule) {
        self.states.unknown += 1;
        let mut groups = self.unanswered.iter();
        let same = groups.position(|group| group.reason.is_like(&reason));
        let at = same.unwrap_or_else(|| {
            self.unanswered.push(Unanswered {
                reason,
                count: 0,
                files: Vec::new(),
            });
            self.unanswered.len() - 1
        });
        let group = &mut self.unanswered[at];
        group.count += 1;
        match group.files.iter_mut().find(|(file, _)| *file == path) {
            Some((_, places)) => {
                places.insert((line, rule));
            }
            None => group.files.push((path, BTreeSet::from([(line, rule)]))),
        }
    }

    /// Says once what stands before the last line, whether that is a result or an error: in a line per
    /// reason, which mutations got no answer, then the warnings.
    fn say_rest(&mut self, err: &mut dyn Write) {
        for group in std::mem::take(&mut self.unanswered) {
            let _ = writeln!(
                err,
                "no reliable answer for {}, {}: {}",
                counted(group.count, "mutation"),
                group.reason.message(),
                group.places()
            );
        }
        for warning in std::mem::take(&mut self.warnings) {
            let _ = writeln!(err, "warning: {warning}");
        }
    }

    /// The text of the verdicts file.
    pub(super) fn lines(&mut self, unexecuted: &[(usize, String)]) -> String {
        for (position, line) in unexecuted {
            self.verdicts.insert(*position, line.clone());
        }
        self.verdicts.concat()
    }

    pub(super) fn times(&self, baseline: Duration, total: Duration) -> String {
        let forks = match self.spent.forks {
            0 => String::new(),
            count => format!(" ({count} in fast mode)"),
        };
        let off = self.fast_off.as_ref();
        let off = off.map_or(String::new(), |why| format!("; fast mode off: {why}"));
        format!(
            "times: baseline {:.1}s, {}{forks} {:.1}s, {} {:.1}s, total {:.1}s{off}",
            baseline.as_secs_f64(),
            counted(self.spent.mapped, "mapped run"),
            self.spent.mapped_time.as_secs_f64(),
            counted(self.spent.confirmations, "confirmation run"),
            self.spent.confirmation_time.as_secs_f64(),
            total.as_secs_f64()
        )
    }

    /// The last line of stdout. It starts with `ok:` only if the tests noticed every mutation and no file
    /// was skipped.
    fn result(&self, chosen: &Chosen<'_>, scope: Scope<'_>, total: Duration) -> String {
        let states = self.states;
        let skipped = match chosen.skipped {
            0 => String::new(),
            count => format!("; {} skipped", counted(count, "file")),
        };
        let end = format!("{skipped} ({:.1}s)", total.as_secs_f64());
        let mut mutations = counted(states.all(), "mutation");
        if scope.only || (scope.rev.is_some() && states.checked() == 0) {
            mutations += " in changed code";
        }
        if states.checked() == 0 {
            return if states.unexecuted > 0 {
                format!("nothing was checked: {mutations}, not run by any test{end}")
            } else {
                nothing(chosen, scope, &skipped)
            };
        }
        if states.noticed == states.all() {
            let ok = if skipped.is_empty() { "ok: " } else { "" };
            let all = if states.noticed == 1 { "" } else { "all " };
            return format!("{ok}{mutations}, {all}noticed by the tests{end}");
        }
        let (mut missed, mut unexecuted) = (
            "not noticed by the tests".to_owned(),
            "not run by any test".to_owned(),
        );
        if scope.both() {
            let changed = self.missed_in_changed;
            let parts = [
                (changed, "changed code"),
                (states.missed - changed, OTHER_CODE),
            ];
            let parts = parts.iter().filter(|(count, _)| *count > 0);
            let parts: Vec<String> = parts
                .map(|(count, code)| format!("{count} in {code}"))
                .collect();
            let _ = write!(missed, " ({})", parts.join(", "));
            unexecuted.insert_str(0, "in changed code ");
        }
        format!("{mutations}: {}{end}", states.list(&missed, &unexecuted))
    }
}

/// The last line of a check without a mutation that a test could notice.
fn nothing(chosen: &Chosen<'_>, scope: Scope<'_>, skipped: &str) -> String {
    let import = match chosen.unexecuted.len() {
        0 if chosen.skipped > 0 => {
            return format!("nothing was checked: {}", skipped.trim_start_matches("; "));
        }
        0 if !chosen.any_code => {
            return "nothing to check: every Python file here is a test file or excluded".into();
        }
        0 => {
            let code = match scope.rev {
                None => "the Python files to check".to_owned(),
                Some(rev) if scope.only => format!("the code changed since {rev}"),
                Some(rev) => format!(
                    "the code changed since {rev} or to the code that new or changed tests run"
                ),
            };
            return format!("nothing to check: no mutation applies to {code}");
        }
        1 => "mutation runs",
        _ => "mutations run",
    };
    format!("nothing was checked: the {import} only at import, not in a test{skipped}")
}

/// One finding: the unnoticed mutations of one line of `path`, each with its rule and its changed line.
fn finding(path: &str, line: &[&Place<'_>], in_changed: bool) -> String {
    let number = line[0].mutation.line;
    let what = match line.len() {
        1 => "mutation".to_owned(),
        count => counted(count, "mutation"),
    };
    let scope = if in_changed { " in changed code" } else { "" };
    let mut text = format!(
        "{path}:{number}: {what}{scope} not noticed by the tests\n  -        {}",
        nth(&line[0].source, number)
    );
    for place in line {
        let after = nth(&place.mutation.apply(&place.source), number);
        let _ = write!(text, "\n  + {} {after}", place.mutation.rule);
    }
    let tests: BTreeSet<&str> = line
        .iter()
        .flat_map(|place| {
            let users = place.fixtures.iter().flat_map(|fixture| &fixture.tests);
            place.tests.iter().copied().chain(users)
        })
        .map(String::as_str)
        .collect();
    let functions: BTreeSet<&str> = tests.iter().map(|test| function(test)).collect();
    // One of several tests would be a guess at which one is weak.
    let runs = match (tests.len(), functions.len()) {
        (1, _) => tests.first(),
        (_, 1) => functions.first(),
        _ => None,
    };
    if let Some(test) = runs {
        let _ = write!(text, "\n  run by {test}");
    }
    text
}

fn nth(text: &str, number: u32) -> String {
    // Python also ends a line at a carriage return alone.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let found = text.lines().nth(number as usize - 1);
    found.unwrap_or_default().trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::super::tests::place;
    use super::*;

    #[test]
    fn a_finding_names_a_test_only_when_one_function_ran_the_line() {
        for (names, runs) in [
            (&["t1", "t2"][..], ""),
            (&["t1"], "\n  run by t1"),
            (&["t[1]"], "\n  run by t[1]"),
            (&["t[1]", "t[2]"], "\n  run by t"),
            (&["t[1]", "t[2]", "u"], ""),
        ] {
            let names: Vec<String> = names.iter().map(ToString::to_string).collect();
            let place = place(&names);
            let after = "x = a or b\n  + TWK004 x = b";
            assert_eq!(
                finding("a.py", &[&place], false),
                format!("a.py:1: mutation not noticed by the tests\n  -        {after}{runs}")
            );
            assert_eq!(
                finding("a.py", &[&place, &place], true),
                format!(
                    "a.py:1: 2 mutations in changed code not noticed by the tests\n  -        \
                     {after}\n  + TWK004 x = b{runs}"
                )
            );
        }
    }

    const WHOLE: Scope<'_> = Scope {
        rev: None,
        only: false,
    };
    const DIFF: Scope<'_> = Scope {
        rev: Some("main"),
        only: false,
    };
    const ONLY: Scope<'_> = Scope {
        rev: Some("main"),
        only: true,
    };

    /// The last line for `[missed, unexecuted, unknown, noticed]`, `at_import` mutations outside functions
    /// and `skipped` files; `missed_in_changed` is one less than all missed ones.
    fn result(states: [usize; 4], at_import: usize, skipped: usize, scope: Scope<'_>) -> String {
        let [missed, unexecuted, unknown, noticed] = states;
        let tally = Tally {
            states: States {
                missed,
                unexecuted,
                unknown,
                noticed,
            },
            missed_in_changed: missed.saturating_sub(1),
            ..Tally::default()
        };
        let chosen = Chosen {
            places: Vec::new(),
            unexecuted: vec![(0, String::new()); unexecuted + at_import],
            unexecuted_in_functions: unexecuted,
            warnings: Vec::new(),
            skipped,
            any_code: true,
        };
        tally.result(&chosen, scope, Duration::from_millis(1260))
    }

    #[test]
    fn the_last_line_names_every_state_that_is_not_zero_the_problems_first() {
        for (states, scope, line) in [
            (
                [0, 0, 0, 2],
                WHOLE,
                "ok: 2 mutations, all noticed by the tests",
            ),
            ([0, 0, 0, 1], DIFF, "ok: 1 mutation, noticed by the tests"),
            (
                [0, 0, 0, 2],
                ONLY,
                "ok: 2 mutations in changed code, all noticed by the tests",
            ),
            (
                [1, 2, 3, 4],
                WHOLE,
                "10 mutations: 1 not noticed by the tests, 2 not run by any test, \
                 3 without a reliable answer, 4 noticed",
            ),
            (
                [3, 2, 1, 4],
                DIFF,
                "10 mutations: 3 not noticed by the tests (2 in changed code, 1 in other code that new \
                 or changed tests run), 2 in changed code not run by any test, 1 without a reliable \
                 answer, 4 noticed",
            ),
            (
                [1, 0, 0, 0],
                DIFF,
                "1 mutation: 1 not noticed by the tests (1 in other code that new or changed tests run)",
            ),
            (
                [1, 1, 0, 0],
                ONLY,
                "2 mutations in changed code: 1 not noticed by the tests, 1 not run by any test",
            ),
            (
                [0, 1, 0, 0],
                WHOLE,
                "nothing was checked: 1 mutation, not run by any test",
            ),
            (
                [0, 42, 0, 0],
                DIFF,
                "nothing was checked: 42 mutations in changed code, not run by any test",
            ),
            (
                [0, 1, 0, 0],
                ONLY,
                "nothing was checked: 1 mutation in changed code, not run by any test",
            ),
        ] {
            assert_eq!(result(states, 0, 0, scope), format!("{line} (1.3s)"));
            assert_eq!(result(states, 5, 0, scope), format!("{line} (1.3s)"));
            let line = line.trim_start_matches("ok: ");
            for (skipped, files) in [(1, "1 file"), (2, "2 files")] {
                assert_eq!(
                    result(states, 0, skipped, scope),
                    format!("{line}; {files} skipped (1.3s)")
                );
            }
        }
    }

    #[test]
    fn the_last_line_says_why_nothing_was_checked() {
        let none = [0; 4];
        for (at_import, skipped, scope, line) in [
            (
                2,
                0,
                WHOLE,
                "nothing was checked: the mutations run only at import, not in a test",
            ),
            (
                1,
                1,
                DIFF,
                "nothing was checked: the mutation runs only at import, not in a test; 1 file skipped",
            ),
            (0, 2, WHOLE, "nothing was checked: 2 files skipped"),
            (
                0,
                0,
                WHOLE,
                "nothing to check: no mutation applies to the Python files to check",
            ),
            (
                0,
                0,
                DIFF,
                "nothing to check: no mutation applies to the code changed since main or to the code \
                 that new or changed tests run",
            ),
            (
                0,
                0,
                ONLY,
                "nothing to check: no mutation applies to the code changed since main",
            ),
        ] {
            assert_eq!(result(none, at_import, skipped, scope), line);
        }
    }

    #[test]
    fn mutations_without_an_answer_take_one_line_per_reason() {
        let mut tally = Tally::default();
        for file in 1..=6 {
            for line in 1..=14 {
                let ended = Reason::Unfinished(format!("end {file} {line}"));
                tally.no_answer(ended, format!("{file}.py"), line, Rule::Call);
            }
        }
        for file in 1..=6 {
            tally.no_answer(Reason::Timeout, format!("{file}.py"), 4, Rule::Boundary);
        }
        for (line, rule) in [
            (9, Rule::Call),
            (12, Rule::Logic),
            (4, Rule::Logic),
            (4, Rule::Logic),
        ] {
            tally.no_answer(Reason::Timeout, "1.py".into(), line, rule);
        }
        for file in ["x", "y", "x"] {
            tally.no_answer(Reason::Collect(file.into()), "b.py".into(), 5, Rule::Call);
        }
        tally.no_answer(Reason::NotRun, "b.py".into(), 6, Rule::Call);
        tally.no_answer(Reason::NotCompiled, "b.py".into(), 7, Rule::Call);
        assert_eq!(tally.states.unknown, 99);
        let mut err = Vec::new();
        tally.say_rest(&mut err);
        tally.say_rest(&mut err);
        assert_eq!(
            String::from_utf8(err).expect("UTF-8"),
            "no reliable answer for 84 mutations, pytest did not finish its session (the first ended \
             with: end 1 1): 1.py:1, 2, 3, 4, 5, ...; 2.py:1, 2, 3, 4, 5, ...; 3.py:1, 2, 3, 4, 5, ...; \
             4.py:1, 2, 3, 4, 5, ...; 5.py:1, 2, 3, 4, 5, ...; and 1 more file\n\
             no reliable answer for 10 mutations, timed out: 1.py:4 TWK001, 4 TWK003, 9 TWK007, 12 TWK003; \
             2.py:4 TWK001; 3.py:4 TWK001; 4.py:4 TWK001; 5.py:4 TWK001; 6.py:4 TWK001\n\
             no reliable answer for 2 mutations, pytest could not collect x, perhaps not because of the \
             mutation: b.py:5\n\
             no reliable answer for 1 mutation, pytest could not collect y, perhaps not because of the \
             mutation: b.py:5\n\
             no reliable answer for 1 mutation, tests that passed before were skipped or did not run: \
             b.py:6\n\
             no reliable answer for 1 mutation, no test process loaded the mutated file: b.py:7\n"
        );
    }

    #[test]
    fn progress_is_said_with_the_first_answer_after_each_gap() {
        let said = |gap, answers: &[(usize, u64)], forget: Option<usize>| {
            let mut counter = Counter {
                gap: Duration::from_secs(gap),
                named: BTreeSet::new(),
                places: 9,
                said: Instant::now(),
            };
            let start = counter.said;
            let mut err = Vec::new();
            for &(index, seconds) in answers {
                if seconds == 0 {
                    counter.forget(forget.expect("a place"));
                    continue;
                }
                counter.name(index, start + Duration::from_secs(seconds), &mut err);
            }
            String::from_utf8(err).expect("UTF-8")
        };
        let answers = [(0, 1), (1, 59), (2, 60), (3, 119), (4, 121)];
        assert_eq!(
            said(60, &answers, None),
            "tried 3 of 9 mutations\ntried 5 of 9 mutations\n"
        );
        assert_eq!(said(60, &[(0, 1), (0, 70)], None), "", "no new answer");
        let each_second: Vec<(usize, u64)> = (1..=9).map(|n| (n, n as u64)).collect();
        assert_eq!(said(10, &each_second, None), "");
        assert_eq!(
            said(10, &[(0, 9), (1, 10), (2, 19), (3, 20)], None),
            "tried 2 of 9 mutations\ntried 4 of 9 mutations\n"
        );
        assert_eq!(
            said(
                10,
                &[(0, 1), (1, 2), (2, 3), (3, 11), (0, 0), (2, 22)],
                Some(2)
            ),
            "tried 4 of 9 mutations\ntried 3 of 9 mutations\n",
            "the places from the first forgotten one count again"
        );
    }

    #[test]
    fn unanswered_mutations_change_the_exit_code_only_when_nothing_else_answered() {
        let code = |missed, unknown, noticed| {
            exit_code(States {
                missed,
                unexecuted: 7,
                unknown,
                noticed,
            })
        };
        assert_eq!(code(1, 9, 0), Ok(1));
        assert_eq!(code(0, 1, 9), Ok(0));
        assert_eq!(
            code(0, 3, 0),
            Err("none of the 3 mutations got a reliable answer".into())
        );
        assert_eq!(
            code(0, 1, 0),
            Err("the only mutation got no reliable answer".into())
        );
        assert_eq!(code(0, 0, 0), Ok(0));
    }
}
