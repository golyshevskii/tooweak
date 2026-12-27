//! `tooweak check`: the baseline run, the choice of mutations, one verdict per mutation, the report.
//!
//! A mutation is first run against the tests that executed its span in the baseline, those that
//! noticed an earlier mutation of the file first, then the fastest. If they all pass, the other
//! passing tests run with the same mutation, and only a mutation that survives both, compiled by
//! some test process, is reported. With `--jobs`, several mutations are judged at once, each in
//! its own workspace; the report keeps the order of the places.

mod baseline;
mod choose;
mod judge;
mod report;
mod text;
mod verdict;
mod verdicts_file;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::num::NonZeroUsize;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::cli;
use crate::config::{self, Config};
use crate::diff;
use crate::run::{Runner, Stop, Workspace};
use baseline::{baseline_tests, first_run, last_control, later_server, still_pass};
use choose::{Scope, candidates, choose, touched, watched};
use judge::{Shared, forked, judge_all, timeout};
use report::{Counter, OTHER_CODE, Tally, exit_code, print, say_hint};
use text::counted;
use verdicts_file::{publish, verdicts_file};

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

fn no_workspace(error: &std::io::Error) -> String {
    format!("cannot create a temporary directory: {error}")
}

fn stopped(stop: Stop) -> String {
    match stop {
        Stop::Interrupted => "interrupted, the check is not finished".into(),
        Stop::Failed(message) => message,
    }
}

/// What the tests of the submodules share.
#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::choose::Place;
    use crate::mutate;
    use crate::run::{Ended, Outcome, Ran};

    pub(super) fn ran(outcomes: &[(&str, Outcome)], compiled: bool, ended: Ended) -> Ran {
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

    pub(super) fn place(names: &[String]) -> Place<'_> {
        Place {
            path: PathBuf::from("a.py"),
            source: "x = a or b\n".into(),
            mutation: mutate::mutations("x = a or b\n").expect("parses").remove(0),
            tests: names.iter().collect(),
            changed: false,
        }
    }
}
