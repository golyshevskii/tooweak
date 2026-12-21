# The public corpus

Fifteen public Python projects, one approved pull request each, pinned with every test dependency.
A build of `tooweak` runs `tooweak check --diff <base>` on them and is compared mutation by
mutation with the baseline of `0.1.4`. For work on tooweak itself; nothing here ships in the wheel.

## The records

`corpus.json` holds each record: repository, role, pull request, the merge commit (head) and its
first parent (base), the kind of change, and the number and fingerprint of the tests that pass.
`locks/` pins each test environment as hashed PyPI wheels for Linux aarch64 and x86_64.

A project was taken when:

- it has 1000 stars or 10 million PyPI downloads a month, an MIT, Apache-2.0 or BSD license, and a
  commit in the last 90 days;
- the pull request was merged into the default branch, approved by a maintainer other than its
  author, and changes 5 to 200 lines of Python in at most 8 files, some of them still there at
  the head;
- every dependency installs from a wheel, and none has a known high or critical vulnerability in
  OSV when pinned;
- its tests pass twice without a network, at least 50 of them, within 10 seconds, leaving the tree
  clean.

Five records are the **reference**: the five fastest at `0.1.4` among those with something to
check. The other ten, among them a CLI, async web and an MCP server for AI agents, are drawn from at
**random**. A record changes only by an amendment that names the reason; a poor result of tooweak
on it is not a reason.

| Set | Records | Limit | When |
|---|---|---|---|
| `reference` | the five reference records | 120 s | every change to how tooweak chooses, runs or judges mutations |
| `random` | five of the ten, chosen by the commit of the checkout | 600 s | with `reference`, on a change to the rules, the scope or the test runs |
| `full` | all fifteen | none | before a release |

## Running

Docker is required; the first preparation downloads about 2 GB. One `prepare.py` or `run.py`
runs at a time: they share the record volumes, and a second one is refused.

```console
$ uv run --no-project python corpus/prepare.py
$ uv run --no-project python corpus/build.py HEAD
$ uv run --no-project python corpus/run.py corpus/out/tooweak-<commit> reference
$ uv run --no-project python corpus/report.py corpus/out/<run>
```

`run.py` stops the runs still going at the limit and runs the set once more: only a second
miss fails it. Each record whose outcome or verdicts differ from the baseline runs again, and a
change counts only when the repeat shows it too. Before each run the tree loses the caches an
earlier run left (`__pycache__`, `.pytest_cache`, `.hypothesis`, `.mypy_cache`): any other ignored
file but a generated `version.py` or `_version.py` stops the run. `report.py` exits `1` on a confirmed block:
a record no longer contentful, a finding lost, an answer lost, a mutation no longer executed or
gone. A line of `explanations.txt`, `<repository> <path glob> <rule glob> <reason>`, lifts the
blocks it matches, and the report shows how many useful findings they lose. Keep the machine
awake (`caffeinate -s`): a sleep stretches the time and can change a verdict.

The report also measures the run alone: per record and in all, the mutations without a reliable
answer by reason, those noticed only by a collect error (`noticed collect`) and the seconds per
checked mutation. A record that checked nothing has no time per mutation and stays out of the sum.

## Goals

Approved on 18 December 2026 for the work after `0.1.6`; the starting point is the full set of
`0.1.5` with the fix of #19. Each step is one hypothesis checked before any code, at most six steps,
stopping after two refuted in a row. The goal for useful findings was restated on 19 December, before
any change to the rules. The results are two full runs of the code of `0.3.0` on 21 December, when the
owner closed the work.

| Measure | Start | Goal | Result |
|---|---|---|---|
| Without a reliable answer | 423/3209 | at most 280/3209, aiming at 130/3209; pluggy and timeouts are not counted on | met: 112/3185 and 113/3185 |
| Useful among the labeled findings | 57/100 on the first sample, 31/56 on the second | on each sample at least half of the TWK005 and TWK007 findings that are not useful gone, 18 and 25 at the start, and at most one useful lost | met on the second sample only: the rule change removes 6 of 18 and one useful finding on the first, 17 of 25 and no useful one on the second |
| Time | 2734.3 s summed over all fifteen records, empty ones included; 0.85 s per checked mutation (2729.2/3209 in the report, which leaves out records that checked nothing) | none before a profile; the sum over all fifteen grows by at most 5% a step (2871 s) | 2765 s and 2924 s with one build: the difference is noise, and the second run is over the limit |
| Stability | 4 verdicts differ, none of them noticed ↔ missed; measured after the goals were set | no noticed ↔ missed between two full runs, no more mutations with differing verdicts than at the start | not met: 4 verdicts differ, as at the start, and 3 of them are noticed ↔ missed |

The three are typeguard's `_transformer.py:182:9`, `793:22` `TWK003` and `925:9`. Of the tests that
executed a change, those that noticed an earlier change of the file run first and the rest by their
time in the first run, which varies; a typeguard test fails in some orders without any change. See
the limits in [cli-contract.md](../docs/cli-contract.md#limits). Running these tests in pytest's
order instead raised the summed time of the records by 13% and changed at most five verdicts of
3210 from noticed to missed.

## Safety

Project code, from building its own package to running its tests, runs only in containers with no
network, as an unprivileged user without capabilities, with no host directory, variable or
credential. Downloads go through a proxy on an internal Docker network that only lets `CONNECT`
through to GitHub, PyPI and crates.io, and refuses any name that resolves to a private address.
`prepare.py` first probes both container modes and prepares nothing if a private address, the
host or the internet past the proxy is open; `CORPUS_PROBES="host:port ..."` adds targets of your
own network to the probe.

## The baseline

Only its summary is committed: `baseline/metrics.md` sums up two full runs of `0.1.4` and
`baseline/unstable.txt` lists the mutations whose verdicts differ between them. The runs
themselves, which reports compare with mutation by mutation, are taken once on each machine:

```console
$ uv run --no-project python corpus/build.py v0.1.4
$ uv run --no-project python corpus/run.py corpus/out/tooweak-<commit> full --no-repeat --out corpus/baseline/1
$ uv run --no-project python corpus/run.py corpus/out/tooweak-<commit> full --no-repeat --out corpus/baseline/2
$ uv run --no-project python corpus/report.py baseline
$ git diff corpus/baseline
```

The diff shows only the seconds when the baseline came out as committed.

When a build is accepted, move the directory of its run to `accepted/`: runs then repeat the
records that differ from it too, and reports compare with it.

## Labels

`labels.txt` holds two samples. The first is 100 of the 196 baseline findings: projects in turn by
name, case ignored, each project's findings in the order of the SHA-256 of `<path:line:column>
<rule>`. The second, taken before any change to the two rules, is all 56 other `TWK005` and
`TWK007` findings of the build accepted on 18 December. A finding is `useful` when a reviewer who
saw it would add or fix a test, `equivalent` when nothing observable changes, `noise` when
behaviour changes but is not worth a test. Two models labelled each finding on its own; a
disagreement was settled by the facts of the code and decided by the owner. The 17 `TWK005` and
`TWK007` findings first labelled `noise` were labelled again by the criteria the second sample
settled: four became `useful`. A label moves to a new build only while the finding's fingerprint,
the hash of its line before and after the change, stays the same.
