//! `tooweak check`: the baseline run, the choice of mutations, one verdict per mutation, the report.
//!
//! A mutation is first run against the tests that executed its span in the baseline, those that
//! noticed an earlier mutation of the file first, then the fastest. If they all pass, the other
//! passing tests run with the same mutation, and only a mutation that survives both, compiled by
//! some test process, is reported. With `--jobs`, several mutations are judged at once, each in
//! its own workspace; the report keeps the order of the places.

use std::borrow::Borrow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{IsTerminal, Write};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::cli;
use crate::config::{self, Config};
use crate::diff::{self, FileChanges};
use crate::fork::{self, Mutant, Server};
use crate::mutate::{self, Function, Mutation};
use crate::run::{Ended, Mode, Outcome, Ran, Runner, Select, Stop, TestInfo, Workspace};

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
struct Place<'a> {
    path: PathBuf,
    /// The text the mutation's offsets refer to, shared by the places of one file.
    source: Arc<str>,
    mutation: Mutation,
    /// Borrowed: a suite of thousands of tests can execute thousands of places.
    tests: Vec<&'a String>,
    /// Whether `--diff` found a changed line in the span of a mutation of this one's line.
    changed: bool,
}

impl Place<'_> {
    fn shares_line(&self, other: &Place<'_>) -> bool {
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
    /// The mutations a fork answered.
    forks: usize,
}

impl Spent {
    fn add(&mut self, other: Spent) {
        self.forks += other.forks;
        self.mapped += other.mapped;
        self.mapped_time += other.mapped_time;
        self.confirmations += other.confirmations;
        self.confirmation_time += other.confirmation_time;
    }
}

/// What [`choose`] found in the code files.
struct Chosen<'a> {
    /// In the order of the report: with `--diff`, the lines with a changed place come first.
    places: Vec<Place<'a>>,
    /// The verdicts file's line of each chosen mutation no test executed, with its position among
    /// the chosen mutations.
    unexecuted: Vec<(usize, String)>,
    /// The files most of whose mutations in functions no passing test executed: the number of these and
    /// the file with both numbers. With `--diff`, the files with such mutations on changed lines: the
    /// number of these lines and the file with them.
    unchecked: Vec<(usize, String)>,
}

/// The passing tests of the baseline and the lines each executed, by file.
type Coverage<'a> = BTreeMap<&'a Path, Vec<(&'a String, &'a BTreeSet<u32>)>>;

/// Runs the command and returns the exit code: `0`, `1` or `2`.
pub(crate) fn check(
    args: &cli::Check,
    interrupted: &Arc<AtomicBool>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> u8 {
    match run(args, None, interrupted, out, err) {
        Ok(code) => code,
        Err(message) => {
            let _ = writeln!(err, "error: {message}");
            2
        }
    }
}

/// The whole check. When the forks' answers do not count, it starts again without forks: nothing
/// that process said counts, what the tests execute included. Only the tests that passed `before`
/// are remembered, as a mutation may have broken what some of them need, and `diff-only` is not read:
/// a check without it would shrink.
fn run(
    args: &cli::Check,
    before: Option<&BTreeSet<String>>,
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
    let only = args.diff_only || (before.is_none() && config.diff_only && args.diff.is_some());
    let changes = match &args.diff {
        Some(rev) => {
            let changes = diff::changes(&dir, rev)?;
            if let Some(why) = changes.nothing().filter(|_| !only) {
                writeln!(out, "nothing to check: {why} since {rev}")
                    .map_err(|error| error.to_string())?;
                if let Some(verdicts) = verdicts {
                    verdicts.write("")?;
                }
                return Ok(0);
            }
            Some(changes.files)
        }
        None => None,
    };
    let changes = changes.as_ref();
    let files = candidates(&dir, &args.paths, &config)?;
    let watched = watched(&files, changes);
    let workspace = Workspace::new().map_err(|error| no_workspace(&error))?;
    let runner = Runner {
        command: &config.pytest,
        dir: &dir,
        workspace: &workspace,
        interrupted: Arc::clone(interrupted),
    };
    let forks =
        before.is_none() && config.fast_mode && args.jobs.is_none_or(|jobs| jobs.get() == 1);
    let edited = only || touched(&files, changes);
    let (baseline, mut server) = first_run(&runner, &watched, forks && !edited, err)?;
    let passed = baseline_tests(&baseline)?;
    if let Some(before) = before {
        none_lost(before, &passed)?;
    }
    let Chosen {
        places,
        unexecuted,
        mut unchecked,
    } = choose(&dir, &files, &baseline, &passed, changes, only, err)?;
    say_size(err, &places, changes.is_some(), baseline.elapsed);
    let extra = more_workspaces(args.jobs, places.len())?;
    let shared = Shared {
        places: &places,
        forks,
        stop: AtomicBool::new(false),
        killers: Mutex::new(BTreeMap::new()),
        controls: Mutex::new(BTreeMap::new()),
        durations: &baseline.durations,
        passed: &passed,
        timeout: timeout(baseline.elapsed),
        forked: Mutex::new(BTreeMap::new()),
    };
    let mut counter = Counter::new(&dir, places.len());
    let runners = runners(&runner, &extra);
    let mut tally = Tally::default();
    let first = judge_changed(&shared, &runners, &mut counter, &mut tally, out, err)?;
    let rest = first..places.len();
    if forks && edited && !rest.is_empty() {
        server = later_server(&runner, &watched, &passed, &mut tally, err)?;
    }
    if let Some(server) = server
        && !forked(&shared, rest.clone(), server, &runner, &mut counter, err)?
        && !edited
    {
        drop(verdicts);
        return run(args, Some(&passed), interrupted, out, err);
    }
    judge_all(&shared, rest, &runners, &mut counter, &mut tally, out, err)?;
    let control = last_control(&runner, &passed, shared.timeout, &mut tally);
    name_unchecked(err, &mut unchecked, changes.is_some());
    let summary = tally.summary(places.len(), unexecuted.len(), baseline.elapsed, started);
    writeln!(out, "{summary}").map_err(|error| error.to_string())?;
    let Tally {
        noticed,
        missed,
        unknown,
        verdicts: mut lines,
        ..
    } = tally;
    if interrupted.load(Ordering::Relaxed) {
        return Err(stopped(Stop::Interrupted));
    }
    control?;
    if let Some(verdicts) = verdicts {
        for (position, line) in unexecuted {
            lines.insert(position, line);
        }
        verdicts.write(&lines.concat())?;
    }
    exit_code(noticed, missed, unknown)
}

/// The workspaces of `jobs` besides the first, no more than the places need.
fn more_workspaces(jobs: Option<NonZeroUsize>, places: usize) -> Result<Vec<Workspace>, String> {
    let jobs = jobs.map_or(1, NonZeroUsize::get).min(places.max(1));
    (1..jobs)
        .map(|_| Workspace::new())
        .collect::<Result<_, _>>()
        .map_err(|error| no_workspace(&error))
}

/// A runner for `first`'s workspace and each of `extra`.
fn runners<'a>(first: &Runner<'a>, extra: &'a [Workspace]) -> Vec<Runner<'a>> {
    std::iter::once(first.workspace)
        .chain(extra)
        .map(|workspace| Runner {
            workspace,
            interrupted: Arc::clone(&first.interrupted),
            ..*first
        })
        .collect()
}

/// Whether a change touches a mutation in `files`. Then the changed lines are judged first and only by
/// new processes, the baseline included, so nothing a fork says can take back what is printed.
fn touched(files: &[PathBuf], changes: Option<&BTreeMap<PathBuf, FileChanges>>) -> bool {
    files.iter().any(|file| {
        let change = changes.and_then(|changes| changes.get(file));
        change.is_some_and(|change| {
            let source = fs::read_to_string(file).unwrap_or_default();
            mutate::mutations(&source).is_ok_and(|found| {
                let mut spans = found.iter().map(|mutation| mutation.span);
                spans.any(|span| change.touches(span, false))
            })
        })
    })
}

/// Judges the places on changed lines, says so on `err` and returns their number.
///
/// # Errors
///
/// Those of [`judge_all`].
fn judge_changed(
    shared: &Shared<'_>,
    runners: &[Runner<'_>],
    counter: &mut Counter<'_>,
    tally: &mut Tally,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<usize, String> {
    let changed = shared.places.iter().take_while(|place| place.changed);
    let first = changed.count();
    if first > 0 {
        judge_all(shared, 0..first, runners, counter, tally, out, err)?;
        let (missed, unknown) = (tally.missed, tally.unknown);
        let _ = writeln!(
            err,
            "changed lines done: {first} checked, {missed} not noticed, {unknown} without a \
             reliable answer"
        );
    }
    Ok(first)
}

/// The process to fork from after the changed lines, if every test of the baseline passes in its fork.
/// Started earlier, it could hold what the sessions that judge those lines need for themselves.
///
/// # Errors
///
/// The run that failed or was interrupted.
fn later_server<'a>(
    runner: &'a Runner<'a>,
    files: &[PathBuf],
    passed: &BTreeSet<String>,
    tally: &mut Tally,
    err: &mut impl Write,
) -> Result<Option<Server<'a>>, String> {
    let select: Vec<String> = passed.iter().cloned().collect();
    let (ran, server) = runner
        .serve(files, Some(&select), SILENCE)
        .map_err(stopped)?;
    tally.spent.confirmations += 1;
    tally.spent.confirmation_time += ran.elapsed;
    if let Some(reason) = &ran.refused {
        no_forks(err, reason);
        return Ok(server);
    }
    if ran.passed(&select) {
        return Ok(server);
    }
    if let Some(server) = server {
        server.finish();
    }
    no_forks(err, "the tests pass only without it");
    Ok(None)
}

/// Runs every test once more without a mutation when one was noticed: if one mutation, or anything
/// else, broke what the tests need, they notice every later mutation, whatever they check.
///
/// # Errors
///
/// A message when the tests no longer pass, or the run that failed or was interrupted.
fn last_control(
    runner: &Runner<'_>,
    passed: &BTreeSet<String>,
    timeout: Duration,
    tally: &mut Tally,
) -> Result<(), String> {
    if tally.noticed == 0 {
        return Ok(());
    }
    let ran = runner
        .run(&Mode::Map { files: &[] }, Some(timeout))
        .map_err(stopped)?;
    tally.spent.confirmations += 1;
    tally.spent.confirmation_time += ran.elapsed;
    let after = baseline_tests(&ran).map_err(|error| {
        format!("the tests passed before the check but not after it, so no verdict counts: {error}")
    })?;
    none_lost(passed, &after)
}

/// Whether as many tests of each function pass `after` mutations ran as `before`: one that is
/// skipped or no longer collected fails nothing. The parameters are only counted, as an id may hold
/// a value that is new in every run.
///
/// # Errors
///
/// A message that names the lost tests.
fn none_lost(before: &BTreeSet<String>, after: &BTreeSet<String>) -> Result<(), String> {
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
    Err(format!(
        "{} tests passed before the check but not after it, so no verdict counts; not run or \
         skipped: {}",
        lost.len(),
        first_five(&lost)
    ))
}

/// The node id of the function of `test`, without its parameters.
fn function(test: &str) -> &str {
    test.split_once('[').map_or(test, |(function, _)| function)
}

fn first_five(names: &[impl Borrow<str>]) -> String {
    names[..names.len().min(5)].join(", ")
}

/// Says how much there is to check, if anything, and what one run of the tests takes.
fn say_size(err: &mut impl Write, places: &[Place<'_>], diff: bool, baseline: Duration) {
    if places.is_empty() {
        return;
    }
    let changed = if diff {
        let count = places.iter().filter(|place| place.changed).count();
        format!(", {count} of them on changed lines")
    } else {
        String::new()
    };
    let _ = writeln!(
        err,
        "checking {} mutations{changed}; one run of the tests took {:.1}s",
        places.len(),
        baseline.as_secs_f64()
    );
}

/// Warns once about the files of [`Chosen::unchecked`], those with the most to check first.
fn name_unchecked(err: &mut impl Write, files: &mut [(usize, String)], diff: bool) {
    if files.is_empty() {
        return;
    }
    files.sort_by_key(|(unexecuted, _)| Reverse(*unexecuted));
    let named: Vec<&str> = files.iter().map(|(_, file)| file.as_str()).collect();
    let what = if diff {
        "not checked, no passing test runs these changed lines"
    } else {
        "most mutations in functions not checked, no passing test executed them in the pytest process"
    };
    let more = match files.len().saturating_sub(5) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let _ = writeln!(err, "warning: {what}: {}{more}", first_five(&named));
}

/// The progress: a terminal gets the name of each place with its first answer, a file at most a line a
/// minute. A fork's answer may not count in the end, see [`forked`].
struct Counter<'a> {
    dir: &'a Path,
    shown: bool,
    named: BTreeSet<usize>,
    places: usize,
    /// The start, then the time of the last line that a file got instead.
    said: Instant,
}

impl<'a> Counter<'a> {
    fn new(dir: &'a Path, places: usize) -> Counter<'a> {
        Counter {
            dir,
            shown: std::io::stderr().is_terminal(),
            named: BTreeSet::new(),
            places,
            said: Instant::now(),
        }
    }

    fn name(&mut self, index: usize, place: &Place<'_>, now: Instant, err: &mut impl Write) {
        if !self.named.insert(index) {
            return;
        }
        let (count, places) = (self.named.len(), self.places);
        if self.shown {
            let _ = writeln!(err, "[{count}/{places}] {}", label(self.dir, place));
        } else if now.duration_since(self.said) >= Duration::from_secs(60) {
            self.said = now;
            let _ = writeln!(err, "tried {count} of {places} mutations");
        }
    }
}

/// `path:line: RULE`, what the messages about one mutation start with.
fn label(dir: &Path, place: &Place<'_>) -> String {
    let path = shown(dir, &place.path);
    format!("{path}:{}: {}", place.mutation.line, place.mutation.rule)
}

/// How long the baseline may print nothing in a fork. A test that hangs only there must not stop the
/// check; one that is just slow costs this time once, and the baseline starts again without forks.
const SILENCE: Duration = Duration::from_secs(300);

/// The baseline and, with `forks` when they are safe, the process it was forked from.
fn first_run<'a>(
    runner: &'a Runner<'a>,
    files: &[PathBuf],
    forks: bool,
    err: &mut impl Write,
) -> Result<(Ran, Option<Server<'a>>), String> {
    if forks {
        let (ran, server) = runner.serve(files, None, SILENCE).map_err(stopped)?;
        if let Some(reason) = &ran.refused {
            no_forks(err, reason);
        }
        if ran.refused.is_some() || baseline_tests(&ran).is_ok() {
            return Ok((ran, server));
        }
        if let Some(server) = server {
            server.finish();
        }
    }
    let ran = runner.run(&Mode::Map { files }, None).map_err(stopped)?;
    if forks && baseline_tests(&ran).is_ok() {
        no_forks(err, "the tests pass only without it");
    }
    Ok((ran, None))
}

fn no_forks(err: &mut impl Write, reason: &str) {
    let _ = writeln!(err, "fast mode is off: {reason}");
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
    places: &'a [Place<'a>],
    /// Whether the check is in fast mode.
    forks: bool,
    /// Set when a run failed: no thread takes another place.
    stop: AtomicBool,
    /// The tests that noticed an earlier mutation, by file, latest first.
    killers: Mutex<BTreeMap<&'a Path, Vec<&'a String>>>,
    /// Whether the control run of a file, without its mutation, collected and ran tests; one per
    /// file, which the other threads wait for.
    controls: Mutex<BTreeMap<&'a Path, Arc<Control>>>,
    durations: &'a BTreeMap<String, f64>,
    passed: &'a BTreeSet<String>,
    timeout: Duration,
    /// What forks answered, by the index of the place.
    forked: Mutex<BTreeMap<usize, Judged<'a>>>,
}

/// Asks forks about the places of `part`, ends their process and says on `err` why their answers do not
/// count. Returns whether they do; if not, none is kept and `counter` starts over for these places.
///
/// # Errors
///
/// The run that failed or was interrupted.
fn forked(
    shared: &Shared<'_>,
    part: Range<usize>,
    mut server: Server<'_>,
    runner: &Runner<'_>,
    counter: &mut Counter<'_>,
    err: &mut impl Write,
) -> Result<bool, String> {
    let first = part.start;
    let asked = if part.is_empty() {
        Ok(())
    } else {
        ask_forks(shared, part, &mut server, runner, counter, err)?
    };
    let ended = server.finish();
    if !ended {
        no_forks(err, "the process that forks did not end its session well");
    } else if let Err(reason) = asked {
        no_forks(err, reason);
    }
    let count = ended && asked.is_ok();
    if !count {
        let answers = shared.forked.lock();
        answers.unwrap_or_else(PoisonError::into_inner).clear();
        let killers = shared.killers.lock();
        killers.unwrap_or_else(PoisonError::into_inner).clear();
        counter.named.retain(|&index| index < first);
    }
    Ok(count)
}

/// Asks a fork about each place of `part`: an answer that a test noticed it or that it hangs is kept, one
/// that no test did is left to [`judge_survivor`], and a refusal to [`judge`].
///
/// A new process repeats the first noticed mutation of each file, and a last fork runs the tests
/// that noticed anything without a mutation. Only then do the answers reach [`Shared::forked`]; the
/// inner error says why they do not.
///
/// # Errors
///
/// The run that failed or was interrupted.
fn ask_forks(
    shared: &Shared<'_>,
    part: Range<usize>,
    server: &mut Server<'_>,
    runner: &Runner<'_>,
    counter: &mut Counter<'_>,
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
            Verdict::Noticed | Verdict::Survived | Verdict::Unknown(Reason::Timeout, _)
        ) {
            continue;
        }
        counter.name(index, place, Instant::now(), err);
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
    /// The tests of `place` in the order to run them.
    fn ordered(&self, place: &Place<'_>) -> Vec<String> {
        let killers = self.killers.lock().unwrap_or_else(PoisonError::into_inner);
        let file = killers
            .get(place.path.as_path())
            .map_or(&[][..], Vec::as_slice);
        order(&place.tests, file, self.durations)
    }

    /// Puts the tests that noticed a mutation of the file first for its next one.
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

impl Tally {
    /// The last line of stdout.
    fn summary(
        &self,
        checked: usize,
        unexecuted: usize,
        baseline: Duration,
        started: Instant,
    ) -> String {
        let total = started.elapsed();
        let part = |count: usize, what: &str| match count {
            0 => String::new(),
            count => format!(" ({count} {what})"),
        };
        format!(
            "checked {checked} mutations: {} noticed by the tests{}, {} not noticed, {} without a \
             reliable answer; {unexecuted} not executed by any test; baseline {:.1}s, {} mapped \
             runs{} {:.1}s, {} confirmation runs {:.1}s, total {:.1}s",
            self.noticed,
            part(self.by_collection, "of them by a collection error"),
            self.missed,
            self.unknown,
            baseline.as_secs_f64(),
            self.spent.mapped,
            part(self.spent.forks, "in fast mode"),
            self.spent.mapped_time.as_secs_f64(),
            self.spent.confirmations,
            self.spent.confirmation_time.as_secs_f64(),
            total.as_secs_f64()
        )
    }
}

/// Judges the places of `part` on one thread per runner and reports the verdicts in the places'
/// order: a finding on `out`, a mutation without an answer on `err`.
///
/// # Errors
///
/// The first run that failed or was interrupted, once every thread has stopped.
fn judge_all(
    shared: &Shared<'_>,
    part: Range<usize>,
    runners: &[Runner<'_>],
    counter: &mut Counter<'_>,
    tally: &mut Tally,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<(), String> {
    let dir = counter.dir;
    let next = AtomicUsize::new(part.start);
    let mut failure = None;
    let mut line: Vec<&Place<'_>> = Vec::new();
    let (sender, receiver) = mpsc::channel();
    thread::scope(|scope| -> Result<(), String> {
        for runner in runners {
            let (sender, next) = (sender.clone(), &next);
            scope.spawn(move || work(shared, next, part.end, runner, &sender));
        }
        drop(sender);
        let mut done: Vec<Option<Judged<'_>>> = shared.places.iter().map(|_| None).collect();
        let mut reported = part.start;
        for (index, judged) in receiver {
            match judged {
                Ok(judged) => {
                    counter.name(index, &shared.places[index], Instant::now(), err);
                    done[index] = Some(judged);
                }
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
                        let label = label(dir, place);
                        let _ = writeln!(
                            err,
                            "{label} no reliable answer: {reason}\n  - {}\n  + {}",
                            nth(&place.source, place.mutation.line),
                            nth(&place.mutation.apply(&place.source), place.mutation.line)
                        );
                    }
                }
            }
        }
        print_finding(out, dir, &mut line)
    })?;
    failure.map_or(Ok(()), Err)
}

/// Prints the unnoticed mutations of one line as one finding and forgets them.
fn print_finding(
    out: &mut impl Write,
    dir: &Path,
    line: &mut Vec<&Place<'_>>,
) -> Result<(), String> {
    let Some(first) = line.first() else {
        return Ok(());
    };
    let text = finding(&shown(dir, &first.path), line);
    line.clear();
    writeln!(out, "{text}").map_err(|error| error.to_string())
}

/// The names under which `ran` reported a failure: a hook of the project can make one differ from the
/// test's node id.
fn failures(ran: &Ran) -> impl Iterator<Item = &String> {
    ran.outcomes
        .iter()
        .filter(|(_, outcome)| **outcome == Outcome::Failed)
        .map(|(name, _)| name)
}

/// What judging one mutation found, and the runs it took.
struct Judged<'a> {
    verdict: Verdict,
    /// The mapped tests that failed.
    killed_by: Vec<&'a String>,
    spent: Spent,
}

impl<'a> Judged<'a> {
    /// What a run of the mapped tests of `place` says.
    fn mapped(ran: &Ran, place: &Place<'a>) -> Judged<'a> {
        Judged {
            verdict: verdict(ran, &place.tests),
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
    let clear = !matches!(found, Verdict::Unknown(..));
    if clear {
        judged.verdict = found;
    }
    Ok(clear)
}

/// The mapped tests first, in `ordered`; only a mutation they all pass with meets the rest of the
/// passing tests.
///
/// The confirmation runs every test but the mapped ones, which already passed with this mutation, in
/// pytest's order, and so a test only the mutation adds, as a new parameter; it expects the
/// baseline's passing tests among them to pass, and unless one fails counts as compiled because the
/// mapped run compiled the mutated file. Without other tests there is nothing to confirm. In fast mode,
/// a changed line is first confirmed with every test, as [`judge_survivor`] confirms the others.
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
    let mut confirmation = runner
        .run(
            &mutant(&place.path, text, Select::Without(ordered)),
            Some(shared.timeout),
        )
        .map_err(stopped)?;
    let failed = |outcome: &Outcome| *outcome == Outcome::Failed;
    confirmation.compiled |= !confirmation.outcomes.values().any(failed);
    judged.verdict = verdict(&confirmation, &expected);
    judged.spent.confirmations += 1;
    judged.spent.confirmation_time += confirmation.elapsed;
    Ok(judged)
}

/// The files whose lines the baseline records: those that may be mutated and every changed one, as
/// only pytest knows its `testpaths`. `conftest.py` is left out: its fixtures run around every test.
fn watched(files: &[PathBuf], changes: Option<&BTreeMap<PathBuf, FileChanges>>) -> Vec<PathBuf> {
    let edited = changes
        .into_iter()
        .flat_map(BTreeMap::keys)
        .filter(|path| !path.ends_with("conftest.py"));
    let all: BTreeSet<&PathBuf> = files.iter().chain(edited).collect();
    all.into_iter().cloned().collect()
}

/// The mutations to check, with the tests that executed each, those no test executed, and the files
/// with few to check.
///
/// With `changes`, only a mutation on a changed line or executed by a changed test is chosen; with
/// `diff_only`, none outside the changed lines.
fn choose<'a>(
    dir: &Path,
    files: &[PathBuf],
    baseline: &'a Ran,
    passed: &BTreeSet<String>,
    changes: Option<&BTreeMap<PathBuf, FileChanges>>,
    diff_only: bool,
    err: &mut impl Write,
) -> Result<Chosen<'a>, String> {
    let tests_changed = changes.map(|changes| changed_tests(dir, baseline, changes));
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
    let mut found: Vec<Place<'_>> = Vec::new();
    let mut unchecked = Vec::new();
    let code_files: Vec<&PathBuf> = files
        .iter()
        .filter(|file| {
            !baseline.tests.values().any(|test| test.lies_in(file))
                && !baseline.testpaths.iter().any(|root| file.starts_with(root))
        })
        .collect();
    if !code_files
        .iter()
        .any(|file| coverage.contains_key(file.as_path()))
    {
        let _ = writeln!(
            err,
            "warning: no passing test ran any of the Python files to check; files under pytest's \
             `testpaths` are never changed, and a project the tests import from `site-packages` \
             needs an editable install"
        );
    }
    for path in code_files {
        let executed = coverage.get(path.as_path()).map_or(&[][..], Vec::as_slice);
        if let (Some(changes), Some(changed)) = (changes, &tests_changed)
            && !changes.contains_key(path)
            && (diff_only || !executed.iter().any(|(test, _)| changed.contains(*test)))
        {
            continue;
        }
        let source: Arc<str> = match fs::read(path).map(String::from_utf8) {
            Ok(Ok(source)) => source.into(),
            Ok(Err(_)) => {
                let _ = writeln!(err, "warning: {} skipped: not UTF-8", shown(dir, path));
                continue;
            }
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        let mutations = match mutate::mutations(&source) {
            Ok(mutations) => mutations,
            Err(error) => {
                let _ = writeln!(err, "warning: {} skipped: {error}", shown(dir, path));
                continue;
            }
        };
        let earlier = found.len();
        for mutation in mutations {
            let tests = covering(executed, mutation.span);
            let edited = changes
                .and_then(|changes| changes.get(path))
                .is_some_and(|file| file.touches(mutation.span, false));
            let chosen = edited
                || tests_changed
                    .as_ref()
                    .is_none_or(|changed| tests.iter().any(|test| changed.contains(*test)));
            if chosen {
                found.push(Place {
                    path: path.clone(),
                    source: Arc::clone(&source),
                    mutation,
                    tests,
                    changed: edited,
                });
            }
        }
        let (name, here) = (shown(dir, path), &found[earlier..]);
        unchecked.extend(match changes.map(|changes| changes.get(path)) {
            None => mostly_unexecuted(&name, here),
            Some(file) => file.and_then(|file| unexecuted_lines(&name, here, file)),
        });
    }
    changed_first(&mut found);
    found.retain(|place| place.changed || !diff_only);
    let (places, unexecuted) = executed_apart(dir, found);
    Ok(Chosen {
        places,
        unexecuted,
        unchecked,
    })
}

/// The entry of [`Chosen::unchecked`] for a file with these `places`, if it is one.
fn mostly_unexecuted(file: &str, places: &[Place<'_>]) -> Option<(usize, String)> {
    let (mut all, mut unexecuted) = (0, 0);
    for place in places.iter().filter(|place| place.mutation.in_function) {
        all += 1;
        unexecuted += usize::from(place.tests.is_empty());
    }
    (unexecuted > all / 2).then(|| (unexecuted, format!("{file} ({unexecuted} of {all})")))
}

/// The same with `--diff`: the changed lines of `file` on which only places no test executed lie. An
/// expression that starts on an unchanged line counts for its first changed one.
fn unexecuted_lines(
    file: &str,
    places: &[Place<'_>],
    changes: &FileChanges,
) -> Option<(usize, String)> {
    let lines = |executed: bool| -> BTreeSet<u32> {
        places
            .iter()
            .filter(|place| place.mutation.in_function && place.tests.is_empty() != executed)
            .filter_map(|place| {
                let (line, span) = (place.mutation.line, place.mutation.span);
                let own = changes.first_in((line, span.1));
                own.or_else(|| changes.first_in(span))
            })
            .collect()
    };
    let unexecuted = &lines(false) - &lines(true);
    let named: Vec<String> = unexecuted.iter().map(u32::to_string).collect();
    let more = if named.len() > 5 { ", ..." } else { "" };
    (!named.is_empty()).then(|| (named.len(), format!("{file}:{}{more}", first_five(&named))))
}

/// The places a test executed, and the verdicts file's line of each other with its position in `found`.
fn executed_apart<'a>(dir: &Path, found: Vec<Place<'a>>) -> (Vec<Place<'a>>, Vec<(usize, String)>) {
    let mut places = Vec::new();
    let mut unexecuted = Vec::new();
    for (position, place) in found.into_iter().enumerate() {
        if place.tests.is_empty() {
            let line = format!("{} unexecuted\n", key(dir, &place.path, &place.mutation));
            unexecuted.push((position, line));
        } else {
            places.push(place);
        }
    }
    (places, unexecuted)
}

/// Moves each line with a changed place, all its places together, before the others.
fn changed_first(places: &mut [Place<'_>]) {
    for line in places.chunk_by_mut(Place::shares_line) {
        let changed = line.iter().any(|place| place.changed);
        for place in line {
            place.changed = changed;
        }
    }
    places.sort_by_key(|place| !place.changed);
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

/// The limit on one mutant run: ten seconds plus twice the baseline.
fn timeout(baseline: Duration) -> Duration {
    Duration::from_secs(10) + baseline * 2
}

fn mutant<'a>(path: &'a Path, text: &'a str, select: Select<'a>) -> Mode<'a> {
    Mode::Mutant {
        target: path,
        text,
        select,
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
    if !baseline.completed() {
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
            first_five(&failed)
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
fn covering<'a>(executed: &[(&'a String, &BTreeSet<u32>)], span: (u32, u32)) -> Vec<&'a String> {
    executed
        .iter()
        .filter(|(_, lines)| lines.range(span.0..=span.1).next().is_some())
        .map(|(test, _)| *test)
        .collect()
}

/// The tests that changed: those of [`changed_here`] and those that call a function [`changed_calls`]
/// names, in every changed test file and helper.
fn changed_tests(
    dir: &Path,
    baseline: &Ran,
    changes: &BTreeMap<PathBuf, FileChanges>,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (path, file) in changes {
        let here: Vec<(&String, &TestInfo)> = baseline
            .tests
            .iter()
            .filter(|(_, test)| test.lies_in(path))
            .collect();
        let relative = path.strip_prefix(dir).unwrap_or(path);
        if here.is_empty()
            && !is_test_file(relative)
            && !baseline.testpaths.iter().any(|root| path.starts_with(root))
        {
            continue;
        }
        let functions = mutate::functions(&fs::read_to_string(path).unwrap_or_default());
        let undecorated: Vec<Function> = file
            .undecorated
            .iter()
            .filter_map(|&line| {
                let below = functions.iter().filter(|function| function.whole.0 >= line);
                below.min_by_key(|function| function.whole.0).copied()
            })
            .collect();
        found.extend(changed_here(path, file, &here, &undecorated));
        let calls = changed_calls(file, &functions, undecorated);
        for (test, files) in &baseline.lines {
            let called = files.get(path).is_some_and(|lines| {
                let runs = |body: (u32, u32)| lines.range(body.0..=body.1).next().is_some();
                calls.iter().any(|function| runs(function.body))
            });
            if called {
                found.insert(test.clone());
            }
        }
    }
    found
}

/// Of the tests in `here`, those of the file at `path`, the ones whose function a change touches, or
/// all when it lies outside their functions.
fn changed_here(
    path: &Path,
    file: &FileChanges,
    here: &[(&String, &TestInfo)],
    undecorated: &[Function],
) -> Vec<String> {
    let span = |test: &TestInfo| test.span.filter(|_| test.defined == path);
    let spans: Vec<(u32, u32)> = here.iter().filter_map(|(_, test)| span(test)).collect();
    let outside = file.outside(&spans);
    let changed = |span: (u32, u32)| {
        file.touches(span, true) || undecorated.iter().any(|function| function.whole == span)
    };
    here.iter()
        .filter(|(_, test)| outside || span(test).is_some_and(changed))
        .map(|(id, _)| (*id).clone())
        .collect()
}

/// The innermost function around each changed line, or all when one lies outside `functions`.
fn changed_calls(
    file: &FileChanges,
    functions: &[Function],
    undecorated: Vec<Function>,
) -> Vec<Function> {
    let wholes: Vec<(u32, u32)> = functions.iter().map(|function| function.whole).collect();
    if file.outside(&wholes) {
        return functions.to_vec();
    }
    let innermost = |line: u32| {
        functions
            .iter()
            .filter(|function| (function.whole.0..=function.whole.1).contains(&line))
            .min_by_key(|function| function.whole.1 - function.whole.0)
    };
    let mut found = undecorated;
    found.extend(
        file.ranges()
            .flat_map(|(first, last)| first..=last)
            .filter_map(innermost),
    );
    found
}

/// The verdict of one run that expected every test in `expected` to run.
fn verdict(ran: &Ran, expected: &[&String]) -> Verdict {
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
        return if ran.compiled {
            Verdict::Noticed
        } else {
            Verdict::Unknown(
                Reason::NotCompiled,
                "a test failed, but no test process compiled the mutated file".into(),
            )
        };
    }
    if !ran.recorded || !ran.completed() {
        let last = ran.output.lines().last().unwrap_or_default();
        return Verdict::Unknown(
            Reason::Unfinished,
            format!("pytest did not finish its session: {last}"),
        );
    }
    let missing = expected
        .iter()
        .filter(|test| ran.outcomes.get(**test) != Some(&Outcome::Passed))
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
fn finding(path: &str, line: &[&Place<'_>]) -> String {
    let number = line[0].mutation.line;
    let (mut rules, mut tests) = (Vec::new(), Vec::new());
    let mut seen = BTreeSet::new();
    let mut changes = String::new();
    for place in line {
        let rule = place.mutation.rule.to_string();
        if !rules.contains(&rule) {
            rules.push(rule);
        }
        let _ = writeln!(
            changes,
            "  + {}",
            nth(&place.mutation.apply(&place.source), number)
        );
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
        nth(&line[0].source, number)
    );
    let shown = tests.len().min(3);
    let _ = write!(text, "  executed by: {}", tests[..shown].join(", "));
    if tests.len() > shown {
        let _ = write!(text, " and {} more", tests.len() - shown);
    }
    text
}

/// Line `number` of `text`, as findings show it.
fn nth(text: &str, number: u32) -> String {
    let found = text.lines().nth(number as usize - 1);
    found.unwrap_or_default().trim().to_owned()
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
        .filter(|file| {
            !config
                .exclude
                .iter()
                .any(|excluded| file.starts_with(excluded))
        })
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
        || path.join("pyvenv.cfg").exists()
        || path.join("conda-meta").exists();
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

    fn place(names: &[String]) -> Place<'_> {
        Place {
            path: PathBuf::from("a.py"),
            source: "x = a or b\n".into(),
            mutation: mutate::mutations("x = a or b\n").expect("parses").remove(0),
            tests: names.iter().collect(),
            changed: false,
        }
    }

    #[test]
    fn a_finding_names_three_tests_and_counts_the_rest() {
        let names = ["t1", "t2", "t3", "t4", "t5"].map(String::from);
        let place = place(&names);
        assert_eq!(
            finding("a.py", &[&place]),
            "a.py:1: TWK004 the tests passed with this change\n  - x = a or b\n  + x = b\n  executed by: t1, t2, t3 and 2 more"
        );
    }

    #[test]
    fn a_file_gets_a_line_with_the_first_answer_after_each_minute() {
        let place = Place {
            path: PathBuf::from("a.py"),
            source: "x = a or b\n".into(),
            mutation: mutate::mutations("x = a or b\n").expect("parses").remove(0),
            tests: Vec::new(),
            changed: false,
        };
        let said = |shown: bool, answers: &[(usize, u64)]| {
            let mut counter = Counter::new(Path::new(""), 9);
            counter.shown = shown;
            let start = counter.said;
            let mut err = Vec::new();
            for &(index, seconds) in answers {
                let now = start + Duration::from_secs(seconds);
                counter.name(index, &place, now, &mut err);
            }
            String::from_utf8(err).expect("UTF-8")
        };
        assert_eq!(
            said(false, &[(0, 1), (1, 59), (2, 60), (3, 119), (4, 121)]),
            "tried 3 of 9 mutations\ntried 5 of 9 mutations\n"
        );
        assert_eq!(said(false, &[(0, 1), (0, 70)]), "", "no new answer");
        assert_eq!(said(true, &[(0, 70)]), "[1/9] a.py:1: TWK004\n");
    }

    #[test]
    fn unanswered_mutations_change_the_exit_code_only_when_nothing_else_answered() {
        assert_eq!(exit_code(0, 1, 9), Ok(1));
        assert_eq!(exit_code(9, 0, 1), Ok(0));
        assert!(exit_code(0, 0, 3).is_err());
        assert_eq!(exit_code(0, 0, 0), Ok(0));
    }

    #[test]
    fn a_test_is_lost_when_fewer_parameters_of_its_function_pass() {
        let tests = |names: &[&str]| names.iter().map(ToString::to_string).collect();
        let lost = |before: &[&str], after: &[&str]| {
            none_lost(&tests(before), &tests(after))
                .err()
                .and_then(|error| Some(error.split_once("skipped: ")?.1.to_owned()))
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

    #[test]
    fn the_places_share_the_names_of_their_tests() {
        let (name, lines) = ("t".to_owned(), BTreeSet::from([1]));
        let tests = covering(&[(&name, &lines)], (1, 1));
        assert_eq!(tests[0].as_ptr(), name.as_ptr(), "a copy for every place");

        let names = ["a", "b"].map(String::from);
        let outcomes = [("a", Outcome::Passed), ("b", Outcome::Failed)];
        let ran = ran(&outcomes, true, Ended::Exited(Some(1)));
        let killers = Judged::mapped(&ran, &place(&names)).killed_by;
        assert_eq!(killers.len(), 1);
        assert_eq!(
            killers[0].as_ptr(),
            names[1].as_ptr(),
            "a copy for every answer"
        );
    }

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
            "conda/lib/i.py",
            "conda/conda-meta/history",
            "tests/test_h.py",
        ] {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().expect("a parent")).expect("created");
            fs::write(path, "").expect("written");
        }
        fs::write(dir.join("venv/pyvenv.cfg"), "").expect("written");
        let dir = dir.canonicalize().expect("canonical");
        let config = Config {
            exclude: vec![dir.join("src/gen")],
            ..Config::default()
        };
        let found = candidates(&dir, &[], &config).expect("walked");
        assert_eq!(found, [dir.join("src/a.py")]);
        assert_eq!(
            candidates(&dir, &["src/gen/g.py".into()], &Config::default()).expect("walked"),
            [dir.join("src/gen/g.py")]
        );
        assert!(candidates(&dir, &["missing".into()], &config).is_err());
    }
}
