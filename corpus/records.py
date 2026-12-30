"""
The pinned records of the public corpus, read from `corpus.json` and `locks/`, and the records a run takes.

A record is one public project at one approved pull request: the merge commit is the head, its first
parent the base. Its lock lists every package of the test environment as a hashed PyPI version.
"""

from __future__ import annotations

import hashlib
import json
import re
from dataclasses import dataclass, fields
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
SHA = re.compile(r"[0-9a-f]{40}")
PINNED = re.compile(r"[A-Za-z0-9._-]+(\[[^\]]*\])?==[^\s;\\]+( ; [^\\]+)? \\")
ROLES = ("reference", "random")
KINDS = ("tests", "mixed", "code")
SETS = ("reference", "random", "full")


def slug(repository: str) -> str:
    return re.sub(r"[^a-z0-9]", "-", repository.lower())


class Invalid(Exception):
    """A corpus file that breaks the rules of the corpus."""


@dataclass(frozen=True)
class Record:
    """One project at one pull request."""

    repository: str
    role: str
    kind: str
    pull: int
    base: str
    head: str
    passed: int
    passed_ids: str
    holdout: bool = False  # chosen after the rules were tuned on the others, so its findings can check them
    root: Path = HERE

    @property
    def slug(self) -> str:
        return slug(self.repository)

    @property
    def volume(self) -> str:
        return f"corpus-{self.slug}"

    @property
    def lock(self) -> Path:
        return self.root / "locks" / f"{self.slug}.txt"


def checked(item: dict[str, Any], root: Path) -> Record:
    name = item.get("repository", "?")
    wanted = {field.name for field in fields(Record)} - {"root"}
    if item.keys() | {"holdout"} != wanted:
        missing = [f"missing {key}" for key in sorted(wanted - item.keys() - {"holdout"})]
        unknown = [f"unknown {key}" for key in sorted(item.keys() - wanted)]
        raise Invalid(f"{name}: fields differ: {', '.join(missing + unknown)}")
    record = Record(**item, root=root)
    for key in ("base", "head"):
        if not SHA.fullmatch(getattr(record, key)):
            raise Invalid(f"{name}: {key} is not a full SHA")
    if record.role not in ROLES:
        raise Invalid(f"{name}: unknown role {record.role}")
    if record.kind not in KINDS:
        raise Invalid(f"{name}: unknown kind {record.kind}")
    if not isinstance(record.holdout, bool):
        raise Invalid(f"{name}: holdout is not true or false")
    if record.holdout and record.role == "reference":
        raise Invalid(f"{name}: a reference record cannot be held out")
    if record.passed < 50:
        raise Invalid(f"{name}: fewer than 50 passed tests")
    if not record.lock.is_file():
        raise Invalid(f"{name}: no lock file {record.lock.relative_to(root)}")
    lines = record.lock.read_text(encoding="utf-8").splitlines()
    for number, line in enumerate(lines):
        if not line or line.startswith((" ", "#")):
            continue
        if line.endswith(" \\") and not PINNED.fullmatch(line):
            raise Invalid(f"{name}: not a pinned PyPI package: {line}")
        following = lines[number + 1] if number + 1 < len(lines) else ""
        if not line.endswith(" \\") or "--hash=sha256:" not in following:
            raise Invalid(f"{name}: {line.removesuffix(' \\')} has no hash")
    return record


def load(path: Path = HERE / "corpus.json") -> list[Record]:
    records = [checked(item, path.parent) for item in json.loads(path.read_text(encoding="utf-8"))]
    seen: set[str] = set()
    for record in records:
        if record.repository.lower() in seen:
            raise Invalid(f"{record.repository} is listed twice")
        seen.add(record.repository.lower())
    roles = [record.role for record in records]
    if (roles.count("reference"), roles.count("random")) != (5, 25):
        raise Invalid(
            f"the corpus needs 5 reference and 25 random records, "
            f"not {roles.count('reference')} and {roles.count('random')}"
        )
    return records


def results(path: Path) -> Path:
    """Return the directory of record files that `path` stands for: the attempt a run used, or `path` itself."""
    summary = path / "run.json"
    return path / json.loads(summary.read_text(encoding="utf-8"))["used"] if summary.is_file() else path


def chosen(records: list[Record], name: str, commit: str) -> list[Record]:
    """Return the records of the set `name`; the random five are the lowest hashes of `<commit>:<repository>`."""
    if name == "full":
        return records
    if name == "reference":
        return [record for record in records if record.role == "reference"]
    rest = [record for record in records if record.role == "random"]
    return sorted(rest, key=lambda record: hashlib.sha256(f"{commit}:{record.repository}".encode()).hexdigest())[:5]
