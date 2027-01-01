//! `tooweak check` end to end on copies of `tests/fixtures/shop`, a synthetic pytest project.
//!
//! The tests need `uv` on `PATH`: it builds one virtual environment per Python version under
//! Cargo's target directory, with pinned pytest, pytest-xdist and pytest-cov.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

const PACKAGES: [&str; 3] = ["pytest==9.2.0", "pytest-xdist==3.9.0", "pytest-cov==7.0.0"];
const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shop");

/// The `bin` directory of a virtual environment with `PACKAGES` on Python `version`.
fn venv(version: &str) -> PathBuf {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("venv-{version}"));
    let bin = dir.join("bin");
    if dir.join("ready").exists() {
        return bin;
    }
    let _ = fs::remove_dir_all(&dir);
    let made = Command::new("uv")
        .args(["venv", "--seed", "--quiet", "--python", version])
        .arg(&dir)
        .status()
        .expect("uv runs");
    assert!(made.success(), "uv venv failed");
    let installed = Command::new(bin.join("python"))
        .args([
            "-m",
            "pip",
            "install",
            "--quiet",
            "--disable-pip-version-check",
        ])
        .args(PACKAGES)
        .status()
        .expect("pip runs");
    assert!(installed.success(), "pip install failed");
    fs::write(dir.join("ready"), "").expect("the marker is written");
    bin
}

fn python313() -> &'static PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| venv("3.13"))
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("a directory is created");
    for entry in fs::read_dir(from).expect("the fixture is readable") {
        let entry = entry.expect("an entry");
        let name = entry.file_name();
        if name == "__pycache__" || name == ".pytest_cache" {
            continue;
        }
        if entry.file_type().expect("a file type").is_dir() {
            copy(&entry.path(), &to.join(name));
        } else {
            fs::copy(entry.path(), to.join(name)).expect("a file is copied");
        }
    }
}

fn project() -> TempDir {
    let dir = tempfile::tempdir().expect("a temp dir");
    copy(Path::new(FIXTURE), dir.path());
    dir
}

fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().expect("a parent")).expect("a directory is created");
    fs::write(path, text).expect("a file is written");
}

fn path_with(bin: &Path) -> String {
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

fn command(dir: &Path, bin: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tooweak"));
    command
        .args(args)
        .current_dir(dir)
        .env("PATH", path_with(bin))
        .env_remove("PYTHONPATH")
        .env_remove("PYTEST_ADDOPTS");
    command
}

fn tooweak(dir: &Path, args: &[&str]) -> Output {
    command(dir, python313(), args)
        .output()
        .expect("tooweak runs")
}

/// Removes a verdicts file outside the project and the file with the tests next to it.
fn forget(verdicts: &Path) {
    let _ = fs::remove_file(verdicts);
    let _ = fs::remove_file(verdicts.with_extension("verdicts.tests"));
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn summary(out: &Output) -> String {
    text(&out.stdout)
        .lines()
        .last()
        .unwrap_or_default()
        .to_owned()
}

/// `path:line: RULES` of each finding.
fn findings(out: &Output) -> Vec<String> {
    let mut found: Vec<(String, Vec<String>)> = Vec::new();
    for line in text(&out.stdout).lines() {
        if let (Some((_, rules)), Some(change)) = (found.last_mut(), line.strip_prefix("  + ")) {
            let rule = change[..6].to_owned();
            if !rules.contains(&rule) {
                rules.push(rule);
            }
        } else if line.ends_with(" not noticed by the tests") {
            let end = line.find(": ").expect("a place");
            found.push((line[..end].to_owned(), Vec::new()));
        }
    }
    let joined = |(place, rules): (String, Vec<String>)| format!("{place}: {}", rules.join(", "));
    found.into_iter().map(joined).collect()
}

/// How many mutations the last line of stdout counts.
fn mutations(out: &Output) -> usize {
    let line = summary(out);
    if line.starts_with("nothing to check: ") {
        return 0;
    }
    let start = line
        .trim_start_matches("ok: ")
        .trim_start_matches("nothing was checked: ");
    let number = start
        .split_once(" mutation")
        .and_then(|(number, _)| number.parse().ok());
    number.unwrap_or_else(|| panic!("no number in {line}"))
}

/// `tooweak` with a verdicts file outside of the project, so that stderr ends with the times.
fn timed(dir: &Path, args: &[&str]) -> Output {
    let own = tempfile::tempdir().expect("a temp dir");
    command(dir, python313(), args)
        .env("TOOWEAK_VERDICTS", own.path().join("verdicts"))
        .output()
        .expect("tooweak runs")
}

fn times(out: &Output) -> String {
    let stderr = text(&out.stderr);
    let line = stderr.lines().find(|line| line.starts_with("times: "));
    line.unwrap_or_else(|| panic!("no times in {stderr}"))
        .to_owned()
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).expect("readable").flatten() {
            let name = entry.file_name();
            if name == "__pycache__" || name == ".pytest_cache" || name == ".git" {
                continue;
            }
            if entry.path().is_dir() {
                walk(&entry.path(), found);
            } else {
                found.insert(entry.path(), fs::read(entry.path()).expect("readable"));
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(dir, &mut found);
    found
}

/// The original code runs when the project imports it normally, bytecode cache included.
fn assert_original_code_runs(dir: &Path) {
    let out = Command::new(python313().join("python"))
        .args([
            "-c",
            "from shop.cart import shipping, discount; from shop.config import currency; \
             from shop.tax import tax; \
             assert (shipping(1200), discount(1300), currency({'currency': 'USD'}), tax(1000)) \
             == (0, 1100, 'USD', 200), 'mutated code ran'",
        ])
        .current_dir(dir)
        .env("PYTHONPATH", "src")
        .output()
        .expect("python runs");
    assert!(out.status.success(), "{}", text(&out.stderr));
}

// A killed orphan stays a zombie until init reaps it, so give it two seconds to disappear.
fn assert_dead(pid: &str) {
    let started = Instant::now();
    loop {
        let alive = Command::new("/bin/sh")
            .args(["-c", "kill -0 \"$1\"", "sh", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .expect("the shell runs")
            .success();
        if !alive {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "process {pid} survived"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn reports_only_the_mutation_no_test_notices() {
    let project = project();
    set_forks(project.path(), false);
    let dir = project.path();
    let log = dir.join("..").join(format!(
        "{}.log",
        dir.file_name().expect("a name").to_string_lossy()
    ));
    let verdicts = log.with_extension("verdicts");
    let before = snapshot(dir);
    let out = command(dir, python313(), &["check"])
        .env("SHOP_RUN_LOG", &log)
        .env("TOOWEAK_VERDICTS", &verdicts)
        .output()
        .expect("tooweak runs");
    let written = fs::read_to_string(&verdicts).unwrap_or_default();
    forget(&verdicts);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(
        written,
        "src/shop/cart.py:5:12 TWK005 noticed\n\
         src/shop/cart.py:5:18 TWK006 noticed\n\
         src/shop/cart.py:5:33 TWK001 noticed\n\
         src/shop/cart.py:9:24 TWK001 noticed\n\
         src/shop/cart.py:11:12 TWK005 noticed\n\
         src/shop/config.py:5:12 TWK004 missed\n\
         src/shop/config.py:5:12 TWK005 noticed\n\
         src/shop/config.py:5:37 TWK003 noticed\n\
         src/shop/tax.py:2:12 TWK005 noticed\n\
         src/shop/tax.py:2:18 TWK006 noticed\n\
         src/shop/tax.py:2:23 TWK006 noticed\n",
        "one line per mutation in the report's order; two TWK006 on one line differ by column"
    );
    let stderr = text(&out.stderr);
    let lines: Vec<&str> = stderr.lines().collect();
    assert!(
        lines.len() == 2
            && lines[0].starts_with("times: baseline ")
            && lines[1].starts_with("hint: ")
            && lines[1].contains("`# !TWK004`"),
        "{stderr}"
    );
    let stdout = text(&out.stdout);
    assert_eq!(findings(&out), ["src/shop/config.py:5: TWK004"], "{stdout}");
    assert!(
        stdout.contains(
            "src/shop/config.py:5: mutation not noticed by the tests\n  -        return settings.get(\"currency\") or DEFAULT_CURRENCY\n  + TWK004 return DEFAULT_CURRENCY\n  run by tests/test_config.py::test_default_currency\n"
        ),
        "{stdout}"
    );
    assert!(
        summary(&out).starts_with("11 mutations: 1 not noticed by the tests, 10 noticed ("),
        "{stdout}"
    );
    assert!(
        times(&out).contains(", 11 mapped runs ") && times(&out).contains(", 5 confirmation runs "),
        "{stdout}"
    );
    let runs = fs::read_to_string(&log).expect("the tests logged their runs");
    let _ = fs::remove_file(&log);
    let mut tests_per_run: BTreeMap<&str, usize> = BTreeMap::new();
    for line in runs.lines() {
        *tests_per_run
            .entry(line.split(' ').next().unwrap_or_default())
            .or_default() += 1;
    }
    let full = tests_per_run.values().filter(|count| **count == 7).count();
    assert_eq!(tests_per_run.len(), 17, "{runs}");
    assert_eq!(
        full, 5,
        "the baseline, the last control and three confirmations, two of them stopped by the last test, run all \
         seven tests: {runs}"
    );
    assert_eq!(snapshot(dir), before, "the project changed");
    assert_original_code_runs(dir);
}

#[test]
fn xdist_and_a_test_path_in_the_command_give_the_same_result() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &format!(
            "{config}\n[tool.tooweak]\npytest = [\"python\", \"-m\", \"pytest\", \"-n\", \"2\", \"tests\"]\n"
        ),
    );
    let out = tooweak(dir, &["check"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(findings(&out), ["src/shop/config.py:5: TWK004"]);
    assert!(summary(&out).starts_with("11 mutations: 1 not noticed by the tests, 10 noticed ("));
}

#[test]
fn a_coverage_threshold_does_not_turn_passing_tests_into_a_failure() {
    let project = project();
    let dir = project.path();
    let tax = fs::read_to_string(dir.join("src/shop/tax.py")).expect("readable");
    write(
        dir,
        "src/shop/tax.py",
        &format!("{tax}\n\ndef unused() -> None:\n    pass\n"),
    );
    let pytest = ["-m", "pytest", "--cov=shop", "--cov-fail-under=100"];
    let plain = Command::new(python313().join("python"))
        .args(pytest)
        .current_dir(dir)
        .output()
        .expect("pytest runs");
    assert_eq!(
        plain.status.code(),
        Some(1),
        "the threshold must fail the plain run"
    );
    assert!(
        text(&plain.stdout).contains("7 passed"),
        "{}",
        text(&plain.stdout)
    );
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &format!(
            "{config}\n[tool.tooweak]\npytest = [\"python\", \"{}\"]\n",
            pytest.join("\", \"")
        ),
    );
    let out = tooweak(dir, &["check"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(findings(&out), ["src/shop/config.py:5: TWK004"]);
}

#[test]
fn paths_limit_the_mutations_to_those_files() {
    let project = project();
    let out = tooweak(project.path(), &["check", "src/shop/cart.py"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(mutations(&out), 5);
}

#[test]
fn a_multi_line_comparison_is_executed_and_an_unused_function_is_counted() {
    let project = project();
    let dir = project.path();
    write(
        dir,
        "src/shop/limits.py",
        "def within(value: int, limit: int) -> bool:\n    return (\n        value\n        >=\n        limit\n    )\n\n\ndef unused(value: int) -> int:\n    return value + 1\n",
    );
    write(
        dir,
        "tests/test_limits.py",
        "from shop.limits import within\n\n\ndef test_within() -> None:\n    assert within(2, 1)\n",
    );
    let verdicts = dir.join("..").join(format!(
        "{}.verdicts",
        dir.file_name().expect("a name").to_string_lossy()
    ));
    let out = command(dir, python313(), &["check", "src/shop/limits.py"])
        .env("TOOWEAK_VERDICTS", &verdicts)
        .output()
        .expect("tooweak runs");
    let written = fs::read_to_string(&verdicts).unwrap_or_default();
    forget(&verdicts);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(findings(&out), ["src/shop/limits.py:4: TWK001"]);
    assert_eq!(
        written,
        "src/shop/limits.py:3:9 TWK005 noticed\n\
         src/shop/limits.py:4:9 TWK001 missed\n\
         src/shop/limits.py:10:12 TWK005 unexecuted\n\
         src/shop/limits.py:10:18 TWK006 unexecuted\n",
        "a place no test executed is written too, in the order of the file"
    );
    assert!(
        summary(&out).contains(", 2 not run by any test, "),
        "{}",
        summary(&out)
    );
}

#[test]
fn code_run_by_hooks_around_tests_is_attributed_to_no_test() {
    let project = project();
    let dir = project.path();
    write(
        dir,
        "src/shop/audit.py",
        "def audit(name: str) -> str:\n    return name.upper()\n",
    );
    let conftest = fs::read_to_string(dir.join("tests/conftest.py")).expect("readable");
    write(
        dir,
        "tests/conftest.py",
        &format!(
            "{conftest}\n\ndef pytest_runtest_logstart(nodeid: str) -> None:\n    from shop.audit import audit\n\n    audit(nodeid)\n\n\ndef pytest_runtest_logfinish(nodeid: str) -> None:\n    from shop.audit import audit\n\n    audit(nodeid)\n\n\ndef pytest_sessionfinish() -> None:\n    from shop.audit import audit\n\n    audit(\"end\")\n"
        ),
    );
    let out = tooweak(dir, &["check", "src/shop/audit.py"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        summary(&out).starts_with("nothing was checked: 1 mutation, not run by any test ("),
        "{}",
        summary(&out)
    );
}

#[test]
fn a_helper_under_testpaths_is_never_changed() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &config.replace(
            "testpaths = [\"tests\"]",
            "testpaths = [\"tests\", \"checks\"]",
        ),
    );
    write(
        dir,
        "checks/helpers.py",
        "def double(value: int) -> int:\n    return value * 2\n",
    );
    write(
        dir,
        "checks/test_double.py",
        "from helpers import double\n\n\ndef test_double() -> None:\n    assert double(2) >= 1\n",
    );
    let out = tooweak(dir, &["check", "checks"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "nothing to check: every Python file here is a test file or excluded\n"
    );
    assert_eq!(
        text(&out.stderr),
        "",
        "no warning about an editable install"
    );
}

#[test]
fn a_suppression_comment_skips_one_rule_on_one_line() {
    let project = project();
    let dir = project.path();
    let source = fs::read_to_string(dir.join("src/shop/config.py")).expect("readable");
    write(
        dir,
        "src/shop/config.py",
        &source.replace("DEFAULT_CURRENCY\n", "DEFAULT_CURRENCY  # !TWK004\n"),
    );
    let out = tooweak(dir, &["check", "src/shop/config.py"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(mutations(&out), 2);
}

#[test]
fn a_verdicts_file_that_cannot_be_created_stops_before_any_test() {
    let project = project();
    let dir = project.path();
    let log = dir.join("runs.log");
    let out = command(dir, python313(), &["check"])
        .env("SHOP_RUN_LOG", &log)
        .env("TOOWEAK_VERDICTS", "missing/dir/verdicts")
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr)
            .starts_with("error: cannot write the verdicts file missing/dir/verdicts: "),
        "{}",
        text(&out.stderr)
    );
    assert!(!log.exists(), "a test ran");
}

#[test]
fn failing_tests_stop_before_any_mutation() {
    let project = project();
    let dir = project.path();
    write(
        dir,
        "tests/test_broken.py",
        "def test_broken() -> None:\n    assert False\n",
    );
    let out = command(dir, python313(), &["check"])
        .env("TOOWEAK_VERDICTS", "verdicts")
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(2));
    assert!(
        !dir.join("verdicts").exists(),
        "an empty verdicts file would read as a run that chose no mutation"
    );
    assert!(out.stdout.is_empty(), "{}", text(&out.stdout));
    let stderr = text(&out.stderr);
    assert!(
        stderr.ends_with(
            "error: nothing was checked: 1 test fails without any mutation: \
             tests/test_broken.py::test_broken\n"
        ),
        "{stderr}"
    );
}

#[test]
fn no_collected_test_is_an_error() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &format!(
            "{config}\n[tool.tooweak]\npytest = [\"python\", \"-m\", \"pytest\", \"-k\", \"no_such_test\"]\n"
        ),
    );
    let out = tooweak(dir, &["check"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("pytest collected no tests"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn an_unknown_setting_is_named() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &format!("{config}\n[tool.tooweak]\nexlude = []\n"),
    );
    write(dir, "verdicts", "src/a.py:1:1 TWK005 missed\n");
    let out = command(dir, python313(), &["check"])
        .env("TOOWEAK_VERDICTS", "verdicts")
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(2));
    assert!(
        !dir.join("verdicts").exists(),
        "a failed rerun left the verdicts of an earlier run"
    );
    assert!(
        text(&out.stderr).contains("`exlude`"),
        "{}",
        text(&out.stderr)
    );
}

// A mistyped entry would let the code it protects run changed.
#[test]
fn an_exclude_entry_that_does_not_exist_stops_before_any_test() {
    for entry in [
        "src/shop/cartt.py",
        "src/shop/*.py",
        "",
        "src/shop/cart.py/..",
    ] {
        let repo = repository();
        let dir = repo.path();
        let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
        write(
            dir,
            "pyproject.toml",
            &format!("{config}\n[tool.tooweak]\nexclude = [\"src/shop/cart.py\", \"{entry}\"]\n"),
        );
        for args in [&["check"][..], &["check", "--diff", "main"]] {
            let out = tooweak(dir, args);
            assert_eq!(
                out.status.code(),
                Some(2),
                "{entry} {args:?}: {}",
                text(&out.stdout)
            );
            assert!(
                text(&out.stderr).contains(&format!("`exclude`: `{entry}`: ")),
                "{}",
                text(&out.stderr)
            );
            assert!(
                !dir.join(".pytest_cache").exists() && out.stdout.is_empty(),
                "tests ran"
            );
        }
    }
}

#[test]
fn python_below_3_12_is_refused_with_the_reason() {
    let project = project();
    let out = command(project.path(), &venv("3.11"), &["check"])
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(2));
    let stderr = text(&out.stderr);
    assert!(
        stderr.starts_with(
            "error: nothing was checked: tooweak needs Python 3.12 or newer, found 3.11"
        ) && stderr.lines().count() == 1,
        "{stderr}"
    );
}

#[test]
fn a_busy_monitoring_tool_id_is_skipped_and_none_free_is_an_error() {
    let project = project();
    let dir = project.path();
    let conftest = fs::read_to_string(dir.join("tests/conftest.py")).expect("readable");
    write(
        dir,
        "tests/conftest.py",
        &format!(
            "{conftest}\nimport sys\n\nfor _tool in (4, 5):\n    sys.monitoring.use_tool_id(_tool, \"other\")\n"
        ),
    );
    let out = timed(dir, &["check", "src/shop/config.py"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(findings(&out), ["src/shop/config.py:5: TWK004"]);
    assert!(
        times(&out).ends_with("s; fast mode off: the tests pass only without it"),
        "the process forks come from holds an id the project takes: {}",
        times(&out)
    );

    write(
        dir,
        "tests/conftest.py",
        &format!(
            "{conftest}\nimport sys\n\nfor _tool in range(6):\n    sys.monitoring.use_tool_id(_tool, \"other\")\n"
        ),
    );
    let out = tooweak(dir, &["check"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr)
            .ends_with("error: nothing was checked: every sys.monitoring tool id is taken\n"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn the_project_sitecustomize_still_runs_and_the_mutation_still_applies() {
    let project = project();
    let dir = project.path();
    let mark = dir.join("..").join(format!(
        "{}.site",
        dir.file_name().expect("a name").to_string_lossy()
    ));
    write(
        dir,
        "site/sitecustomize.py",
        "import os\n\nopen(os.environ[\"SHOP_SITE_MARK\"], \"a\").close()\n",
    );
    let out = command(dir, python313(), &["check", "src/shop/config.py"])
        .env("PYTHONPATH", dir.join("site"))
        .env("SHOP_SITE_MARK", &mark)
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(findings(&out), ["src/shop/config.py:5: TWK004"]);
    assert!(mark.exists(), "the project's sitecustomize did not run");
    let _ = fs::remove_file(mark);
}

const HANG: &str = "\
import time


def wait_until(done) -> None:
    while not done():
        time.sleep(0.01)
";

const HANG_TEST: &str = "\
import os
import subprocess
import sys

from shop.wait import wait_until


def test_wait_until() -> None:
    child = subprocess.Popen([sys.executable, \"-c\", \"import time; time.sleep(600)\"])
    pids = os.environ[\"SHOP_PIDS\"]
    with open(os.path.join(pids, str(child.pid)), \"w\") as file:
        file.write(str(child.pid))
    try:
        wait_until(lambda: True)
    finally:
        child.kill()
";

fn hanging_project() -> (TempDir, PathBuf) {
    let project = project();
    write(project.path(), "src/shop/wait.py", HANG);
    write(project.path(), "tests/test_wait.py", HANG_TEST);
    let pids = project.path().join("..").join(format!(
        "{}.pids",
        project
            .path()
            .file_name()
            .expect("a name")
            .to_string_lossy()
    ));
    fs::create_dir_all(&pids).expect("a directory is created");
    (project, pids)
}

fn pids(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .expect("readable")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn a_hanging_mutation_is_killed_with_its_children_and_only_timeouts_exit_two() {
    let (project, pid_dir) = hanging_project();
    let before = snapshot(project.path());
    let verdicts = pid_dir.with_extension("verdicts");
    let out = command(project.path(), python313(), &["check", "src/shop/wait.py"])
        .env("SHOP_PIDS", &pid_dir)
        .env("TOOWEAK_VERDICTS", &verdicts)
        .output()
        .expect("tooweak runs");
    let written = fs::read_to_string(&verdicts).unwrap_or_default();
    forget(&verdicts);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert_eq!(
        written,
        "src/shop/wait.py:5:11 TWK003 unknown timeout\n\
         src/shop/wait.py:6:9 TWK007 unexecuted\n"
    );
    let stderr = text(&out.stderr);
    assert!(
        stderr
            .contains("no reliable answer for 1 mutation, timed out: src/shop/wait.py:5 TWK003\n"),
        "{stderr}"
    );
    assert!(
        stderr.ends_with("error: the only mutation got no reliable answer\n"),
        "{stderr}"
    );
    assert_eq!(text(&out.stdout), "", "a result of no answer");
    let found = pids(&pid_dir);
    assert_eq!(found.len(), 2, "baseline and mutant children: {found:?}");
    for pid in found {
        assert_dead(&pid);
    }
    let _ = fs::remove_dir_all(pid_dir);
    assert_eq!(snapshot(project.path()), before, "the project changed");
}

#[test]
fn an_interrupt_sent_twice_kills_the_tests_and_leaves_the_project_unchanged() {
    let (project, pid_dir) = hanging_project();
    let before = snapshot(project.path());
    let verdicts = pid_dir.with_extension("verdicts");
    let child = command(project.path(), python313(), &["check", "src/shop/wait.py"])
        .env("SHOP_PIDS", &pid_dir)
        .env("TOOWEAK_VERDICTS", &verdicts)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tooweak starts");
    let started = Instant::now();
    while pids(&pid_dir).len() < 2 {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the mutant run never started"
        );
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !verdicts.exists(),
        "a check still running has a verdicts file"
    );
    let twice = format!("kill -INT {0}; sleep 0.01; kill -INT {0}", child.id());
    let sent = Command::new("sh")
        .args(["-c", &twice])
        .status()
        .expect("sh runs");
    assert!(sent.success());
    let out = child.wait_with_output().expect("tooweak ends");
    assert!(
        started.elapsed() < Duration::from_secs(9),
        "the interrupt waited for the timeout"
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        !verdicts.with_extension("verdicts.partial").exists(),
        "an interrupted check left its partial file"
    );
    assert!(
        text(&out.stderr).ends_with("error: interrupted, the check is not finished\n"),
        "{}",
        text(&out.stderr)
    );
    assert!(
        !verdicts.exists(),
        "an interrupted check left its verdicts file"
    );
    for pid in pids(&pid_dir) {
        assert_dead(&pid);
    }
    let _ = fs::remove_dir_all(pid_dir);
    assert_eq!(snapshot(project.path()), before, "the project changed");
    assert_original_code_runs(project.path());
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
}

/// The fixture committed on `main`, with `.gitignore` for caches.
fn repository() -> TempDir {
    let project = project();
    let dir = project.path();
    write(dir, ".gitignore", "__pycache__/\n.pytest_cache/\n");
    git(dir, &["init", "--quiet", "-b", "main"]);
    git(dir, &["add", "."]);
    git(dir, &["commit", "--quiet", "-m", "start"]);
    project
}

fn edit(dir: &Path, name: &str, from: &str, to: &str) {
    let source = fs::read_to_string(dir.join(name)).expect("readable");
    assert!(source.contains(from), "{name} lacks {from:?}");
    write(dir, name, &source.replacen(from, to, 1));
}

#[test]
fn diff_with_only_a_code_line_changed_checks_that_line() {
    let repo = repository();
    let dir = repo.path();
    edit(
        dir,
        "src/shop/cart.py",
        "if discount(total) >= LIMIT:",
        "if LIMIT <= discount(total):",
    );
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(mutations(&out), 1);
}

#[test]
fn diff_with_only_a_test_changed_checks_the_code_it_executes() {
    let repo = repository();
    let dir = repo.path();
    edit(
        dir,
        "tests/test_cart.py",
        "assert discount(100) == 100",
        "assert discount(300) == 300",
    );
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(mutations(&out), 3);
}

#[test]
fn diff_with_both_changed_checks_each_place_once() {
    let repo = repository();
    let dir = repo.path();
    edit(dir, "src/shop/cart.py", "else total", "else (total)");
    edit(
        dir,
        "tests/test_cart.py",
        "assert discount(100) == 100",
        "assert discount(300) == 300",
    );
    git(dir, &["commit", "--quiet", "-am", "feature"]);
    let out = tooweak(dir, &["check", "--diff", "HEAD~1"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(mutations(&out), 3);
}

#[test]
fn diff_without_changes_runs_no_test() {
    let repo = repository();
    let dir = repo.path();
    let log = dir.join("run.log");
    let verdicts = log.with_extension("verdicts");
    let out = command(dir, python313(), &["check", "--diff", "main"])
        .env("SHOP_RUN_LOG", &log)
        .env("TOOWEAK_VERDICTS", &verdicts)
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "nothing to check: no Python file changed since main\n"
    );
    assert!(!log.exists(), "tests ran");
    assert_eq!(
        fs::read_to_string(&verdicts).ok().as_deref(),
        Some(""),
        "a check that chose nothing writes an empty file"
    );
}

#[test]
fn diff_counts_an_untracked_test_file_as_new_tests() {
    let repo = repository();
    let dir = repo.path();
    write(
        dir,
        "tests/test_new.py",
        "from shop.cart import shipping\n\n\ndef test_new() -> None:\n    assert shipping(5000) == 0\n",
    );
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(mutations(&out), 4);
}

#[test]
fn diff_counts_a_test_that_lost_an_assert_as_changed() {
    let repo = repository();
    let dir = repo.path();
    edit(
        dir,
        "tests/test_cart.py",
        "    assert discount(100) == 100\n",
        "",
    );
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(mutations(&out), 3);
}

#[test]
fn diff_with_a_new_test_leaves_the_others_of_the_file_alone() {
    let repo = repository();
    let dir = repo.path();
    let tests = fs::read_to_string(dir.join("tests/test_cart.py")).expect("readable");
    let added = "\n\ndef test_new_discount() -> None:\n    assert discount(1300) == 1100\n\n    assert discount(100) == 100\n";
    write(dir, "tests/test_cart.py", &format!("{tests}{added}"));
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(mutations(&out), 3, "appended");

    write(
        dir,
        "tests/test_cart.py",
        &format!("{tests}\n\nFREE = 5000\n{added}"),
    );
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(mutations(&out), 5, "with a constant");
}

// A removal may take a fixture or a constant with it, so blank lines count next to one.
#[test]
fn diff_with_a_constant_replaced_by_a_new_test_changes_the_others() {
    let repo = repository();
    let dir = repo.path();
    let tests = fs::read_to_string(dir.join("tests/test_cart.py")).expect("readable");
    write(
        dir,
        "tests/test_cart.py",
        &format!("{tests}\nFREE = 5000\n"),
    );
    git(dir, &["commit", "--quiet", "-am", "constant"]);
    let added = "\n\ndef test_new() -> None:\n    assert discount(100) == 100\n";
    write(dir, "tests/test_cart.py", &format!("{tests}{added}"));
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(mutations(&out), 5, "{}", text(&out.stderr));
}

#[test]
fn diff_outside_test_bodies_changes_every_test_of_the_file() {
    let repo = repository();
    let dir = repo.path();
    edit(
        dir,
        "tests/test_cart.py",
        "import os\n",
        "import math\nimport os\n",
    );
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(mutations(&out), 5);
}

/// A repository with `lib.py`, whose `fee` and `tax` hold two mutations each, and `files`.
fn library(files: &[(&str, &str)]) -> TempDir {
    let project = lazy_project(&[]);
    let dir = project.path();
    fs::remove_file(dir.join("src/lazy.py")).expect("removed");
    write(
        dir,
        "src/lib.py",
        "def fee(x):\n    return x + 1\n\n\ndef tax(x):\n    return x + 2\n",
    );
    for (name, text) in files {
        write(dir, name, text);
    }
    write(dir, ".gitignore", "__pycache__/\n");
    git(dir, &["init", "--quiet", "-b", "main"]);
    git(dir, &["add", "."]);
    git(dir, &["commit", "--quiet", "-m", "start"]);
    project
}

#[test]
fn diff_counts_a_changed_test_that_other_files_inherit() {
    let base = "from lib import fee, tax\n\n\nclass Suite:\n    def test_fee(self):\n        \
                assert fee(2) == 3\n\n    def test_tax(self):\n        assert tax(2) == 4\n";
    for name in ["src/suite.py", "tests/suite.py"] {
        let project = library(&[
            (name, base),
            (
                "tests/test_lib.py",
                "from suite import Suite\n\n\nclass TestLib(Suite):\n    pass\n",
            ),
        ]);
        let dir = project.path();
        let whole = tooweak(dir, &["check"]);
        assert_eq!(
            mutations(&whole),
            4,
            "{name} holds tests, so it is never changed: {}",
            text(&whole.stdout)
        );
        edit(dir, name, "assert fee(2) == 3", "assert fee(2)");
        let out = tooweak(dir, &["check", "--diff", "main"]);
        assert_eq!(mutations(&out), 2, "{name}");
        assert_eq!(findings(&out), ["src/lib.py:2: TWK006"], "{name}");
    }
}

// The wrapper takes the place of the test, but `retry.py` is code.
#[test]
fn a_decorator_that_hides_the_test_does_not_make_its_file_a_test_file() {
    let project = library(&[
        (
            "src/retry.py",
            "def retry(test):\n    def wrapper():\n        return test() or None\n\n    return wrapper\n",
        ),
        (
            "tests/test_lib.py",
            "from lib import fee\nfrom retry import retry\n\n\n@retry\ndef test_fee():\n    assert fee(2) == 3\n",
        ),
    ]);
    let out = tooweak(project.path(), &["check", "src/retry.py"]);
    assert_eq!(mutations(&out), 4, "{}", text(&out.stderr));
}

#[test]
fn diff_counts_the_tests_that_run_a_changed_helper() {
    let helper = "EXACT = True\n\n\ndef same(got, want):\n    assert got == want\n\n\n\
                  def near(got, want):\n    assert abs(got - want) < 1\n\n\n\
                  def unused():\n    return 1\n";
    let test = "from helpers import near, same\nfrom lib import fee, tax\n\n\n\
                def test_fee():\n    same(fee(2), 3)\n\n\ndef test_tax():\n    near(tax(2), 4)\n";
    let config =
        "[tool.pytest.ini_options]\npythonpath = [\"src\", \"checks\"]\ntestpaths = [\"checks\"]\n";
    for (tests, config) in [("tests", None), ("checks", Some(config))] {
        let name = format!("{tests}/helpers.py");
        let project = library(&[(&name, helper), (&format!("{tests}/test_lib.py"), test)]);
        let dir = project.path();
        if let Some(config) = config {
            write(dir, "pyproject.toml", config);
            git(dir, &["commit", "--quiet", "-am", "config"]);
        }
        for (from, to, count) in [
            ("    assert got == want\n", "    assert got\n", 2),
            ("    return 1\n", "    return 2\n", 0),
            ("EXACT = True\n", "EXACT = False\n", 4),
        ] {
            edit(dir, &name, from, to);
            let out = tooweak(dir, &["check", "--diff", "main"]);
            assert_eq!(mutations(&out), count, "{name}: {to}{}", text(&out.stderr));
            if to.contains("assert") {
                assert_eq!(findings(&out), ["src/lib.py:2: TWK006"], "{name}");
                let narrow = tooweak(dir, &["check", "--diff", "main", "src"]);
                assert_eq!(findings(&narrow), findings(&out), "{name} with a path");
            }
            edit(dir, &name, to, from);
        }
    }
}

#[test]
fn diff_counts_a_test_that_lost_a_decorator_right_below_another_test() {
    let project = library(&[(
        "tests/test_lib.py",
        "import pytest\nfrom lib import fee, tax\n\n\nclass TestLib:\n    def test_tax(self):\n        \
         assert tax(2) == 4\n    @pytest.mark.skip\n    def test_fee(self):\n        assert fee(2)\n",
    )]);
    let dir = project.path();
    edit(dir, "tests/test_lib.py", "    @pytest.mark.skip\n", "");
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(
        findings(&out),
        ["src/lib.py:2: TWK006"],
        "{}",
        text(&out.stdout)
    );
}

// Git treats a pattern as `GIT_*_PATHSPECS` says, and quotes a path that holds a quote.
#[test]
fn diff_finds_every_changed_file_whatever_git_makes_of_its_path() {
    let tests = "import sys\n\nsys.path.insert(0, 'src/a\"b')\nfrom odd import two\n\n\n\
                 def test_two():\n    assert two(2)\n";
    let project = library(&[
        ("src/a\"b/odd.py", "def two(x):\n    return x + 0\n"),
        ("tests/test_odd.py", tests),
    ]);
    let dir = project.path();
    edit(dir, "src/a\"b/odd.py", "x + 0", "x + 1");
    for variable in [
        "DIFF_OPTS",
        "LITERAL_PATHSPECS",
        "GLOB_PATHSPECS",
        "NOGLOB_PATHSPECS",
    ] {
        let value = if variable == "DIFF_OPTS" { "-U0" } else { "1" };
        let out = command(dir, python313(), &["check", "--diff", "main"])
            .envs([(format!("GIT_{variable}"), value)])
            .output()
            .expect("tooweak runs");
        assert_eq!(
            out.status.code(),
            Some(1),
            "{variable}: {}",
            text(&out.stderr)
        );
        assert_eq!(mutations(&out), 2, "{variable}");
        assert_eq!(findings(&out), ["src/a\"b/odd.py:2: TWK006"], "{variable}");
    }
}

// Git lists a link as a file of one line, the name it points to.
#[test]
fn diff_keeps_the_changes_of_a_file_that_a_new_link_points_to() {
    let tests =
        "from lib import fee, tax\n\n\ndef test_lib():\n    assert fee(2)\n    assert tax(2)\n";
    let project = library(&[("tests/test_lib.py", tests)]);
    let dir = project.path();
    edit(dir, "src/lib.py", "x + 1", "x + 3");
    std::os::unix::fs::symlink("lib.py", dir.join("src/zlink.py")).expect("linked");
    for state in ["untracked", "tracked"] {
        let out = tooweak(dir, &["check", "--diff", "main"]);
        assert_eq!(mutations(&out), 2, "{state}");
        assert_eq!(findings(&out), ["src/lib.py:2: TWK006"], "{state}");
        git(dir, &["add", "."]);
    }
}

/// How many mutations of `library(files)` a check chooses after `edits` (file, from, to), and what the
/// tests miss: `fee` is on line 2 of `src/lib.py`, `tax` on line 5.
fn diffed(files: &[(&str, &str)], edits: &[(&str, &str, &str)]) -> (usize, Vec<String>) {
    let project = library(files);
    let dir = project.path();
    for (name, from, to) in edits {
        edit(dir, name, from, to);
    }
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_ne!(out.status.code(), Some(2), "{}", text(&out.stderr));
    (mutations(&out), findings(&out))
}

fn only_fee() -> (usize, Vec<String>) {
    (2, vec!["src/lib.py:2: TWK006".into()])
}

// pytest sets a shared fixture up once, in the first test that needs it.
#[test]
fn diff_checks_the_code_behind_a_shared_fixture_wherever_the_new_test_stands() {
    let name = "tests/test_lib.py";
    let head = "import unittest\n\nimport pytest\nfrom lib import fee, tax\n\n\n";
    let scoped = |scope: &str| {
        format!("@pytest.fixture(scope=\"{scope}\")\ndef got():\n    return fee(2)\n")
    };
    let old = "\n\ndef test_type(got):\n    assert isinstance(got, int)\n";
    let new = "\n\ndef test_positive(got):\n    assert got > 0\n";
    let skips = "\n\ndef test_type(got):\n    pytest.skip(\"later\")\n";
    let asks = "\n\ndef test_positive(request):\n    assert request.getfixturevalue(\"got\") > 0\n";
    let module = "GOT = []\n\n\ndef setup_module():\n    GOT.append(fee(2))\n";
    let class = "class TestFee(unittest.TestCase):\n    @classmethod\n    def setUpClass(cls):\n        \
                 cls.got = fee(2)\n";
    let over = |scope: &str| {
        let scope = format!("@pytest.fixture(scope=\"{scope}\")\ndef got(got):\n    return got\n");
        format!("{scope}\n\ndef test_type(got):\n    assert isinstance(got, int)\n")
    };
    let asked = |scope: &str| {
        over(scope)
            .replace("def got(got)", "def got(request)")
            .replace("return got", "return request.getfixturevalue(\"got\")")
    };
    let conftest = format!(
        "import pytest\nfrom lib import fee\n\n\n{}",
        scoped("session")
    );
    for (shared, old, new) in [
        (&*scoped("module"), old, new),
        (&scoped("session"), old, new),
        (&scoped("module"), skips, new),
        (&scoped("module"), old, asks),
        ("", &over("module"), new),
        ("", &over("function"), new),
        ("", &asked("module"), new),
        ("", &asked("function"), new),
        (
            module,
            "\n\ndef test_type():\n    assert isinstance(GOT[0], int)\n",
            "\n\ndef test_positive():\n    assert GOT[0] > 0\n",
        ),
        (
            class,
            "\n    def test_a_type(self):\n        assert isinstance(self.got, int)\n",
            "\n    def test_positive(self):\n        assert self.got > 0\n",
        ),
    ] {
        let tests = format!("{head}{shared}{old}");
        let files = [("tests/conftest.py", &*conftest), (name, &tests)];
        for both in [format!("{old}{new}"), format!("{new}{old}")] {
            assert_eq!(
                diffed(&files, &[(name, old, &both)]),
                only_fee(),
                "{shared}{both}"
            );
        }
        let other = format!("{old}\n\ndef test_tax():\n    assert tax(2) == 4\n");
        let (count, _) = diffed(&files, &[(name, old, &other)]);
        let autouse = if shared == module { 2 } else { 0 };
        assert_eq!(count, 2 + autouse, "{shared}{other}");
    }
}

#[test]
fn a_finding_behind_a_shared_fixture_names_no_test_if_several_use_it() {
    let head = "import pytest\nfrom lib import fee\n\n\n\
                @pytest.fixture(scope=\"module\")\ndef got():\n    return fee(2)\n";
    let old = "\n\n@pytest.mark.parametrize(\"n\", [1, 2])\ndef test_type(got, n):\n    \
               assert isinstance(got, int)\n";
    let skips = old.replace("    assert", "    pytest.skip(\"later\")\n    assert");
    let new = "\n\ndef test_positive(got):\n    assert got > 0\n";
    for (old, new, named) in [
        (old, new, None),
        ("", new, Some("test_positive")),
        ("", old, Some("test_type")),
        (&*skips, new, Some("test_positive")),
    ] {
        let name = "tests/test_lib.py";
        let project = library(&[(name, &format!("{head}{old}"))]);
        let dir = project.path();
        write(dir, name, &format!("{head}{old}{new}"));
        for args in [&["check"][..], &["check", "--diff", "main"]] {
            let out = tooweak(dir, args);
            let printed = text(&out.stdout);
            let line = printed.lines().find(|line| line.starts_with("  run by "));
            let wanted = named.map(|test| format!("  run by {name}::{test}"));
            assert_eq!(line, wanted.as_deref(), "{args:?} {old}{new}{printed}");
        }
    }
}

#[test]
fn diff_counts_every_test_that_uses_a_shared_fixture_of_a_changed_helper() {
    let helpers = "from lib import fee\n\n\ndef made():\n    return fee(2)\n";
    let tests = "import pytest\nfrom helpers import made\nfrom lib import tax\n\n\n\
                 @pytest.fixture(scope=\"module\")\ndef got():\n    return made()\n\n\n\
                 def test_fee(got):\n    assert got == 3\n\n\ndef test_tax(got):\n    assert tax(got) == 5\n";
    let files = [("tests/helpers.py", helpers), ("tests/test_lib.py", tests)];
    let edits = [("tests/helpers.py", "return fee(2)", "return fee(x=2)")];
    assert_eq!(diffed(&files, &edits).0, 4);
}

#[test]
fn diff_counts_a_helper_that_shares_its_file_with_an_inherited_test() {
    let helpers = "from lib import tax\n\n\ndef same(got):\n    assert got == 3\n\n\n\
                   class Suite:\n    def test_tax(self):\n        assert tax(2) == 4\n";
    let tests = "from helpers import Suite, same\nfrom lib import fee\n\n\n\
                 class TestLib(Suite):\n    pass\n\n\ndef test_fee():\n    same(fee(2))\n";
    let files = [("tests/helpers.py", helpers), ("tests/test_lib.py", tests)];
    let weaker = ("tests/helpers.py", "assert got == 3", "assert got");
    assert_eq!(diffed(&files, &[weaker]).1, only_fee().1);
}

#[test]
fn diff_does_not_take_the_import_of_a_helper_for_a_call() {
    let helpers = "def same(got):\n    assert got == 3\n\n\ndef unused():\n    return 1\n";
    let tests = "from lib import fee\n\n\ndef test_fee():\n    from helpers import same\n\n    same(fee(2))\n";
    let files = [("tests/helpers.py", helpers), ("tests/test_lib.py", tests)];
    let other = ("tests/helpers.py", "return 1", "return 2");
    assert_eq!(diffed(&files, &[other]).0, 0);
}

#[test]
fn diff_takes_the_innermost_changed_function_of_a_helper() {
    let helpers = "def factory():\n    def same(x):\n        assert x == 3\n\n    def near(x):\n        \
                   assert x\n\n    return same, near\n\n\nsame, near = factory()\n";
    let tests = "from helpers import near, same\nfrom lib import fee, tax\n\n\n\
                 def test_fee():\n    same(fee(2))\n\n\ndef test_tax():\n    near(tax(4))\n";
    let files = [("tests/helpers.py", helpers), ("tests/test_lib.py", tests)];
    let weaker = ("tests/helpers.py", "assert x == 3", "assert x");
    assert_eq!(diffed(&files, &[weaker]), only_fee());
}

#[test]
fn diff_finds_an_inherited_test_behind_a_wrapper_or_another_name() {
    let hide = "def hide(test):\n    def wrapper(self):\n        return test(self)\n\n    return wrapper\n\n\n";
    for (method, alias) in [
        ("@hide\n    def test_fee", ""),
        ("def check_fee", "\n    test_fee = check_fee\n"),
    ] {
        let suite = format!(
            "from lib import fee\n\n\n{hide}class Suite:\n    {method}(self):\n        assert fee(2) == 3\n{alias}"
        );
        let tests = "from suite import Suite\n\n\nclass TestLib(Suite):\n    pass\n";
        let files = [
            ("src/suite.py", suite.as_str()),
            ("tests/test_lib.py", tests),
        ];
        let weaker = ("src/suite.py", "assert fee(2) == 3", "assert fee(2)");
        assert_eq!(diffed(&files, &[weaker]), only_fee(), "{method}");
    }
}

// `test_wrapper` is the name of the test and of the function inside `retry`.
#[test]
fn a_wrapper_named_like_its_test_does_not_make_its_file_a_test_file() {
    let retry =
        "def retry(test):\n    def test_wrapper():\n        test()\n\n    return test_wrapper\n";
    let tests = "from lib import fee\nfrom retry import retry\n\n\n@retry\ndef test_wrapper():\n    assert fee(2) == 3\n";
    let project = library(&[("src/retry.py", retry), ("tests/test_lib.py", tests)]);
    let out = tooweak(project.path(), &["check", "src/retry.py"]);
    assert_eq!(
        findings(&out),
        ["src/retry.py:3: TWK007"],
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn diff_tells_a_removed_decorator_from_a_removed_assert() {
    let name = "tests/test_lib.py";
    let last = "        assert tax(1) == 3\n";
    let decorator = "    @pytest.mark.skipif(\n        False, reason=\"never\"\n    )\n";
    let tests = format!(
        "import pytest\nfrom lib import fee, tax\n\n\nclass TestLib:\n    def test_tax(self):\n        \
         assert tax(2) == 4\n{last}{decorator}    def test_fee(self):\n        assert fee(2)\n"
    );
    let both = format!("{last}{decorator}");
    let fee = only_fee().1;
    for (from, to, count, missed) in [
        (last, "", 2, vec![]),
        (decorator, "", 4, fee.clone()),
        (decorator, "\n    # soon\n", 4, fee.clone()),
        (&both, "        assert tax(3) == 5\n", 4, fee),
    ] {
        assert_eq!(
            diffed(&[(name, &tests)], &[(name, from, to)]),
            (count, missed),
            "{from} -> {to}"
        );
    }
}

// Git places what was removed below a function at its last line, like a removed last `assert`.
#[test]
fn diff_tells_what_was_below_the_last_test_from_its_own_lines() {
    let conftest = "import pytest\n\n\n@pytest.fixture\ndef two():\n    return 2\n";
    let fixture = "\n\n@pytest.fixture\ndef two():\n    return 7\n";
    let own = "    assert tax(1) == 3\n";
    let text = "    assert tax(1) != \"\"\"\nno\n\"\"\"\n";
    let below_own = format!("{own}{fixture}");
    // Git keeps the middle line, so what was removed starts inside the brackets.
    let bracket = format!("    assert (\n        tax(1) == 3\n    )\n{fixture}");
    // Alone, a line of the text is code outside every function.
    let lines = "    text = \"\"\"one\n\ntwo\n\nthree\"\"\"\n";
    for (last, to, count) in [
        (fixture, "", 4),
        ("\n\nLIMIT = 7\n", "", 4),
        (&below_own, "", 4),
        (&below_own, "    assert tax(1)\n", 4),
        (fixture, own, 4),
        (
            &bracket,
            "    assert all([\n        tax(1) == 3\n    ])\n",
            4,
        ),
        (own, "", 2),
        (own, "    assert tax(1)\n", 2),
        (
            lines,
            "    text = \"one\"\n\n    assert text\n\n    assert len(text) == 3\n",
            2,
        ),
        (text, "", 2),
        ("    # soon\n", "", 2),
    ] {
        let tests = format!(
            "import pytest\nfrom lib import fee, tax\n\n\ndef test_fee(two):\n    assert fee(two) in (3, 8)\n\n\n\
             def test_tax():\n    assert tax(2) == 4\n{last}"
        );
        let name = "tests/test_lib.py";
        let files = [("tests/conftest.py", conftest), (name, &tests)];
        assert_eq!(
            diffed(&files, &[(name, last, to)]).0,
            count,
            "{last} -> {to}"
        );
    }
}

#[test]
fn diff_counts_every_test_when_a_class_or_the_top_of_a_file_loses_something_else() {
    let name = "tests/test_lib.py";
    let fixture = "\n    @pytest.fixture\n    def two(self):\n        return 2\n";
    let class = format!(
        "import pytest\nfrom lib import fee, tax\n\n\nclass TestLib:\n    def test_fee(self):\n        \
         assert fee(2) == 3\n\n    def test_tax(self):\n        assert tax(2) == 4\n{fixture}"
    );
    assert_eq!(
        diffed(&[(name, &class)], &[(name, fixture, "")]).0,
        4,
        "class"
    );

    // Right below the test, and one that another file defines.
    let suite = "from lib import fee\n\n\nclass Suite:\n    def test_fee(self, two):\n        assert fee(two)\n";
    let conftest = "import pytest\n\n\n@pytest.fixture\ndef two():\n    return 2\n";
    let attribute = "    limit = 3\n";
    for removed in [fixture, attribute] {
        let class = format!(
            "import pytest\nfrom lib import tax\nfrom suite import Suite\n\n\nclass TestLib(Suite):\n    \
             def test_tax(self):\n        assert tax(2) == 4\n{removed}"
        );
        let files = [
            ("tests/conftest.py", conftest),
            ("tests/suite.py", suite),
            (name, class.as_str()),
        ];
        assert_eq!(diffed(&files, &[(name, removed, "")]).0, 4, "{removed}");
    }

    // In one hunk with the first line of the next test.
    let limit = "LIMIT = 3\n\n\ndef test_tax() -> None:\n";
    let above = format!(
        "from lib import fee, tax\n\n\ndef test_fee():\n    assert fee(2) == 3\n\n\n{limit}    assert tax(2) == 4\n"
    );
    let edits = [(name, limit, "def test_tax():\n")];
    assert_eq!(diffed(&[(name, &above)], &edits).0, 4, "above");

    let top = "import os\ndef test_fee():\n    from lib import fee\n    assert fee(2) == 3\n\n\n\
               def test_tax():\n    from lib import tax\n    assert tax(2) == 4\n";
    assert_eq!(
        diffed(&[(name, top)], &[(name, "import os\n", "")]).0,
        4,
        "top"
    );
}

#[test]
fn diff_with_a_whole_test_rewritten_leaves_the_one_right_above_alone() {
    let old = "    def test_tax(self):\n        assert tax(2) == 4\n";
    let new = "    def test_taxes(self):\n        assert tax(3) == 5\n";
    let tests = format!(
        "from lib import fee, tax\n\n\nclass TestLib:\n    def test_nothing(self):\n        pass\n    \
         def test_fee(self):\n        assert fee(2) == 3\n{old}"
    );
    let name = "tests/test_lib.py";
    assert_eq!(diffed(&[(name, &tests)], &[(name, old, new)]).0, 2);
}

#[test]
fn diff_counts_every_caller_when_a_helper_loses_what_was_below_its_last_function() {
    let limit = "\n\nLIMIT = 3\n";
    let own = "    assert got\n";
    let helpers = format!(
        "def same(got, want):\n    assert got == want\n\n\ndef near(got, want):\n    \
         assert abs(got - want) < 1\n{own}{limit}"
    );
    let tests = "from helpers import near, same\nfrom lib import fee, tax\n\n\n\
                 def test_fee():\n    same(fee(2), 3)\n\n\ndef test_tax():\n    near(tax(2), 4)\n";
    let name = "tests/helpers.py";
    let files = [(name, helpers.as_str()), ("tests/test_lib.py", tests)];
    assert_eq!(diffed(&files, &[(name, limit, "")]).0, 4);
    assert_eq!(diffed(&files, &[(name, own, "")]).0, 2);
}

#[test]
fn diff_says_that_python_files_were_only_deleted() {
    for source in ["x = 1\n", ""] {
        let project = library(&[("src/old.py", source)]);
        let dir = project.path();
        fs::remove_file(dir.join("src/old.py")).expect("removed");
        let out = tooweak(dir, &["check", "--diff", "main"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert_eq!(
            text(&out.stdout),
            "nothing to check: Python files were only deleted since main\n"
        );
    }
}

#[test]
fn diff_does_not_depend_on_the_attributes_and_settings_of_git() {
    let repo = repository();
    let dir = repo.path();
    edit(dir, "src/shop/cart.py", "else total", "else (total)");
    let plain = tooweak(dir, &["check", "--diff", "main"]);
    assert_ne!(mutations(&plain), 0);
    write(dir, ".gitattributes", "*.py -diff\n");
    let binary = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(
        mutations(&binary),
        mutations(&plain),
        "{}",
        text(&binary.stdout)
    );
    fs::remove_file(dir.join(".gitattributes")).expect("removed");
    let tax = "def two(a, b):\n    x = a + b\n    y = a + b\n    z = a + b\n    return x, y, z\n";
    write(dir, "src/shop/two.py", tax);
    write(
        dir,
        "tests/test_two.py",
        "from shop.two import two\n\n\ndef test_two() -> None:\n    assert two(1, 2)\n",
    );
    git(dir, &["add", "."]);
    git(dir, &["commit", "--quiet", "-m", "two"]);
    edit(dir, "src/shop/two.py", "x = a + b", "x = b + a");
    edit(dir, "src/shop/two.py", "z = a + b", "z = b + a");
    git(dir, &["config", "diff.interHunkContext", "5"]);
    let out = tooweak(dir, &["check", "--diff", "HEAD", "src/shop/two.py"]);
    assert_eq!(
        findings(&out),
        ["src/shop/two.py:2: TWK006", "src/shop/two.py:4: TWK006"]
    );
}

#[test]
fn diff_names_the_missing_history_of_a_shallow_clone_only() {
    let repo = repository();
    let dir = repo.path();
    write(dir, "README.md", "second\n");
    git(dir, &["add", "."]);
    git(dir, &["commit", "--quiet", "-m", "second"]);
    let hint = "git fetch --unshallow";
    let out = tooweak(dir, &["check", "--diff", "missing"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        "error: `git merge-base missing HEAD` failed: fatal: Not a valid object name missing\n"
    );

    let clones = tempfile::tempdir().expect("a temp dir");
    let url = format!("file://{}", dir.display());
    git(
        clones.path(),
        &["clone", "--quiet", "--depth", "1", &url, "shallow"],
    );
    let out = tooweak(
        &clones.path().join("shallow"),
        &["check", "--diff", "HEAD~1"],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains(hint), "{}", text(&out.stderr));
}

#[test]
fn diff_outside_a_repository_is_an_error() {
    let project = project();
    let out = tooweak(project.path(), &["check", "--diff", "main"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("git"), "{}", text(&out.stderr));
}

#[test]
fn a_collection_error_in_the_baseline_is_an_error() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &format!(
            "{config}\n[tool.tooweak]\npytest = [\"python\", \"-m\", \"pytest\", \"--continue-on-collection-errors\"]\n"
        ),
    );
    write(
        dir,
        "tests/test_broken_import.py",
        "import no_such_module\n",
    );
    let out = tooweak(dir, &["check"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("collect"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_session_that_crashes_after_its_tests_is_no_answer() {
    let project = project();
    let dir = project.path();
    let conftest = fs::read_to_string(dir.join("tests/conftest.py")).expect("readable");
    write(
        dir,
        "tests/conftest.py",
        &format!(
            "{conftest}\n\ndef pytest_sessionfinish() -> None:\n    if os.environ.get(\"TOOWEAK_TARGET\"):\n        raise RuntimeError(\"crash\")\n"
        ),
    );
    let out = tooweak(dir, &["check", "src/shop/config.py"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(findings(&out).is_empty(), "{}", text(&out.stdout));
}

#[test]
fn a_confirmation_that_crashes_after_its_tests_is_no_answer() {
    let project = project();
    let dir = project.path();
    write(
        dir,
        "src/shop/double.py",
        "def double(x):\n    return x * 2\n",
    );
    write(
        dir,
        "tests/conftest.py",
        "import os\n\n\ndef pytest_sessionfinish(session):\n    if 'TOOWEAK_TARGET' in os.environ and len(session.items) == 2:\n        raise RuntimeError('boom')\n",
    );
    for name in ["test_cart.py", "test_config.py", "test_tax.py"] {
        fs::remove_file(dir.join("tests").join(name)).expect("removed");
    }
    write(
        dir,
        "tests/test_double.py",
        "import pytest\nfrom shop.double import double\n\n\ndef test_double():\n    double(2)\n\n\n@pytest.mark.skip\ndef test_skipped():\n    pass\n",
    );
    let out = tooweak(dir, &["check", "--jobs", "2", "src/shop/double.py"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("pytest did not finish its session (the first ended with: "),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_single_line_function_counts_as_executed() {
    let project = project();
    let dir = project.path();
    write(dir, "src/shop/one.py", "def one() -> int: return 1\n");
    write(
        dir,
        "tests/test_one.py",
        "from shop.one import one\n\n\ndef test_one() -> None:\n    one()\n",
    );
    let out = tooweak(dir, &["check", "src/shop/one.py"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    assert_eq!(findings(&out), ["src/shop/one.py:1: TWK005"]);
}

#[test]
fn a_mutation_that_breaks_the_tests_for_good_is_not_a_green_check() {
    for (fast, jobs) in [("true", "1"), ("false", "1"), ("false", "2")] {
        let project = project();
        let dir = project.path();
        for name in ["test_cart.py", "test_config.py", "test_tax.py"] {
            fs::remove_file(dir.join("tests").join(name)).expect("removed");
        }
        write(dir, "dev.db", "data");
        write(
            dir,
            "src/shop/store.py",
            "import os\n\n\ndef reset(sure):\n    if sure:\n        os.remove(\"dev.db\")\n\n\n\
             def total(a, b):\n    return a + b\n",
        );
        write(
            dir,
            "tests/conftest.py",
            "import pytest\n\n\n@pytest.fixture(autouse=True)\ndef db():\n    open(\"dev.db\").close()\n",
        );
        write(
            dir,
            "tests/test_store.py",
            "from shop.store import reset, total\n\n\ndef test_reset():\n    reset(False)\n\n\n\
             def test_total():\n    total(1, 2)\n",
        );
        let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
        write(
            dir,
            "pyproject.toml",
            &format!("{config}\n[tool.tooweak]\nfast-mode = {fast}\n"),
        );
        let out = tooweak(dir, &["check", "--jobs", jobs, "src/shop/store.py"]);
        assert!(!dir.join("dev.db").exists(), "the mutation did not run");
        assert_eq!(
            out.status.code(),
            Some(2),
            "fast-mode = {fast}, --jobs {jobs}: {}",
            text(&out.stdout)
        );
        assert!(
            last_line(&out).starts_with("error: the check does not count: "),
            "{}",
            text(&out.stderr)
        );
    }
}

// Removing the guard deletes `ready`, which only a test that never runs with the mutation needs.
fn lost_file(tests: &str, fast: bool) -> TempDir {
    let project = lazy_project(&[("test_lazy.py", tests)]);
    let dir = project.path();
    write(
        dir,
        "src/lazy.py",
        "import os\n\n\ndef clean(dry):\n    if dry:\n        return 1\n    os.remove(\"ready\")\n    return 0\n",
    );
    write(dir, "ready", "");
    set_forks(dir, fast);
    project
}

#[test]
fn a_mutation_that_breaks_a_test_it_never_meets_is_not_a_green_check() {
    for (fast, jobs) in [(true, "1"), (false, "1"), (false, "2")] {
        let project = lost_file(
            "import os\n\nfrom lazy import clean\n\n\ndef test_clean():\n    assert clean(True) == 1\n\n\n\
             def test_ready():\n    assert os.path.exists(\"ready\")\n",
            fast,
        );
        let dir = project.path();
        let out = tooweak(dir, &["check", "--jobs", jobs, "src"]);
        assert!(!dir.join("ready").exists(), "the mutation did not run");
        assert_eq!(
            out.status.code(),
            Some(2),
            "fast-mode = {fast}, --jobs {jobs}: {}",
            text(&out.stdout)
        );
        assert!(
            last_line(&out).contains("passed before it but fails after it")
                && last_line(&out).contains("test_ready"),
            "{}",
            text(&out.stderr)
        );
    }
}

#[test]
fn a_test_that_is_gone_after_the_check_is_not_a_green_check() {
    for fast in [true, false] {
        let project = lost_file(
            "import glob\n\nimport pytest\nfrom lazy import clean\n\n\n\
             @pytest.mark.parametrize(\"name\", glob.glob(\"ready\"))\ndef test_clean(name):\n    \
             assert clean(True) == 1\n\n\n\
             @pytest.mark.skipif(bool(glob.glob(\"ready\")), reason=\"needs a clean directory\")\n\
             def test_other():\n    pass\n",
            fast,
        );
        let out = tooweak(project.path(), &["check", "src"]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "fast-mode = {fast}: {}",
            text(&out.stdout)
        );
        assert!(
            text(&out.stderr).contains("test_clean[ready]"),
            "{}",
            text(&out.stderr)
        );
    }
}

// An id that holds a random number is new in every run: no test is lost.
#[test]
fn a_test_whose_id_changes_between_runs_is_not_gone() {
    let project = lazy_project(&[(
        "test_lazy.py",
        "import random\n\nimport pytest\nfrom lazy import pick\n\n\ndef test_pick():\n    \
         assert pick(0, 2) == 2\n    assert pick(1, 2) == 1\n\n\n\
         @pytest.mark.parametrize(\"seed\", [random.random()])\ndef test_seed(seed):\n    assert seed < 1\n",
    )]);
    let out = tooweak(project.path(), &["check", "src"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

// The process that forks after the changed lines collects the tests again, under new ids.
#[test]
fn diff_forks_for_the_rest_when_the_id_of_a_test_is_random() {
    let dir = shop(
        "def one(a):\n    return a or 1\n\n\ndef two(a):\n    return a or 2\n",
        "import random\n\nimport pytest\nfrom shop import one, two\n\n\n\
         @pytest.mark.parametrize(\"seed\", [random.random()])\ndef test_both(seed):\n    \
         assert one(None) == 1\n    assert two(None) == 2\n",
        true,
    );
    git(dir.path(), &["init", "--quiet"]);
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "--quiet", "-m", "base"]);
    edit(dir.path(), "shop.py", "return a or 1", "return a  or 1");
    edit(dir.path(), "tests/test_shop.py", "== 2", "== 2  # two");
    let out = timed(dir.path(), &["check", "--diff", "HEAD"]);
    assert_eq!(
        findings(&out),
        ["shop.py:2: TWK004", "shop.py:6: TWK004"],
        "{}",
        summary(&out)
    );
    assert_eq!(in_forks(&out), 2, "{}", summary(&out));
}

#[test]
fn a_failing_test_that_the_mutation_adds_notices_it() {
    let cases = "import pytest\nfrom lazy import size\n\n\n\
                 @pytest.mark.parametrize(\"index\", range(size())[::-1])\ndef test_index(index):\n    \
                 assert index < 1\n    assert size() > 0\n";
    let other = "\n\ndef test_other():\n    pass\n";
    for tests in [cases.to_owned(), format!("{cases}{other}")] {
        for fast in [true, false] {
            let project = lazy_project(&[("test_lazy.py", &tests)]);
            let dir = project.path();
            write(
                dir,
                "src/lazy.py",
                "def size():\n    return 2 - 1  # !TWK005\n",
            );
            set_forks(dir, fast);
            let out = tooweak(dir, &["check", "src"]);
            assert_eq!(
                out.status.code(),
                Some(0),
                "fast-mode = {fast}: {}{}",
                text(&out.stdout),
                text(&out.stderr)
            );
            assert!(
                summary(&out).starts_with("ok: 1 mutation, noticed by the tests ("),
                "{}",
                summary(&out)
            );
        }
    }
}

#[test]
fn a_failure_under_one_mutation_does_not_choose_the_tests_of_the_next() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &format!(
            "{config}\n[tool.tooweak]\nfast-mode = false\npytest = [\"python\", \"-m\", \"pytest\", \"--lf\"]\n"
        ),
    );
    let out = tooweak(dir, &["check"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(findings(&out), ["src/shop/config.py:5: TWK004"]);
    assert!(summary(&out).starts_with("11 mutations: 1 not noticed by the tests, 10 noticed ("));
}

#[test]
fn a_module_that_holds_doctests_is_still_checked() {
    let project = project();
    let dir = project.path();
    write(
        dir,
        "src/shop/price.py",
        "def price(total):\n    \"\"\"\n    >>> price(1)\n    2\n    \"\"\"\n    return total + 1\n",
    );
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &format!(
            "{config}\n[tool.tooweak]\npytest = [\"python\", \"-m\", \"pytest\", \"--doctest-modules\", \"src\", \"tests\"]\n"
        ),
    );
    let out = tooweak(dir, &["check", "src/shop/price.py"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        summary(&out).starts_with("ok: 2 mutations, all noticed by the tests ("),
        "{}",
        summary(&out)
    );
}

#[test]
fn a_report_file_of_the_command_is_left_alone() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(dir, "junit.xml", "kept");
    for fast in ["true", "false"] {
        write(
            dir,
            "pyproject.toml",
            &format!(
                "{config}\n[tool.tooweak]\nfast-mode = {fast}\npytest = [\"python\", \"-m\", \"pytest\", \"--junitxml=junit.xml\"]\n"
            ),
        );
        let out = tooweak(dir, &["check", "src/shop/config.py"]);
        assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
        assert_eq!(
            fs::read_to_string(dir.join("junit.xml")).expect("readable"),
            "kept",
            "fast-mode = {fast}"
        );
    }
}

#[test]
fn testpaths_globs_exclude_their_helpers() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &config.replace(
            "testpaths = [\"tests\"]",
            "testpaths = [\"tests\", \"pkg/*/checks\"]",
        ),
    );
    write(
        dir,
        "pkg/foo/checks/helpers.py",
        "def double(value: int) -> int:\n    return value * 2\n",
    );
    write(
        dir,
        "pkg/foo/checks/test_double.py",
        "from helpers import double\n\n\ndef test_double() -> None:\n    assert double(2) >= 1\n",
    );
    let out = tooweak(dir, &["check", "pkg"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stdout));
    assert!(
        summary(&out).starts_with("nothing to check: every Python file here is a test file"),
        "{}",
        summary(&out)
    );
}

#[test]
fn the_project_sitecustomize_stays_importable() {
    let project = project();
    let dir = project.path();
    write(dir, "site/sitecustomize.py", "SETTING = 1\n");
    let conftest = fs::read_to_string(dir.join("tests/conftest.py")).expect("readable");
    write(
        dir,
        "tests/conftest.py",
        &format!("from sitecustomize import SETTING\n{conftest}"),
    );
    let out = command(dir, python313(), &["check", "src/shop/config.py"])
        .env("PYTHONPATH", dir.join("site"))
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
}

fn modules(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().expect("a temp dir");
    write(
        dir.path(),
        "pyproject.toml",
        "[tool.pytest.ini_options]\npythonpath = [\".\"]\ntestpaths = [\"tests\"]\n",
    );
    for (name, text) in files {
        write(dir.path(), name, text);
    }
    dir
}

// With `+` for its `-`, the test hangs; with `-` for its `+`, it fails.
const SPARE: &str = "\
def left(total, used, spare):
    return total - used + spare  # !TWK005
";

const SPARE_TEST: &str = "\
from spare import left


def test_left():
    assert left(0, 0, 1) == 1
    total = 2
    while total > 0:
        total = left(total, 1, 0)
";

#[test]
fn a_terminal_hears_no_size_when_there_is_nothing_to_check() {
    let dir = modules(&[("spare.py", SPARE), ("tests/test_spare.py", SPARE_TEST)]);
    let out = on_a_terminal(dir.path(), &["check", "tests"])
        .output()
        .expect("python runs");
    assert_eq!(
        text(&out.stdout),
        "nothing to check: every Python file here is a test file or excluded\r\n"
    );
}

#[test]
fn only_a_terminal_hears_the_size_of_the_check_and_that_before_the_first_answer() {
    let dir = modules(&[("spare.py", SPARE), ("tests/test_spare.py", SPARE_TEST)]);
    set_forks(dir.path(), false);
    let out = tooweak(dir.path(), &["check"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stderr),
        "no reliable answer for 1 mutation, timed out: spare.py:2 TWK006\n"
    );
    let out = on_a_terminal(dir.path(), &["check"])
        .output()
        .expect("python runs");
    let screen = text(&out.stdout);
    let (first, rest) = screen.split_once("\r\n").expect("several lines");
    let time = first
        .strip_prefix("checking 2 mutations; one run of the tests took ")
        .and_then(|time| time.strip_suffix('s'));
    assert!(
        time.is_some_and(|time| time.parse::<f64>().is_ok()),
        "{screen}"
    );
    assert!(
        rest.starts_with(
            "tried 1 of 2 mutations\r\nno reliable answer for 1 mutation, timed out: spare.py:2 TWK006\r\n"
        ) || rest.starts_with(
            "tried 1 of 2 mutations\r\ntried 2 of 2 mutations\r\nno reliable answer for 1 mutation, "
        ),
        "the first answer took over ten seconds: {screen}"
    );
}

/// Runs its arguments but the first on a terminal and creates that file at the first `tried `.
const TERMINAL: &str = "
import os, pathlib, pty, sys
seen = b''
def read(terminal):
    global seen
    data = os.read(terminal, 1024)
    seen += data
    if b'tried ' in seen:
        pathlib.Path(sys.argv[1]).touch()
    return data
sys.exit(os.waitstatus_to_exitcode(pty.spawn(sys.argv[2:], read)))
";

fn on_a_terminal(dir: &Path, args: &[&str]) -> Command {
    let named = dir.join("named");
    let mut command = Command::new(python313().join("python"));
    command
        .args(["-c", TERMINAL])
        .arg(&named)
        .arg(env!("CARGO_BIN_EXE_tooweak"))
        .args(args)
        .current_dir(dir)
        .env("PATH", path_with(python313()))
        .env("NAMED", &named)
        .env_remove("PYTHONPATH")
        .env_remove("PYTEST_ADDOPTS")
        .stdin(Stdio::null());
    command
}

// The mutated fork takes over ten seconds. The new process that repeats its answer confirms it only once
// the progress is on the screen.
#[test]
fn an_answer_of_a_fork_counts_as_progress_before_it_is_confirmed() {
    let test = "import os\nimport time\n\nfrom shop import one\n\nSTARTED = os.getpid()\n\n\n\
                def test_one():\n    time.sleep(1)\n    if one() is None:\n        \
                if os.getpid() != STARTED:\n            time.sleep(10)\n            assert False\n        \
                end = time.monotonic() + 5\n        \
                while not os.path.exists(os.environ['NAMED']) and time.monotonic() < end:\n            \
                time.sleep(0.01)\n        assert not os.path.exists(os.environ['NAMED'])\n";
    let dir = shop("def one():\n    return 1\n", test, true);
    let out = on_a_terminal(dir.path(), &["check", "shop.py"])
        .output()
        .expect("python runs");
    let screen = text(&out.stdout);
    assert!(screen.contains("\r\ntried 1 of 1 mutation\r\n"), "{screen}");
    assert!(!screen.contains("checking again"), "{screen}");
    assert!(
        screen.contains("\nok: 1 mutation, noticed by the tests ("),
        "{screen}"
    );
}

// Its function runs only in a child process of the test.
const CHILD: &str = "def double(n):\n    return n * 2\n";

const CHILD_TEST: &str = "\
import subprocess
import sys


def test_child():
    code = 'import child; assert child.double(2) == 4'
    subprocess.run([sys.executable, '-c', code], check=True)
";

const UNCHECKED: &str = "warning: no passing test runs most of this code inside pytest (a child process \
does not count): ";
const UNCHECKED_LINES: &str = "warning: no passing test runs these changed lines inside pytest (a child \
process does not count): ";

#[test]
fn files_most_of_whose_mutations_no_passing_test_executed_are_named_the_most_first() {
    let dir = modules(&[
        ("child.py", CHILD),
        ("tests/test_child.py", CHILD_TEST),
        ("limits.py", "DAY = 24 * 60 * 60\n"),
        ("empty.py", "def nothing():\n    pass\n"),
        (
            "half.py",
            "def used(n):\n    return n + n\n\n\ndef unused(n):\n    return n + n\n",
        ),
        (
            "tests/test_half.py",
            "from half import used\nfrom limits import DAY\n\n\ndef test_used():\n    assert used(DAY) == DAY * 2\n",
        ),
    ]);
    let named = |out: &Output| {
        text(&out.stderr)
            .lines()
            .filter(|line| line.contains(UNCHECKED))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let out = tooweak(dir.path(), &["check"]);
    assert_eq!(
        named(&out),
        [format!(
            "{UNCHECKED}child.py (2 of 2 mutations in functions)"
        )],
        "half of the mutations of half.py were executed"
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        summary(&out).starts_with("6 mutations: 4 not run by any test, 2 noticed ("),
        "{}",
        summary(&out)
    );

    for number in 1..=6 {
        write(dir.path(), &format!("child{number}.py"), CHILD);
    }
    write(
        dir.path(),
        "half.py",
        "def used(n):\n    return n * 2\n\n\ndef unused(n):\n    return n + n + n\n",
    );
    let out = tooweak(dir.path(), &["check"]);
    assert_eq!(
        named(&out),
        [format!(
            "{UNCHECKED}half.py (3 of 5 mutations in functions); child.py (2 of 2 mutations in \
             functions); child1.py (2 of 2 mutations in functions); child2.py (2 of 2 mutations in \
             functions); child3.py (2 of 2 mutations in functions); and 3 more files"
        )]
    );

    let out = tooweak(dir.path(), &["check", "limits.py"]);
    let stderr = text(&out.stderr);
    assert!(
        !stderr.contains("checking") && !stderr.contains(UNCHECKED),
        "no size without mutations, no warning about a constant: {stderr}"
    );
}

#[test]
fn a_lambda_counts_as_a_function_and_a_default_value_does_not() {
    let ops = "plus = lambda x: x + 1\nminus = lambda x: x - 1\n\n\ndef same(x):\n    return x\n";
    let one_line = "def used(x):\n    return x\n\n\ndef spare(t=60 * 60): return t\n";
    for (code, test, warning) in [
        (ops, "assert (ops.plus(1), ops.minus(1)) == (2, 0)", None),
        (
            ops,
            "assert ops.same(1) == 1",
            Some("ops.py (2 of 3 mutations in functions)"),
        ),
        (one_line, "assert ops.used(1) == 1", None),
    ] {
        let test = format!("import ops\n\n\ndef test_ops():\n    {test}\n");
        let dir = modules(&[("ops.py", code), ("tests/test_ops.py", &test)]);
        let stderr = text(&tooweak(dir.path(), &["check"]).stderr);
        let named = stderr.lines().find_map(|line| line.strip_prefix(UNCHECKED));
        assert_eq!(named, warning, "{code}{stderr}");
    }
}

#[test]
fn code_that_only_a_skipped_test_called_counts_as_not_executed_by_a_passing_one() {
    let dir = modules(&[
        ("child.py", CHILD),
        (
            "tests/test_skips.py",
            "import pytest\n\nfrom child import double\n\n\ndef test_skips():\n    double(1)\n    \
             pytest.skip()\n\n\ndef test_other():\n    pass\n",
        ),
    ]);
    write(dir.path(), "other.py", "def one():\n    return 1\n");
    edit(
        dir.path(),
        "tests/test_skips.py",
        "    pass\n",
        "    assert __import__('other').one() == 1\n",
    );
    let out = tooweak(dir.path(), &["check"]);
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains(&format!(
            "{UNCHECKED}child.py (2 of 2 mutations in functions)\n"
        )),
        "{stderr}"
    );
    assert_eq!(out.status.code(), Some(0), "{stderr}");
}

#[test]
fn diff_says_how_the_mutations_in_changed_code_ended_and_names_no_unchecked_file() {
    let project = library(&[("child.py", CHILD), ("tests/test_child.py", CHILD_TEST)]);
    let dir = project.path();
    set_forks(dir, false);
    edit(dir, "src/lib.py", "x + 1", "x + 3");
    edit(dir, "child.py", "n * 2", "2 * n");
    write(
        dir,
        "tests/test_lib.py",
        "from lib import fee, tax\n\n\ndef test_both():\n    assert (fee(1), tax(1)) == (4, 3)\n",
    );
    let out = tooweak(dir, &["check", "--diff", "main"]);
    let stderr = text(&out.stderr);
    assert!(
        !stderr.contains("checking ")
            && !stderr.contains(UNCHECKED)
            && stderr.ends_with(&format!(
                "changed code: 4 mutations, 2 not run by any test, 2 noticed; next, 2 more in \
                     other code that new or changed tests run\n{UNCHECKED_LINES}child.py:2\n"
            )),
        "{stderr}"
    );
}

#[test]
fn diff_names_the_changed_lines_in_functions_that_no_passing_test_ran() {
    let test = "from lib import fee\n\n\ndef test_fee():\n    assert fee(1) == 2\n";
    let project = library(&[("tests/test_lib.py", test)]);
    let dir = project.path();
    let refund = "\n\nLIMIT = 10 * 60\n\n\ndef refund(paid, days):\n    if days > 30:\n        \
                  raise ValueError(days)\n    return paid * 2 - 5\n";
    let old = fs::read_to_string(dir.join("src/lib.py")).expect("readable");
    write(dir, "src/lib.py", &(old + refund));
    for (name, sums) in [("many", 7), ("five", 4)] {
        let sums = "    x = x + 1\n".repeat(sums);
        let code = format!("def {name}(x):\n{sums}    return x\n");
        write(dir, &format!("src/{name}.py"), &code);
    }
    let warned = |args: &[&str]| {
        let out = tooweak(dir, args);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        text(&out.stderr)
            .lines()
            .filter_map(|line| line.strip_prefix(UNCHECKED_LINES).map(str::to_owned))
            .collect::<Vec<_>>()
    };
    for more in BOTH {
        assert_eq!(
            warned(&[&["check", "--diff", "main"], more].concat()),
            ["src/many.py:2, 3, 4, 5, 6, ...; src/five.py:2, 3, 4, 5, 6; src/lib.py:13, 15"],
            "neither the constant nor the old `tax`"
        );
    }
    assert!(warned(&["check"]).is_empty());

    let test = "import pytest\n\nfrom five import five\nfrom lib import refund\nfrom many import many\n\n\ndef test_new():\n    \
                assert (refund(4, 30), many(0), five(0)) == (3, 7, 4)\n    with pytest.raises(ValueError):\n        \
                refund(4, 31)\n";
    write(dir, "tests/test_new.py", test);
    assert!(warned(&["check", "--diff", "main"]).is_empty());
}

// The warning names a line of the change, not another one of the same expression, and none on which
// something was checked.
#[test]
fn diff_names_only_changed_lines_with_nothing_checked() {
    let call = "def send(post):\n    post(\n        True,\n        False,\n        'a',\n        \
                retry=True,\n    )\n";
    let both = "def both(x, y):\n    return (\n        x\n        and y + 1\n    )\n";
    let project = library(&[
        ("src/call.py", call),
        ("src/both.py", both),
        (
            "tests/test_both.py",
            "import call\nfrom both import both\n\n\ndef test_both():\n    assert both(0, 1) == 0\n",
        ),
    ]);
    let dir = project.path();
    for (file, from, to, line) in [
        (
            "src/call.py",
            "retry=True",
            "retry=False",
            Some("src/call.py:6"),
        ),
        ("src/call.py", "'a'", "'b'", Some("src/call.py:5")),
        ("src/call.py", "        'a',\n", "", None),
        ("src/both.py", "y + 1", "y + 2", None),
    ] {
        edit(dir, file, from, to);
        let out = tooweak(dir, &["check", "--diff", "main"]);
        let stderr = text(&out.stderr);
        let named = stderr
            .lines()
            .find_map(|line| line.strip_prefix(UNCHECKED_LINES));
        assert_eq!(named, line, "{to}: {stderr}");
        git(dir, &["checkout", "--quiet", "."]);
    }
}

/// `z.py` before `--diff`; [`changed_code`] changes each line that returns.
const Z: &str = "\
def fee(x):
    return x + 1


def spare(x):
    return x * 1


def ready(x):
    return x == 1
";

/// Notices nothing about `fee`, skips without `ready`, and is the only file to run `tax`.
const WIDE_TEST: &str = "\
import pytest

from a import tax
from z import fee, ready


def test_wide():
    fee(1)
    assert tax(1)


def test_ready():
    if not ready(7):
        pytest.skip()
";

/// A repository whose `z.py` changed and whose new test also executes the unchanged `a.py`.
fn changed_code(conftest: &str) -> TempDir {
    let project = library(&[
        ("src/a.py", "def tax(x):\n    return x + 2\n"),
        ("src/z.py", Z),
        ("tests/conftest.py", conftest),
    ]);
    let dir = project.path();
    write(dir, "src/z.py", &Z.replace('1', "7"));
    write(dir, "tests/test_wide.py", WIDE_TEST);
    project
}

/// The exit code and verdicts file of `check --diff main`, and stdout and stderr as one text in the
/// order they were written, each line cut before the first time in it.
fn in_order(dir: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let own = tempfile::tempdir().expect("a temp dir");
    let verdicts = own.path().join("verdicts");
    let log = fs::File::create(own.path().join("log")).expect("created");
    let status = command(dir, python313(), &["check", "--diff", "main"])
        .args(args)
        .env("TOOWEAK_VERDICTS", &verdicts)
        .stdout(log.try_clone().expect("cloned"))
        .stderr(log)
        .status()
        .expect("tooweak runs");
    let printed = fs::read_to_string(own.path().join("log")).expect("readable");
    let mut cut = String::new();
    for line in printed.lines() {
        if line.starts_with("times: ") {
            continue;
        }
        let end = line.rsplit_once(" (").and_then(|(start, time)| {
            let time = time.strip_suffix("s)")?;
            time.parse::<f64>().is_ok().then_some(start.len())
        });
        cut.push_str(&line[..end.unwrap_or(line.len())]);
        cut.push('\n');
    }
    let verdicts = fs::read_to_string(verdicts).unwrap_or_else(|_| "no file".into());
    (status.code(), cut, verdicts)
}

const CHANGED_FIRST: &str = "\
src/z.py:2: 2 mutations in changed code not noticed by the tests
  -        return x + 7
  + TWK005 return None
  + TWK006 return x - 7
  run by tests/test_wide.py::test_wide
changed code: 6 mutations, 2 not noticed, 2 not run by any test, 2 without a reliable answer; next, 2 more \
in other code that new or changed tests run
";

const OTHERS_AFTER: &str = "\
src/a.py:2: mutation not noticed by the tests
  -        return x + 2
  + TWK006 return x - 2
  run by tests/test_wide.py::test_wide
";

const NO_ANSWER: &str = "\
no reliable answer for 2 mutations, tests that passed before were skipped or did not run: src/z.py:10
warning: no passing test runs these changed lines inside pytest (a child process does not count): src/z.py:6
hint: write a test that fails with the mutation, or, if the difference does not matter, put `# !TWK005` at \
the end of the line or alone on the line above
";

const LAST: &str = "\
8 mutations: 3 not noticed by the tests (2 in changed code, 1 in other code that new or changed tests run), \
2 in changed code not run by any test, 2 without a reliable answer, 1 noticed
";

const CHANGED_FIRST_VERDICTS: &str = "\
src/z.py:2:12 TWK005 missed
src/z.py:2:14 TWK006 missed
src/z.py:6:12 TWK005 unexecuted
src/z.py:6:14 TWK006 unexecuted
src/z.py:10:12 TWK005 unknown not-run
src/z.py:10:14 TWK002 unknown not-run
src/a.py:2:12 TWK005 noticed
src/a.py:2:14 TWK006 missed
";

#[test]
fn diff_checks_and_reports_the_changed_lines_before_the_rest() {
    let expected = format!("{CHANGED_FIRST}{OTHERS_AFTER}{NO_ANSWER}{LAST}");
    for (jobs, fast) in [("1", true), ("1", false), ("4", true)] {
        let project = changed_code("");
        set_forks(project.path(), fast);
        let (code, printed, verdicts) = in_order(project.path(), &["--jobs", jobs]);
        assert_eq!(printed, expected, "--jobs {jobs}, fast mode {fast}");
        assert_eq!(verdicts, CHANGED_FIRST_VERDICTS);
        assert_eq!(code, Some(1));
    }
}

/// Fails every test of a session that starts while another one runs.
const ONE_AT_A_TIME: &str = "\
import pathlib

import pytest

LOCK = pathlib.Path('lock')


def pytest_sessionstart(session):
    session.alone = not LOCK.exists()
    LOCK.touch()


def pytest_sessionfinish(session):
    if session.alone:
        LOCK.unlink()


@pytest.fixture(autouse=True)
def alone(request):
    assert request.session.alone
";

// `x - 7` makes the values equal, which only a run of both tests in one session notices.
const TAKEN: &str = "\
from z import fee

TAKEN = set()


def take(value):
    assert value not in TAKEN
    TAKEN.add(value)


def test_fee():
    take(fee(1))


def test_other():
    take(-6)
";

// Three runs of `test_wide` in one process or its forks empty the directory: the first run and two
// mutations of `tax`. The last fork finds nothing left.
const TICKETS: &str = "\
import atexit
import pathlib
import shutil
import tempfile

import pytest

LEFT = pathlib.Path(tempfile.mkdtemp())
atexit.register(shutil.rmtree, LEFT)
for number in range(3):
    (LEFT / str(number)).touch()


@pytest.fixture(autouse=True)
def ticket(request):
    if request.node.name == 'test_wide':
        next(LEFT.iterdir()).unlink()
";

// Only the process the forks come from ends without having run a test.
const NO_TEST: &str = "\
ran = []


def pytest_runtest_call():
    ran.append(1)


def pytest_sessionfinish():
    if not ran:
        raise RuntimeError('no test')
";

#[test]
fn diff_keeps_the_answers_on_changed_lines_when_the_forks_do_not_count() {
    for conftest in [TICKETS, NO_TEST] {
        let project = changed_code(conftest);
        let (code, printed, verdicts) = in_order(project.path(), &[]);
        assert_eq!(
            printed,
            format!(
                "{CHANGED_FIRST}checking again without fast mode\n{OTHERS_AFTER}{NO_ANSWER}{LAST}"
            )
        );
        assert_eq!(verdicts, CHANGED_FIRST_VERDICTS);
        assert_eq!(code, Some(1));
    }
}

#[test]
fn the_time_of_a_check_that_starts_again_includes_the_discarded_part() {
    let test = "import time\n\nfrom lib import fee\n\n\ndef test_fee():\n    time.sleep(1)\n    \
                assert fee(1) == 2\n";
    let project = library(&[("tests/conftest.py", NO_TEST), ("tests/test_lib.py", test)]);
    let out = timed(project.path(), &["check", "src/lib.py"]);
    let stderr = text(&out.stderr);
    assert!(
        stderr.starts_with("checking again without fast mode\ntimes: "),
        "{stderr}"
    );
    assert!(
        times(&out)
            .ends_with("; fast mode off: the process that forks did not end its session well"),
        "{stderr}"
    );
    let counted: f64 = ["baseline", "mapped runs", "confirmation run"]
        .iter()
        .map(|label| seconds(&out, label))
        .sum();
    // With forks, the first run, two mutations and a repeat of the first took a second each too.
    assert!(seconds(&out, "total") > counted + 3.0, "{stderr}");
}

#[test]
fn a_check_that_starts_again_warns_once() {
    let test = "from lib import fee\n\n\ndef test_fee():\n    assert fee(1) == 2\n";
    let project = library(&[
        ("tests/conftest.py", NO_TEST),
        ("tests/test_lib.py", test),
        ("src/bad.py", "def f(:\n"),
    ]);
    let out = tooweak(project.path(), &["check"]);
    assert_eq!(
        text(&out.stderr),
        "checking again without fast mode\n\
         warning: src/bad.py skipped: line 1: Expected a parameter or the end of the parameter list\n"
    );
}

// With the forks refused before any answer, only the variable for work on tooweak itself says so.
#[test]
fn a_check_whose_forks_were_refused_at_once_prints_nothing_but_the_result() {
    let project = library(&[
        (
            "tests/conftest.py",
            "FILE = open(__file__, encoding='utf-8')\n",
        ),
        (
            "tests/test_lib.py",
            "from lib import fee, tax\n\n\ndef test_both():\n    assert (fee(1), tax(1)) == (2, 3)\n",
        ),
    ]);
    let out = tooweak(project.path(), &["check"]);
    assert_eq!(text(&out.stderr), "");
    let stdout = text(&out.stdout);
    assert!(
        stdout.starts_with("ok: 4 mutations, all noticed by the tests (")
            && stdout.lines().count() == 1,
        "{stdout}"
    );
    let out = timed(project.path(), &["check"]);
    assert!(
        times(&out).ends_with("s; fast mode off: a file or a socket is open"),
        "{}",
        times(&out)
    );
    assert_eq!(text(&out.stderr).lines().count(), 1);
}

#[test]
fn diff_counts_the_run_that_starts_the_forks_after_the_changed_lines() {
    let project = changed_code("");
    let out = timed(project.path(), &["check", "--diff", "main"]);
    let times = times(&out);
    assert!(times.contains(", 7 confirmation runs "), "{times}");
}

#[test]
fn diff_answers_about_a_changed_line_as_a_run_of_every_test_would() {
    let project = library(&[("src/z.py", Z), ("tests/conftest.py", ONE_AT_A_TIME)]);
    let dir = project.path();
    edit(dir, "src/z.py", "x + 1", "x + 7");
    write(dir, "tests/test_z.py", TAKEN);
    let (code, printed, verdicts) = in_order(dir, &[]);
    assert_eq!(
        verdicts, "src/z.py:2:12 TWK005 missed\nsrc/z.py:2:14 TWK006 noticed\n",
        "{printed}"
    );
    assert_eq!(code, Some(1));
}

#[test]
fn diff_with_only_tests_changed_has_no_changed_lines_to_finish() {
    let project = changed_code("");
    let dir = project.path();
    git(dir, &["checkout", "--quiet", "src/z.py"]);
    write(
        dir,
        "tests/test_wide.py",
        &WIDE_TEST.replace("ready(7)", "ready(1)"),
    );
    let (_, printed, _) = in_order(dir, &[]);
    assert!(
        printed.starts_with("src/a.py:2: ") && !printed.contains("changed code"),
        "{printed}"
    );
}

#[test]
fn diff_reports_a_line_once_when_a_change_touches_only_some_of_its_mutations() {
    let project = library(&[(
        "src/sums.py",
        "def total(a, b, c):\n    return (a + b +\n            c * 1)\n",
    )]);
    let dir = project.path();
    edit(dir, "src/sums.py", "c * 1", "c * 7");
    write(
        dir,
        "tests/test_sums.py",
        "from sums import total\n\n\ndef test_total():\n    total(1, 2, 3)\n",
    );
    let out = tooweak(dir, &["check", "--diff", "main"]);
    assert_eq!(
        findings(&out),
        ["src/sums.py:2: TWK005, TWK006", "src/sums.py:3: TWK006"]
    );
    assert!(
        !text(&out.stderr).contains("changed code"),
        "nothing follows"
    );
    assert!(
        summary(&out).starts_with("4 mutations: 4 not noticed by the tests (4 in changed code) ("),
        "{}",
        summary(&out)
    );
}

/// What `diff_and` checks: everything, or the changed lines alone.
const BOTH: [&[&str]; 2] = [&[], &["--diff-only"]];

/// Writes a line for every pytest session that starts: `serves` for the one the forks come from.
const SESSIONS: &str = "\
import os


def pytest_sessionstart():
    with open('sessions', 'a') as sessions:
        sessions.write('serves\\n' if 'TOOWEAK_SERVE' in os.environ else 'new\\n')
";

#[test]
fn diff_only_reports_nothing_but_the_changed_lines() {
    for (jobs, fast) in [("1", true), ("1", false), ("4", true)] {
        let project = changed_code(SESSIONS);
        set_forks(project.path(), fast);
        let (code, printed, verdicts) = in_order(project.path(), &["--jobs", jobs, "--diff-only"]);
        let (finding, _) = CHANGED_FIRST
            .split_once("changed code: ")
            .expect("two parts");
        let finding = finding.replace(" in changed code", "");
        assert_eq!(
            printed,
            format!(
                "{finding}{NO_ANSWER}6 mutations in changed code: 2 not noticed by the tests, 2 not run \
                 by any test, 2 without a reliable answer\n"
            ),
            "--jobs {jobs}, fast mode {fast}"
        );
        assert_eq!(
            verdicts.lines().collect::<Vec<_>>(),
            CHANGED_FIRST_VERDICTS.lines().take(6).collect::<Vec<_>>()
        );
        assert_eq!(code, Some(1));
        let sessions = fs::read_to_string(project.path().join("sessions")).expect("readable");
        assert!(!sessions.contains("serves"), "{sessions}");
    }
}

/// The first verdicts of `check --diff main`, as many as `--diff-only` gives, and those.
fn first_part_and_diff_only(dir: &Path, args: &[&str]) -> [Vec<String>; 2] {
    let [mut all, only] = BOTH.map(|more| {
        let (_, _, verdicts) = in_order(dir, &[args, more].concat());
        verdicts.lines().map(str::to_owned).collect::<Vec<_>>()
    });
    all.truncate(only.len());
    [all, only]
}

#[test]
fn diff_only_gives_the_verdicts_that_diff_gives_first() {
    let sum = "def total(a, b, c):\n    return (a + b +\n            c * 1)\n";
    let test = "from lib import tax\nfrom sums import total\n\n\ndef test_total():\n    tax(1)\n    \
                assert total(0, 0, 1) > 0\n";
    for (args, fast) in [
        (&["--jobs", "1"], true),
        (&["--jobs", "2"], true),
        (&["--jobs", "1"], false),
    ] {
        let project = library(&[("src/z.py", Z)]);
        edit(project.path(), "src/z.py", "x + 1", "x + 7");
        write(project.path(), "tests/test_z.py", TAKEN);
        set_forks(project.path(), fast);
        let [first, only] = first_part_and_diff_only(project.path(), args);
        assert_eq!(first, only, "{args:?}, fast mode {fast}");
        assert_eq!(
            only,
            [
                "src/z.py:2:12 TWK005 missed",
                "src/z.py:2:14 TWK006 noticed"
            ],
            "only both tests in one session notice it"
        );

        for (changed_test, places) in [(false, 3), (true, 4)] {
            let project = library(&[("src/sums.py", sum), ("tests/test_sums.py", test)]);
            let dir = project.path();
            set_forks(dir, fast);
            edit(dir, "src/sums.py", "c * 1", "c * 7");
            if changed_test {
                edit(dir, "tests/test_sums.py", "> 0", "> 1");
            }
            let [first, only] = first_part_and_diff_only(dir, args);
            assert_eq!(first, only, "{args:?}, fast mode {fast}");
            assert_eq!(only.len(), places, "{only:?}");
        }
    }
}

// Findings only in the unchanged code; no answer on the changed line; no test that runs it.
#[test]
fn diff_only_decides_the_exit_code_by_the_changed_lines() {
    let tax = ("src/a.py", "def tax(x):\n    return x + 2\n");
    let strict = "from a import tax\nfrom z import fee\n\n\ndef test_fee():\n    \
                  assert fee(1) == 8\n\n\ndef test_tax():\n    tax(1)\n";
    let unanswered = "import pytest\n\nfrom a import tax\nfrom z import ready\n\n\n\
                      def test_ready():\n    if not ready(7):\n        pytest.skip()\n\n\n\
                      def test_tax():\n    assert tax(1) == 3\n";
    for (from, to, test, codes) in [
        ("x + 1", "x + 7", strict, [1, 0]),
        ("x == 1", "x == 7", unanswered, [0, 2]),
        (
            "x * 1",
            "x * 7",
            "from a import tax\n\n\ndef test_tax():\n    tax(1)\n",
            [1, 0],
        ),
    ] {
        let project = library(&[tax, ("src/z.py", Z)]);
        let dir = project.path();
        edit(dir, "src/z.py", from, to);
        write(dir, "tests/test_z.py", test);
        for (more, code) in BOTH.into_iter().zip(codes) {
            let (exit, printed, _) = in_order(dir, more);
            assert_eq!(exit, Some(code), "{to} {more:?}: {printed}");
            if code == 0 && to == "x * 7" {
                assert!(
                    printed.starts_with(&format!(
                        "{UNCHECKED_LINES}src/z.py:6\nnothing was checked: 2 mutations in changed \
                         code, not run by any test"
                    )),
                    "{printed}"
                );
            }
        }
    }
}

const NOTHING_CHANGED: &str =
    "nothing to check: no mutation applies to the code changed since main\n";

#[test]
fn diff_only_runs_the_tests_even_when_no_changed_line_can_be_checked() {
    let test = "from lib import fee\n\n\ndef test_fee():\n    assert fee(1) == 2\n";
    let files = [("tests/conftest.py", SESSIONS), ("tests/test_lib.py", test)];
    let run = |file: &str, text: &str, more: &[&str]| {
        let project = library(&files);
        write(project.path(), file, text);
        let (code, printed, verdicts) =
            in_order(project.path(), &[&["--diff-only"], more].concat());
        let sessions = fs::read_to_string(project.path().join("sessions")).expect("readable");
        assert_eq!(sessions, "new\n", "{printed}");
        (code, printed, verdicts)
    };
    let nothing = |(code, printed, verdicts): (Option<i32>, String, String), last: &str| {
        assert!(printed.ends_with(last), "{printed}");
        assert_eq!((code, verdicts.as_str()), (Some(0), ""), "{printed}");
        printed
    };
    nothing(
        run(
            "tests/test_lib.py",
            &test.replace("1) == 2", "2) == 3"),
            &[],
        ),
        NOTHING_CHANGED,
    );
    nothing(
        run(
            "src/lib.py",
            "def fee(x):\n    return x + 1  # !TWK005 !TWK006\n",
            &[],
        ),
        NOTHING_CHANGED,
    );
    nothing(
        run(
            "src/new.py",
            "def sub(x):\n    return x - 1\n",
            &["src/lib.py"],
        ),
        NOTHING_CHANGED,
    );
    let printed = nothing(
        run("src/new.py", "def sub(x:\n    return x - 1\n", &[]),
        "nothing was checked: 1 file skipped\n",
    );
    assert!(
        printed.contains("warning: src/new.py skipped: line 2: Expected an expression\n"),
        "{printed}"
    );

    let (code, printed, _) = run("tests/test_lib.py", &test.replace("== 2", "== 3"), &[]);
    assert_eq!(code, Some(2), "{printed}");
    assert!(printed.contains("tests/test_lib.py::test_fee"), "{printed}");
}

#[test]
fn diff_only_can_be_a_setting_that_a_check_without_diff_ignores() {
    let project = library(&[]);
    let dir = project.path();
    edit(dir, "src/lib.py", "x + 1", "x  + 1");
    let test =
        "from lib import fee, tax\n\n\ndef test_both():\n    assert (fee(1), tax(1)) == (2, 3)\n";
    write(dir, "tests/test_new.py", test);
    let count = |args: &[&str]| {
        let out = command(dir, python313(), args).output().expect("runs");
        mutations(&out)
    };
    let settings = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    for (on, diff) in [(false, 4), (true, 2)] {
        set(dir, "diff-only", on);
        assert_eq!(
            count(&["check", "--diff", "main"]),
            diff,
            "diff-only = {on}"
        );
        assert_eq!(count(&["check"]), 4);
        write(dir, "pyproject.toml", &settings);
    }
}

// The process the forks come from turns the setting on and breaks down, so the check starts again.
#[test]
fn a_check_that_starts_again_does_not_turn_diff_only_on() {
    let conftest = "ran = []\n\n\ndef pytest_runtest_call():\n    ran.append(1)\n\n\n\
                    def pytest_sessionfinish():\n    if not ran:\n        \
                    with open('pyproject.toml', 'a') as settings:\n            \
                    settings.write('[tool.tooweak]\\ndiff-only = true\\n')\n        \
                    raise RuntimeError('no test')\n";
    let project = library(&[("tests/conftest.py", conftest)]);
    let test = "from lib import fee\n\n\ndef test_fee():\n    fee(1)\n";
    write(project.path(), "tests/test_new.py", test);
    let (code, printed, verdicts) = in_order(project.path(), &[]);
    assert!(
        printed.starts_with("checking again without fast mode\n"),
        "{printed}"
    );
    assert_eq!(code, Some(1), "{printed}");
    assert_eq!(verdicts.lines().count(), 2, "{verdicts}");
}

#[test]
fn diff_only_runs_the_tests_when_files_were_only_deleted() {
    let project = library(&[
        ("src/old.py", "def old():\n    return 1\n"),
        (
            "tests/test_old.py",
            "from old import old\n\n\ndef test_old():\n    assert old() == 1\n",
        ),
    ]);
    let dir = project.path();
    fs::remove_file(dir.join("src/old.py")).expect("deleted");
    let (code, printed, _) = in_order(dir, &[]);
    assert!(printed.starts_with("nothing to check: "), "{printed}");
    assert_eq!(code, Some(0), "{printed}");
    let (code, printed, _) = in_order(dir, &["--diff-only"]);
    assert!(printed.contains("No module named 'old'"), "{printed}");
    assert_eq!(code, Some(2), "{printed}");
}

#[test]
fn diff_only_does_not_read_an_unchanged_file() {
    let project = library(&[]);
    let dir = project.path();
    let test = "import pathlib\n\nimport lib\n\n\ndef test_fee():\n    assert lib.fee(1) == 2\n    \
                pathlib.Path(lib.__file__).unlink()\n";
    write(dir, "tests/test_new.py", test);
    let (code, printed, verdicts) = in_order(dir, &["--diff-only"]);
    assert!(printed.ends_with(NOTHING_CHANGED), "{printed}");
    assert_eq!((code, verdicts.as_str()), (Some(0), ""), "{printed}");
}

#[test]
fn diff_only_fails_on_a_changed_file_it_cannot_read() {
    let test = "import pathlib\n\n\ndef test_ok():\n    pathlib.Path('src/new.py').unlink()\n";
    let project = library(&[("tests/test_ok.py", test)]);
    let dir = project.path();
    write(dir, "src/new.py", "def sub(x):\n    return x - 1\n");
    let (code, printed, _) = in_order(dir, &["--diff-only"]);
    assert_eq!(code, Some(2), "{printed}");
    assert!(
        printed.contains("error: cannot read ") && printed.contains("src/new.py: "),
        "{printed}"
    );
}

#[test]
fn diff_only_keeps_no_answer_when_a_change_broke_what_the_tests_need() {
    let project = library(&[
        ("src/z.py", "def path():\n    return 'gone' + '.txt'\n"),
        ("data.txt", ""),
        (
            "tests/test_z.py",
            "import pathlib\n\nfrom z import path\n\n\ndef test_path():\n    \
             name = path()\n    if name is None:\n        pathlib.Path('data.txt').unlink()\n    \
             assert name and pathlib.Path('data.txt').exists()\n",
        ),
    ]);
    let dir = project.path();
    edit(
        dir,
        "src/z.py",
        "'gone' + '.txt'",
        "'data' + '.txt'  # !TWK006",
    );
    let (code, printed, verdicts) = in_order(dir, &["--diff-only"]);
    assert!(
        printed.starts_with("error: the check does not count: "),
        "{printed}"
    );
    assert_eq!((code, verdicts.as_str()), (Some(2), "no file"), "{printed}");
}

#[test]
fn an_interrupt_on_the_changed_lines_kills_their_tests() {
    for more in BOTH {
        let project = repository();
        let dir = project.path();
        write(dir, "src/shop/wait.py", HANG);
        write(dir, "tests/test_wait.py", HANG_TEST);
        let conftest = fs::read_to_string(dir.join("tests/conftest.py")).expect("readable");
        let own = "import os\n\nopen(os.path.join(os.environ[\"SHOP_PIDS\"], str(os.getpid())), \"w\").close()\n";
        write(dir, "tests/conftest.py", &format!("{own}{conftest}"));
        git(dir, &["add", "."]);
        git(dir, &["commit", "--quiet", "-m", "wait"]);
        edit(dir, "src/shop/wait.py", "while not", "while  not");
        let outside = tempfile::tempdir().expect("a temp dir");
        let pid_dir = outside.path().join("pids");
        let verdicts = outside.path().join("verdicts");
        fs::create_dir(&pid_dir).expect("created");
        let child = command(
            dir,
            python313(),
            &[&["check", "--diff", "main"], more].concat(),
        )
        .env("SHOP_PIDS", &pid_dir)
        .env("TOOWEAK_VERDICTS", &verdicts)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tooweak starts");
        let started = Instant::now();
        while pids(&pid_dir).len() < 4 {
            assert!(
                started.elapsed() < Duration::from_secs(9),
                "the first run, the run of the changed line and a child of each did not all start"
            );
            thread::sleep(Duration::from_millis(50));
        }
        let sent = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(sent.success());
        let out = child.wait_with_output().expect("tooweak ends");
        assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
        assert!(
            !text(&out.stderr).contains("changed code"),
            "{}",
            text(&out.stderr)
        );
        assert!(!verdicts.exists() && !verdicts.with_extension("partial").exists());
        for pid in pids(&pid_dir) {
            assert_dead(&pid);
        }
    }
}

const NOTHING_RAN: &str = "warning: no passing test ran any of the Python files to check";

#[test]
fn a_check_whose_tests_run_none_of_the_files_says_so() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    let everything = config.replace(
        "testpaths = [\"tests\"]",
        "testpaths = [\"src\", \"tests\"]",
    );
    write(dir, "pyproject.toml", &everything);
    let out = tooweak(dir, &["check"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), "", "testpaths");
    assert_eq!(
        text(&out.stdout),
        "nothing to check: every Python file here is a test file or excluded\n"
    );

    write(
        dir,
        "pyproject.toml",
        &config.replace("pythonpath = [\"src\"]", "pythonpath = [\"lib\"]"),
    );
    fs::create_dir(dir.join("lib")).expect("created");
    copy(&dir.join("src/shop"), &dir.join("lib/shop"));
    let out = tooweak(dir, &["check", "src"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stderr = text(&out.stderr);
    assert!(
        stderr.starts_with(NOTHING_RAN) && stderr.lines().count() == 1,
        "a copy: {stderr}"
    );
    assert!(
        summary(&out).starts_with("nothing was checked: 11 mutations, not run by any test ("),
        "{}",
        summary(&out)
    );

    let out = tooweak(dir, &["check", "lib"]);
    assert!(
        !text(&out.stderr).contains(NOTHING_RAN),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn an_undecodable_file_is_skipped_with_a_warning() {
    let project = project();
    let dir = project.path();
    fs::write(
        dir.join("src/shop/legacy.py"),
        b"# -*- coding: latin-1 -*-\nNAME = \"caf\xe9\"\n",
    )
    .expect("written");
    let out = tooweak(dir, &["check", "src/shop"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("legacy.py"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn an_interrupt_kills_the_tests_even_without_kill_on_path() {
    let project = project();
    let dir = project.path();
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    write(
        dir,
        "pyproject.toml",
        &format!(
            "{config}\n[tool.tooweak]\n\
             pytest = [\"/bin/sh\", \"-c\", \"echo $$ > pid; exec /bin/sleep 60\"]\n"
        ),
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_tooweak"))
        .arg("check")
        .current_dir(dir)
        .env("PATH", "/nonexistent")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("tooweak starts");
    let started = Instant::now();
    let pid = loop {
        let pid = fs::read_to_string(dir.join("pid")).unwrap_or_default();
        if pid.ends_with('\n') {
            break pid;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the tests never started"
        );
        thread::sleep(Duration::from_millis(50));
    };
    let sent = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success());
    let started = Instant::now();
    while child.try_wait().expect("waitable").is_none() {
        if started.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            panic!("tooweak hung after the interrupt");
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(child.wait().expect("ended").code(), Some(2));
    assert_dead(&pid);
}

#[test]
fn a_project_module_named_like_a_workspace_file_is_not_shadowed() {
    let project = project();
    let dir = project.path();
    write(dir, "lib/mutant.py", "VALUE = 7\n");
    write(
        dir,
        "lib/calc.py",
        "def pick(a: int, b: int) -> int:\n    return a or b\n",
    );
    write(
        dir,
        "tests/test_calc.py",
        "from calc import pick\nfrom mutant import VALUE\n\n\ndef test_pick() -> None:\n    assert pick(VALUE, 7) == 7\n",
    );
    let out = command(dir, python313(), &["check", "lib/calc.py"])
        .env("PYTHONPATH", dir.join("lib"))
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(findings(&out), ["lib/calc.py:2: TWK004, TWK003"]);
}

#[test]
fn mutations_that_break_the_collection_of_one_file_share_one_control_run() {
    let project = project();
    let dir = project.path();
    write(
        dir,
        "src/shop/names.py",
        "def first(name):\n    return {\"name\": name}\n\n\n\
         def second(name):\n    return {\"name\": name}\n",
    );
    write(
        dir,
        "tests/test_names.py",
        "from shop.names import first, second\n\n\
         NAMES = first(\"a\")[\"name\"] + second(\"b\")[\"name\"]\n\n\n\
         def test_names():\n    assert first(\"a\")[\"name\"] + second(\"b\")[\"name\"] == NAMES\n",
    );
    let out = timed(dir, &["check", "--jobs", "2", "src/shop/names.py"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        summary(&out).starts_with("ok: 2 mutations, all noticed by the tests ("),
        "{}",
        summary(&out)
    );
    assert!(
        times(&out).contains(", 2 confirmation runs "),
        "one control for the file and the last one: {}",
        times(&out)
    );
}

#[test]
fn a_mutant_run_stops_at_the_first_failing_test() {
    let project = project();
    set_forks(project.path(), false);
    let dir = project.path();
    write(
        dir,
        "src/shop/double.py",
        "def double(x):\n    return x * 2\n",
    );
    write(
        dir,
        "tests/test_double.py",
        "import os\n\nfrom shop.double import double\n\n\n\
         def record():\n    with open(os.environ[\"SHOP_RUNS\"], \"a\") as file:\n        \
         file.write(\"ran\\n\")\n\n\n\
         def test_one():\n    record()\n    assert double(3) == 6\n\n\n\
         def test_two():\n    record()\n    assert double(4) == 8\n",
    );
    let runs = dir.join("..").join(format!(
        "{}.runs",
        dir.file_name().expect("a name").to_string_lossy()
    ));
    let out = command(dir, python313(), &["check", "src/shop/double.py"])
        .env("SHOP_RUNS", &runs)
        .output()
        .expect("tooweak runs");
    let recorded = fs::read_to_string(&runs).unwrap_or_default();
    let _ = fs::remove_file(&runs);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        summary(&out).starts_with("ok: 2 mutations, all noticed by the tests ("),
        "{}",
        summary(&out)
    );
    assert_eq!(
        recorded.lines().count(),
        6,
        "both tests notice both mutations, in either order: two runs in the baseline, one per \
         mutant run, two in the last control"
    );
    let config = fs::read_to_string(dir.join("pyproject.toml")).expect("readable");
    for (pytest, serial) in [
        ("\"--maxfail=0\"", true),
        ("\"-n\", \"2\", \"--maxfail=0\"", false),
    ] {
        write(
            dir,
            "pyproject.toml",
            &format!("{config}pytest = [\"python\", \"-m\", \"pytest\", {pytest}]\n"),
        );
        let out = command(dir, python313(), &["check", "src/shop/double.py"])
            .env("SHOP_RUNS", &runs)
            .output()
            .expect("tooweak runs");
        let recorded = fs::read_to_string(&runs).unwrap_or_default();
        let _ = fs::remove_file(&runs);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert!(
            summary(&out).starts_with("ok: 2 mutations, all noticed by the tests ("),
            "{pytest}: {}",
            summary(&out)
        );
        if serial {
            assert_eq!(
                recorded.lines().count(),
                6,
                "the command's own --maxfail won"
            );
        }
    }
}

#[test]
fn a_pytest_session_started_by_a_test_keeps_its_own_failure_limit() {
    let project = project();
    let dir = project.path();
    write(
        dir,
        "src/shop/double.py",
        "def double(x):\n    return x * 2\n",
    );
    write(
        dir,
        "nested/test_inner.py",
        "from shop.double import double\n\n\n\
         def test_a():\n    assert double(3) == 0\n\n\n\
         def test_b():\n    assert double(4) == 0\n",
    );
    write(
        dir,
        "tests/test_nested.py",
        "import subprocess\nimport sys\n\nfrom shop.double import double\n\n\n\
         def test_the_inner_session_reports_both_failures():\n    \
         double(1)\n    \
         inner = subprocess.run([sys.executable, \"-m\", \"pytest\", \"nested\"], \
         capture_output=True, text=True)\n    \
         assert \"2 failed\" in inner.stdout, inner.stdout\n",
    );
    let out = tooweak(dir, &["check", "src/shop/double.py"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(
        findings(&out),
        ["src/shop/double.py:2: TWK005, TWK006"],
        "{}",
        text(&out.stdout)
    );
}

fn lazy_project(tests: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().expect("a temp dir");
    write(
        dir.path(),
        "pyproject.toml",
        "[project]\nname = \"lazy\"\nversion = \"0\"\n\n[tool.pytest.ini_options]\n\
         pythonpath = [\"src\"]\ntestpaths = [\"tests\"]\n",
    );
    write(
        dir.path(),
        "src/lazy.py",
        "def pick(a, b):\n    return a or b\n",
    );
    for (name, text) in tests {
        write(dir.path(), &format!("tests/{name}"), text);
    }
    dir
}

#[test]
fn a_failure_reported_under_another_name_is_checked_without_a_mutation() {
    let project = lazy_project(&[
        (
            "conftest.py",
            "import pytest\n\n\n@pytest.hookimpl(hookwrapper=True)\n\
             def pytest_runtest_makereport(item, call):\n    report = (yield).get_result()\n    \
             if report.when != 'call':\n        report.nodeid += '::' + report.when\n",
        ),
        (
            "test_lazy.py",
            "import pathlib\nimport tempfile\n\nimport pytest\n\nfrom lazy import strong, weak\n\n\
             work = tempfile.TemporaryDirectory()\nticket = pathlib.Path(work.name, 'ticket')\n\
             ticket.touch()\n\n\n@pytest.fixture\ndef used():\n    ticket.unlink()\n\n\n\
             def test_strong():\n    assert strong() == 42\n\n\n\
             def test_weak(used):\n    weak()\n",
        ),
    ]);
    let code = "def strong():\n    return 42\n\n\ndef weak():\n    return 42\n";
    write(project.path(), "src/lazy.py", code);
    let out = command(project.path(), python313(), &["check"])
        .env("TOOWEAK_VERDICTS", "verdicts")
        .output()
        .expect("tooweak runs");
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(
        stderr.contains("checking again without fast mode\n")
            && times(&out).ends_with("; fast mode off: the tests fail in the last fork"),
        "{stderr}"
    );
    assert!(stdout.contains("src/lazy.py:6: "), "{stdout}{stderr}");
    assert_eq!(out.status.code(), Some(1), "{stdout}{stderr}");
}

#[test]
fn a_survivor_imported_only_by_its_mapped_test_is_still_a_finding() {
    let project = lazy_project(&[(
        "test_lazy.py",
        "def test_pick():\n    from lazy import pick\n\n    pick(1, 2)\n\n\n\
         def test_other():\n    assert True\n",
    )]);
    let out = timed(project.path(), &["check", "src"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(findings(&out), ["src/lazy.py:2: TWK004, TWK005, TWK003"]);
    assert!(
        times(&out).contains(", 4 confirmation runs "),
        "one per survivor and the last fork: {}",
        times(&out)
    );
}

#[test]
fn the_verdicts_file_names_a_collection_error_without_pytest_text() {
    let project = lazy_project(&[(
        "test_lazy.py",
        "from lazy import pick\n\nVALUE = pick(0, 2) + 1\n\n\n\
         def test_pick():\n    assert pick(0, 2) == 2\n",
    )]);
    let verdicts = project.path().join("verdicts");
    let out = command(project.path(), python313(), &["check", "src"])
        .env("TOOWEAK_VERDICTS", "verdicts")
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        !text(&out.stderr).contains("no reliable answer"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(verdicts).expect("written"),
        "src/lazy.py:2:12 TWK004 missed\n\
         src/lazy.py:2:12 TWK005 noticed collect\n\
         src/lazy.py:2:14 TWK003 noticed\n",
        "a relative path is relative to the current directory"
    );
}

#[test]
fn a_survivor_that_every_test_executes_needs_no_confirmation_run() {
    let project = lazy_project(&[(
        "test_lazy.py",
        "from lazy import pick\n\n\ndef test_pick():\n    pick(1, 2)\n",
    )]);
    set_forks(project.path(), false);
    let out = timed(project.path(), &["check", "src"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(findings(&out), ["src/lazy.py:2: TWK004, TWK005, TWK003"]);
    assert!(
        times(&out).contains(", 0 confirmation runs "),
        "{}",
        times(&out)
    );
}

/// Checks `def h(x): return x + 1` (two mutations) with `tests`; returns the output and what the
/// tests appended to the file `SHOP_RUNS` names.
fn ordered(tests: &str) -> (Output, String) {
    let project = lazy_project(&[("test_order.py", tests)]);
    let dir = project.path();
    write(dir, "src/lazy.py", "def h(x):\n    return x + 1\n");
    set_forks(dir, false);
    let runs = dir.join("runs.log");
    let out = command(dir, python313(), &["check", "src"])
        .env("SHOP_RUNS", &runs)
        .output()
        .expect("tooweak runs");
    let recorded = fs::read_to_string(&runs).unwrap_or_default();
    (out, recorded)
}

#[test]
fn a_mutant_run_starts_with_the_fastest_mapped_test() {
    let (out, recorded) = ordered(
        "import os\nimport time\n\nfrom lazy import h\n\n\n\
         def test_slow_and_weak():\n    time.sleep(0.3)\n    \
         with open(os.environ[\"SHOP_RUNS\"], \"a\") as file:\n        file.write(\"slow\\n\")\n    \
         h(1)\n\n\n\
         def test_fast_and_strong():\n    assert h(1) == 2\n",
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        recorded, "slow\nslow\n",
        "the baseline and the last control: the fast test noticed each mutation before the slow one ran"
    );
}

#[test]
fn a_mutant_run_starts_with_the_test_that_noticed_the_last_mutation_of_the_file() {
    let (out, recorded) = ordered(
        "import os\nimport time\n\nfrom lazy import h\n\n\n\
         def test_strong_and_slow():\n    time.sleep(0.3)\n    assert h(1) == 2\n\n\n\
         def test_weak_and_fast():\n    \
         with open(os.environ[\"SHOP_RUNS\"], \"a\") as file:\n        file.write(\"fast\\n\")\n    \
         h(1)\n",
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        recorded, "fast\nfast\nfast\n",
        "the baseline, the first mutation and the last control run the fast test; the second mutation \
         starts with the killer"
    );
}

/// The seconds the times give after `label`, as in `3 mapped runs 4.2s`.
fn seconds(out: &Output, label: &str) -> f64 {
    let line = times(out);
    let after = line
        .split(label)
        .nth(1)
        .unwrap_or_else(|| panic!("no `{label}` in {line}"));
    let value = after.trim_start().split('s').next().unwrap_or_default();
    value
        .parse()
        .unwrap_or_else(|_| panic!("no seconds after `{label}` in {line}"))
}

#[test]
fn jobs_check_mutations_at_once_and_report_in_the_same_order() {
    let project = lazy_project(&[
        (
            "test_lazy.py",
            "import time\n\nfrom lazy import pick\n\n\ndef test_pick():\n    time.sleep(1.5)\n    pick(1, 2)\n",
        ),
        (
            "test_strong.py",
            "from strong import inc\n\n\ndef test_inc():\n    assert inc(1) == 2\n",
        ),
    ]);
    write(
        project.path(),
        "src/strong.py",
        "def inc(x):\n    return x + 1\n\n\ndef unused():\n    return 1\n",
    );
    let run = |name: &str, args: &[&str]| {
        let out = command(project.path(), python313(), args)
            .env("TOOWEAK_VERDICTS", name)
            .output()
            .expect("tooweak runs");
        let written = fs::read_to_string(project.path().join(name)).expect("written");
        (out, written)
    };
    let (serial, first) = run("serial-1", &["check", "src"]);
    let (_, second) = run("serial-2", &["check", "src"]);
    let (parallel, at_once) = run("parallel", &["check", "--jobs", "3", "src"]);
    assert_eq!(
        parallel.status.code(),
        Some(1),
        "{}",
        text(&parallel.stderr)
    );
    for word in [" noticed\n", " missed\n", " unexecuted\n"] {
        assert!(first.contains(word), "no{word}in {first}");
    }
    assert_eq!(second, first, "a repeat wrote other verdicts");
    assert_eq!(at_once, first, "--jobs 3 wrote other verdicts");
    let report = |out: &Output| {
        let stdout = text(&out.stdout);
        stdout.lines().rev().skip(1).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(report(&parallel), report(&serial));
    assert_eq!(report(&parallel).matches("\n  + ").count(), 3);
    assert!(
        seconds(&parallel, "total") - seconds(&parallel, "baseline")
            < seconds(&parallel, "mapped runs"),
        "the mapped runs did not overlap: {}",
        times(&parallel)
    );
}

#[test]
fn an_interrupt_kills_every_parallel_run() {
    let (project, pid_dir) = hanging_project();
    write(project.path(), "src/shop/wait2.py", HANG);
    write(
        project.path(),
        "tests/test_wait2.py",
        &HANG_TEST
            .replace("shop.wait ", "shop.wait2 ")
            .replace("test_wait_until", "test_wait_until_2"),
    );
    let child = command(
        project.path(),
        python313(),
        &[
            "check",
            "--jobs",
            "2",
            "src/shop/wait.py",
            "src/shop/wait2.py",
        ],
    )
    .env("SHOP_PIDS", &pid_dir)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("tooweak starts");
    let started = Instant::now();
    while pids(&pid_dir).len() < 4 {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "two mutant runs never ran at once: {:?}",
            pids(&pid_dir)
        );
        thread::sleep(Duration::from_millis(50));
    }
    let sent = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success());
    let out = child.wait_with_output().expect("tooweak ends");
    assert!(
        started.elapsed() < Duration::from_secs(9),
        "the interrupt waited for the timeout"
    );
    assert_eq!(out.status.code(), Some(2));
    for pid in pids(&pid_dir) {
        assert_dead(&pid);
    }
    let _ = fs::remove_dir_all(pid_dir);
    assert_original_code_runs(project.path());
}

#[test]
fn a_confirmation_also_runs_the_tests_that_were_expected_to_fail() {
    let (out, _) = ordered(
        "import pytest\n\nfrom lazy import h\n\n\ndef test_smoke():\n    h(2)\n\n\n\
         @pytest.mark.xfail(strict=True)\ndef test_known_bug():\n    assert h(2) == 1\n",
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(
        findings(&out),
        ["src/lazy.py:2: TWK005"],
        "`x - 1` makes the strict xfail pass, which fails the run: {}",
        text(&out.stdout)
    );
    assert!(
        summary(&out).starts_with("2 mutations: 1 not noticed by the tests, 1 noticed ("),
        "{}",
        summary(&out)
    );
}

/// Two lines whose results the tests do not check, and `wait`, given by the caller.
fn weak_lines(wait: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("a temp dir");
    let weak = "import os\nimport time\n\n\ndef both(a, b):\n    return a > 1 and b > 1\n\n\n\
                def total(a):\n    return a + 1\n\n\n";
    write(dir.path(), "src/weak.py", &format!("{weak}{wait}"));
    write(
        dir.path(),
        "tests/test_weak.py",
        "from weak import both, total, wait\n\n\ndef test_both():\n    assert both(5, 5)\n\n\n\
         def test_total():\n    total(1)\n\n\ndef test_wait():\n    wait(1)\n",
    );
    write(
        dir.path(),
        "pyproject.toml",
        "[tool.pytest.ini_options]\npythonpath = [\"src\"]\ntestpaths = [\"tests\"]\n",
    );
    dir
}

const WEAK_LINES: &str = "\
src/weak.py:6: 3 mutations not noticed by the tests
  -        return a > 1 and b > 1
  + TWK001 return a >= 1 and b > 1
  + TWK003 return a > 1 or b > 1
  + TWK001 return a > 1 and b >= 1
  run by tests/test_weak.py::test_both
src/weak.py:10: 2 mutations not noticed by the tests
  -        return a + 1
  + TWK005 return None
  + TWK006 return a - 1
  run by tests/test_weak.py::test_total
";

#[test]
fn the_unnoticed_changes_of_one_line_are_one_finding() {
    let project = weak_lines("def wait(n): ...\n");
    for jobs in ["1", "3"] {
        let out = tooweak(project.path(), &["check", "--jobs", jobs, "src/weak.py"]);
        assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
        let stdout = text(&out.stdout);
        assert!(stdout.starts_with(WEAK_LINES), "{stdout}");
        assert_eq!(findings(&out).len(), 2, "{stdout}");
        assert!(
            summary(&out).starts_with("6 mutations: 5 not noticed by the tests, 1 noticed ("),
            "{}",
            summary(&out)
        );
    }
}

#[test]
fn an_interrupted_check_still_prints_the_line_it_found_last() {
    let project = weak_lines(
        "def wait(n):\n    while n < 1:\n        open(os.environ[\"WAITS\"], \"w\").close()\n        \
         time.sleep(0.01)\n",
    );
    set_forks(project.path(), false);
    let waits = project.path().join("waits");
    let child = command(project.path(), python313(), &["check", "src/weak.py"])
        .env("WAITS", &waits)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tooweak starts");
    let started = Instant::now();
    while !waits.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the waiting mutant never ran"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let sent = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success());
    let out = child.wait_with_output().expect("tooweak ends");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(text(&out.stdout), WEAK_LINES);
    assert_eq!(
        last_line(&out),
        "error: interrupted, the check is not finished; the findings above stand"
    );
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

const CASE_LIMIT: usize = 12;

/// What the verdicts `got` break in the `expected` file of `case`, one message per problem.
///
/// An expectation is a line of the verdicts file, optionally without the column and optionally
/// followed by `want <verdict>`; lines starting with `#` describe the case.
fn case_errors(case: &str, expected: &str, got: &str) -> Vec<String> {
    let verdicts: Vec<(&str, &str, &str)> = got
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ' ');
            Some((parts.next()?, parts.next()?, parts.next()?))
        })
        .collect();
    let mut errors = Vec::new();
    if !expected.lines().any(|line| line.starts_with('#')) {
        errors.push(format!(
            "{case}: `expected` has no `#` line that names the mechanism"
        ));
    }
    let entries: Vec<&str> = expected
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .collect();
    if entries.len() > CASE_LIMIT {
        errors.push(format!(
            "{case}: {} expectations, more than {CASE_LIMIT}: split the case",
            entries.len()
        ));
    }
    for line in entries {
        let (entry, want) = match line.split_once(" want ") {
            Some((entry, want)) => (entry, Some(want)),
            None => (line, None),
        };
        let mut parts = entry.splitn(3, ' ');
        let (Some(location), Some(rule), Some(verdict)) =
            (parts.next(), parts.next(), parts.next())
        else {
            errors.push(format!("{case}: unreadable line `{line}`"));
            continue;
        };
        let found: Vec<&(&str, &str, &str)> = verdicts
            .iter()
            .filter(|(at, got_rule, _)| {
                *got_rule == rule
                    && (*at == location
                        || at
                            .rsplit_once(':')
                            .is_some_and(|(line, _)| line == location))
            })
            .collect();
        match found.as_slice() {
            [] => errors.push(format!("{case}: {location} {rule} is not in the verdicts")),
            [(at, _, got)] if want == Some(*got) => errors.push(format!(
                "{case}: {at} {rule} is {got} as wanted: write `{got}` and drop `want`"
            )),
            [(at, _, got)] if *got != verdict => {
                errors.push(format!("{case}: {at} {rule} expected {verdict}, got {got}"));
            }
            [_] => {}
            several => {
                let columns: Vec<&str> = several
                    .iter()
                    .filter_map(|(at, _, _)| at.rsplit_once(':').map(|(_, column)| column))
                    .collect();
                errors.push(format!(
                    "{case}: {location} {rule} matches columns {}: write the column",
                    columns.join(" and ")
                ));
            }
        }
    }
    errors
}

#[test]
fn verdict_cases() {
    let mut cases: Vec<PathBuf> = fs::read_dir(FIXTURES)
        .expect("readable")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("expected").is_file())
        .collect();
    cases.sort();
    assert!(!cases.is_empty(), "no verdict case under {FIXTURES}");
    let errors: Vec<String> = thread::scope(|scope| {
        let running: Vec<_> = cases
            .iter()
            .map(|case| scope.spawn(move || run_case(case)))
            .collect();
        running
            .into_iter()
            .flat_map(|case| case.join().expect("a case ran"))
            .collect()
    });
    assert!(errors.is_empty(), "\n{}", errors.join("\n"));
}

/// Checks a copy of the case directory `dir` and returns what its `expected` file finds wrong.
fn run_case(dir: &Path) -> Vec<String> {
    let name = dir
        .file_name()
        .expect("a name")
        .to_string_lossy()
        .into_owned();
    let expected = fs::read_to_string(dir.join("expected")).expect("the case has `expected`");
    let mut all = Vec::new();
    let mut fresh = String::new();
    let want = fs::read_to_string(dir.join("forks")).unwrap_or_default();
    let ways = if want.starts_with("skip") { 1 } else { 2 };
    for forks in [false, true].into_iter().take(ways) {
        let copied = tempfile::tempdir().expect("a temp dir");
        copy(dir, copied.path());
        fs::remove_file(copied.path().join("expected")).expect("removed");
        let _ = fs::remove_file(copied.path().join("forks"));
        let own = tempfile::tempdir().expect("a temp dir");
        let verdicts = own.path().join("verdicts");
        set_forks(copied.path(), forks);
        let out = command(copied.path(), python313(), &["check"])
            .env("TOOWEAK_VERDICTS", &verdicts)
            .env("PYTEST_DEBUG_TEMPROOT", own.path())
            .output()
            .expect("tooweak runs");
        let got = fs::read_to_string(&verdicts).unwrap_or_default();
        let mut errors = case_errors(&name, &expected, &got);
        if forks {
            if got != fresh {
                errors.push(format!("{name}: new processes gave\n{fresh}forks\n{got}"));
            }
            errors.extend(fork_error(&name, want.trim(), &out));
        } else {
            fresh = got;
        }
        if !errors.is_empty() {
            errors.push(format!(
                "{name}: the check printed\n{}{}",
                text(&out.stdout),
                text(&out.stderr)
            ));
        }
        all.extend(errors);
    }
    all
}

fn set_forks(dir: &Path, on: bool) {
    set(dir, "fast-mode", on);
}

fn set(dir: &Path, key: &str, on: bool) {
    let settings = fs::read_to_string(dir.join("pyproject.toml")).unwrap_or_default();
    let table = "[tool.tooweak]\n";
    let settings = if settings.contains(table) {
        settings.replace(table, &format!("{table}{key} = {on}\n"))
    } else {
        format!("{settings}\n{table}{key} = {on}\n")
    };
    write(dir, "pyproject.toml", &settings);
}

/// How many mutations forks answered, by the times on stderr.
fn in_forks(out: &Output) -> usize {
    times(out)
        .split_once(" in fast mode)")
        .and_then(|(before, _)| before.rsplit('(').next()?.parse().ok())
        .unwrap_or_default()
}

/// What the `forks` file of a case, a number of answers or the reason for none, finds wrong. A file
/// that starts with `skip` says why the case is checked in new processes only.
fn fork_error(case: &str, want: &str, out: &Output) -> Option<String> {
    let (got, stderr) = (in_forks(out), text(&out.stderr));
    let right = match want.parse::<usize>() {
        Ok(count) => got == count,
        Err(_) => want.is_empty() || (got == 0 && stderr.contains(want)),
    };
    (!right).then(|| format!("{case}: forks answered {got}, expected `{want}`"))
}

#[test]
fn xdist_is_never_forked() {
    let project = project();
    write(
        project.path(),
        "pyproject.toml",
        "[tool.pytest.ini_options]\npythonpath = [\"src\"]\ntestpaths = [\"tests\"]\n\n[tool.tooweak]\n\
         pytest = [\"python\", \"-m\", \"pytest\", \"-n\", \"2\"]\n",
    );
    let out = timed(project.path(), &["check", "src/shop/config.py"]);
    assert_eq!(findings(&out), ["src/shop/config.py:5: TWK004"]);
    assert_eq!(in_forks(&out), 0, "{}", summary(&out));
    assert!(
        text(&out.stderr).contains("xdist runs the tests"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn several_jobs_start_new_processes_and_one_job_forks() {
    let project = project();
    for (jobs, forks) in [("1", true), ("2", false)] {
        let out = timed(
            project.path(),
            &["check", "--jobs", jobs, "src/shop/config.py"],
        );
        assert_eq!(findings(&out), ["src/shop/config.py:5: TWK004"]);
        assert_eq!(in_forks(&out) > 0, forks, "{jobs}: {}", summary(&out));
    }
}

#[test]
fn a_hanging_fork_is_killed_with_its_children_and_gives_no_answer() {
    let (project, pid_dir) = hanging_project();
    let out = command(project.path(), python313(), &["check", "src/shop/wait.py"])
        .env("SHOP_PIDS", &pid_dir)
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr)
            .contains("no reliable answer for 1 mutation, timed out: src/shop/wait.py:5 TWK003\n"),
        "{}",
        text(&out.stderr)
    );
    for pid in pids(&pid_dir) {
        assert_dead(&pid);
    }
    let _ = fs::remove_dir_all(pid_dir);
}

// A plugin may have started a service that only the end of the session stops.
#[test]
fn the_process_forks_come_from_ends_its_session_even_with_nothing_to_check() {
    let project = project();
    write(
        project.path(),
        "src/shop/unused.py",
        "def unused(a):\n    return a > 1\n",
    );
    write(
        project.path(),
        "conftest.py",
        "import os\nimport pathlib\n\n\ndef pytest_unconfigure():\n    \
         pathlib.Path(os.environ[\"SEEN\"], \"ended\").touch()\n",
    );
    let seen = tempfile::tempdir().expect("a temp dir");
    let out = command(
        project.path(),
        python313(),
        &["check", "src/shop/unused.py"],
    )
    .env("SEEN", seen.path())
    .output()
    .expect("tooweak runs");
    assert!(
        summary(&out).starts_with("nothing was checked: 2 mutations"),
        "{}",
        summary(&out)
    );
    assert_eq!(pids(seen.path()), ["ended"], "{}", text(&out.stderr));
}

#[test]
fn a_file_a_late_plugin_opened_turns_fast_mode_off() {
    let project = project();
    write(
        project.path(),
        "late/opener.py",
        "FILE = open(__file__, encoding=\"utf-8\")\n",
    );
    let out = command(
        project.path(),
        python313(),
        &["check", "src/shop/config.py"],
    )
    .env("PYTHONPATH", project.path().join("late"))
    .env("PYTEST_PLUGINS", "opener")
    .env("TOOWEAK_VERDICTS", "verdicts")
    .output()
    .expect("tooweak runs");
    assert_eq!(findings(&out), ["src/shop/config.py:5: TWK004"]);
    assert!(
        times(&out).ends_with("; fast mode off: a file or a socket is open"),
        "{}",
        times(&out)
    );
}

#[test]
fn a_crash_at_the_end_of_the_session_is_not_hidden_by_forks() {
    let project = project();
    write(
        project.path(),
        "conftest.py",
        "def pytest_sessionfinish():\n    raise RuntimeError(\"broken plugin\")\n",
    );
    let out = tooweak(project.path(), &["check", "src/shop/config.py"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("broken plugin"),
        "{}",
        text(&out.stderr)
    );
}

// The hook breaks only a green session, so no run with a noticed mutation shows it.
#[test]
fn a_crash_at_the_end_of_a_green_session_only_is_not_hidden_by_forks() {
    let project = project();
    write(
        project.path(),
        "conftest.py",
        "def pytest_sessionfinish(session):\n    if not session.testsfailed:\n        raise RuntimeError(\"broken plugin\")\n",
    );
    let out = tooweak(project.path(), &["check", "src/shop/tax.py"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("broken plugin"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn an_exit_status_set_at_the_end_of_the_session_is_not_hidden_by_forks() {
    let project = project();
    write(
        project.path(),
        "conftest.py",
        "def pytest_sessionfinish(session):\n    if not session.testsfailed:\n        session.exitstatus = 3\n",
    );
    let out = tooweak(project.path(), &["check", "src/shop/tax.py"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("exit code 3"),
        "{}",
        text(&out.stderr)
    );
}

// Only a new process executes the code, and only the end of the forks' process crashes.
#[test]
fn a_check_whose_forks_broke_down_starts_again_with_what_a_new_process_executes() {
    let project = project();
    let dir = project.path();
    write(
        dir,
        "tests/test_config.py",
        "import os\n\nfrom shop.config import currency\n\nPID = os.getpid()\n\n\n\
         def test_currency() -> None:\n    if os.getpid() == PID:\n        currency({})\n",
    );
    write(
        dir,
        "conftest.py",
        "ran = []\n\n\ndef pytest_runtest_call():\n    ran.append(1)\n\n\n\
         def pytest_sessionfinish():\n    if not ran:\n        raise RuntimeError(\"no test\")\n",
    );
    let out = tooweak(dir, &["check", "src/shop/config.py"]);
    assert_eq!(mutations(&out), 3, "{}", text(&out.stderr));
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
}

// `test_first` fails only in a confirmation, before a test imports the code.
#[test]
fn a_confirmation_that_fails_without_the_mutation_is_no_answer() {
    let project = lazy_project(&[(
        "test_lazy.py",
        "import os\n\n\ndef test_first():\n    assert 'TOOWEAK_TARGET' not in os.environ\n\n\n\
         def test_pick():\n    from lazy import pick\n\n    pick(1, 2)\n",
    )]);
    set_forks(project.path(), false);
    let out = tooweak(project.path(), &["check", "src"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("no test process loaded the mutated file"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_mutation_python_cannot_compile_is_no_answer() {
    let project = project();
    let dir = project.path();
    write(
        dir,
        "src/shop/scope.py",
        "def last():\n    def add():\n        nonlocal x\n        x += 1\n\n    return (x := 1)\n",
    );
    write(
        dir,
        "tests/test_scope.py",
        "from shop.scope import last\n\n\ndef test_last() -> None:\n    assert last() == 1\n",
    );
    let out = tooweak(dir, &["check", "src/shop/scope.py"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("no reliable answer for "),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn forks_leave_no_process_and_few_directories() {
    let project = lazy_project(&[(
        "test_lazy.py",
        "import os\nimport pathlib\nimport subprocess\nimport sys\n\nfrom lazy import pick\n\n\n\
         def test_pick(tmp_path):\n    \
         child = subprocess.Popen([sys.executable, \"-c\", \"import time; time.sleep(60)\"])\n    \
         pathlib.Path(os.environ[\"SEEN\"], str(child.pid)).touch()\n    child.returncode = 0\n    \
         assert pick(1, 2) == 1\n    assert pick(0, 2) == 2\n",
    )]);
    write(
        project.path(),
        "conftest.py",
        "import os\nimport pathlib\n\n\ndef pytest_unconfigure():\n    \
         pathlib.Path(os.environ[\"SEEN\"], f\"end-{os.getpid()}\").touch()\n",
    );
    let seen = tempfile::tempdir().expect("a temp dir");
    let temporary = tempfile::tempdir_in("/tmp").expect("a temp dir");
    let out = command(project.path(), python313(), &["check", "src"])
        .env("SEEN", seen.path())
        .env("TOOWEAK_VERDICTS", seen.path().join("verdicts"))
        .env("TMPDIR", temporary.path())
        .output()
        .expect("tooweak runs");
    for written in ["verdicts", "verdicts.tests"] {
        fs::remove_file(seen.path().join(written)).expect("written");
    }
    let (ends, started): (Vec<String>, Vec<String>) = pids(seen.path())
        .into_iter()
        .partition(|name| name.starts_with("end-"));
    assert_eq!(
        (ends.len(), started.len()),
        (3, 7),
        "the forks' process, the check in a new one and the last run end a session; a baseline, \
         three forks, that check, a control and the last run run the test"
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(in_forks(&out), 3, "{}", summary(&out));
    for pid in started {
        assert_dead(&pid);
    }
    let kept = fs::read_dir(temporary.path())
        .expect("readable")
        .flatten()
        .flat_map(|root| fs::read_dir(root.path()).into_iter().flatten().flatten())
        .filter(|entry| entry.path().is_dir() && !entry.path().is_symlink())
        .count();
    assert_eq!(
        kept, 2,
        "only the check in a new process and the last run keep their tmp_path"
    );
}

// The five PIDs are the server, and a fork and its child in the baseline and in the mutated run.
#[test]
fn an_interrupt_kills_the_fork_and_the_process_it_came_from() {
    let (project, pid_dir) = hanging_project();
    let own = "    for pid in (os.getpid(), os.getppid()):\n        \
               open(os.path.join(pids, str(pid)), \"w\").close()\n    try:\n";
    write(
        project.path(),
        "tests/test_wait.py",
        &HANG_TEST.replace("    try:\n", own),
    );
    let child = command(project.path(), python313(), &["check", "src/shop/wait.py"])
        .env("SHOP_PIDS", &pid_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tooweak starts");
    let started = Instant::now();
    while pids(&pid_dir).len() < 5 {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the mutated fork never ran"
        );
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !pids(&pid_dir).contains(&child.id().to_string()),
        "tooweak itself started the tests, not the process that forks"
    );
    let sent = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success());
    let out = child.wait_with_output().expect("tooweak ends");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    for pid in pids(&pid_dir) {
        assert_dead(&pid);
    }
    let _ = fs::remove_dir_all(pid_dir);
}

#[test]
fn a_wrong_expectation_names_the_case_the_key_and_both_verdicts() {
    let project = lazy_project(&[(
        "test_lazy.py",
        "from lazy import pick\n\n\ndef test_pick():\n    pick(1, 2)\n",
    )]);
    write(
        project.path(),
        "expected",
        "# The test asserts nothing.\nsrc/lazy.py:2 TWK005 noticed\n",
    );
    let name = project
        .path()
        .file_name()
        .expect("a name")
        .to_string_lossy()
        .into_owned();
    let errors = run_case(project.path());
    assert_eq!(
        errors.first().map(String::as_str),
        Some(format!("{name}: src/lazy.py:2:12 TWK005 expected noticed, got missed").as_str()),
        "{errors:?}"
    );
}

#[test]
fn an_expectation_must_be_unambiguous_and_found() {
    let got = "a.py:2:12 TWK006 noticed\na.py:2:18 TWK006 missed\n";
    assert_eq!(
        case_errors("c", "# m\na.py:2 TWK006 noticed\n", got),
        ["c: a.py:2 TWK006 matches columns 12 and 18: write the column"]
    );
    assert_eq!(
        case_errors(
            "c",
            "# m\na.py:2:18 TWK006 missed\na.py:3 TWK005 noticed\n",
            got
        ),
        ["c: a.py:3 TWK005 is not in the verdicts"]
    );
    assert!(case_errors("c", "# m\na.py:2:12 TWK006 noticed\n", got).is_empty());
}

#[test]
fn a_closed_debt_fails_until_its_want_is_dropped() {
    let got = "a.py:2:12 TWK005 noticed\na.py:3:5 TWK007 unknown collect\n";
    assert!(
        case_errors(
            "c",
            "# m\na.py:3 TWK007 unknown collect want noticed\n",
            got
        )
        .is_empty(),
        "an open debt passes"
    );
    assert_eq!(
        case_errors(
            "c",
            "# m\na.py:2 TWK005 unknown collect want noticed\n",
            got
        ),
        ["c: a.py:2:12 TWK005 is noticed as wanted: write `noticed` and drop `want`"]
    );
}

#[test]
fn a_case_names_its_mechanism_and_checks_at_most_twelve_mutations() {
    let got = (1..=13)
        .map(|line| format!("a.py:{line}:5 TWK007 noticed\n"))
        .collect::<Vec<_>>()
        .concat();
    let thirteen = (1..=13)
        .map(|line| format!("a.py:{line} TWK007 noticed\n"))
        .collect::<Vec<_>>()
        .concat();
    assert_eq!(
        case_errors("c", &format!("# m\n{thirteen}"), &got),
        ["c: 13 expectations, more than 12: split the case"]
    );
    assert_eq!(
        case_errors("c", "a.py:1 TWK007 noticed\n", &got),
        ["c: `expected` has no `#` line that names the mechanism"]
    );
    assert_eq!(
        case_errors("c", "# m\na.py:1 noticed\n", &got),
        ["c: unreadable line `a.py:1 noticed`"]
    );
}

/// `modules` with `shop.py`, its tests and a file `data.txt` that they may need.
fn shop(code: &str, tests: &str, fast: bool) -> TempDir {
    let dir = modules(&[
        ("shop.py", code),
        ("tests/test_shop.py", tests),
        ("data.txt", ""),
    ]);
    set_forks(dir.path(), fast);
    dir
}

const PATH: &str = "def path():\n    return 'data' + '.txt'\n";

/// Fails for good once a mutation made `path` return nothing.
const LOSES_DATA: &str = "\
import pathlib

from shop import path


def test_path():
    name = path()
    if name is None:
        pathlib.Path('data.txt').unlink()
    assert name and pathlib.Path('data.txt').exists()
";

const DAMAGE: &str = "; a mutation may have damaged a file or a database the tests need";

fn last_line(out: &Output) -> String {
    let stderr = text(&out.stderr);
    stderr.lines().last().unwrap_or_default().to_owned()
}

#[test]
fn a_check_that_does_not_count_prints_no_result_and_says_what_changed() {
    let skips = "import pathlib\n\nimport pytest\nfrom shop import path\n\n\ndef test_path():\n    \
                 if not pathlib.Path('data.txt').exists():\n        pytest.skip()\n    name = path()\n    \
                 if name is None:\n        pathlib.Path('data.txt').unlink()\n    assert name == 'data.txt'\n";
    let fails = "1 test passed before it but fails after it, without any mutation: ";
    let skipped = "1 test passed before it but was skipped or did not run after it: ";
    for (tests, fast, change) in [
        (LOSES_DATA, true, fails),
        (LOSES_DATA, false, fails),
        (skips, false, skipped),
    ] {
        let dir = shop(PATH, tests, fast);
        let out = tooweak(dir.path(), &["check"]);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
        assert_eq!(text(&out.stdout), "", "a result that is taken back");
        assert_eq!(
            last_line(&out),
            format!(
                "error: the check does not count: {change}tests/test_shop.py::test_path{DAMAGE}"
            ),
            "fast mode {fast}"
        );
    }
}

#[test]
fn a_verdicts_file_that_cannot_be_written_at_the_end_leaves_no_result() {
    let tests = "import pathlib\n\nfrom shop import path\n\n\ndef test_path():\n    \
                 pathlib.Path('verdicts/full').mkdir(parents=True, exist_ok=True)\n    path()\n";
    let dir = shop("def path():\n    return 1\n", tests, false);
    let out = command(dir.path(), python313(), &["check"])
        .env("TOOWEAK_VERDICTS", "verdicts")
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "shop.py:2: mutation not noticed by the tests\n  -        return 1\n  + TWK005 return None\n  \
         run by tests/test_shop.py::test_path\n",
        "a finding and no result"
    );
    let last = last_line(&out);
    assert!(
        last.starts_with("error: cannot write the verdicts file verdicts: ")
            && last.ends_with("; the findings above stand"),
        "{last}"
    );
}

#[test]
fn a_last_run_that_hangs_is_not_called_a_signal() {
    let tests = "import pathlib\nimport time\n\nfrom shop import path\n\n\ndef test_path():\n    \
                 if not pathlib.Path('data.txt').exists():\n        time.sleep(60)\n    name = path()\n    \
                 if name is None:\n        pathlib.Path('data.txt').unlink()\n    assert name == 'data.txt'\n";
    let dir = shop("def path():\n    return 'data.txt'\n", tests, false);
    let out = tooweak(dir.path(), &["check"]);
    assert_eq!(
        last_line(&out),
        "error: the check does not count: the tests passed before it but timed out after it, \
         without any mutation"
    );
    assert_eq!(text(&out.stdout), "");
}

// The first line of code is a finding; a mutation of the second one deletes what the tests need.
#[test]
fn an_error_after_a_finding_says_that_the_finding_stands() {
    let code = format!("def spare():\n    return 1\n\n\n{PATH}");
    let tests = LOSES_DATA.replace("import path\n", "import path, spare\n") + "    spare()\n";
    let dir = shop(&code, &tests, false);
    let out = tooweak(dir.path(), &["check"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(text(&out.stdout).starts_with("shop.py:2: "));
    assert!(
        last_line(&out).ends_with(&format!("{DAMAGE}; the findings above stand")),
        "{}",
        last_line(&out)
    );
}

#[test]
fn an_error_of_pytest_comes_after_at_most_five_lines_of_its_output() {
    let above = "(its output is above)\n";
    let import = "from shop import missing\n";
    let error = "E   ImportError: cannot import name 'missing' from 'shop' (";
    for (files, reason) in [
        (&[("tests/test_shop.py", import)][..], "tests/test_shop.py"),
        (&[("tests/test_bad.py", import)][..], "tests/test_bad.py"),
    ] {
        let dir = shop(PATH, LOSES_DATA, true);
        for (name, text) in files {
            write(dir.path(), name, text);
        }
        let out = tooweak(dir.path(), &["check"]);
        let stderr = text(&out.stderr);
        assert!(stderr.starts_with(error), "{stderr}");
        assert_eq!(stderr.lines().count(), 2, "{stderr}");
        assert!(
            stderr.ends_with(&format!(
                "\nerror: nothing was checked: pytest could not collect {reason} {above}"
            )),
            "{stderr}"
        );
    }
    let ends = "import os\n\n\ndef test_a():\n    os._exit(5)\n";
    let out = tooweak(shop(PATH, ends, true).path(), &["check"]);
    let stderr = text(&out.stderr);
    assert_eq!(stderr.lines().count(), 6, "{stderr}");
    assert!(
        stderr.ends_with(&format!(
            "\ntests/test_shop.py\nerror: nothing was checked: the test command ended with exit \
             code 5 before pytest finished a session {above}"
        )),
        "{stderr}"
    );
}

#[test]
fn a_mistake_on_the_command_line_takes_one_line() {
    let out = tooweak(Path::new("."), &["check", "--fast"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        "error: unknown option `--fast`; see `tooweak --help`\n"
    );
}

#[test]
fn a_test_command_that_does_not_start_names_the_setting() {
    let dir = shop(PATH, LOSES_DATA, true);
    write(
        dir.path(),
        "pyproject.toml",
        "[tool.tooweak]\npytest = [\"no-such-command\"]\n",
    );
    assert_eq!(
        text(&tooweak(dir.path(), &["check"]).stderr),
        "error: cannot run `no-such-command`: No such file or directory (os error 2); set the test \
         command as `pytest = [...]` in `[tool.tooweak]`\n"
    );
}

/// The stderr of `tooweak` whose stdout nobody reads. The shell makes the pipe: on macOS one made here
/// can leak into the processes of other tests, which keep it open.
fn with_closed_stdout(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("/bin/sh")
        .args(["-c", "\"$0\" \"$@\" | true", env!("CARGO_BIN_EXE_tooweak")])
        .args(args)
        .current_dir(dir)
        .env("PATH", path_with(python313()))
        .env_remove("PYTHONPATH")
        .env_remove("PYTEST_ADDOPTS")
        .output()
        .expect("the shell runs");
    text(&out.stderr)
}

#[test]
fn a_closed_stdout_is_named() {
    // Runs the tests once, so it does not end before `true` does.
    let dir = shop(PATH, LOSES_DATA, true);
    assert!(
        with_closed_stdout(dir.path(), &["check", "tests"])
            .ends_with("error: cannot write to stdout: Broken pipe (os error 32)\n")
    );
}

#[test]
fn diff_names_a_history_without_a_common_commit() {
    let dir = shop(PATH, LOSES_DATA, true);
    let dir = dir.path();
    git(dir, &["init", "--quiet", "-b", "main"]);
    git(dir, &["commit", "--quiet", "--allow-empty", "-m", "a"]);
    git(dir, &["switch", "--quiet", "--orphan", "other"]);
    git(dir, &["commit", "--quiet", "--allow-empty", "-m", "b"]);
    assert_eq!(
        text(&tooweak(dir, &["check", "--diff", "main"]).stderr),
        "error: `git merge-base main HEAD` failed: main and HEAD have no common commit\n"
    );
}

#[test]
fn an_error_of_git_that_takes_several_lines_stands_above_ours() {
    let project = project();
    let git = project.path().join("bin/git");
    write(
        project.path(),
        "bin/git",
        "#!/bin/sh\necho 'fatal: dubious ownership' >&2\necho 'Add an exception' >&2\nexit 128\n",
    );
    fs::set_permissions(&git, std::os::unix::fs::PermissionsExt::from_mode(0o755)).expect("set");
    let out = command(
        project.path(),
        &project.path().join("bin"),
        &["check", "--diff", "main"],
    )
    .output()
    .expect("tooweak runs");
    assert_eq!(
        text(&out.stderr),
        "fatal: dubious ownership\nAdd an exception\n\
         error: `git rev-parse --show-toplevel` failed (its output is above)\n"
    );
}

#[test]
fn only_a_line_of_tooweak_itself_replaces_the_output_of_pytest() {
    let test = "import os\n\n\ndef test_a():\n    \
                os.write(2, b'\\nlog ERROR: tooweak: ignored\\nERROR: tooweaker\\nthe database is offline\\n')\n    \
                os._exit(7)\n";
    let out = command(shop(PATH, test, false).path(), python313(), &["check"])
        .env("PYTEST_ADDOPTS", "-s")
        .output()
        .expect("tooweak runs");
    let stderr = text(&out.stderr);
    assert!(
        stderr.ends_with(
            "the database is offline\nerror: nothing was checked: the test command ended with exit code 7 \
             before pytest finished a session (its output is above)\n"
        ),
        "{stderr}"
    );
}

#[test]
fn a_changed_constant_and_a_skipped_file_in_the_last_line() {
    let test = "from lib import fee\n\n\ndef test_fee():\n    assert fee(1) == 5\n";
    let project = library(&[("tests/test_lib.py", test)]);
    let dir = project.path();
    edit(dir, "src/lib.py", "x + 1", "x + 4  # !TWK005");
    let code = fs::read_to_string(dir.join("src/lib.py")).expect("readable");
    write(dir, "src/lib.py", &(code + "\n\nLIMIT = 10 * 60\n"));
    let (code, printed, verdicts) = in_order(dir, &[]);
    assert_eq!(printed, "ok: 1 mutation, noticed by the tests\n");
    assert_eq!(code, Some(0));
    assert!(
        verdicts.ends_with("src/lib.py:9:12 TWK006 unexecuted\n"),
        "{verdicts}"
    );
    write(dir, "src/bad.py", "def f(:\n");
    let (code, printed, _) = in_order(dir, &["--diff-only"]);
    assert!(
        printed.ends_with("\n1 mutation in changed code, noticed by the tests; 1 file skipped\n"),
        "{printed}"
    );
    assert_eq!(code, Some(0));
    fs::remove_file(dir.join("src/bad.py")).expect("removed");
    write(dir, "src/limits.py", "DAY = 24 * 60\n");
    let (_, printed, _) = in_order(dir, &["src/limits.py", "--diff-only"]);
    assert!(
        printed.ends_with("nothing was checked: the mutation runs only at import, not in a test\n"),
        "{printed}"
    );
}

// No test runs the changed function, which the line about the changed code says before the rest.
#[test]
fn diff_says_that_no_test_ran_the_changed_code_before_the_rest() {
    let test = "from lib import fee\n\n\ndef test_fee():\n    assert fee(1) == 2\n";
    let project = library(&[]);
    let dir = project.path();
    write(dir, "tests/test_lib.py", test);
    let new = "def new(x):\n    if x > 1:\n        return x + 1\n    return x * 2  # !TWK005\n";
    write(dir, "src/new.py", new);
    let (code, printed, _) = in_order(dir, &[]);
    assert!(
        printed.contains(
            "changed code: 4 mutations, 4 not run by any test; next, 2 more in other code that new \
             or changed tests run\n"
        ),
        "{printed}"
    );
    assert!(
        printed.ends_with("\n6 mutations: 4 in changed code not run by any test, 2 noticed\n"),
        "{printed}"
    );
    assert_eq!(code, Some(0));
}

// With two jobs the second mutation, which ends the session at once, has its answer while the first hangs.
#[test]
fn an_interrupted_check_says_which_mutations_got_no_answer() {
    let code = "def slow(n):\n    return n\n\n\ndef ends(n):\n    return n\n";
    let tests = "import os\nimport pathlib\nimport time\n\nfrom shop import ends, slow\n\n\n\
                 def test_slow():\n    if slow(1) is None:\n        \
                 pathlib.Path('hangs').touch()\n        time.sleep(60)\n\n\n\
                 def test_ends():\n    if ends(1) is None:\n        \
                 while not pathlib.Path('hangs').exists():\n            time.sleep(0.01)\n        \
                 pathlib.Path('ended').touch()\n        os._exit(3)\n";
    let dir = shop(code, tests, false);
    let child = command(
        dir.path(),
        python313(),
        &["check", "--jobs", "2", "shop.py"],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("tooweak starts");
    let started = Instant::now();
    while !dir.path().join("ended").exists() {
        assert!(started.elapsed() < Duration::from_secs(60), "no answer");
        thread::sleep(Duration::from_millis(20));
    }
    thread::sleep(Duration::from_millis(500));
    let sent = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success());
    let out = child.wait_with_output().expect("tooweak ends");
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("no reliable answer for 1 mutation, pytest did not finish its session (")
            && stderr.ends_with("): shop.py:6\nerror: interrupted, the check is not finished\n"),
        "{stderr}"
    );
}

#[test]
fn tests_that_were_collected_but_did_not_run_are_not_called_missing() {
    let dir = shop(PATH, LOSES_DATA, false);
    let out = command(dir.path(), python313(), &["check"])
        .env("PYTEST_ADDOPTS", "--collect-only")
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        last_line(&out),
        "error: nothing was checked: pytest collected tests but ran none (its output is above)"
    );
}

// The second mutation makes `test_a` skip itself; `test_b`, skipped before, then passes.
#[test]
fn a_bracket_in_the_path_of_a_test_is_not_the_start_of_its_parameters() {
    let test = "import pathlib\n\nimport pytest\nfrom shop import one, two\n\n\ndef test_a():\n    \
                two()\n    if pathlib.Path('swapped').exists():\n        pytest.skip()\n    \
                if one() is None:\n        pathlib.Path('swapped').touch()\n        assert False\n\n\n\
                def test_b():\n    if not pathlib.Path('swapped').exists():\n        pytest.skip()\n\n\n\
                def test_c():\n    two()\n";
    let code = "def two():\n    return 2\n\n\ndef one():\n    return 1\n";
    for path in ["tests/test_m.py", "tests[unit]/test_m.py"] {
        let dir = modules(&[("shop.py", code), (path, test)]);
        write(
            dir.path(),
            "pyproject.toml",
            "[tool.pytest.ini_options]\npythonpath = [\".\"]\n\n[tool.tooweak]\nfast-mode = false\n",
        );
        let out = tooweak(dir.path(), &["check", "shop.py"]);
        assert_eq!(
            text(&out.stdout),
            "shop.py:2: mutation not noticed by the tests\n  -        return 2\n  + TWK005 return None\n",
            "two functions run the line"
        );
        assert!(
            last_line(&out).contains(&format!(" did not run after it: {path}::test_a;")),
            "{}",
            last_line(&out)
        );
    }
}

// The second mutation hangs, so the finding on the first line must not wait for its answer.
#[test]
fn a_finding_is_printed_before_the_next_line_has_an_answer() {
    let code = "def one():\n    return 1\n\n\ndef two():\n    return 2\n";
    let test = "import pathlib\nimport time\n\nfrom shop import one, two\n\n\ndef test_both():\n    \
                one()\n    if two() is None:\n        pathlib.Path('hangs').touch()\n        time.sleep(60)\n";
    for jobs in ["1", "2"] {
        let dir = shop(code, test, false);
        let log = dir.path().join("log");
        let mut child = command(
            dir.path(),
            python313(),
            &["check", "--jobs", jobs, "shop.py"],
        )
        .stdout(fs::File::create(&log).expect("created"))
        .stderr(Stdio::null())
        .spawn()
        .expect("tooweak starts");
        let started = Instant::now();
        while !dir.path().join("hangs").exists() {
            assert!(started.elapsed() < Duration::from_secs(60), "no hang");
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_secs(2));
        let printed = fs::read_to_string(&log).expect("readable");
        let ended = child.try_wait().expect("asked").is_some();
        let sent = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(sent.success());
        child.wait().expect("tooweak ends");
        assert!(
            !ended && printed.starts_with("shop.py:2: "),
            "--jobs {jobs}: {printed}"
        );
    }
}

#[test]
fn a_finding_that_cannot_be_printed_does_not_hide_the_mutations_without_an_answer() {
    let code = "def one():\n    return 1\n\n\ndef ends():\n    return 2\n";
    let test = "import os\n\nfrom shop import ends, one\n\n\ndef test_both():\n    one()\n    \
                if ends() is None:\n        os._exit(3)\n";
    let dir = shop(code, test, false);
    let stderr = with_closed_stdout(dir.path(), &["check", "--jobs", "2", "shop.py"]);
    assert!(
        stderr.contains("no reliable answer for 1 mutation, pytest did not finish its session (")
            && stderr.ends_with(
                ": shop.py:6\nerror: cannot write to stdout: Broken pipe (os error 32)\n"
            ),
        "{stderr}"
    );
}

#[test]
fn a_file_with_carriage_returns_alone_shows_its_lines() {
    let test = "from shop import one\n\n\ndef test_one():\n    one()\n";
    for end in ["\r", "\r\n"] {
        let dir = shop(&format!("def one():{end}    return 1{end}"), test, false);
        let stdout = text(&tooweak(dir.path(), &["check", "shop.py"]).stdout);
        assert!(
            stdout.contains("\n  -        return 1\n  + TWK005 return None\n"),
            "{end:?}: {stdout}"
        );
    }
}

// Nobody reads stderr at first, so the warnings about so many files fill the pipe and the check waits.
#[test]
fn an_interrupt_while_warnings_are_printed_takes_the_result_back() {
    let dir = shop(PATH, LOSES_DATA, false);
    for number in 0..1500 {
        write(dir.path(), &format!("bad/file_{number}.py"), "def f(:\n");
    }
    write(
        dir.path(),
        "shop.py",
        "def path():\n    return 'data.txt'  # !TWK005\n",
    );
    let own = tempfile::tempdir().expect("a temp dir");
    let verdicts = own.path().join("verdicts");
    let mut child = command(dir.path(), python313(), &["check"])
        .env("TOOWEAK_VERDICTS", &verdicts)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tooweak starts");
    let mut stderr = child.stderr.take().expect("piped");
    let mut first = [0; 9];
    std::io::Read::read_exact(&mut stderr, &mut first).expect("a warning");
    assert_eq!(&first, b"warning: ");
    let sent = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success());
    thread::sleep(Duration::from_millis(200));
    let rest = std::io::read_to_string(stderr).expect("UTF-8");
    let out = child.wait_with_output().expect("tooweak ends");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(text(&out.stdout), "");
    assert!(
        rest.ends_with("\nerror: interrupted, the check is not finished\n"),
        "{}",
        rest.lines().last().unwrap_or_default()
    );
    assert!(!verdicts.exists(), "the verdicts of an interrupted check");
}

#[test]
fn a_check_that_does_not_count_still_names_the_files_it_skipped() {
    let dir = shop(PATH, LOSES_DATA, false);
    write(dir.path(), "bad.py", "def f(:\n");
    let stderr = text(&tooweak(dir.path(), &["check"]).stderr);
    let (warning, error) = stderr.split_once('\n').expect("two lines");
    assert!(
        warning.starts_with("warning: bad.py skipped: line 1: "),
        "{stderr}"
    );
    assert!(
        error.starts_with("error: the check does not count: "),
        "{stderr}"
    );
}

#[test]
fn the_times_say_why_fast_mode_is_off_and_stand_in_every_finished_check() {
    let test = "from lib import fee\n\n\ndef test_fee():\n    assert fee(1) == 2\n";
    let project = library(&[("tests/test_lib.py", test)]);
    let dir = project.path();
    let off = |args: &[&str]| {
        let times = times(&timed(dir, args));
        let (_, why) = times.split_once("; fast mode off: ").unwrap_or_default();
        why.to_owned()
    };
    assert_eq!(off(&["check"]), "");
    assert_eq!(off(&["check", "--jobs", "2"]), "`--jobs` is above 1");
    let nothing = times(&timed(dir, &["check", "--diff", "main"]));
    assert!(
        nothing.starts_with("times: baseline 0.0s, 0 mapped runs 0.0s, 0 confirmation runs 0.0s, "),
        "{nothing}"
    );
    write(dir, "src/lib.py", "def fee(x):\n    return 1 + x\n");
    assert_eq!(
        off(&["check", "--diff", "main", "--diff-only"]),
        "only changed code is checked"
    );
    set_forks(dir, false);
    assert_eq!(off(&["check"]), "`fast-mode = false`");
}

/// Two functions, each with a test. The second test also depends on the process it runs in, as one that
/// measures memory does: with the mutation it fails in a fork and passes in a new process.
fn near_a_limit(fast: bool) -> TempDir {
    let code = "def add(a, b):\n    return a + b\n\n\ndef area(a, b):\n    size = a * b\n    return size\n";
    let tests = "import os\n\nfrom shop import add, area\n\nCOLLECTED_IN = os.getpid()\n\n\n\
                 def test_add():\n    assert add(2, 3) == 5\n\n\n\
                 def test_area():\n    more = 0 if os.getpid() == COLLECTED_IN else 5\n    \
                 assert area(6, 2) + more not in (3 + 5, None)\n";
    shop(code, tests, fast)
}

#[test]
fn an_old_tests_file_that_cannot_be_removed_stops_the_check_before_any_test() {
    let dir = near_a_limit(false);
    write(dir.path(), "verdicts.tests/kept", "");
    let out = command(dir.path(), python313(), &["check"])
        .env("TOOWEAK_VERDICTS", "verdicts")
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    let error = last_line(&out);
    assert!(
        error.starts_with("error: cannot write the verdicts file verdicts.tests: "),
        "{error}"
    );
    assert_eq!(text(&out.stdout), "", "tests ran");
}

#[test]
fn the_file_next_to_the_verdicts_names_the_test_that_noticed_each_mutation() {
    let add = "shop.py:2:12 TWK005 tests/test_shop.py::test_add\n\
               shop.py:2:14 TWK006 tests/test_shop.py::test_add\n";
    let area = "shop.py:6:14 TWK006 tests/test_shop.py::test_area\n";
    let none = "shop.py:7:12 TWK005 tests/test_shop.py::test_area\n";
    for (fast, tests) in [
        (true, [add, area, none].concat()),
        (false, [add, none].concat()),
    ] {
        let dir = near_a_limit(fast);
        let check = || {
            command(dir.path(), python313(), &["check"])
                .env("TOOWEAK_VERDICTS", "verdicts")
                .output()
                .expect("tooweak runs")
        };
        let out = check();
        let named = fs::read_to_string(dir.path().join("verdicts.tests")).expect("the tests");
        assert_eq!(named, tests, "fast mode {fast}: {}", text(&out.stderr));
        write(
            dir.path(),
            "tests/test_shop.py",
            "def test_red():\n    assert False\n",
        );
        assert_eq!(check().status.code(), Some(2));
        for left in ["verdicts", "verdicts.tests", "verdicts.partial"] {
            assert!(
                !dir.path().join(left).exists(),
                "a failed check leaves {left}"
            );
        }
    }
}

#[test]
fn verdicts_that_cannot_be_published_leave_no_tests_file() {
    // The tests take away what the check still has to rename or put a directory in its way.
    for (harm, path) in [
        (
            "pathlib.Path('verdicts.partial').unlink(missing_ok=True)",
            "verdicts",
        ),
        (
            "pathlib.Path('verdicts.tests').mkdir(exist_ok=True)",
            "verdicts.tests",
        ),
    ] {
        let tests = format!(
            "import pathlib\n\nfrom shop import path\n\n\ndef test_path():\n    {harm}\n    \
             assert path() == 'data.txt'\n"
        );
        let dir = shop(PATH, &tests, false);
        let out = command(dir.path(), python313(), &["check"])
            .env("TOOWEAK_VERDICTS", "verdicts")
            .output()
            .expect("tooweak runs");
        assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
        let error = format!("error: cannot write the verdicts file {path}: ");
        assert!(last_line(&out).starts_with(&error), "{}", last_line(&out));
        for left in ["verdicts", "verdicts.tests", "verdicts.partial"] {
            assert!(!dir.path().join(left).is_file(), "{path}: {left} is left");
        }
    }
}

// Lines that only a child process runs are not mapped, so the run of the other tests notices this one.
#[test]
fn a_test_that_noticed_a_mutation_through_a_child_process_is_named() {
    let tests = "import subprocess\nimport sys\n\nimport shop\n\n\n\
                 def test_runs_it():\n    shop.one()\n\n\n\
                 def test_child():\n    code = 'import shop; assert shop.one() == 1'\n    \
                 subprocess.run([sys.executable, '-c', code], check=True)\n";
    for fast in [true, false] {
        let dir = shop("def one():\n    return 1\n", tests, fast);
        let out = command(dir.path(), python313(), &["check"])
            .env("TOOWEAK_VERDICTS", "verdicts")
            .output()
            .expect("tooweak runs");
        let named = fs::read_to_string(dir.path().join("verdicts.tests")).unwrap_or_default();
        assert_eq!(
            named,
            "shop.py:2:12 TWK005 tests/test_shop.py::test_child\n",
            "fast mode {fast}: {}",
            text(&out.stderr)
        );
    }
}

#[test]
fn fast_mode_works_under_a_temporary_directory_of_eighty_characters() {
    let dir = shop(
        PATH,
        "from shop import path\n\n\ndef test_path():\n    assert path() == 'data.txt'\n",
        true,
    );
    // Not under the temporary directory of the machine, which may be long already.
    let base = tempfile::tempdir_in("/tmp").expect("a temp dir");
    let base = base.path().canonicalize().expect("a real path");
    let long = base.join("x".repeat(79 - base.as_os_str().len()));
    fs::create_dir(&long).expect("a directory is created");
    let out = command(dir.path(), python313(), &["check"])
        .env("TMPDIR", &long)
        .env("TOOWEAK_VERDICTS", "verdicts")
        .output()
        .expect("tooweak runs");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(!times(&out).contains("fast mode off"), "{}", times(&out));
}
