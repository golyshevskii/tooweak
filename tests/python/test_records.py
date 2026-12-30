from __future__ import annotations

import json
from dataclasses import replace
from pathlib import Path

import pytest
from records import Invalid, chosen, load

LOCK = "editables==0.6 \\\n    --hash=sha256:" + "1" * 64 + "\n"


def record(number: int, role: str = "random", **changes: object) -> dict[str, object]:
    return {
        "repository": f"owner/project-{number}",
        "role": role,
        "kind": "tests",
        "pull": number,
        "base": "a" * 40,
        "head": "b" * 40,
        "passed": 60,
        "passed_ids": "0" * 16,
        **changes,
    }


def valid_records() -> list[dict[str, object]]:
    return [record(number, "reference") for number in range(5)] + [record(number) for number in range(5, 30)]


def write(tmp_path: Path, records: list[dict[str, object]], lock: str = LOCK) -> Path:
    (tmp_path / "locks").mkdir(exist_ok=True)
    for item in records:
        name = str(item["repository"]).lower().replace("/", "-")
        (tmp_path / "locks" / f"{name}.txt").write_text(lock)
    path = tmp_path / "corpus.json"
    path.write_text(json.dumps(records))
    return path


def test_the_committed_corpus_is_complete() -> None:
    records = load()
    assert [item.role for item in records].count("reference") == 5
    assert len(records) == 30
    assert all(item.lock.is_file() for item in records)


def test_a_valid_corpus_loads(tmp_path: Path) -> None:
    records = load(write(tmp_path, valid_records()))
    assert records[0].volume == "corpus-owner-project-0"
    assert records[0].lock == tmp_path / "locks" / "owner-project-0.txt"


def test_only_a_record_marked_so_is_held_out(tmp_path: Path) -> None:
    records = valid_records()
    records[9]["holdout"] = True
    assert [item.repository for item in load(write(tmp_path, records)) if item.holdout] == ["owner/project-9"]


@pytest.mark.parametrize(
    ("index", "changes", "message"),
    [
        (3, {"head": "b" * 12}, "owner/project-3: head is not a full SHA"),
        (3, {"base": "A" * 40}, "owner/project-3: base is not a full SHA"),
        (7, {"repository": "OWNER/Project-2"}, "OWNER/Project-2 is listed twice"),
        (7, {"role": "holdout"}, "owner/project-7: unknown role holdout"),
        (7, {"kind": "docs"}, "owner/project-7: unknown kind docs"),
        (7, {"holdout": "false"}, "owner/project-7: holdout is not true or false"),
        (7, {"holdout": None}, "owner/project-7: holdout is not true or false"),
        (2, {"holdout": True}, "owner/project-2: a reference record cannot be held out"),
        (7, {"passed": 49}, "owner/project-7: fewer than 50 passed tests"),
    ],
)
def test_a_wrong_record_is_named(tmp_path: Path, index: int, changes: dict[str, object], message: str) -> None:
    records = valid_records()
    records[index] = {**records[index], **changes}
    with pytest.raises(Invalid) as error:
        load(write(tmp_path, records))
    assert str(error.value) == message


def test_an_unknown_or_missing_field_is_named(tmp_path: Path) -> None:
    records = valid_records()
    records[1] = {**records[1], "stars": 10}
    del records[1]["pull"]
    with pytest.raises(Invalid, match=r"^owner/project-1: fields differ: missing pull, unknown stars$"):
        load(write(tmp_path, records))


def test_a_wrong_split_of_roles_is_refused(tmp_path: Path) -> None:
    records = valid_records()
    with pytest.raises(Invalid, match=r"^the corpus needs 5 reference and 25 random records, not 5 and 24$"):
        load(write(tmp_path, records[:-1]))
    records[0]["role"] = "random"
    with pytest.raises(Invalid, match=r"^the corpus needs 5 reference and 25 random records, not 4 and 26$"):
        load(write(tmp_path, records))


def test_a_missing_lock_is_named(tmp_path: Path) -> None:
    path = write(tmp_path, valid_records())
    (tmp_path / "locks" / "owner-project-9.txt").unlink()
    with pytest.raises(Invalid, match=r"^owner/project-9: no lock file locks/owner-project-9.txt$"):
        load(path)


@pytest.mark.parametrize(
    "line",
    [
        "strict-no-cover @ git+https://github.com/owner/strict-no-cover@" + "c" * 40 + " \\",
        "editables>=0.6 \\",
        "-e . \\",
    ],
)
def test_a_dependency_outside_pypi_or_not_pinned_is_named(tmp_path: Path, line: str) -> None:
    path = write(tmp_path, valid_records(), LOCK + line + "\n    --hash=sha256:" + "2" * 64 + "\n")
    with pytest.raises(Invalid) as error:
        load(path)
    assert str(error.value) == f"owner/project-0: not a pinned PyPI package: {line}"


def test_a_lock_without_hashes_is_named(tmp_path: Path) -> None:
    with pytest.raises(Invalid, match=r"^owner/project-0: editables==0.6 has no hash$"):
        load(write(tmp_path, valid_records(), "editables==0.6\n"))


def test_the_reference_set_is_the_five_reference_records_and_full_is_all() -> None:
    records = load()
    assert chosen(records, "reference", "") == [item for item in records if item.role == "reference"]
    assert chosen(records, "full", "") == records


def test_one_commit_always_gives_the_same_random_five_without_the_reference() -> None:
    records = load()
    first = chosen(records, "random", "1" * 40)
    assert first == chosen(records, "random", "1" * 40)
    assert len(first) == 5
    assert {item.role for item in first} == {"random"}
    assert len({tuple(chosen(records, "random", str(digit) * 40)) for digit in range(10)}) > 1


def test_the_random_five_of_a_commit_are_pinned() -> None:
    names = [item.repository for item in chosen(load(), "random", "0" * 40)]
    assert names == PINNED


PINNED = [
    "pallets/click",
    "encode/django-rest-framework",
    "agronholm/typeguard",
    "alpacahq/alpaca-mcp-server",
    "jpadilla/pyjwt",
]


def test_the_ready_mark_changes_with_every_pinned_field_of_a_record(tmp_path: Path) -> None:
    from prepare import key

    item = load(write(tmp_path, valid_records()))[0]
    marks = {key(item)}
    for change in ({"base": "c" * 40}, {"head": "d" * 40}, {"passed": 61}, {"passed_ids": "1" * 16}):
        marks.add(key(replace(item, **change)))
    item.lock.write_text(LOCK + "flit-core==3.12.0 \\\n    --hash=sha256:" + "3" * 64 + "\n")
    marks.add(key(item))
    assert len(marks) == 6
