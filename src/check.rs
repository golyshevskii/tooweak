//! `tooweak check`: the baseline run, the choice of mutations, one verdict per mutation, the report.
//!
//! A mutation is first run against the tests that executed its span in the baseline, those that
//! noticed an earlier mutation of the file first, then the fastest. If they all pass, the other
//! passing tests run with the same mutation, and only a mutation that survives both, compiled by
//! some test process, is reported. With `--jobs`, several mutations are judged at once, each in
//! its own workspace; the report keeps the order of the places.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{IsTerminal, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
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
    /// No test failed, but the mutation broke the collection: the failing process compiled it and
    /// a control run without it collected.
    NoticedByCollection,
    Survived,
    /// No reliable answer, and the message that explains it.
    Unknown(Reason, String),
}

/// Why a mutation got no reliable answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    Timeout,
    Collect,
    Unfinished,
    NotRun,
    NotCompiled,
}

impl Verdict {
    /// The verdict as the verdicts file writes it.
    fn word(&self) -> &'static str {
        match self {
            Verdict::Noticed => "noticed",
            Verdict::NoticedByCollection => "noticed collect",
            Verdict::Survived => "missed",
            Verdict::Unknown(Reason::Timeout, _) => "unknown timeout",
            Verdict::Unknown(Reason::Collect, _) => "unknown collect",
            Verdict::Unknown(Reason::Unfinished, _) => "unknown unfinished",
            Verdict::Unknown(Reason::NotRun, _) => "unknown not-run",
            Verdict::Unknown(Reason::NotCompiled, _) => "unknown not-compiled",
        }
    }
}

/// A mutation chosen for checking, with the tests that executed its span.
struct Place {
    path: PathBuf,
    /// The text the mutation's offsets refer to, shared by the places of one file.
    source: Arc<str>,
    mutation: Mutation,
    tests: Vec<String>,
}

impl Place {
    fn shares_line(&self, other: &Place) -> bool {
        self.path == other.path && self.mutation.line == other.mutation.line
    }
}

/// The runs made for the verdicts and the time they took, summed.
#[derive(Debug, Default, Clone, Copy)]
struct Spent {
    mapped: usize,
    mapped_time: Duration,
    confirmations: usize,
    confirmation_time: Duration,
}

impl Spent {
    fn add(&mut self, other: Spent) {
        self.mapped += other.mapped;
        self.mapped_time += other.mapped_time;
        self.confirmations += other.confirmations;
        self.confirmation_time += other.confirmation_time;
    }
}

/// The verdicts file's line of each chosen mutation no test executed, with its position among
/// the chosen mutations.
type Unexecuted = Vec<(usize, String)>;

/// The passing tests of the baseline and the lines each executed, by file.
type Coverage<'a> = BTreeMap<&'a Path, Vec<(&'a String, &'a BTreeSet<u32>)>>;

/// Runs the command and returns the exit code: `0`, `1` or `2`.
pub(crate) fn check(
    args: &cli::Check,
    interrupted: &Arc<AtomicBool>,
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
    interrupted: &Arc<AtomicBool>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<u8, String> {
    let started = Instant::now();
    let verdicts = verdicts_file()?;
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
                if let Some(verdicts) = verdicts {
                    verdicts.write("")?;
                }
                return Ok(0);
            }
            Some(changes)
        }
        None => None,
    };
    let files = candidates(&dir, &args.paths, &config)?;
    let workspace = Workspace::new().map_err(|error| no_workspace(&error))?;
    let baseline = Runner {
        command: &config.pytest,
        dir: &dir,
        workspace: &workspace,
        interrupted: Arc::clone(interrupted),
    }
    .run(&Mode::Map { files: &files }, None)
    .map_err(stopped)?;
    let passed = baseline_tests(&baseline)?;
    let (places, unexecuted) = choose(&dir, &files, &baseline, &passed, changes.as_ref(), err)?;
    let jobs = args
        .jobs
        .map_or(1, NonZeroUsize::get)
        .min(places.len().max(1));
    let extra = (1..jobs)
        .map(|_| Workspace::new())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| no_workspace(&error))?;
    let shared = Shared {
        places: &places,
        next: AtomicUsize::new(0),
        stop: AtomicBool::new(false),
        killers: Mutex::new(BTreeMap::new()),
        controls: Mutex::new(BTreeMap::new()),
        durations: &baseline.durations,
        passed: &passed,
        collected: &baseline.outcomes,
        timeout: timeout(baseline.elapsed),
    };
    let spaces: Vec<&Workspace> = std::iter::once(&workspace).chain(&extra).collect();
    let tally = judge_all(
        &shared,
        &spaces,
        &config.pytest,
        &dir,
        interrupted,
        out,
        err,
    )?;
    let Tally {
        noticed,
        by_collection,
        missed,
        unknown,
        spent,
        verdicts: mut lines,
    } = tally;
    let unexecuted_count = unexecuted.len();
    writeln!(
        out,
        "checked {} mutations: {noticed} noticed by the tests{}, {missed} not noticed, {unknown} \
         without a reliable answer; {unexecuted_count} not executed by any test; baseline {:.1}s, \
         {} mapped runs {:.1}s, {} confirmation runs {:.1}s, total {:.1}s",
        places.len(),
        if by_collection > 0 {
            format!(" ({by_collection} of them by a collection error)")
        } else {
            String::new()
        },
        baseline.elapsed.as_secs_f64(),
        spent.mapped,
        spent.mapped_time.as_secs_f64(),
        spent.confirmations,
        spent.confirmation_time.as_secs_f64(),
        started.elapsed().as_secs_f64()
    )
    .map_err(|error| error.to_string())?;
    if interrupted.load(Ordering::Relaxed) {
        return Err(stopped(Stop::Interrupted));
    }
    if let Some(verdicts) = verdicts {
        for (position, line) in unexecuted {
            lines.insert(position, line);
        }
        verdicts.write(&lines.concat())?;
    }
    exit_code(noticed, missed, unknown)
}

/// The file `TOOWEAK_VERDICTS` names. It appears only when the check finishes: the verdicts go
/// to `<path>.partial`, renamed once complete and removed when dropped unwritten, so a check
/// that failed, was interrupted or was killed never leaves a file that reads as a finished run.
struct Verdicts {
    path: PathBuf,
    partial: PathBuf,
    file: Option<fs::File>,
}

impl Verdicts {
    /// Writes the whole file and puts it at its path.
    fn write(mut self, text: &str) -> Result<(), String> {
        if let Some(file) = &mut self.file {
            file.write_all(text.as_bytes())
                .and_then(|()| fs::rename(&self.partial, &self.path))
                .map_err(|error| cannot_write(&self.path, &error))?;
        }
        self.file = None;
        Ok(())
    }
}

impl Drop for Verdicts {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            let _ = fs::remove_file(&self.partial);
        }
    }
}

/// The file `TOOWEAK_VERDICTS` names, with the verdicts of an earlier run removed.
///
/// # Errors
///
/// A message naming the path when the earlier file cannot be removed or the partial file cannot
/// be created.
fn verdicts_file() -> Result<Option<Verdicts>, String> {
    let Some(path) = std::env::var_os("TOOWEAK_VERDICTS").map(PathBuf::from) else {
        return Ok(None);
    };
    match fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(cannot_write(&path, &error));
        }
        _ => {}
    }
    let mut partial = path.clone().into_os_string();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let file = fs::File::create(&partial).map_err(|error| cannot_write(&path, &error))?;
    Ok(Some(Verdicts {
        path,
        partial,
        file: Some(file),
    }))
}

fn cannot_write(path: &Path, error: &std::io::Error) -> String {
    format!("cannot write the verdicts file {}: {error}", path.display())
}

/// `1` with a finding, `0` without; an error when every checked mutation went without an answer.
fn exit_code(noticed: usize, missed: usize, unknown: usize) -> Result<u8, String> {
    if unknown > 0 && noticed + missed == 0 {
        return Err("no checked mutation got a reliable answer".into());
    }
    Ok(u8::from(missed > 0))
}

/// Whether a file's control run collected and ran tests, set once by the first thread to need it.
type Control = OnceLock<Result<bool, String>>;

/// What the threads that judge mutations share.
struct Shared<'a> {
    places: &'a [Place],
    /// The index of the next place to judge.
    next: AtomicUsize,
    /// Set when a run failed: no thread takes another place.
    stop: AtomicBool,
    /// The tests that noticed an earlier mutation, by file, latest first.
    killers: Mutex<BTreeMap<&'a Path, Vec<String>>>,
    /// Whether the control run of a file, without its mutation, collected and ran tests; one per
    /// file, which the other threads wait for.
    controls: Mutex<BTreeMap<&'a Path, Arc<Control>>>,
    durations: &'a BTreeMap<String, f64>,
    passed: &'a BTreeSet<String>,
    /// Every test the baseline ran, with its outcome.
    collected: &'a BTreeMap<String, Outcome>,
    timeout: Duration,
}

/// Judges places one at a time until none is left or another thread failed, sending each result
/// with its place's index.
fn work(
    shared: &Shared<'_>,
    runner: &Runner<'_>,
    sender: &mpsc::Sender<(usize, Result<Judged, String>)>,
) {
    while !shared.stop.load(Ordering::Relaxed) {
        let index = shared.next.fetch_add(1, Ordering::Relaxed);
        let Some(place) = shared.places.get(index) else {
            return;
        };
        let ordered = {
            let killers = shared
                .killers
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let file = killers
                .get(place.path.as_path())
                .map_or(&[][..], Vec::as_slice);
            order(&place.tests, file, shared.durations)
        };
        let text = place.mutation.apply(&place.source);
        let judged = judge(runner, shared, place, &text, &ordered);
        if let Ok(judged) = &judged {
            let mut killers = shared
                .killers
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let file = killers.entry(&place.path).or_default();
            for test in &judged.killed_by {
                file.retain(|killer| killer != test);
                file.insert(0, test.clone());
            }
        }
        if sender.send((index, judged)).is_err() {
            return;
        }
    }
}

/// The verdicts reported so far and the runs they took.
#[derive(Default)]
struct Tally {
    noticed: usize,
    /// Of `noticed`, those noticed only by a collection error.
    by_collection: usize,
    missed: usize,
    unknown: usize,
    spent: Spent,
    /// One line of the verdicts file per reported place.
    verdicts: Vec<String>,
}

/// Judges every place on one thread per workspace and reports the verdicts in the places' order:
/// a finding on `out`, a mutation without an answer on `err`.
///
/// # Errors
///
/// The first run that failed or was interrupted, once every thread has stopped.
fn judge_all(
    shared: &Shared<'_>,
    spaces: &[&Workspace],
    command: &[String],
    dir: &Path,
    interrupted: &Arc<AtomicBool>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<Tally, String> {
    let progress = std::io::stderr().is_terminal();
    let mut tally = Tally::default();
    let mut failure = None;
    let mut line: Vec<&Place> = Vec::new();
    let (sender, receiver) = mpsc::channel();
    thread::scope(|scope| -> Result<(), String> {
        for space in spaces {
            let runner = Runner {
                command,
                dir,
                workspace: space,
                interrupted: Arc::clone(interrupted),
            };
            let sender = sender.clone();
            scope.spawn(move || work(shared, &runner, &sender));
        }
        drop(sender);
        let mut done: Vec<Option<Judged>> = shared.places.iter().map(|_| None).collect();
        let mut reported = 0;
        for (index, judged) in receiver {
            match judged {
                Ok(judged) => done[index] = Some(judged),
                Err(message) => {
                    shared.stop.store(true, Ordering::Relaxed);
                    failure.get_or_insert(message);
                }
            }
            while let Some(judged) = done.get_mut(reported).and_then(Option::take) {
                let place = &shared.places[reported];
                reported += 1;
                if line.first().is_some_and(|first| !first.shares_line(place)) {
                    print_finding(out, dir, &mut line)?;
                }
                let label = format!(
                    "{}:{}: {}",
                    shown(dir, &place.path),
                    place.mutation.line,
                    place.mutation.rule
                );
                if progress {
                    let _ = writeln!(err, "[{reported}/{}] {label}", shared.places.len());
                }
                tally.spent.add(judged.spent);
                tally.verdicts.push(format!(
                    "{} {}\n",
                    key(dir, &place.path, &place.mutation),
                    judged.verdict.word()
                ));
                match judged.verdict {
                    Verdict::Noticed => tally.noticed += 1,
                    Verdict::NoticedByCollection => {
                        tally.noticed += 1;
                        tally.by_collection += 1;
                    }
                    Verdict::Survived => {
                        tally.missed += 1;
                        line.push(place);
                    }
                    Verdict::Unknown(_, reason) => {
                        tally.unknown += 1;
                        let _ = writeln!(err, "{label} no reliable answer: {reason}");
                    }
                }
            }
        }
        print_finding(out, dir, &mut line)
    })?;
    failure.map_or(Ok(tally), Err)
}

/// Prints the unnoticed mutations of one line as one finding and forgets them.
fn print_finding(out: &mut impl Write, dir: &Path, line: &mut Vec<&Place>) -> Result<(), String> {
    let Some(first) = line.first() else {
        return Ok(());
    };
    let text = finding(&shown(dir, &first.path), line);
    line.clear();
    writeln!(out, "{text}").map_err(|error| error.to_string())
}

/// What judging one mutation found, and the runs it took.
struct Judged {
    verdict: Verdict,
    /// The mapped tests that failed.
    killed_by: Vec<String>,
    spent: Spent,
}

/// The mapped tests first, in `ordered`; only a mutation they all pass with meets the rest of the
/// passing tests.
///
/// The confirmation runs every test the baseline ran but the mapped ones, which already passed
/// with this mutation, in pytest's order; it expects the baseline's passing tests among them to
/// pass, and counts as compiled because the mapped run compiled the mutated file. Without other
/// tests there is nothing to confirm.
///
/// A collection error under a mutation the failing process compiled counts as noticed once a
/// control run of the same selection with the file's own text collects; one control per file.
fn judge<'a>(
    runner: &Runner<'_>,
    shared: &Shared<'a>,
    place: &'a Place,
    text: &str,
    ordered: &[String],
) -> Result<Judged, String> {
    let mapped = runner
        .run(
            &mutant(&place.path, text, ordered, true),
            Some(shared.timeout),
        )
        .map_err(stopped)?;
    let mut judged = Judged {
        verdict: verdict(&mapped, &place.tests),
        killed_by: mapped
            .outcomes
            .iter()
            .filter(|(_, outcome)| **outcome == Outcome::Failed)
            .map(|(test, _)| test.clone())
            .collect(),
        spent: Spent {
            mapped: 1,
            mapped_time: mapped.elapsed,
            ..Spent::default()
        },
    };
    if matches!(judged.verdict, Verdict::Unknown(Reason::Collect, _)) && mapped.errors_compiled {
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
                        &mutant(&place.path, &place.source, ordered, true),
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
    let mapped_tests: BTreeSet<&String> = place.tests.iter().collect();
    let rest: Vec<String> = shared
        .collected
        .keys()
        .filter(|test| !mapped_tests.contains(test))
        .cloned()
        .collect();
    if rest.is_empty() {
        return Ok(judged);
    }
    let expected: Vec<String> = rest
        .iter()
        .filter(|test| shared.passed.contains(*test))
        .cloned()
        .collect();
    let mut confirmation = runner
        .run(
            &mutant(&place.path, text, &rest, false),
            Some(shared.timeout),
        )
        .map_err(stopped)?;
    confirmation.compiled = true;
    judged.verdict = verdict(&confirmation, &expected);
    judged.spent.confirmations = 1;
    judged.spent.confirmation_time = confirmation.elapsed;
    Ok(judged)
}

/// The mutations to check, with the tests that executed each, and those no test executed.
///
/// With `changes`, only a mutation on a changed line or executed by a changed test is chosen.
fn choose(
    dir: &Path,
    files: &[PathBuf],
    baseline: &Ran,
    passed: &BTreeSet<String>,
    changes: Option<&BTreeMap<PathBuf, FileChanges>>,
    err: &mut impl Write,
) -> Result<(Vec<Place>, Unexecuted), String> {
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
    let mut unexecuted = Vec::new();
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
        let source: Arc<str> = match fs::read(path).map(String::from_utf8) {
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
                let line = format!("{} unexecuted\n", key(dir, path, &mutation));
                unexecuted.push((places.len() + unexecuted.len(), line));
            } else if chosen {
                places.push(Place {
                    path: path.clone(),
                    source: Arc::clone(&source),
                    mutation,
                    tests,
                });
            }
        }
    }
    Ok((places, unexecuted))
}

/// The order to run `tests` in: those that noticed an earlier mutation of the file, latest first,
/// then the rest by their baseline time, fastest first.
fn order(tests: &[String], killers: &[String], durations: &BTreeMap<String, f64>) -> Vec<String> {
    let rank = |test: &String| killers.iter().position(|killer| killer == test);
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
    ordered
}

/// The limit on one mutant run: ten seconds plus twice the baseline.
fn timeout(baseline: Duration) -> Duration {
    Duration::from_secs(10) + baseline * 2
}

fn mutant<'a>(path: &'a Path, text: &'a str, select: &'a [String], ordered: bool) -> Mode<'a> {
    Mode::Mutant {
        target: path,
        text,
        select: Some(select),
        ordered,
    }
}

fn no_workspace(error: &std::io::Error) -> String {
    format!("cannot create a temporary directory: {error}")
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
        return Verdict::Unknown(
            Reason::Timeout,
            "timed out, the test processes were killed".into(),
        );
    }
    if !ran.errors.is_empty() {
        return Verdict::Unknown(
            Reason::Collect,
            format!("pytest could not collect {}", ran.errors.join(", ")),
        );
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
        return Verdict::Unknown(
            Reason::Unfinished,
            format!("pytest did not finish its session: {last}"),
        );
    }
    let missing = expected
        .iter()
        .filter(|test| ran.outcomes.get(*test) != Some(&Outcome::Passed))
        .count();
    if missing > 0 {
        let last = ran.output.lines().last().unwrap_or_default();
        return Verdict::Unknown(
            Reason::NotRun,
            format!("{missing} expected tests did not pass or run: {last}"),
        );
    }
    if !ran.compiled {
        return Verdict::Unknown(
            Reason::NotCompiled,
            "no test process compiled the mutated file".into(),
        );
    }
    Verdict::Survived
}

/// One finding: the unnoticed mutations of one line of `path`, each with its own changed line.
fn finding(path: &str, line: &[&Place]) -> String {
    let number = line[0].mutation.line;
    let nth = |text: &str| {
        let found = text.lines().nth(number as usize - 1);
        found.unwrap_or_default().trim().to_owned()
    };
    let (mut rules, mut tests) = (Vec::new(), Vec::new());
    let mut seen = BTreeSet::new();
    let mut changes = String::new();
    for place in line {
        let rule = place.mutation.rule.to_string();
        if !rules.contains(&rule) {
            rules.push(rule);
        }
        let _ = writeln!(changes, "  + {}", nth(&place.mutation.apply(&place.source)));
        for test in &place.tests {
            if seen.insert(test) {
                tests.push(test.as_str());
            }
        }
    }
    let change = if line.len() == 1 { "this" } else { "each" };
    let mut text = format!(
        "{path}:{number}: {} the tests passed with {change} change\n  - {}\n{changes}",
        rules.join(", "),
        nth(&line[0].source)
    );
    let shown = tests.len().min(3);
    let _ = write!(text, "  executed by: {}", tests[..shown].join(", "));
    if tests.len() > shown {
        let _ = write!(text, " and {} more", tests.len() - shown);
    }
    text
}

/// `path:line:column RULE`, the key of a mutation in the verdicts file.
fn key(dir: &Path, path: &Path, mutation: &Mutation) -> String {
    format!(
        "{}:{}:{} {}",
        shown(dir, path),
        mutation.line,
        mutation.column,
        mutation.rule
    )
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
            finding("a.py", &[&place]),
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
    fn mapped_tests_run_earlier_killers_first_then_the_fastest_first() {
        let tests = ["a", "b", "c", "d"].map(String::from);
        let durations = BTreeMap::from([
            ("a".to_owned(), 3.0),
            ("b".to_owned(), 1.0),
            ("c".to_owned(), 2.0),
        ]);
        let killers = ["x", "c"].map(String::from);
        assert_eq!(order(&tests, &killers, &durations), ["c", "d", "b", "a"]);
        assert_eq!(order(&tests, &[], &BTreeMap::new()), tests);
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
