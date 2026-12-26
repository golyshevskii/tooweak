"""
Prepares the Docker volume of each corpus record, so that a run only has to start `tooweak`.

Usage: `python corpus/prepare.py [--fresh] [REPOSITORY...]`, every record without names. First both
container modes are probed: if a container could open a private address, the host or the internet
past the proxy, nothing is prepared. Then, for each record:

1. Through the proxy: clone at the head, check that the base is its first parent, fetch the base's
   files for `--diff`, install the lock's wheels by hash. No project code runs.
2. Without a network: install the project itself in editable mode; the tree must stay clean.
3. Without a network: run its tests once; the number and fingerprint of the passed tests must equal
   the pinned ones.

A volume prepared from the same head and lock is kept unless `--fresh`. `CORPUS_PROBES` adds
`host:port` targets to the probe, such as an address of your own network.

Exit code: 0 when every record is ready, 1 when one is not (each named with its reason), 2 when the
probe finds an opening, Docker fails or a name is wrong.
"""

from __future__ import annotations

import argparse
import hashlib
import sys
from concurrent.futures import ThreadPoolExecutor

from boxes import OFFLINE, ONLINE, Failed, box, hold, image, isolated, proxied
from records import Invalid, Record, load

FETCH = """
rm -rf /work/tree /work/venv /work/ready /work/out /work/passed
cat > /work/lock.txt
git clone -q --filter=blob:none --no-checkout "https://github.com/$1" /work/tree
cd /work/tree
git -c advice.detachedHead=false checkout -q "$3" || { echo "cannot check out $3" >&2; exit 3; }
test "$(git rev-parse "$3^1")" = "$2" || { echo "the first parent of $3 is not $2" >&2; exit 3; }
git diff --stat "$2" > /dev/null
uv venv -q --python /usr/local/bin/python3.13 /work/venv
uv pip install -q --python /work/venv/bin/python --only-binary :all: --require-hashes --no-deps -r /work/lock.txt
"""
BUILD = """
cd /work/tree
uv pip install -q --offline --python /work/venv/bin/python --no-deps --no-build-isolation -e .
test -z "$(git status --porcelain)" || { echo "the install changed the tree:"; git status --porcelain; exit 3; } >&2
"""
SUITE = """
cd /work/tree
export PATH=/work/venv/bin:$PATH VIRTUAL_ENV=/work/venv
PYTHONPATH=/opt/plugin PYTEST_PLUGINS=record_passed RECORD_PASSED=/work/passed python -m pytest > /work/suite.log 2>&1 \
  || { tail -n 15 /work/suite.log >&2; exit 3; }
git reset -q --hard && git clean -fdq
found="$(wc -l < /work/passed) $(sha256sum < /work/passed | cut -c1-16)"
test "$found" = "$1 $2" || { echo "passed tests differ: $found, pinned $1 $2" >&2; exit 3; }
echo "$3" > /work/ready
"""


def key(record: Record) -> str:
    """Return the mark of a volume prepared from every pinned field of the record and its lock."""
    pinned = [record.repository, record.base, record.head, str(record.passed), record.passed_ids]
    return hashlib.sha256("\n".join([*pinned, record.lock.read_text(encoding="utf-8")]).encode()).hexdigest()[:16]


def prepare(record: Record, fresh: bool) -> str | None:
    """Prepare one record's volume; return why it is not ready, or None."""
    if not fresh and box(record.volume, OFFLINE, "cat /work/ready 2>/dev/null || true").stdout.strip() == key(record):
        print(f"{record.repository}: ready, kept", flush=True)
        return None
    steps = [
        (
            "fetch",
            ONLINE,
            FETCH,
            (record.repository, record.base, record.head),
            record.lock.read_text(encoding="utf-8"),
        ),
        ("build", OFFLINE, BUILD, (), None),
        ("tests", OFFLINE, SUITE, (str(record.passed), record.passed_ids, key(record)), None),
    ]
    for title, mode, script, args, stdin in steps:
        done = box(record.volume, mode, script, *args, stdin=stdin)
        if done.returncode:
            return f"{title}: {(done.stderr or done.stdout).strip()[-600:]}"
    print(f"{record.repository}: ready, {record.passed} tests passed as pinned", flush=True)
    return None


def main() -> None:
    parser = argparse.ArgumentParser(description="Prepare the Docker volumes of the corpus records.")
    parser.add_argument("--fresh", action="store_true", help="prepare even a volume that is ready")
    parser.add_argument("repositories", nargs="*", help="owner/name of the records to prepare, every one by default")
    options = parser.parse_args()
    try:
        records = load()
    except Invalid as error:
        print(f"corpus.json: {error}", file=sys.stderr)
        sys.exit(2)
    names = {name.lower() for name in options.repositories}
    unknown = names - {record.repository.lower() for record in records}
    if unknown:
        print(f"not in the corpus: {', '.join(sorted(unknown))}", file=sys.stderr)
        sys.exit(2)
    selected = [record for record in records if not names or record.repository.lower() in names]
    try:
        held = hold()  # noqa: F841 -- kept open until the process exits
        image()
        with proxied():
            problems = isolated()
            if problems:
                print("the containers are not isolated, nothing prepared:", *problems, sep="\n", file=sys.stderr)
                sys.exit(2)
            with ThreadPoolExecutor(3) as pool:
                reasons = list(pool.map(lambda record: prepare(record, options.fresh), selected))
    except Failed as error:
        print(error, file=sys.stderr)
        sys.exit(2)
    failed = [(record, reason) for record, reason in zip(selected, reasons, strict=True) if reason]
    for record, reason in failed:
        print(f"{record.repository}: not ready: {reason}", file=sys.stderr)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
