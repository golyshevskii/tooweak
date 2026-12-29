//! The runs with a mutation: in forks, in new processes, on several threads.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use super::choose::{Place, Scope};
use super::report::Report;
use super::verdict::{Judged, Reason, Spent, Verdict, failures, verdict};
use crate::fork::{self, Mutant, Server};
use crate::run::{Mode, Ran, Runner, Select, Stop};

/// Whether a file's control run collected and ran tests, set once by the first thread to need it.
type Control = OnceLock<Result<bool, String>>;

/// What every thread needs to judge the places, and what they learn from each other.
pub(super) struct Shared<'a> {
    pub(super) places: &'a [Place<'a>],
    pub(super) scope: Scope<'a>,
    dir: &'a Path,
    /// Whether the check is in fast mode.
    forks: bool,
    /// Set when a run failed: no thread takes another place.
    stop: AtomicBool,
    /// The tests that noticed an earlier mutation, by file, latest first.
    killers: Mutex<BTreeMap<&'a Path, Vec<&'a String>>>,
    controls: Mutex<BTreeMap<&'a Path, Arc<Control>>>,
    durations: &'a BTreeMap<String, f64>,
    passed: &'a BTreeSet<String>,
    pub(super) timeout: Duration,
    /// What forks answered, by the index of the place.
    forked: Mutex<BTreeMap<usize, Judged<'a>>>,
}

impl<'a> Shared<'a> {
    pub(super) fn new(
        dir: &'a Path,
        places: &'a [Place<'a>],
        scope: Scope<'a>,
        forks: bool,
        baseline: &'a Ran,
        passed: &'a BTreeSet<String>,
    ) -> Shared<'a> {
        Shared {
            places,
            scope,
            dir,
            forks,
            stop: AtomicBool::new(false),
            killers: Mutex::default(),
            controls: Mutex::default(),
            durations: &baseline.durations,
            passed,
            timeout: timeout(baseline.elapsed),
            forked: Mutex::default(),
        }
    }

    fn trial<'r>(&'r self, runner: &'r Runner<'r>, index: usize) -> Trial<'r, 'a> {
        let place = &self.places[index];
        Trial {
            shared: self,
            runner,
            place,
            ordered: self.ordered(place),
            text: place.mutation.run(&place.source),
        }
    }

    fn ordered(&self, place: &Place<'_>) -> Vec<String> {
        let killers = locked(&self.killers);
        let file = killers
            .get(place.path.as_path())
            .map_or(&[][..], Vec::as_slice);
        order(&place.tests, file, self.durations)
    }

    fn remember(&self, place: &'a Place<'a>, killed_by: &[&'a String]) {
        let mut killers = locked(&self.killers);
        let file = killers.entry(&place.path).or_default();
        for test in killed_by {
            file.retain(|killer| killer != test);
            file.insert(0, test);
        }
    }
}

/// What `mutex` holds, also after another thread panicked with it.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks forks about the places of `part` and ends their process. Returns whether their answers count; if
/// not, says so, keeps none and starts the progress over for these places.
pub(super) fn forked(
    shared: &Shared<'_>,
    part: Range<usize>,
    mut server: Server<'_>,
    runner: &Runner<'_>,
    report: &mut Report<'_>,
) -> Result<bool, String> {
    let (first, asks) = (part.start, !part.is_empty());
    let asked = if part.is_empty() {
        Ok(())
    } else {
        ask_forks(shared, part, &mut server, runner, report)?
    };
    let why = if server.finish() {
        asked.err()
    } else {
        Some("the process that forks did not end its session well")
    };
    let Some(why) = why else {
        return Ok(true);
    };
    report.tally.fast_off = Some(why.into());
    if asks {
        report.say("checking again without fast mode");
    }
    locked(&shared.forked).clear();
    locked(&shared.killers).clear();
    report.forget(first);
    Ok(false)
}

/// Asks a fork about each place of `part`: an answer that a test noticed it or that it hangs is kept, one
/// that no test did is left to [`Trial::judge_survivor`], and a refusal to [`Trial::judge`].
///
/// A new process repeats the first noticed mutation of each file, and a last fork runs the tests
/// that noticed anything without a mutation. Only then do the answers reach [`Shared::forked`]; the
/// inner error says why they do not.
fn ask_forks(
    shared: &Shared<'_>,
    part: Range<usize>,
    server: &mut Server<'_>,
    runner: &Runner<'_>,
    report: &mut Report<'_>,
) -> Result<Result<(), &'static str>, String> {
    let mut answers = BTreeMap::new();
    let mut repeated = BTreeSet::new();
    let mut failed = BTreeSet::new();
    for index in part {
        let trial = shared.trial(runner, index);
        let place = trial.place;
        let asked = Mutant {
            target: &place.path,
            text: &trial.text,
            span: place.mutation.span,
            select: &trial.ordered,
        };
        let Some(ran) = server.mutant(&asked, shared.timeout)? else {
            return Ok(Err(fork::BROKEN));
        };
        if ran.refused.is_some() {
            continue;
        }
        let mut judged = Judged::mapped(&ran, place);
        if !matches!(
            judged.verdict,
            Verdict::Noticed | Verdict::Survived | Verdict::Unknown(Reason::Timeout)
        ) {
            continue;
        }
        report.tried(index);
        if judged.verdict == Verdict::Noticed && repeated.insert(&place.path) {
            let again = trial.run(&trial.text, Select::Only(&trial.ordered))?;
            judged.spent.confirm(again.elapsed);
            if verdict(&again, &place.tests) != Verdict::Noticed {
                return Ok(Err("a new process does not confirm what a fork noticed"));
            }
        }
        judged.spent.forks = usize::from(judged.verdict != Verdict::Survived);
        shared.remember(place, &judged.killed_by);
        failed.extend(failures(&ran).cloned());
        answers.insert(index, judged);
    }
    let failed: Vec<String> = failed.into_iter().collect();
    let Some(control) = server.control(&failed, shared.timeout)? else {
        return Ok(Err(fork::BROKEN));
    };
    if !control.passed(&failed) {
        return Ok(Err("the tests fail in the last fork"));
    }
    if let Some(one) = answers.values_mut().next() {
        one.spent.confirm(control.elapsed);
    }
    *locked(&shared.forked) = answers;
    Ok(Ok(()))
}

/// Judges the places from `next` to `end` one at a time until none is left or another thread failed,
/// sending each result with its place's index.
fn work<'a>(
    shared: &Shared<'a>,
    next: &AtomicUsize,
    end: usize,
    runner: &Runner<'_>,
    sender: &mpsc::Sender<(usize, Result<Judged<'a>, String>)>,
) {
    while !shared.stop.load(Ordering::Relaxed) {
        let index = next.fetch_add(1, Ordering::Relaxed);
        if index >= end {
            return;
        }
        let forked = locked(&shared.forked).remove(&index);
        let judged = match forked {
            Some(judged) if judged.verdict != Verdict::Survived => Ok(judged),
            Some(judged) => shared.trial(runner, index).judge_survivor(judged),
            None => shared.trial(runner, index).judge(),
        };
        if let Ok(judged) = &judged {
            shared.remember(&shared.places[index], &judged.killed_by);
        }
        if sender.send((index, judged)).is_err() {
            return;
        }
    }
}

/// Judges the places of `part` on one thread per runner, counts the verdicts in the places' order and
/// prints the findings.
///
/// # Errors
///
/// The first run that failed or was interrupted, once every thread has stopped.
pub(super) fn judge_all(
    shared: &Shared<'_>,
    part: Range<usize>,
    runners: &[Runner<'_>],
    report: &mut Report<'_>,
) -> Result<(), String> {
    let dir = shared.dir;
    let next = AtomicUsize::new(part.start);
    let mut failure = None;
    let mut line: Vec<&Place<'_>> = Vec::new();
    let (sender, receiver) = mpsc::channel();
    thread::scope(|scope| {
        for runner in runners {
            let (sender, next) = (sender.clone(), &next);
            scope.spawn(move || work(shared, next, part.end, runner, &sender));
        }
        drop(sender);
        let mut done: Vec<Option<Judged<'_>>> = shared.places.iter().map(|_| None).collect();
        let mut reported = part.start;
        // The last round is for a failure: a place before some with an answer has none.
        for answer in receiver.into_iter().map(Some).chain([None]) {
            let ended = answer.is_none();
            match answer {
                None => {}
                Some((index, Ok(judged))) => {
                    report.tried(index);
                    done[index] = Some(judged);
                }
                Some((_, Err(message))) => {
                    shared.stop.store(true, Ordering::Relaxed);
                    failure.get_or_insert(message);
                }
            }
            while reported < part.end && (ended || done[reported].is_some()) {
                let place = &shared.places[reported];
                if let Some(judged) = done[reported].take()
                    && report.tally.count(dir, place, judged)
                {
                    line.push(place);
                }
                reported += 1;
                let next = shared.places[..part.end].get(reported);
                if next.is_none_or(|next| !next.shares_line(place))
                    && let Err(message) = report.finding(dir, shared.scope, &mut line)
                {
                    shared.stop.store(true, Ordering::Relaxed);
                    failure.get_or_insert(message);
                }
            }
        }
    });
    failure.map_or(Ok(()), Err)
}

/// A mutation about to be judged.
struct Trial<'r, 'a> {
    shared: &'r Shared<'a>,
    runner: &'r Runner<'r>,
    place: &'a Place<'a>,
    /// The mutated file.
    text: String,
    /// The mapped tests in the order to run them.
    ordered: Vec<String>,
}

impl<'a> Trial<'_, 'a> {
    /// One run with `text` in place of the file.
    fn run(&self, text: &str, select: Select<'_>) -> Result<Ran, Stop> {
        let mode = Mode::Mutant {
            target: &self.place.path,
            text,
            select,
        };
        self.runner.run(&mode, Some(self.shared.timeout))
    }

    /// The mapped tests first; only a mutation they all pass with meets the rest of the passing tests.
    fn judge(&self) -> Result<Judged<'a>, String> {
        let (shared, place) = (self.shared, self.place);
        let mapped = self.run(&self.text, Select::Only(&self.ordered))?;
        let mut judged = Judged::mapped(&mapped, place);
        if matches!(judged.verdict, Verdict::Unknown(Reason::Collect(_)))
            && mapped.errors_compiled
            && self.collects_unchanged(&mut judged.spent)?
        {
            judged.verdict = Verdict::NoticedByCollection;
        }
        if judged.verdict != Verdict::Survived {
            return Ok(judged);
        }
        // In fast mode `judge_survivor` confirms the other lines with every test; a changed one gets the same.
        if shared.forks && place.changed && self.ask_every_test(&mut judged)? {
            return Ok(judged);
        }
        let mapped_tests: BTreeSet<&String> = place.tests.iter().copied().collect();
        let expected: Vec<&String> = shared
            .passed
            .iter()
            .filter(|test| !mapped_tests.contains(test))
            .collect();
        if expected.is_empty() && mapped.left_out == 0 {
            return Ok(judged);
        }
        // The mapped tests already passed with this mutation. The rest run in pytest's order, also a test that
        // only the mutation adds, as a new parameter.
        let mut confirmation = self.run(&self.text, Select::Without(&self.ordered))?;
        // The mapped run compiled the mutated file.
        let none_failed = failures(&confirmation).next().is_none();
        confirmation.compiled |= none_failed;
        judged.verdict = verdict(&confirmation, &expected);
        judged.failed = failures(&confirmation).cloned().collect();
        judged.spent.confirm(confirmation.elapsed);
        Ok(judged)
    }

    /// Asks every test of the baseline in a new process about a mutation no test noticed in a fork. Without
    /// a clear answer, [`Trial::judge`] decides.
    fn judge_survivor(&self, mut judged: Judged<'a>) -> Result<Judged<'a>, String> {
        if !self.ask_every_test(&mut judged)? {
            let spent = judged.spent;
            judged = self.judge()?;
            judged.spent.add(spent);
        }
        Ok(judged)
    }

    /// Runs every test of the baseline together with a mutation the mapped tests passed with, and returns
    /// whether `judged` now holds a clear answer.
    fn ask_every_test(&self, judged: &mut Judged<'_>) -> Result<bool, String> {
        let ran = self.run(&self.text, Select::All)?;
        judged.spent.confirm(ran.elapsed);
        let expected: Vec<&String> = self.shared.passed.iter().collect();
        let found = verdict(&ran, &expected);
        let clear = !matches!(found, Verdict::Unknown(_));
        if clear {
            judged.verdict = found;
            judged.failed = failures(&ran).cloned().collect();
        }
        Ok(clear)
    }

    /// Whether the mapped tests collect with the file's own text, so that a collection error under the
    /// mutation is its doing. One run answers for every mutation of the file.
    fn collects_unchanged(&self, spent: &mut Spent) -> Result<bool, String> {
        let control = Arc::clone(
            locked(&self.shared.controls)
                .entry(&self.place.path)
                .or_default(),
        );
        control
            .get_or_init(|| {
                let ran = self.run(&self.place.source, Select::Only(&self.ordered))?;
                spent.confirm(ran.elapsed);
                Ok(ran.errors.is_empty() && !ran.outcomes.is_empty())
            })
            .clone()
    }
}

/// The order to run `tests` in: those that noticed an earlier mutation of the file, latest first,
/// then the rest by their baseline time, fastest first.
fn order(tests: &[&String], killers: &[&String], durations: &BTreeMap<String, f64>) -> Vec<String> {
    let rank = |test: &String| killers.iter().position(|killer| *killer == test);
    let mut ordered = tests.to_vec();
    ordered.sort_by(|a, b| match (rank(a), rank(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => {
            let time = |test: &String| durations.get(test).copied().unwrap_or_default();
            time(a).total_cmp(&time(b))
        }
    });
    ordered.into_iter().cloned().collect()
}

fn timeout(baseline: Duration) -> Duration {
    Duration::from_secs(10) + baseline * 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_tests_run_earlier_killers_first_then_the_fastest_first() {
        let names = ["a", "b", "c", "d"].map(String::from);
        let tests: Vec<&String> = names.iter().collect();
        let durations = BTreeMap::from([
            ("a".to_owned(), 3.0),
            ("b".to_owned(), 1.0),
            ("c".to_owned(), 2.0),
        ]);
        let killers = [&"x".to_owned(), &names[2]];
        assert_eq!(order(&tests, &killers, &durations), ["c", "d", "b", "a"]);
        assert_eq!(order(&tests, &[], &BTreeMap::new()), names);
    }

    #[test]
    fn the_mutant_limit_is_ten_seconds_plus_twice_the_baseline() {
        assert_eq!(timeout(Duration::from_secs(3)), Duration::from_secs(16));
    }
}
