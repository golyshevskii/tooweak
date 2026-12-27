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
use crate::mutate::{self, Function, Mutation, Rule};
use crate::run::{Ended, Mode, Outcome, Ran, Runner, Select, Stop, TestInfo, Workspace};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Noticed,
    /// No test failed, but the mutation broke the collection: the failing process compiled it and
    /// a control run without it collected.
    NoticedByCollection,
    Survived,
    /// No reliable answer.
    Unknown(Reason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Reason {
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
    fn is_like(&self, other: &Reason) -> bool {
        matches!(
            (self, other),
            (Reason::Unfinished(_), Reason::Unfinished(_))
        ) || self == other
    }

    fn message(&self) -> String {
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
    fn word(&self) -> &'static str {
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

/// A mutation chosen for checking, with the tests that executed its span.
struct Place<'a> {
    path: PathBuf,
    /// The text the mutation's offsets refer to, shared by the places of one file.
    source: Arc<str>,
    mutation: Mutation,
    // Borrowed: a suite of thousands of tests can execute thousands of places.
    tests: Vec<&'a String>,
    /// Whether `--diff` found a changed line in the span of a mutation of this one's line.
    changed: bool,
}

impl Place<'_> {
    fn shares_line(&self, other: &Place<'_>) -> bool {
        self.path == other.path && self.mutation.line == other.mutation.line
    }
}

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

struct Chosen<'a> {
    /// In the order of the report: with `--diff`, the lines with a changed place come first.
    places: Vec<Place<'a>>,
    /// The verdicts file's line of each chosen mutation no test executed, with its position among
    /// the chosen mutations.
    unexecuted: Vec<(usize, String)>,
    /// How many of `unexecuted` lie in functions, with `--diff` all in changed code. An import runs the others.
    unexecuted_in_functions: usize,
    /// What to say once the check no longer starts again.
    warnings: Vec<String>,
    /// How many files do not parse or are not UTF-8.
    skipped: usize,
    /// Whether there is a file that is neither a test file nor excluded.
    any_code: bool,
}

/// What a check looks at.
#[derive(Clone, Copy)]
struct Scope<'a> {
    /// The revision of `--diff`.
    rev: Option<&'a str>,
    /// `--diff-only`.
    only: bool,
}

impl Scope<'_> {
    /// Whether the check goes on after the changed code, so that messages must tell the two apart.
    fn both(self) -> bool {
        self.rev.is_some() && !self.only
    }
}

/// How many mutations ended in each way.
#[derive(Debug, Default, Clone, Copy)]
struct States {
    missed: usize,
    /// Those in functions only.
    unexecuted: usize,
    unknown: usize,
    noticed: usize,
}

impl States {
    fn all(self) -> usize {
        self.unexecuted + self.checked()
    }

    fn checked(self) -> usize {
        self.missed + self.unknown + self.noticed
    }

    /// The states with a mutation, the problems first.
    fn list(self, missed: &str, unexecuted: &str) -> String {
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

/// The passing tests of the baseline and the lines each executed, by file.
type Coverage<'a> = BTreeMap<&'a Path, Vec<(&'a String, &'a BTreeSet<u32>)>>;

pub(crate) fn check(
    args: &cli::Check,
    interrupted: &Arc<AtomicBool>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> u8 {
    let mut tally = Tally::default();
    match run(
        args,
        None,
        Instant::now(),
        interrupted,
        &mut tally,
        out,
        err,
    ) {
        Ok(code) => code,
        Err(message) => {
            tally.say_rest(err);
            // Only the last line is the error: those before it are the output of pytest or git.
            let (above, reason) = message.rsplit_once('\n').unwrap_or(("", &message));
            if !above.is_empty() {
                let _ = writeln!(err, "{above}");
            }
            // Every test passed with the mutation of a finding, whatever happened later.
            let stand = if tally.first.is_some() {
                "; the findings above stand"
            } else {
                ""
            };
            let _ = writeln!(err, "error: {reason}{stand}");
            2
        }
    }
}

/// The whole check. When the forks' answers do not count, it starts again without forks: `before` holds
/// the tests that passed and `started` stays.
fn run(
    args: &cli::Check,
    before: Option<&BTreeSet<String>>,
    started: Instant,
    interrupted: &Arc<AtomicBool>,
    tally: &mut Tally,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<u8, String> {
    let verdicts = verdicts_file()?;
    let dir = std::env::current_dir()
        .and_then(|dir| dir.canonicalize())
        .map_err(|error| format!("cannot read the current directory: {error}"))?;
    let config = config::load(&dir)?;
    // Not read when the check starts again: a check without `diff-only` would shrink.
    let only = args.diff_only || (before.is_none() && config.diff_only && args.diff.is_some());
    let changes = match &args.diff {
        Some(rev) => {
            let changes = diff::changes(&dir, rev)?;
            if let Some(why) = changes.nothing().filter(|_| !only) {
                let times = tally.times(Duration::ZERO, started.elapsed());
                publish(verdicts, "", &times, interrupted, err)?;
                print(out, &format!("nothing to check: {why} since {rev}"))?;
                return Ok(0);
            }
            Some(changes.files)
        }
        None => None,
    };
    let changes = changes.as_ref();
    let scope = Scope {
        rev: args.diff.as_deref(),
        only,
    };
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
    if before.is_none() {
        tally.fast_off = not_asked(&config, forks, only).map(str::to_owned);
    }
    // The changed lines are judged first and only by new processes, the baseline included, so nothing a
    // fork says can take back what is printed.
    let edited = only || touched(&files, changes);
    let (baseline, mut server) = first_run(&runner, &watched, forks && !edited, tally)?;
    let passed = match before {
        Some(before) => still_pass(before, &baseline)?,
        None => baseline_tests(&baseline).map_err(|why| why.message(None))?,
    };
    let mut chosen = choose(&dir, &files, &baseline, &passed, changes, only)?;
    tally.warnings = std::mem::take(&mut chosen.warnings);
    let places = &chosen.places;
    let extra = more_workspaces(args.jobs, places.len())?;
    let shared = Shared {
        dir: &dir,
        places,
        scope,
        forks,
        stop: AtomicBool::new(false),
        killers: Mutex::new(BTreeMap::new()),
        controls: Mutex::new(BTreeMap::new()),
        durations: &baseline.durations,
        passed: &passed,
        timeout: timeout(baseline.elapsed),
        forked: Mutex::new(BTreeMap::new()),
    };
    let mut counter = Counter::start(places, scope, baseline.elapsed, err);
    let runners = runners(&runner, &extra);
    tally.states.unexecuted = chosen.unexecuted_in_functions;
    let first = judge_changed(&shared, &runners, &mut counter, tally, out, err)?;
    let rest = first..places.len();
    if forks && edited && !rest.is_empty() {
        // Started earlier, it could hold what the sessions that judged the changed lines need.
        server = later_server(&runner, &watched, &passed, tally)?;
    }
    if let Some(server) = server
        && !forked(
            &shared,
            rest.clone(),
            server,
            &runner,
            &mut counter,
            tally,
            err,
        )?
        && !edited
    {
        drop(verdicts);
        // Nothing the forks' process said counts, what the tests execute included. Only the tests that
        // passed are remembered, as a mutation may have broken what some of them need.
        return run(args, Some(&passed), started, interrupted, tally, out, err);
    }
    judge_all(&shared, rest, &runners, &mut counter, tally, out, err)?;
    last_control(&runner, &passed, shared.timeout, tally)?;
    tally.say_rest(err);
    let lines = tally.lines(&chosen.unexecuted);
    let times = tally.times(baseline.elapsed, started.elapsed());
    publish(verdicts, &lines, &times, interrupted, err)?;
    let code = exit_code(tally.states)?;
    if let Some(rule) = tally.first {
        say_hint(err, rule);
    }
    print(out, &tally.result(&chosen, scope, started.elapsed()))?;
    Ok(code)
}

/// Why a check with these settings asks no fork.
fn not_asked(config: &Config, forks: bool, only: bool) -> Option<&'static str> {
    match (config.fast_mode, forks, only) {
        (false, ..) => Some("`fast-mode = false`"),
        (_, false, _) => Some("`--jobs` is above 1"),
        (.., true) => Some("only changed code is checked"),
        _ => None,
    }
}

/// Writes the verdicts file and says the `times` that go with it, unless a signal came while the check
/// still ran or printed its warnings.
fn publish(
    verdicts: Option<Verdicts>,
    lines: &str,
    times: &str,
    interrupted: &AtomicBool,
    err: &mut impl Write,
) -> Result<(), String> {
    if interrupted.load(Ordering::Relaxed) {
        return Err(stopped(Stop::Interrupted));
    }
    if let Some(verdicts) = verdicts {
        verdicts.write(lines)?;
        let _ = writeln!(err, "{times}");
    }
    Ok(())
}

fn say_hint(err: &mut impl Write, rule: Rule) {
    let _ = writeln!(
        err,
        "hint: write a test that fails with the mutation, or, if the difference does not matter, put \
         `# !{rule}` at the end of the line or alone on the line above"
    );
}

fn print(out: &mut impl Write, text: &str) -> Result<(), String> {
    writeln!(out, "{text}").map_err(|error| format!("cannot write to stdout: {error}"))
}

/// The workspaces of `jobs` besides the first, no more than the places need.
fn more_workspaces(jobs: Option<NonZeroUsize>, places: usize) -> Result<Vec<Workspace>, String> {
    let jobs = jobs.map_or(1, NonZeroUsize::get).min(places.max(1));
    (1..jobs)
        .map(|_| Workspace::new())
        .collect::<Result<_, _>>()
        .map_err(|error| no_workspace(&error))
}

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

/// Whether a change touches a mutation in `files`.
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

/// Judges the places on changed lines, says on `err` how they ended if others follow, and returns their
/// number.
fn judge_changed(
    shared: &Shared<'_>,
    runners: &[Runner<'_>],
    counter: &mut Counter,
    tally: &mut Tally,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<usize, String> {
    let changed = shared.places.iter().take_while(|place| place.changed);
    let first = changed.count();
    if first > 0 {
        judge_all(shared, 0..first, runners, counter, tally, out, err)?;
    }
    tally.missed_in_changed = tally.states.missed;
    let (states, more) = (tally.states, shared.places.len() - first);
    if shared.scope.both() && states.all() > 0 && more > 0 {
        let _ = writeln!(
            err,
            "changed code: {}, {}; next, {more} more in {OTHER_CODE}",
            counted(states.all(), "mutation"),
            states.list("not noticed", "not run by any test")
        );
    }
    Ok(first)
}

const OTHER_CODE: &str = "other code that new or changed tests run";

/// The process to fork from after the changed lines, if every test of the baseline passes in its fork.
fn later_server<'a>(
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

fn last_control(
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
fn still_pass(before: &BTreeSet<String>, ran: &Ran) -> Result<BTreeSet<String>, String> {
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

/// `1 test` or `2 tests`.
fn counted(count: usize, what: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {what}{plural}")
}

/// The node id of the function of `test`, without its parameters.
fn function(test: &str) -> &str {
    // A directory may have a bracket in its name.
    let name = test.find("::").unwrap_or(0);
    test[name..]
        .find('[')
        .map_or(test, |bracket| &test[..name + bracket])
}

/// The first five of `names` and how many more there are.
fn first_five(names: &[impl Borrow<str>]) -> String {
    let first = names[..names.len().min(5)].join(", ");
    match names.len().saturating_sub(5) {
        0 => first,
        more => format!("{first} and {more} more"),
    }
}

/// At most five of `files`, each with what is said about it, and how many more there are.
fn five_files(files: &[String]) -> String {
    let first = files[..files.len().min(5)].join("; ");
    match files.len().saturating_sub(5) {
        0 => first,
        more => format!("{first}; and {}", counted(more, "more file")),
    }
}

/// `file:1, 2`, at most five lines.
fn at_lines(file: &str, lines: &BTreeSet<u32>) -> String {
    let first: Vec<String> = lines.iter().take(5).map(u32::to_string).collect();
    let more = if lines.len() > 5 { ", ..." } else { "" };
    format!("{file}:{}{more}", first.join(", "))
}

/// The progress: the number of places with a first answer, at most once in `gap`. A fork's answer may not
/// count in the end, see [`forked`].
struct Counter {
    gap: Duration,
    named: BTreeSet<usize>,
    places: usize,
    /// The start, then the time of the last line.
    said: Instant,
}

impl Counter {
    /// Says on a terminal how much there is to check.
    fn start(
        places: &[Place<'_>],
        scope: Scope<'_>,
        baseline: Duration,
        err: &mut impl Write,
    ) -> Counter {
        let terminal = std::io::stderr().is_terminal();
        if terminal && !places.is_empty() {
            let changed = if scope.rev.is_some() {
                let count = places.iter().filter(|place| place.changed).count();
                format!(", {count} of them in changed code")
            } else {
                String::new()
            };
            let _ = writeln!(
                err,
                "checking {}{changed}; one run of the tests took {:.1}s",
                counted(places.len(), "mutation"),
                baseline.as_secs_f64()
            );
        }
        Counter {
            gap: Duration::from_secs(if terminal { 10 } else { 60 }),
            named: BTreeSet::new(),
            places: places.len(),
            said: Instant::now(),
        }
    }

    fn name(&mut self, index: usize, now: Instant, err: &mut impl Write) {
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

/// How long the baseline may print nothing in a fork.
// A test that hangs only there must not stop the check; one that is just slow costs this time once, and
// the baseline starts again without forks.
const SILENCE: Duration = Duration::from_secs(300);

/// The baseline and, with `forks` when they are safe, the process it was forked from.
fn first_run<'a>(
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

/// The file `TOOWEAK_VERDICTS` names. It appears only when the check finishes: the verdicts go
/// to `<path>.partial`, renamed once complete and removed when dropped unwritten, so a check
/// that failed, was interrupted or was killed never leaves a file that reads as a finished run.
struct Verdicts {
    path: PathBuf,
    partial: PathBuf,
    file: Option<fs::File>,
}

impl Verdicts {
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

/// Whether a file's control run collected and ran tests, set once by the first thread to need it.
type Control = OnceLock<Result<bool, String>>;

struct Shared<'a> {
    dir: &'a Path,
    places: &'a [Place<'a>],
    scope: Scope<'a>,
    /// Whether the check is in fast mode.
    forks: bool,
    /// Set when a run failed: no thread takes another place.
    stop: AtomicBool,
    /// The tests that noticed an earlier mutation, by file, latest first.
    killers: Mutex<BTreeMap<&'a Path, Vec<&'a String>>>,
    controls: Mutex<BTreeMap<&'a Path, Arc<Control>>>,
    durations: &'a BTreeMap<String, f64>,
    passed: &'a BTreeSet<String>,
    timeout: Duration,
    /// What forks answered, by the index of the place.
    forked: Mutex<BTreeMap<usize, Judged<'a>>>,
}

/// Asks forks about the places of `part` and ends their process. Returns whether their answers count; if
/// not, says so on `err`, keeps none and starts `counter` over for these places.
fn forked(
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

/// The mutations that got no answer for one reason, with their lines by file in the report's order.
struct Unanswered {
    reason: Reason,
    count: usize,
    files: Vec<(String, BTreeSet<u32>)>,
}

#[derive(Default)]
struct Tally {
    states: States,
    /// Of the missed ones, those in the changed code.
    missed_in_changed: usize,
    /// The rule that the first printed finding starts with.
    first: Option<Rule>,
    unanswered: Vec<Unanswered>,
    warnings: Vec<String>,
    spent: Spent,
    /// Why no fork checked the rest of the mutations.
    fast_off: Option<String>,
    /// One line of the verdicts file per reported place.
    verdicts: Vec<String>,
}

impl Tally {
    /// Counts one verdict and returns whether the tests missed the mutation.
    fn count(&mut self, dir: &Path, place: &Place<'_>, judged: Judged<'_>) -> bool {
        self.spent.add(judged.spent);
        let (key, word) = (
            key(dir, &place.path, &place.mutation),
            judged.verdict.word(),
        );
        self.verdicts.push(format!("{key} {word}\n"));
        match judged.verdict {
            Verdict::Noticed | Verdict::NoticedByCollection => self.states.noticed += 1,
            Verdict::Survived => {
                self.states.missed += 1;
                return true;
            }
            Verdict::Unknown(reason) => {
                self.no_answer(reason, shown(dir, &place.path), place.mutation.line);
            }
        }
        false
    }

    fn no_answer(&mut self, reason: Reason, path: String, line: u32) {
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
            Some((_, lines)) => {
                lines.insert(line);
            }
            None => group.files.push((path, BTreeSet::from([line]))),
        }
    }

    /// Says once what stands before the last line, whether that is a result or an error: in a line per
    /// reason, which mutations got no answer, then the warnings.
    fn say_rest(&mut self, err: &mut impl Write) {
        for group in std::mem::take(&mut self.unanswered) {
            let files = group.files.iter();
            let files: Vec<String> = files.map(|(file, lines)| at_lines(file, lines)).collect();
            let _ = writeln!(
                err,
                "no reliable answer for {}, {}: {}",
                counted(group.count, "mutation"),
                group.reason.message(),
                five_files(&files)
            );
        }
        for warning in std::mem::take(&mut self.warnings) {
            let _ = writeln!(err, "warning: {warning}");
        }
    }

    /// The text of the verdicts file.
    fn lines(&mut self, unexecuted: &[(usize, String)]) -> String {
        for (position, line) in unexecuted {
            self.verdicts.insert(*position, line.clone());
        }
        self.verdicts.concat()
    }

    fn times(&self, baseline: Duration, total: Duration) -> String {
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

/// Judges the places of `part` on one thread per runner, counts the verdicts in the places' order and
/// prints the findings on `out`.
///
/// # Errors
///
/// The first run that failed or was interrupted, once every thread has stopped.
fn judge_all(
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

/// Prints the unnoticed mutations of one line as one finding and forgets them.
fn print_finding(
    out: &mut impl Write,
    dir: &Path,
    scope: Scope<'_>,
    line: &mut Vec<&Place<'_>>,
    tally: &mut Tally,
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
    print(out, &text)?;
    tally.first.get_or_insert(rule);
    Ok(())
}

fn failures(ran: &Ran) -> impl Iterator<Item = &String> {
    // A hook of the project can make a name differ from the test's node id.
    ran.outcomes
        .iter()
        .filter(|(_, outcome)| **outcome == Outcome::Failed)
        .map(|(name, _)| name)
}

struct Judged<'a> {
    verdict: Verdict,
    /// The mapped tests that failed.
    killed_by: Vec<&'a String>,
    spent: Spent,
}

impl<'a> Judged<'a> {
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

/// The files whose lines the baseline records: those that may be mutated and every changed one but
/// `conftest.py`.
fn watched(files: &[PathBuf], changes: Option<&BTreeMap<PathBuf, FileChanges>>) -> Vec<PathBuf> {
    // Only pytest knows its `testpaths`, so any changed file may hold tests. The fixtures of `conftest.py`
    // run around every test.
    let edited = changes
        .into_iter()
        .flat_map(BTreeMap::keys)
        .filter(|path| !path.ends_with("conftest.py"));
    let all: BTreeSet<&PathBuf> = files.iter().chain(edited).collect();
    all.into_iter().cloned().collect()
}

/// The text of a file and its mutations.
type Source = (Arc<str>, Vec<Mutation>);

/// The inner error says why tooweak cannot parse the file.
fn read(path: &Path) -> Result<Result<Source, String>, String> {
    let bytes =
        fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(String::from_utf8(bytes)
        .map_err(|_| "not UTF-8".to_owned())
        .and_then(|source| mutate::mutations(&source).map(|found| (source.into(), found))))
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
    let (mut unchecked, mut warnings, mut skipped) = (Vec::new(), Vec::new(), 0);
    let code_files: Vec<&PathBuf> = files
        .iter()
        .filter(|file| {
            !baseline.tests.values().any(|test| test.lies_in(file))
                && !baseline.testpaths.iter().any(|root| file.starts_with(root))
        })
        .collect();
    let any_code = !code_files.is_empty();
    let none_ran = any_code
        && !code_files
            .iter()
            .any(|file| coverage.contains_key(file.as_path()));
    if none_ran {
        warnings.push(
            "no passing test ran any of the Python files to check; files under pytest's `testpaths` are \
             never changed, and a project the tests import from `site-packages` needs an editable \
             install"
                .to_owned(),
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
        let (source, mutations) = match read(path)? {
            Ok(found) => found,
            Err(why) => {
                warnings.push(format!("{} skipped: {why}", shown(dir, path)));
                skipped += 1;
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
            None if none_ran => None,
            None => mostly_unexecuted(&name, here),
            Some(file) => file.and_then(|file| unexecuted_lines(&name, here, file)),
        });
    }
    changed_first(&mut found);
    found.retain(|place| place.changed || !diff_only);
    let unexecuted = found.iter().filter(|place| place.tests.is_empty());
    let unexecuted_in_functions = unexecuted
        .filter(|place| place.mutation.in_function)
        .count();
    let (places, unexecuted) = executed_apart(dir, found);
    warnings.extend(no_test_runs(unchecked, changes.is_some()));
    Ok(Chosen {
        places,
        unexecuted,
        unexecuted_in_functions,
        warnings,
        skipped,
        any_code,
    })
}

/// The warning about `files`, each after its number of mutations or lines without a test, if there are any.
fn no_test_runs(mut files: Vec<(usize, String)>, diff: bool) -> Option<String> {
    files.sort_by_key(|(unexecuted, _)| Reverse(*unexecuted));
    let files: Vec<String> = files.into_iter().map(|(_, file)| file).collect();
    let what = if diff {
        "these changed lines"
    } else {
        "most of this code"
    };
    (!files.is_empty()).then(|| {
        let files = five_files(&files);
        format!(
            "no passing test runs {what} inside pytest (a child process does not count): {files}"
        )
    })
}

/// What to say of a file with these `places` if no passing test executed most of its mutations in
/// functions, after the number of these.
fn mostly_unexecuted(file: &str, places: &[Place<'_>]) -> Option<(usize, String)> {
    let (mut all, mut unexecuted) = (0, 0);
    for place in places.iter().filter(|place| place.mutation.in_function) {
        all += 1;
        unexecuted += usize::from(place.tests.is_empty());
    }
    (unexecuted > all / 2).then(|| {
        let all = counted(all, "mutation");
        let said = format!("{file} ({unexecuted} of {all} in functions)");
        (unexecuted, said)
    })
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
    (!unexecuted.is_empty()).then(|| (unexecuted.len(), at_lines(file, &unexecuted)))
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
        Stop::Interrupted => "interrupted, the check is not finished".into(),
        Stop::Failed(message) => message,
    }
}

/// Why a run without a mutation has no list of passing tests.
enum NoBaseline {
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
    fn message(self, before: Option<&BTreeSet<String>>) -> String {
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
fn baseline_tests(baseline: &Ran) -> Result<BTreeSet<String>, NoBaseline> {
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

fn verdict(ran: &Ran, expected: &[&String]) -> Verdict {
    if ran.ended == Some(Ended::TimedOut) {
        return Verdict::Unknown(Reason::Timeout);
    }
    if !ran.errors.is_empty() {
        return Verdict::Unknown(Reason::Collect(first_five(&ran.errors)));
    }
    if ran
        .outcomes
        .values()
        .any(|outcome| *outcome == Outcome::Failed)
    {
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
    if expected
        .iter()
        .any(|test| ran.outcomes.get(*test) != Some(&Outcome::Passed))
    {
        return Verdict::Unknown(Reason::NotRun);
    }
    if !ran.compiled {
        return Verdict::Unknown(Reason::NotCompiled);
    }
    Verdict::Survived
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
        .flat_map(|place| place.tests.iter().map(|test| test.as_str()))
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
                tally.no_answer(ended, format!("{file}.py"), line);
            }
        }
        tally.no_answer(Reason::Timeout, "a.py".into(), 4);
        for file in ["x", "y", "x"] {
            tally.no_answer(Reason::Collect(file.into()), "b.py".into(), 5);
        }
        tally.no_answer(Reason::NotRun, "b.py".into(), 6);
        tally.no_answer(Reason::NotCompiled, "b.py".into(), 7);
        assert_eq!(tally.states.unknown, 90);
        let mut err = Vec::new();
        tally.say_rest(&mut err);
        tally.say_rest(&mut err);
        assert_eq!(
            String::from_utf8(err).expect("UTF-8"),
            "no reliable answer for 84 mutations, pytest did not finish its session (the first ended \
             with: end 1 1): 1.py:1, 2, 3, 4, 5, ...; 2.py:1, 2, 3, 4, 5, ...; 3.py:1, 2, 3, 4, 5, ...; \
             4.py:1, 2, 3, 4, 5, ...; 5.py:1, 2, 3, 4, 5, ...; and 1 more file\n\
             no reliable answer for 1 mutation, timed out: a.py:4\n\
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
