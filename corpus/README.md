# The public corpus

Thirty public Python projects, one approved pull request each, pinned with every test dependency.
A build of `tooweak` runs `tooweak check --diff <base>` on them and is compared mutation by
mutation with the baseline of `0.10.3` and with the last accepted build, when there is one. For work
on tooweak itself; nothing here ships in the wheel.

## Records

`corpus.json` holds each record: repository, role, pull request, the merge commit (head) and its
first parent (base), the kind of change, the number and fingerprint of the tests that pass, and
whether it is held out.
`locks/` pins each test environment as hashed PyPI wheels for Linux aarch64 and x86_64.

A project was taken when:

- it has 1000 stars or 10 million PyPI downloads a month, an MIT, Apache-2.0 or BSD license, and a
  commit in the last 90 days;
- the pull request was merged into the default branch, approved by a maintainer other than its
  author, and changes 5 to 200 lines of Python in at most 8 files, some still there at the head;
- every dependency installs from a wheel, none with a known high or critical vulnerability;
- at least 50 tests pass twice without a network, within 10 seconds, leaving the tree clean.

The five records added on 2026-12-26 (autopep8, pyupgrade, pyjwt, h2, pytest-bdd) also have a pull
request written by a person, whose changed code the pinned tests execute, and tests that passed 15 times in a row.

Ten more are held out: added on 2026-12-30, after the rules had been tuned on the first twenty, to check the rules on
projects they have not seen. They are marked `holdout` in `corpus.json`, and the report gives their useful share apart.
Once their findings are used to change a rule, the mark goes; seeing them in a report is not such a use. They follow
the conditions above, except that:

- a project has more than 500 stars and commits of people on its default branch in the last 90 days;
- its tests take at most 5 seconds under plain pytest and passed 15 times in a row;
- the pull request comes from the account of a person, though an agent may have written the code, and changes what the
  code outside the tests does, not only its imports, comments or layout. Three of the ten change no tests.

A record changes only by an amendment that names the reason; a poor result of tooweak is not one.

| Set | Records | Limit | When |
|---|---|---|---|
| `reference` | five fast records with something to check | 120 s | every change to how tooweak chooses, runs or judges mutations |
| `random` | five of the other twenty-five, chosen by the commit of the checkout | 900 s | with `reference`, on a change to the rules, the scope or the test runs |
| `full` | all thirty | none | before a release |

## Running

Docker is required; the first preparation downloads about 3 GB. A report needs the
[baseline](#baseline-and-accepted-build) of this machine. One `prepare.py` or `run.py` runs at a
time on a machine, whatever the checkout. Keep the machine awake (`caffeinate -s`): a sleep can change a verdict.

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

## State of 0.10.3

| Measure | Result |
|---|---|
| Useful findings of the first run | 61.8%, 196 of 317, all labeled |
| The same on the first twenty records | 51.3%, 99 of 193 |
| The same on the ten held out | 78.2%, 97 of 124; 61.8%, 42 of 68, without prettytable |
| Findings in the changed lines themselves | 6 of 317; the others are in code that new or changed tests run |
| Without a reliable answer in the first run | 139 of 4073 mutations, 103 of them in pluggy and pytest-bdd |
| Stability, four full runs | 5 of 4075 verdicts differ: 4 by a timeout, and 1 in django-rest-framework was missed in one run and noticed in three |
| Seconds summed over the records, the same runs | 3129 to 3155, a spread of 0.8% |
| False findings in the ten | 0 of 124 |

The share of the ten is high because of one project: in prettytable 55 of 56 findings are useful, 25 of them in one
constructor. Five of the ten have no findings. The three pull requests that change no tests have 12 mutations in all,
every one noticed.

Each of the 124 changes, and of the 14 new ones in attrs, was also made in the file itself, and the whole suite passed
twice with it. 88 of the mutations reported as noticed were made the same way, and plain pytest failed with every one.

In django-rest-framework `missed` is the right answer for `relations.py:107:13`: `test_no_settings` also fails without a
mutation if it runs after a test of its class that replaces the settings and does not restore them.

attrs has 318 mutations instead of 26 and takes 357 s instead of 47 s: since `0.10.3` `--diff` also checks the code
behind a shared fixture for every test that uses it.

## Baseline and accepted build

The baseline is the first two of the four runs above. Only its summary is committed:
`baseline/metrics.md`, and `baseline/unstable.txt` with the mutations whose verdicts differ between
them. Take the runs themselves once on each machine, after moving the runs of an earlier baseline away; the diff
shows only the seconds when they came out as committed:

```console
$ uv run --no-project python corpus/build.py v0.10.3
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
