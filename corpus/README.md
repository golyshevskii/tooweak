# The public corpus

Fifteen public Python projects, one approved pull request each, pinned with every test dependency.
A build of `tooweak` runs `tooweak check --diff <base>` on them and is compared mutation by
mutation with the baseline of `0.6.0` and with the last accepted build, when there is one. For work
on tooweak itself; nothing here ships in the wheel.

## Records

`corpus.json` holds each record: repository, role, pull request, the merge commit (head) and its
first parent (base), the kind of change, and the number and fingerprint of the tests that pass.
`locks/` pins each test environment as hashed PyPI wheels for Linux aarch64 and x86_64.

A project was taken when:

- it has 1000 stars or 10 million PyPI downloads a month, an MIT, Apache-2.0 or BSD license, and a
  commit in the last 90 days;
- the pull request was merged into the default branch, approved by a maintainer other than its
  author, and changes 5 to 200 lines of Python in at most 8 files, some still there at the head;
- every dependency installs from a wheel, none with a known high or critical vulnerability;
- at least 50 tests pass twice without a network, within 10 seconds, leaving the tree clean.

A record changes only by an amendment that names the reason; a poor result of tooweak is not one.

| Set | Records | Limit | When |
|---|---|---|---|
| `reference` | five fast records with something to check | 120 s | every change to how tooweak chooses, runs or judges mutations |
| `random` | five of the other ten, chosen by the commit of the checkout | 600 s | with `reference`, on a change to the rules, the scope or the test runs |
| `full` | all fifteen | none | before a release |

## Running

Docker is required; the first preparation downloads about 2 GB. A report needs the
[baseline](#baseline-and-accepted-build) of this machine. One `prepare.py` or `run.py` runs at a
time. Keep the machine awake (`caffeinate -s`): a sleep can change a verdict.

```console
$ uv run --no-project python corpus/prepare.py
$ uv run --no-project python corpus/build.py HEAD
$ uv run --no-project python corpus/run.py corpus/out/tooweak-<commit> reference
$ uv run --no-project python corpus/report.py corpus/out/<run>
```

A set over its limit runs once more; only a second miss fails it. A record that differs from the
baseline or the accepted build runs again, and a change counts only when the repeat shows it too.
`report.py` exits `1` on a confirmed block: a record no longer contentful, noticed to missed, an
answer lost, a mutation no longer executed or gone. A line of `explanations.txt`, `<repository>
<path glob> <rule glob> <reason>`, lifts the blocks it matches; the report counts the useful findings they lose.

Project code runs only in containers with no network, as an unprivileged user, with no host
directory, variable or credential. Its downloads and those of the build go through a proxy that lets
through only GitHub, PyPI and crates.io. `prepare.py` probes this first and stops if a private
address or the host is open; `CORPUS_PROBES="host:port ..."` adds targets of your own network.

## What a claim needs

- **Stability**: at least four full runs of one build, given to `report.py` together. It names every
  mutation whose verdict changed in any of them; two runs often agree by chance.
- **Time**: runs of the two builds taken in turns on one machine, with the spread between runs of one
  build next to the difference. A difference smaller than the spread is not a change.
- **Useful findings**: the share weighted by rule and the number of unlabeled findings, both in the
  report of every run.

## State of 0.6.0

| Measure | Result |
|---|---|
| Useful findings of the first run, weighted by rule | 52.9%, 54 of 102, all labeled |
| Without a reliable answer | 89 and 90 of 1365 mutations, first two runs; 84 of them in pluggy |
| Stability, four full runs | 1 of 1366 verdicts differs, by a timeout |
| Seconds summed over the records, the same runs | 851 to 887, a spread of 4.2% |

Do not compare these numbers with `0.3.0`, where 129 of 229 findings in 3185 mutations were useful:
since `0.6.0` a new test no longer makes the other tests of its file changed, so `--diff` checks less.

A test that fails in some orders without any change can still make a verdict wrong: see the
[limits](../docs/cli-contract.md#limits). Running the tests that noticed earlier changes first and the
rest in pytest's order halved such verdicts on `0.3.0` but hid one more finding, so the order stays.

## Baseline and accepted build

The baseline is the first two of the four runs above. Only its summary is committed:
`baseline/metrics.md`, and `baseline/unstable.txt` with the mutations whose verdicts differ between
them. Take the runs themselves once on each machine; the diff shows only the seconds when they came out as committed:

```console
$ uv run --no-project python corpus/build.py v0.6.0
$ uv run --no-project python corpus/run.py corpus/out/tooweak-<commit> full --no-repeat --out corpus/baseline/1
$ uv run --no-project python corpus/run.py corpus/out/tooweak-<commit> full --no-repeat --out corpus/baseline/2
$ uv run --no-project python corpus/report.py baseline
$ git diff corpus/baseline
```

To accept a build, move the directory of its run to `accepted/`.

## Labels

Here a finding is one change the tests did not notice; `tooweak check` prints those of one line together.
The report also gives the share of useful lines: a line is useful when one of its changes is.

`labels.txt` holds one line for each finding of the first baseline run or the accepted build. After a
build is accepted, label its new findings and delete the lines neither prints: the file never outgrows
the findings of these two. A label counts only while the finding's fingerprint, the hash of its line
before and after the change, stays the same.

A finding is `useful` when a reviewer who saw it would add or fix a test, `equivalent` when nothing
observable changes, `noise` when behaviour changes but is not worth a test. Two models label each
finding on their own; the facts of the code settle a disagreement, and the owner decides.
