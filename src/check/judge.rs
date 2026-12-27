//! The runs with a mutation: in forks, in new processes, on several threads.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use super::choose::{Place, Scope};
use super::report::{Counter, Tally, print_finding};
use super::stopped;
use super::verdict::{Judged, Reason, Verdict, failures, verdict};
use crate::fork::{self, Mutant, Server};
use crate::run::{Mode, Outcome, Runner, Select};

/// Whether a file's control run collected and ran tests, set once by the first thread to need it.
type Control = OnceLock<Result<bool, String>>;

pub(super) struct Shared<'a> {
    pub(super) dir: &'a Path,
    pub(super) places: &'a [Place<'a>],
    pub(super) scope: Scope<'a>,
    /// Whether the check is in fast mode.
    pub(super) forks: bool,
    /// Set when a run failed: no thread takes another place.
    pub(super) stop: AtomicBool,
    /// The tests that noticed an earlier mutation, by file, latest first.
    pub(super) killers: Mutex<BTreeMap<&'a Path, Vec<&'a String>>>,
    pub(super) controls: Mutex<BTreeMap<&'a Path, Arc<Control>>>,
    pub(super) durations: &'a BTreeMap<String, f64>,
    pub(super) passed: &'a BTreeSet<String>,
    pub(super) timeout: Duration,
    /// What forks answered, by the index of the place.
    pub(super) forked: Mutex<BTreeMap<usize, Judged<'a>>>,
}

/// Asks forks about the places of `part` and ends their process. Returns whether their answers count; if
/// not, says so on `err`, keeps none and starts `counter` over for these places.
pub(super) fn forked(
    shared: &Shared<'_>,
    part: Range<usize>,
    mut server: Server<'_>,
    runner: &Runner<'_>,
    counter: &mut Counter,
    tally: &mut Tally,
    err: &mut impl Write,
) -> Result<bool, String> {
    let (first, asks) = (part.start, !part.is_empty());
    let asked = if part.is_empty() {
        Ok(())
    } else {
        ask_forks(shared, part, &mut server, runner, counter, err)?
    };
    let why = if server.finish() {
        asked.err()
    } else {
        Some("the process that forks did not end its session well")
    };
    let Some(why) = why else {
        return Ok(true);
    };
    tally.fast_off = Some(why.into());
    if asks {
        let _ = writeln!(err, "checking again without fast mode");
    }
    let answers = shared.forked.lock();
    answers.unwrap_or_else(PoisonError::into_inner).clear();
    let killers = shared.killers.lock();
    killers.unwrap_or_else(PoisonError::into_inner).clear();
    counter.forget(first);
    Ok(false)
}

/// Asks a fork about each place of `part`: an answer that a test noticed it or that it hangs is kept, one
/// that no test did is left to [`judge_survivor`], and a refusal to [`judge`].
///
/// A new process repeats the first noticed mutation of each file, and a last fork runs the tests
/// that noticed anything without a mutation. Only then do the answers reach [`Shared::forked`]; the
/// inner error says why they do not.
fn ask_forks(
    shared: &Shared<'_>,
    part: Range<usize>,
    server: &mut Server<'_>,
    runner: &Runner<'_>,
    counter: &mut Counter,
    err: &mut impl Write,
) -> Result<Result<(), &'static str>, String> {
    let mut answers = BTreeMap::new();
    let mut repeated = BTreeSet::new();
    let mut failed = BTreeSet::new();
    for index in part {
        let place = &shared.places[index];
        let ordered = shared.ordered(place);
        let text = place.mutation.run(&place.source);
        let asked = Mutant {
            target: &place.path,
            text: &text,
            span: place.mutation.span,
            select: &ordered,
        };
        let Some(ran) = server.mutant(&asked, shared.timeout).map_err(stopped)? else {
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
        counter.name(index, Instant::now(), err);
        if judged.verdict == Verdict::Noticed && repeated.insert(&place.path) {
            let again = runner
                .run(
                    &mutant(&place.path, &text, Select::Only(&ordered)),
                    Some(shared.timeout),
                )
                .map_err(stopped)?;
            judged.spent.confirmations = 1;
            judged.spent.confirmation_time = again.elapsed;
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
    let Some(control) = server.control(&failed, shared.timeout).map_err(stopped)? else {
        return Ok(Err(fork::BROKEN));
    };
    if !control.passed(&failed) {
        return Ok(Err("the tests fail in the last fork"));
    }
    if let Some(one) = answers.values_mut().next() {
        one.spent.confirmations += 1;
        one.spent.confirmation_time += control.elapsed;
    }
    *shared.forked.lock().unwrap_or_else(PoisonError::into_inner) = answers;
    Ok(Ok(()))
}

impl<'a> Shared<'a> {
    fn ordered(&self, place: &Place<'_>) -> Vec<String> {
        let killers = self.killers.lock().unwrap_or_else(PoisonError::into_inner);
        let file = killers
            .get(place.path.as_path())
            .map_or(&[][..], Vec::as_slice);
        order(&place.tests, file, self.durations)
    }

    fn remember(&self, place: &'a Place<'a>, killed_by: &[&'a String]) {
        let mut killers = self.killers.lock().unwrap_or_else(PoisonError::into_inner);
        let file = killers.entry(&place.path).or_default();
        for test in killed_by {
            file.retain(|killer| killer != test);
            file.insert(0, test);
        }
    }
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
        let place = &shared.places[index];
        let forked = shared
            .forked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&index);
        let judged = match forked {
            Some(judged) if judged.verdict != Verdict::Survived => Ok(judged),
            forked => {
                let ordered = shared.ordered(place);
                let text = place.mutation.run(&place.source);
                match forked {
                    Some(judged) => judge_survivor(runner, shared, place, &text, &ordered, judged),
                    None => judge(runner, shared, place, &text, &ordered),
                }
            }
        };
        if let Ok(judged) = &judged {
            shared.remember(place, &judged.killed_by);
        }
        if sender.send((index, judged)).is_err() {
            return;
        }
    }
}

/// Judges the places of `part` on one thread per runner, counts the verdicts in the places' order and
/// prints the findings on `out`.
///
/// # Errors
///
/// The first run that failed or was interrupted, once every thread has stopped.
pub(super) fn judge_all(
    shared: &Shared<'_>,
    part: Range<usize>,
    runners: &[Runner<'_>],
    counter: &mut Counter,
    tally: &mut Tally,
    out: &mut impl Write,
    err: &mut impl Write,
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
                    counter.name(index, Instant::now(), err);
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
                    && tally.count(dir, place, judged)
                {
                    line.push(place);
                }
                reported += 1;
                let next = shared.places[..part.end].get(reported);
                if next.is_none_or(|next| !next.shares_line(place))
                    && let Err(message) = print_finding(out, dir, shared.scope, &mut line, tally)
                {
                    shared.stop.store(true, Ordering::Relaxed);
                    failure.get_or_insert(message);
                }
            }
        }
    });
    failure.map_or(Ok(()), Err)
}

/// Asks every test of the baseline in a new process about a mutation no test noticed in a fork: only
/// that run can make it a finding. Without a clear answer, [`judge`] decides.
fn judge_survivor<'a>(
    runner: &Runner<'_>,
    shared: &Shared<'a>,
    place: &'a Place<'a>,
    text: &str,
    ordered: &[String],
    mut judged: Judged<'a>,
) -> Result<Judged<'a>, String> {
    if !ask_every_test(runner, shared, place, text, &mut judged)? {
        let spent = judged.spent;
        judged = judge(runner, shared, place, text, ordered)?;
        judged.spent.add(spent);
    }
    Ok(judged)
}

/// Runs every test of the baseline together with a mutation the mapped tests passed with, and returns
/// whether `judged` now holds a clear answer.
fn ask_every_test(
    runner: &Runner<'_>,
    shared: &Shared<'_>,
    place: &Place<'_>,
    text: &str,
    judged: &mut Judged<'_>,
) -> Result<bool, String> {
    let ran = runner
        .run(
            &mutant(&place.path, text, Select::All),
            Some(shared.timeout),
        )
        .map_err(stopped)?;
    judged.spent.confirmations += 1;
    judged.spent.confirmation_time += ran.elapsed;
    let expected: Vec<&String> = shared.passed.iter().collect();
    let found = verdict(&ran, &expected);
    let clear = !matches!(found, Verdict::Unknown(_));
    if clear {
        judged.verdict = found;
    }
    Ok(clear)
}

/// The mapped tests first, in `ordered`; only a mutation they all pass with meets the rest of the
/// passing tests.
///
/// A collection error under a mutation the failing process compiled counts as noticed once a
/// control run of the same selection with the file's own text collects; one control per file.
fn judge<'a>(
    runner: &Runner<'_>,
    shared: &Shared<'a>,
    place: &'a Place<'a>,
    text: &str,
    ordered: &[String],
) -> Result<Judged<'a>, String> {
    let mapped = runner
        .run(
            &mutant(&place.path, text, Select::Only(ordered)),
            Some(shared.timeout),
        )
        .map_err(stopped)?;
    let mut judged = Judged::mapped(&mapped, place);
    if matches!(judged.verdict, Verdict::Unknown(Reason::Collect(_))) && mapped.errors_compiled {
        let cell = Arc::clone(
            shared
                .controls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(&place.path)
                .or_default(),
        );
        let mut ran_control = None;
        let collects = cell
            .get_or_init(|| {
                let control = runner
                    .run(
                        &mutant(&place.path, &place.source, Select::Only(ordered)),
                        Some(shared.timeout),
                    )
                    .map_err(stopped)?;
                ran_control = Some(control.elapsed);
                Ok(control.errors.is_empty() && !control.outcomes.is_empty())
            })
            .clone()?;
        if let Some(elapsed) = ran_control {
            judged.spent.confirmations += 1;
            judged.spent.confirmation_time += elapsed;
        }
        if collects {
            judged.verdict = Verdict::NoticedByCollection;
        }
    }
    if judged.verdict != Verdict::Survived {
        return Ok(judged);
    }
    // In fast mode `judge_survivor` confirms the other lines with every test; a changed one gets the same.
    if shared.forks && place.changed && ask_every_test(runner, shared, place, text, &mut judged)? {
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
    let mut confirmation = runner
        .run(
            &mutant(&place.path, text, Select::Without(ordered)),
            Some(shared.timeout),
        )
        .map_err(stopped)?;
    let failed = |outcome: &Outcome| *outcome == Outcome::Failed;
    // The mapped run compiled the mutated file.
    confirmation.compiled |= !confirmation.outcomes.values().any(failed);
    judged.verdict = verdict(&confirmation, &expected);
    judged.spent.confirmations += 1;
    judged.spent.confirmation_time += confirmation.elapsed;
    Ok(judged)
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

pub(super) fn timeout(baseline: Duration) -> Duration {
    Duration::from_secs(10) + baseline * 2
}

fn mutant<'a>(path: &'a Path, text: &'a str, select: Select<'a>) -> Mode<'a> {
    Mode::Mutant {
        target: path,
        text,
        select,
    }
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
