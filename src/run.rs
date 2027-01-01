//! One run of the project's test command, with the plugin and, for a mutant, the substitution.
//!
//! The command runs in its own process group. A timeout or an interrupt kills the whole group,
//! so xdist workers and processes the tests started die with it. Both Python files live in a
//! temporary directory put first on `PYTHONPATH`; it is removed when [`Workspace`] drops.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

const SITECUSTOMIZE: &str = include_str!("python/sitecustomize.py");
const PLUGIN: &str = include_str!("python/_tooweak_plugin.py");
const FORK: &str = include_str!("python/_tooweak_fork.py");
const PLUGIN_MODULE: &str = "_tooweak_plugin";

/// The temporary directory of one tooweak invocation.
pub(crate) struct Workspace {
    dir: PathBuf,
}

impl Workspace {
    pub(crate) fn new() -> io::Result<Workspace> {
        static CREATED: AtomicUsize = AtomicUsize::new(0);
        let dir = loop {
            let count = CREATED.fetch_add(1, Ordering::Relaxed);
            // Short: the path of a Unix socket has at most 103 bytes on macOS, and fast mode needs one.
            let dir = env::temp_dir().join(format!("tooweak-{}-{count}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                // A killed check left it, and its process ID came round again.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                made => break made.map(|()| dir)?,
            }
        };
        let workspace = Workspace {
            dir: dir.canonicalize()?,
        };
        fs::write(workspace.dir.join("sitecustomize.py"), SITECUSTOMIZE)?;
        fs::write(workspace.dir.join(format!("{PLUGIN_MODULE}.py")), PLUGIN)?;
        fs::write(workspace.dir.join("_tooweak_fork.py"), FORK)?;
        Ok(workspace)
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The empty directories of the next run of `kind`, so that runs of two kinds may overlap.
    pub(crate) fn dirs(&self, kind: &str) -> io::Result<Dirs> {
        Ok(Dirs {
            out: self.fresh(&format!("{kind}-out"))?,
            marks: self.fresh(&format!("{kind}-marks"))?,
            // With `--lf`, the failures of the last run would choose the tests of this one.
            cache: self.fresh(&format!("{kind}-cache"))?,
            log: self.path(&format!("{kind}-output.log")),
        })
    }

    fn fresh(&self, name: &str) -> io::Result<PathBuf> {
        let path = self.dir.join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path)?;
        Ok(path)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub(crate) struct Dirs {
    pub(crate) out: PathBuf,
    pub(crate) marks: PathBuf,
    pub(crate) cache: PathBuf,
    pub(crate) log: PathBuf,
}

impl Dirs {
    pub(crate) fn ran(&self, ended: Ended, elapsed: Duration) -> io::Result<Ran> {
        let mut ran = collect(&self.out)?;
        ran.ended = Some(ended);
        ran.elapsed = elapsed;
        ran.compiled |= fs::read_dir(&self.marks)?.next().is_some();
        ran.output = tail(&self.log)?;
        Ok(ran)
    }
}

/// Which of the tests pytest collects a run keeps.
pub(crate) enum Select<'a> {
    All,
    /// Only these, in this order.
    Only(&'a [String]),
}

pub(crate) enum Mode<'a> {
    /// The baseline: record which lines of `files` each test executes.
    Map { files: &'a [PathBuf] },
    /// Serve `text` in place of `target`.
    Mutant {
        target: &'a Path,
        text: &'a str,
        select: Select<'a>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    Exited(Option<i32>),
    TimedOut,
}

/// Why a run produced no result.
#[derive(Debug)]
pub(crate) enum Stop {
    Interrupted,
    Failed(String),
}

impl From<Stop> for String {
    fn from(stop: Stop) -> String {
        match stop {
            Stop::Interrupted => "interrupted, the check is not finished".into(),
            Stop::Failed(message) => message,
        }
    }
}

/// A test's outcome over all its phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Passed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct TestInfo {
    /// The file pytest collected the test from.
    pub(crate) path: PathBuf,
    /// The file that holds its function: another one for an inherited or an imported test.
    pub(crate) defined: PathBuf,
    /// The lines of the function in `defined`.
    pub(crate) span: Option<(u32, u32)>,
}

impl TestInfo {
    pub(crate) fn lies_in(&self, path: &Path) -> bool {
        self.path == path || self.defined == path
    }
}

/// One process's `<pid>.json`.
#[derive(Debug, Default, Deserialize)]
struct Record {
    outcomes: BTreeMap<String, Outcome>,
    durations: BTreeMap<String, f64>,
    errors: Vec<String>,
    lines: BTreeMap<String, BTreeMap<PathBuf, Vec<u32>>>,
    tests: BTreeMap<String, TestInfo>,
    testpaths: Vec<PathBuf>,
    #[serde(default)]
    left_out: usize,
    /// Whether this process compiled the mutated text.
    #[serde(default)]
    compiled: bool,
    #[serde(default)]
    refused: Option<String>,
}

/// Every record of one run, merged.
#[derive(Debug, Default)]
pub(crate) struct Ran {
    pub(crate) ended: Option<Ended>,
    /// Whether any process wrote a record: pytest got as far as its session's end.
    pub(crate) recorded: bool,
    pub(crate) outcomes: BTreeMap<String, Outcome>,
    /// Seconds each test took over its phases, in the baseline.
    pub(crate) durations: BTreeMap<String, f64>,
    /// Node ids pytest failed to collect.
    pub(crate) errors: Vec<String>,
    pub(crate) lines: BTreeMap<String, BTreeMap<PathBuf, BTreeSet<u32>>>,
    pub(crate) tests: BTreeMap<String, TestInfo>,
    pub(crate) testpaths: BTreeSet<PathBuf>,
    /// How many of the tests pytest collected [`Select`] left out.
    pub(crate) left_out: usize,
    /// Whether some process compiled the mutated text.
    pub(crate) compiled: bool,
    /// Whether a process that failed to collect compiled the mutated text itself.
    pub(crate) errors_compiled: bool,
    pub(crate) elapsed: Duration,
    /// The end of the command's combined output.
    pub(crate) output: String,
    /// Why no fork may check the mutation or, in the baseline, the project.
    pub(crate) refused: Option<String>,
    /// Why the first record that did not parse was rejected.
    pub(crate) unreadable: Option<String>,
}

impl Ran {
    /// Whether pytest ended on its own with exit code `0` or `1`: tests ran, some may have failed.
    pub(crate) fn completed(&self) -> bool {
        matches!(self.ended, Some(Ended::Exited(Some(0 | 1))))
    }

    /// Whether each of `tests` passed: one whose id is gone, under a new id.
    pub(crate) fn passed<'a>(&self, tests: impl Iterator<Item = &'a String> + Clone) -> bool {
        // A test that kept its id and was skipped is not replaced by another one of its function.
        let skipped = |test| {
            self.outcomes
                .get(test)
                .is_some_and(|ended| *ended != Outcome::Passed)
        };
        self.completed() && !tests.clone().any(skipped) && self.lost(tests).is_empty()
    }

    /// The tests by which fewer of a function passed than `tests` has of it. Parameters are only counted, as
    /// an id may hold a value that is new in every run.
    pub(crate) fn lost<'a>(&self, tests: impl Iterator<Item = &'a String>) -> Vec<&'a str> {
        let passes = |test: &str| self.outcomes.get(test) == Some(&Outcome::Passed);
        let (same, others): (Vec<&str>, Vec<&str>) =
            tests.map(String::as_str).partition(|test| passes(test));
        if others.is_empty() {
            return others;
        }
        let mut left: BTreeMap<&str, usize> = BTreeMap::new();
        for test in self.outcomes.keys().filter(|test| passes(test)) {
            *left.entry(function(test)).or_default() += 1;
        }
        let mut is_lost = |test: &&str| match left.get_mut(function(test)) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        };
        same.into_iter()
            .chain(others)
            .filter(|test| is_lost(test))
            .collect()
    }
}

/// The node id of the function of `test`, without its parameters.
pub(crate) fn function(test: &str) -> &str {
    // A directory may have a bracket in its name.
    let name = test.find("::").unwrap_or(0);
    test[name..]
        .find('[')
        .map_or(test, |bracket| &test[..name + bracket])
}

pub(crate) struct Runner<'a> {
    pub(crate) command: &'a [String],
    pub(crate) dir: &'a Path,
    pub(crate) workspace: &'a Workspace,
    pub(crate) interrupted: Arc<AtomicBool>,
}

impl Runner<'_> {
    /// One run of the command in `mode`, killed after `timeout`.
    ///
    /// # Errors
    ///
    /// [`Stop::Interrupted`] after a signal, once the process group is dead;
    /// [`Stop::Failed`] when the command or the workspace cannot be used.
    pub(crate) fn run(&self, mode: &Mode<'_>, timeout: Option<Duration>) -> Result<Ran, Stop> {
        if self.interrupted.load(Ordering::Relaxed) {
            return Err(Stop::Interrupted);
        }
        let (mut command, dirs) = self.command(mode, "run")?;
        let started = Instant::now();
        let ended = self.wait(&mut command, timeout)?;
        dirs.ran(ended, started.elapsed())
            .map_err(|error| Stop::Failed(error.to_string()))
    }

    pub(crate) fn command(&self, mode: &Mode<'_>, kind: &str) -> Result<(Command, Dirs), Stop> {
        let failed = |error: io::Error| Stop::Failed(error.to_string());
        let dirs = self.workspace.dirs(kind).map_err(failed)?;
        let mut command = Command::new(&self.command[0]);
        command
            .args(&self.command[1..])
            .current_dir(self.dir)
            .stdin(Stdio::null())
            .process_group(0);
        for (key, _) in env::vars_os() {
            if key.to_string_lossy().starts_with("TOOWEAK_") {
                command.env_remove(key);
            }
        }
        command
            .env(
                "PYTHONPATH",
                prepend(&self.workspace.dir, "PYTHONPATH", ":"),
            )
            .env(
                "PYTEST_PLUGINS",
                prepend(Path::new(PLUGIN_MODULE), "PYTEST_PLUGINS", ","),
            )
            .env("PYTEST_ADDOPTS", addopts(&dirs.cache))
            .env("TOOWEAK_OUT", &dirs.out);
        match mode {
            Mode::Map { files } => {
                let list = self.workspace.dir.join("files");
                fs::write(
                    &list,
                    lines(files.iter().map(|file| file.to_string_lossy())),
                )
                .map_err(failed)?;
                command.env("TOOWEAK_FILES", list);
            }
            Mode::Mutant {
                target,
                text,
                select,
            } => {
                let patch = self.workspace.dir.join("mutant.txt");
                fs::write(&patch, text).map_err(failed)?;
                command
                    .env("TOOWEAK_TARGET", target)
                    .env("TOOWEAK_PATCH", patch)
                    .env("TOOWEAK_MARKS", &dirs.marks);
                if let Select::Only(tests) = select {
                    let list = self.workspace.dir.join("select");
                    fs::write(&list, lines(tests.iter().map(String::as_str))).map_err(failed)?;
                    command.env("TOOWEAK_SELECT", list);
                }
            }
        }
        let file = fs::File::create(&dirs.log).map_err(failed)?;
        command
            .stdout(file.try_clone().map_err(failed)?)
            .stderr(file);
        Ok((command, dirs))
    }

    /// Starts `command`: the id of its process group and, once it ends, its exit code. What the tests
    /// left running in the group is killed then, or every mutation would leave another copy.
    pub(crate) fn spawn(
        &self,
        command: &mut Command,
    ) -> Result<(u32, mpsc::Receiver<Option<i32>>), Stop> {
        let mut child = command.spawn().map_err(|error| {
            Stop::Failed(format!(
                "cannot run `{}`: {error}; set the test command as `pytest = [...]` in \
                 `[tool.tooweak]`",
                self.command.join(" ")
            ))
        })?;
        let group = child.id();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            kill_group(group);
            let _ = sender.send(code);
        });
        Ok((group, receiver))
    }

    fn wait(&self, command: &mut Command, timeout: Option<Duration>) -> Result<Ended, Stop> {
        let (group, receiver) = self.spawn(command)?;
        let started = Instant::now();
        loop {
            match receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(code) => return Ok(Ended::Exited(code)),
                Err(RecvTimeoutError::Disconnected) => return Ok(Ended::Exited(None)),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let interrupted = self.interrupted.load(Ordering::Relaxed);
            if interrupted || timeout.is_some_and(|limit| started.elapsed() >= limit) {
                kill_group(group);
                if receiver.recv_timeout(Duration::from_secs(5)).is_err() {
                    return Err(Stop::Failed(format!(
                        "cannot kill the test process group {group}; check for tests that still run"
                    )));
                }
                return if interrupted {
                    Err(Stop::Interrupted)
                } else {
                    Ok(Ended::TimedOut)
                };
            }
        }
    }
}

pub(crate) fn kill_group(group: u32) {
    // The shell's built-in `kill`: a slim image may have no executable, and `PATH` may not reach one.
    let _ = Command::new("/bin/sh")
        .args(["-c", "kill -KILL \"-$1\"", "sh", &group.to_string()])
        .stderr(Stdio::null())
        .status();
}

fn addopts(cache: &Path) -> OsString {
    let mut addopts = env::var_os("PYTEST_ADDOPTS").unwrap_or_default();
    addopts.push(" -o \"cache_dir=");
    addopts.push(cache);
    addopts.push("\"");
    addopts
}

fn prepend(first: &Path, variable: &str, separator: &str) -> OsString {
    let mut value = OsString::from(first);
    if let Some(rest) = env::var_os(variable).filter(|rest| !rest.is_empty()) {
        value.push(separator);
        value.push(rest);
    }
    value
}

fn lines<'a>(items: impl Iterator<Item = impl AsRef<str> + 'a>) -> String {
    items.fold(String::new(), |mut all, item| {
        all.push_str(item.as_ref());
        all.push('\n');
        all
    })
}

/// The end of a log without the colours of a terminal.
fn tail(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(64 * 1024)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut parts = text.split("\u{1b}[");
    let first = parts.next().unwrap_or_default().to_owned();
    Ok(parts.fold(first, |plain, part| {
        let colour = |codes: &str| codes.chars().all(|c| c.is_ascii_digit() || c == ';');
        let cut = part.split_once('m').filter(|(codes, _)| colour(codes));
        plain + cut.map_or(part, |(_, after)| after)
    }))
}

fn collect(out: &Path) -> io::Result<Ran> {
    let mut ran = Ran::default();
    for entry in fs::read_dir(out)? {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let record = match serde_json::from_slice::<Record>(&fs::read(&path)?) {
            Ok(record) => record,
            Err(error) => {
                ran.unreadable
                    .get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        ran.recorded = true;
        ran.outcomes.extend(record.outcomes);
        ran.left_out += record.left_out;
        ran.compiled |= record.compiled;
        ran.refused = ran.refused.or(record.refused);
        ran.durations.extend(record.durations);
        ran.errors_compiled |= record.compiled && !record.errors.is_empty();
        ran.errors.extend(record.errors);
        for (test, files) in record.lines {
            let merged = ran.lines.entry(test).or_default();
            for (path, lines) in files {
                merged.entry(path).or_default().extend(lines);
            }
        }
        ran.tests.extend(record.tests);
        ran.testpaths.extend(record.testpaths);
    }
    Ok(ran)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Vec<String> {
        vec!["sh".into(), "-c".into(), script.into()]
    }

    fn alive(pid: &str) -> bool {
        // A killed orphan stays a zombie until init reaps it.
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(2) {
            let exists = Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !exists {
                return false;
            }
            thread::sleep(Duration::from_millis(50));
        }
        true
    }

    fn mutant() -> Mode<'static> {
        Mode::Mutant {
            target: Path::new("/nonexistent.py"),
            text: "",
            select: Select::All,
        }
    }

    #[test]
    fn a_mark_or_a_record_says_that_the_mutated_file_was_compiled() {
        let record = r#"{"outcomes":{},"durations":{},"errors":[],"lines":{},"tests":{},"testpaths":[],"compiled":true}"#;
        for (script, compiled) in [
            ("touch \"$TOOWEAK_MARKS/1\"".to_owned(), true),
            (format!("echo '{record}' > \"$TOOWEAK_OUT/1.json\""), true),
            ("true".to_owned(), false),
        ] {
            let workspace = Workspace::new().expect("a workspace");
            let dir = tempfile::tempdir().expect("a temp dir");
            let command = sh(&script);
            let runner = Runner {
                command: &command,
                dir: dir.path(),
                workspace: &workspace,
                interrupted: Arc::new(AtomicBool::new(false)),
            };
            let ran = runner.run(&mutant(), None).expect("the run ends");
            assert_eq!(ran.unreadable, None, "{script}");
            assert_eq!(ran.compiled, compiled, "{script}");
        }
    }

    #[test]
    fn a_timeout_kills_the_command_and_its_descendants() {
        let workspace = Workspace::new().expect("a workspace");
        let dir = tempfile::tempdir().expect("a temp dir");
        let command = sh("sleep 600 & echo $! > pid; wait");
        let runner = Runner {
            command: &command,
            dir: dir.path(),
            workspace: &workspace,
            interrupted: Arc::new(AtomicBool::new(false)),
        };
        let ran = runner
            .run(&mutant(), Some(Duration::from_millis(500)))
            .expect("the run ends");
        assert_eq!(ran.ended, Some(Ended::TimedOut));
        assert!(!ran.recorded);
        let pid = fs::read_to_string(dir.path().join("pid")).expect("the child wrote its pid");
        assert!(!alive(&pid), "the grandchild {pid} survived");
    }

    #[test]
    fn an_interrupt_kills_the_group_and_stops() {
        let workspace = Workspace::new().expect("a workspace");
        let dir = tempfile::tempdir().expect("a temp dir");
        let command = sh("sleep 600 & echo $! > pid; wait");
        let interrupted = Arc::new(AtomicBool::new(false));
        let runner = Runner {
            command: &command,
            dir: dir.path(),
            workspace: &workspace,
            interrupted: Arc::clone(&interrupted),
        };
        let flag = Arc::clone(&interrupted);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            flag.store(true, Ordering::Relaxed);
        });
        assert!(matches!(
            runner.run(&mutant(), None),
            Err(Stop::Interrupted)
        ));
        let pid = fs::read_to_string(dir.path().join("pid")).expect("the child wrote its pid");
        assert!(!alive(&pid), "the grandchild {pid} survived");
    }

    #[test]
    fn an_interrupt_before_a_run_starts_nothing() {
        let workspace = Workspace::new().expect("a workspace");
        let dir = tempfile::tempdir().expect("a temp dir");
        let command = sh("echo started > started");
        let runner = Runner {
            command: &command,
            dir: dir.path(),
            workspace: &workspace,
            interrupted: Arc::new(AtomicBool::new(true)),
        };
        assert!(matches!(
            runner.run(&mutant(), None),
            Err(Stop::Interrupted)
        ));
        assert!(!dir.path().join("started").exists());
    }

    #[test]
    fn the_environment_carries_the_plugin_and_the_mutant() {
        let workspace = Workspace::new().expect("a workspace");
        let dir = tempfile::tempdir().expect("a temp dir");
        let command = sh(
            "echo \"$PYTHONPATH|$PYTEST_PLUGINS|$PYTEST_ADDOPTS|$TOOWEAK_TARGET|${TOOWEAK_SELECT:+set}\" > env",
        );
        let runner = Runner {
            command: &command,
            dir: dir.path(),
            workspace: &workspace,
            interrupted: Arc::new(AtomicBool::new(false)),
        };
        let select = ["t::a".to_owned()];
        let mode = Mode::Mutant {
            target: Path::new("/p/a.py"),
            text: "x = 1\n",
            select: Select::Only(&select),
        };
        let ran = runner.run(&mode, None).expect("the run ends");
        assert_eq!(ran.ended, Some(Ended::Exited(Some(0))));
        let seen = fs::read_to_string(dir.path().join("env")).expect("env written");
        let parts: Vec<&str> = seen.trim_end().split('|').collect();
        assert!(
            parts[0].starts_with(&*workspace.dir.to_string_lossy()),
            "{seen}"
        );
        assert!(parts[1].starts_with(PLUGIN_MODULE), "{seen}");
        assert!(parts[2].contains("cache_dir="), "{seen}");
        assert_eq!(&parts[3..], ["/p/a.py", "set"]);
        assert_eq!(
            fs::read_to_string(workspace.dir.join("select")).expect("select written"),
            "t::a\n"
        );
    }

    #[test]
    fn the_output_tail_reads_only_the_end_of_a_long_log() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("log");
        let lines: String = (0..100_000)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, lines).expect("written");
        let end = tail(&path).expect("read");
        assert!(end.ends_with("line 99998\nline 99999"), "{end}");
        assert_eq!(end.len(), 64 * 1024);
        fs::write(&path, "\u{1b}[31mE  \u{1b}[0m x\u{1b}[1;31m\n\u{1b}[K my\n").expect("written");
        assert_eq!(tail(&path).expect("read"), "E   x\nK my\n");
    }

    #[test]
    fn the_workspace_is_private_to_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let workspace = Workspace::new().expect("a workspace");
        let mode = fs::metadata(&workspace.dir)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn a_workspace_takes_no_directory_that_is_there() {
        let first = Workspace::new().expect("a workspace");
        let name = first.dir.to_string_lossy().into_owned();
        let (stem, count) = name.rsplit_once('-').expect("a count");
        let count: usize = count.parse().expect("a number");
        // Other tests make workspaces at the same time and may pass some of these numbers.
        let taken: Vec<PathBuf> = (count + 1..count + 50)
            .map(|count| PathBuf::from(format!("{stem}-{count}")))
            .filter(|dir| fs::create_dir(dir).is_ok())
            .collect();
        let second = Workspace::new().expect("a workspace");
        assert!(!taken.contains(&second.dir), "{:?}", second.dir);
        for dir in &taken {
            assert_eq!(fs::read_dir(dir).expect("still there").count(), 0);
            fs::remove_dir(dir).expect("removed");
        }
    }

    #[test]
    fn the_workspace_is_removed_on_drop() {
        let workspace = Workspace::new().expect("a workspace");
        let dir = workspace.dir.clone();
        assert!(dir.join("sitecustomize.py").is_file());
        drop(workspace);
        assert!(!dir.exists());
    }
}
