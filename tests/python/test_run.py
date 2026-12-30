from __future__ import annotations

import json
import subprocess
from pathlib import Path

import pytest
import run
from records import Record
from run import Dirty, commit, differs, findings, outcome

SUMMARY = (
    "checked {checked} mutations: {noticed} noticed by the tests, {missed} not noticed, 0 without a reliable "
    "answer; 1 not executed by any test; baseline 1.0s, 2 mapped runs 3.0s, 1 confirmation runs 0.5s, total 5.0s\n"
)
OLD_FINDING = "src/a.py:{line}: TWK001 the tests passed with this change\n  - {before}\n  + {after}\n  executed by: t\n"
FINDING = "src/a.py:{line}: mutation not noticed by the tests\n  -        {before}\n  + TWK001 {after}\n  run by tests/a.py::t\n"


@pytest.mark.parametrize(
    ("code", "stdout", "expected"),
    [
        (None, "", "stopped"),
        (None, SUMMARY.format(checked=2, noticed=1, missed=1), "stopped"),
        (1, SUMMARY.format(checked=2, noticed=1, missed=1), "contentful"),
        (0, SUMMARY.format(checked=3, noticed=3, missed=0), "contentful"),
        (0, SUMMARY.format(checked=0, noticed=0, missed=0), "empty"),
        (0, "nothing to check: no Python file changed since abc\n", "empty"),
        (0, "ok: 2 mutations, all noticed by the tests (0.6s)\n", "contentful"),
        (0, "1 mutation, noticed by the tests; 1 file skipped (0.6s)\n", "contentful"),
        (
            1,
            FINDING.format(line=2, before="x", after="y") + "1 mutation: 1 not noticed by the tests (1.0s)\n",
            "contentful",
        ),
        (0, "nothing was checked: 42 mutations in changed code, not run by any test (0.2s)\n", "empty"),
        (2, "", "no answer"),
        (2, SUMMARY.format(checked=2, noticed=0, missed=0), "no answer"),
    ],
)
def test_each_exit_gives_its_outcome(code: int | None, stdout: str, expected: str) -> None:
    assert outcome(code, stdout) == expected


@pytest.mark.parametrize("code", [0, 1])
def test_a_finished_run_without_a_summary_is_an_error(code: int) -> None:
    with pytest.raises(ValueError, match="no summary line"):
        outcome(code, "a.py:1: TWK001 the tests passed with this change\n")


def test_each_finding_gets_its_key_and_the_fingerprint_of_its_lines() -> None:
    stdout = (
        FINDING.format(line=2, before="return a < b", after="return a <= b")
        + FINDING.format(line=9, before="return a < b", after="return a <= b")
        + SUMMARY.format(checked=4, noticed=2, missed=2)
    )
    verdicts = "src/a.py:2:12 TWK001 missed\nsrc/a.py:5:1 TWK001 noticed\nsrc/a.py:9:12 TWK001 missed\n"
    first, second = findings(stdout, verdicts)
    assert first.startswith("src/a.py:2:12 TWK001 ")
    assert second.startswith("src/a.py:9:12 TWK001 ")
    assert first.split()[-1] == second.split()[-1]
    assert len(first.split()[-1]) == 12
    other = findings(
        FINDING.format(line=2, before="return a < b", after="return a >= b"), "src/a.py:2:12 TWK001 missed\n"
    )
    assert other[0].split()[-1] != first.split()[-1]


def test_a_finding_has_the_same_fingerprint_as_in_the_output_of_0_8_0() -> None:
    texts = {"line": 2, "before": "return a < b", "after": "return a <= b"}
    old, new = (findings(form.format(**texts), "src/a.py:2:12 TWK001 missed\n") for form in (OLD_FINDING, FINDING))
    assert old == new


@pytest.mark.parametrize("form", [OLD_FINDING, FINDING])
def test_a_path_with_a_space_keeps_its_finding(form: str) -> None:
    stdout = form.format(line=2, before="a < b", after="a <= b").replace("src/a.py", "my code/a.py", 1)
    (line,) = findings(stdout, "my code/a.py:2:12 TWK001 missed\n")
    assert line.startswith("my code/a.py:2:12 TWK001 ")


def test_the_rules_of_a_new_finding_must_match_the_verdicts_one_by_one() -> None:
    stdout = (
        "src/a.py:2: 3 mutations in changed code not noticed by the tests\n  -        a - b\n  + TWK005 None\n"
        "  + TWK006 a + b\n  + TWK006 b\n"
    )
    places = ["src/a.py:2:1 TWK005", "src/a.py:2:7 TWK006", "src/a.py:2:9 TWK006"]
    found = findings(stdout, "".join(f"{place} missed\n" for place in places))
    assert [line.rsplit(" ", 1)[0] for line in found] == places
    places[1:] = ["src/a.py:2:7 TWK005", "src/a.py:2:9 TWK006"]
    with pytest.raises(ValueError, match="the finding at src/a.py:2 is not"):
        findings(stdout, "".join(f"{place} missed\n" for place in places))


def test_each_change_of_a_line_reported_as_one_finding_gets_its_own_fingerprint() -> None:
    stdout = (
        "src/a.py:2: TWK001, TWK003 the tests passed with each change\n  - a < b and c\n  + a <= b and c\n"
        "  + a < b or c\n  + a < b and not c\n  executed by: t\n"
    ) + FINDING.format(line=9, before="return a < b", after="return a <= b")
    places = ["src/a.py:2:1 TWK001", "src/a.py:2:7 TWK003", "src/a.py:2:9 TWK003", "src/a.py:9:12 TWK001"]
    found = findings(stdout, "".join(f"{place} missed\n" for place in places))
    assert [line.rsplit(" ", 1)[0] for line in found] == places
    alone = findings(FINDING.format(line=2, before="a < b and c", after="a <= b and c"), "src/a.py:2:1 TWK001 missed\n")
    assert found[0] == alone[0]
    assert len({line.split()[-1] for line in found}) == 4


def test_verdicts_in_another_order_than_the_changes_of_a_line_are_an_error() -> None:
    stdout = "src/a.py:2: TWK001, TWK003 the tests passed with each change\n  - a\n  + b\n  + c\n  executed by: t\n"
    with pytest.raises(ValueError, match="the finding at src/a.py:2 is not src/a.py:2:7 TWK003, src/a.py:2:1 TWK001"):
        findings(stdout, "src/a.py:2:7 TWK003 missed\nsrc/a.py:2:1 TWK001 missed\n")


def test_a_changed_line_with_a_unicode_line_separator_is_one_change() -> None:
    stdout = FINDING.format(line=2, before='f(True, "a\u2028b")', after='f(False, "a\u2028b")')
    assert len(findings(stdout, "src/a.py:2:3 TWK001 missed\n")) == 1


def test_findings_that_do_not_match_the_verdicts_are_an_error() -> None:
    stdout = FINDING.format(line=3, before="x", after="y")
    with pytest.raises(ValueError, match="1 changes printed, 2 missed in the verdicts"):
        findings(stdout, "src/a.py:3:1 TWK001 missed\nsrc/a.py:4:1 TWK001 missed\n")
    with pytest.raises(ValueError, match="the finding at src/a.py:3 is not src/a.py:4:1 TWK001"):
        findings(stdout, "src/a.py:4:1 TWK001 missed\n")


def git(path: Path, *args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(path), "-c", "user.name=t", "-c", "user.email=t@t", *args],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()


def test_the_commit_of_a_clean_checkout_and_the_refusal_of_a_dirty_one(tmp_path: Path) -> None:
    git(tmp_path, "init", "-q")
    (tmp_path / ".gitignore").write_text("out/\n")
    (tmp_path / "a.py").write_text("x = 1\n")
    git(tmp_path, "add", ".")
    git(tmp_path, "commit", "-qm", "a")
    (tmp_path / "out").mkdir()
    (tmp_path / "out" / "result.json").write_text("{}")
    assert commit(tmp_path) == git(tmp_path, "rev-parse", "HEAD")
    (tmp_path / "a.py").write_text("x = 2\n")
    with pytest.raises(Dirty, match=r"^uncommitted changes in .*: a.py$"):
        commit(tmp_path)
    git(tmp_path, "checkout", "-q", "a.py")
    (tmp_path / "b.py").write_text("")
    with pytest.raises(Dirty, match=r": b.py$"):
        commit(tmp_path)


@pytest.mark.parametrize("code", [0, 1])
def test_a_finished_run_without_a_verdicts_file_is_an_error(code: int) -> None:
    with pytest.raises(ValueError, match=f"exit {code} without a verdicts file"):
        outcome(code, SUMMARY.format(checked=1, noticed=1, missed=0), verdicts=False)


def test_a_stopped_or_unanswered_run_needs_no_verdicts_file() -> None:
    assert outcome(None, "", verdicts=False) == "stopped"
    assert outcome(2, "", verdicts=False) == "no answer"


def record_files(directory: Path, result: str, verdicts: str) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "owner-a.json").write_text(json.dumps({"repository": "owner/a", "outcome": result}))
    (directory / "owner-a.verdicts").write_text(verdicts)


def test_a_record_is_repeated_when_it_differs_from_the_baseline_or_the_accepted_build(tmp_path: Path) -> None:
    item = Record("owner/a", "random", "tests", 1, "a" * 40, "b" * 40, 60, "0" * 16)
    record_files(tmp_path / "baseline", "contentful", "a.py:1:1 TWK001 missed\n")
    record_files(tmp_path / "accepted", "contentful", "a.py:1:1 TWK001 noticed\n")
    record_files(tmp_path / "run", "contentful", "a.py:1:1 TWK001 missed\n")
    assert not differs(item, tmp_path / "run", [tmp_path / "baseline"])
    assert differs(item, tmp_path / "run", [tmp_path / "baseline", tmp_path / "accepted"])
    record_files(tmp_path / "run", "stopped", "a.py:1:1 TWK001 missed\n")
    assert differs(item, tmp_path / "run", [tmp_path / "baseline"])


def test_nothing_is_repeated_after_a_set_missed_its_limit_twice_and_a_repeat_keeps_the_limit(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    calls: list[float | None] = []
    monkeypatch.setattr(run, "differs", lambda *_: True)
    monkeypatch.setattr(run, "attempt", lambda records, tag, binary, out, limit: calls.append(limit) or (1.0, False))
    item = Record("owner/a", "random", "tests", 1, "a" * 40, "b" * 40, 60, "0" * 16)
    assert run.confirm([item], "tag", "sha", tmp_path, tmp_path / "1", 120.0, [], over=True) == []
    assert calls == []
    assert run.confirm([item], "tag", "sha", tmp_path, tmp_path / "1", 120.0, [], over=False) == [item]
    assert calls == [120.0]


class FakeDocker:
    """Answers the Docker commands of `finish` and `attempt` from a script, and records them."""

    def __init__(self, files: dict[str, str], status: str = "0", running: dict[str, list[str]] | None = None) -> None:
        self.files, self.status, self.running = files, status, running or {}
        self.calls: list[tuple[str, ...]] = []

    def __call__(self, *args: str, **_: object) -> subprocess.CompletedProcess[str]:
        self.calls.append(args)
        stdout = ""
        if args[0] == "cp":
            (Path(args[2]) / "out").mkdir()
            for name, text in self.files.items():
                (Path(args[2]) / "out" / name).write_text(text)
        elif args[:3] == ("inspect", "-f", "{{.State.ExitCode}}"):
            stdout = self.status
        elif args[:3] == ("inspect", "-f", "{{.State.Running}}"):
            states = self.running.get(args[3], ["false"])
            stdout = states.pop(0) if len(states) > 1 else states[0]
            if stdout == "error":
                return subprocess.CompletedProcess(args, 1, "", "No such object")
        return subprocess.CompletedProcess(args, 0, stdout, "the container said why")


ITEM = Record("owner/a", "random", "tests", 1, "a" * 40, "b" * 40, 60, "0" * 16)
DONE = {
    "exit": "1 3.50\n",
    "stdout": FINDING.format(line=2, before="x < y", after="x <= y") + SUMMARY.format(checked=2, noticed=1, missed=1),
    "stderr": "",
    "verdicts": "src/a.py:1:1 TWK002 noticed\nsrc/a.py:2:3 TWK001 missed\n",
}


def test_a_finished_run_is_saved_with_its_findings_and_its_container_removed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    fake = FakeDocker(dict(DONE))
    monkeypatch.setattr(run, "docker", fake)
    result = run.finish(ITEM, "box", False, tmp_path, "sha")
    assert result == {
        "repository": "owner/a",
        "outcome": "contentful",
        "exit": 1,
        "seconds": 3.5,
        "binary": "sha",
        "verdicts": True,
    }
    assert json.loads((tmp_path / "owner-a.json").read_text()) == result
    assert (tmp_path / "owner-a.verdicts").read_text() == DONE["verdicts"]
    assert (tmp_path / "owner-a.stdout").read_text() == DONE["stdout"]
    assert (tmp_path / "owner-a.findings").read_text().startswith("src/a.py:2:3 TWK001 ")
    assert ("rm", "-f", "box") in fake.calls


@pytest.mark.parametrize(
    ("status", "missing", "message"),
    [
        ("97", "", "the run failed with 97: the container said why"),
        ("0", "exit", "the run failed with 0"),
        ("0", "verdicts", "exit 1 without a verdicts file"),
    ],
)
def test_a_run_that_did_not_finish_cleanly_is_an_error_and_leaves_no_result(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, status: str, missing: str, message: str
) -> None:
    fake = FakeDocker({key: value for key, value in DONE.items() if key != missing}, status)
    monkeypatch.setattr(run, "docker", fake)
    with pytest.raises(run.Failed, match=message):
        run.finish(ITEM, "box", False, tmp_path, "sha")
    assert not list(tmp_path.iterdir())
    assert ("rm", "-f", "box") in fake.calls


def test_a_stopped_run_keeps_what_it_printed_and_needs_no_exit_code(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(run, "docker", FakeDocker({"stdout": "partial\n"}, "137"))
    assert run.finish(ITEM, "box", True, tmp_path, "sha")["outcome"] == "stopped"
    assert (tmp_path / "owner-a.stdout").read_text() == "partial\n"
    assert not (tmp_path / "owner-a.findings").exists()


def items(count: int) -> list[Record]:
    return [
        Record(f"owner/p{number}", "random", "tests", 1, "a" * 40, "b" * 40, 60, "0" * 16) for number in range(count)
    ]


def test_at_most_five_run_at_once_and_each_is_collected(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    started: list[str] = []
    finished: list[str] = []
    most: list[int] = []

    def start(record: Record, tag: str) -> str:
        started.append(record.slug)
        most.append(len(started) - len(finished))
        return record.slug

    monkeypatch.setattr(run, "start", start)
    monkeypatch.setattr(run, "docker", FakeDocker({}, running={"owner-p0": ["true", "true", "false"]}))
    monkeypatch.setattr(run, "finish", lambda record, name, stopped, out, binary: finished.append(name))
    monkeypatch.setattr(run.time, "sleep", lambda _: None)
    _, over = run.attempt(items(7), "tag", "sha", tmp_path, 120.0)
    assert not over
    assert sorted(finished) == sorted(started) == [f"owner-p{number}" for number in range(7)]
    assert max(most) == 5


def test_at_the_limit_the_runs_are_stopped_and_the_waiting_records_saved_as_stopped(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    clock = iter([0.0, 10.0, 200.0, 200.0])
    fake = FakeDocker({}, running={f"owner-p{number}": ["true"] for number in range(6)})
    stopped: dict[str, bool] = {}
    monkeypatch.setattr(run, "start", lambda record, tag: record.slug)
    monkeypatch.setattr(run, "docker", fake)
    monkeypatch.setattr(run, "finish", lambda record, name, was, out, binary: stopped.update({name: was}))
    monkeypatch.setattr(run.time, "sleep", lambda _: None)
    monkeypatch.setattr(run.time, "monotonic", lambda: next(clock))
    seconds, over = run.attempt(items(6), "tag", "sha", tmp_path, 120.0)
    assert (seconds, over) == (200.0, True)
    assert stopped == {f"owner-p{number}": True for number in range(5)}
    assert {call[1] for call in fake.calls if call[0] == "kill"} == set(stopped)
    assert json.loads((tmp_path / "owner-p5.json").read_text())["outcome"] == "stopped"


def test_a_failure_while_collecting_removes_the_containers_still_running(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    fake = FakeDocker({}, running={"owner-p0": ["false"], "owner-p1": ["true"], "owner-p2": ["true"]})

    def finish(record: Record, name: str, stopped: bool, out: Path, binary: str) -> None:
        raise run.Failed("broken")

    monkeypatch.setattr(run, "start", lambda record, tag: record.slug)
    monkeypatch.setattr(run, "docker", fake)
    monkeypatch.setattr(run, "finish", finish)
    monkeypatch.setattr(run.time, "sleep", lambda _: None)
    with pytest.raises(run.Failed):
        run.attempt(items(3), "tag", "sha", tmp_path, None)
    assert {call[2] for call in fake.calls if call[:2] == ("rm", "-f")} == {"owner-p1", "owner-p2"}


def test_a_comparison_directory_written_by_the_runner_is_read_from_the_attempt_it_used(tmp_path: Path) -> None:
    item = Record("owner/a", "random", "tests", 1, "a" * 40, "b" * 40, 60, "0" * 16)
    record_files(tmp_path / "baseline" / "2", "contentful", "a.py:1:1 TWK001 missed\n")
    (tmp_path / "baseline" / "run.json").write_text(json.dumps({"used": "2"}))
    record_files(tmp_path / "run", "contentful", "a.py:1:1 TWK001 missed\n")
    assert not differs(item, tmp_path / "run", [tmp_path / "baseline"])
    record_files(tmp_path / "run", "contentful", "a.py:1:1 TWK001 noticed\n")
    assert differs(item, tmp_path / "run", [tmp_path / "baseline"])


def test_main_exits_2_on_a_missing_binary(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    argv = ["run.py", str(tmp_path / "missing"), "reference", "--out", str(tmp_path / "out")]
    monkeypatch.setattr("sys.argv", argv)
    with pytest.raises(SystemExit) as stop:
        run.main()
    assert stop.value.code == 2


def test_a_container_docker_cannot_inspect_is_an_error_not_an_endless_wait(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    fake = FakeDocker({}, running={"owner-p0": ["error"], "owner-p1": ["true"]})
    monkeypatch.setattr(run, "start", lambda record, tag: record.slug)
    monkeypatch.setattr(run, "docker", fake)
    monkeypatch.setattr(run.time, "sleep", lambda _: None)
    with pytest.raises(run.Failed, match="owner/p0: No such object"):
        run.attempt(items(2), "tag", "sha", tmp_path, None)
    assert {call[2] for call in fake.calls if call[:2] == ("rm", "-f")} == {"owner-p0", "owner-p1"}


def run_script(work: Path, head: str) -> subprocess.CompletedProcess[str]:
    (work / "ready").write_text("mark")
    script = "tooweak() { echo ran; }\n" + run.SCRIPT.replace("/work", str(work))
    return subprocess.run(
        ["bash", "-uo", "pipefail", "-c", script, "run", "base", head, "mark"],
        capture_output=True,
        text=True,
        check=False,
    )


def ignoring_tree(work: Path, *left: str) -> str:
    """Make `work/tree` with a committed `.gitignore`, create the ignored `left` files and return the head."""
    tree = work / "tree"
    tree.mkdir()
    git(tree, "init", "-q")
    (tree / ".gitignore").write_text(
        "__pycache__/\n.pytest_cache/\n.hypothesis/\n.mypy_cache/\n.coverage\n*version.py\nbuild/\n"
    )
    git(tree, "add", ".gitignore")
    git(tree, "commit", "-qm", "one")
    for name in left:
        (tree / name).parent.mkdir(parents=True, exist_ok=True)
        (tree / name).write_text("left")
    return git(tree, "rev-parse", "HEAD")


def test_the_run_script_refuses_a_head_it_cannot_check_out(tmp_path: Path) -> None:
    ignoring_tree(tmp_path)
    assert run_script(tmp_path, "a" * 40).returncode == 98
    assert not (tmp_path / "out" / "stdout").exists()


def test_the_run_script_removes_the_caches_a_run_leaves_and_keeps_generated_version_files(tmp_path: Path) -> None:
    caches = ["pkg/__pycache__/a.pyc", ".pytest_cache/v", ".hypothesis/db", "tests/mypy/.mypy_cache/x", ".coverage"]
    versions = ["src/pkg/_version.py", "src/other/version.py"]
    head = ignoring_tree(tmp_path, *caches, *versions)
    done = run_script(tmp_path, head)
    assert done.returncode == 0, done.stderr
    assert (tmp_path / "out" / "stdout").read_text() == "ran\n"
    assert [name for name in caches if (tmp_path / "tree" / name).exists()] == []
    assert all((tmp_path / "tree" / name).exists() for name in versions)


@pytest.mark.parametrize("other", ["build/lib/a.py", "src/pkg/subversion.py"])
def test_the_run_script_refuses_any_other_ignored_path(tmp_path: Path, other: str) -> None:
    head = ignoring_tree(tmp_path, other, "pkg/__pycache__/a.pyc")
    done = run_script(tmp_path, head)
    assert done.returncode == 98
    assert other in done.stderr
    assert not (tmp_path / "out" / "stdout").exists()


def test_the_run_script_keeps_tracked_files_in_a_cache_directory(tmp_path: Path) -> None:
    ignoring_tree(tmp_path)
    tree = tmp_path / "tree"
    (tree / "tests" / ".hypothesis").mkdir(parents=True)
    (tree / "tests" / ".hypothesis" / "kept").write_text("tracked")
    git(tree, "add", "-f", "tests/.hypothesis/kept")
    git(tree, "commit", "-qm", "two")
    done = run_script(tmp_path, git(tree, "rev-parse", "HEAD"))
    assert done.returncode == 0, done.stderr
    assert (tree / "tests" / ".hypothesis" / "kept").read_text() == "tracked"


def test_the_run_script_stops_when_a_cache_cannot_be_removed(tmp_path: Path) -> None:
    head = ignoring_tree(tmp_path, ".pytest_cache/v/x")
    locked = tmp_path / "tree" / ".pytest_cache"
    locked.chmod(0)
    try:
        done = run_script(tmp_path, head)
    finally:
        locked.chmod(0o755)
    assert done.returncode == 98
    assert "cannot remove the caches of earlier runs" in done.stderr
    assert not (tmp_path / "out" / "stdout").exists()
