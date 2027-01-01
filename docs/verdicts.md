# Verdicts of every mutation

For work on tooweak itself: proving that a change to tooweak made no mutation's verdict worse.
Everything here is internal and may change in any release; it is not part of the
[`tooweak check` contract](cli-contract.md).

## The verdicts file

With the environment variable `TOOWEAK_VERDICTS=<file>`, `tooweak check` writes one line per
checked mutation, including those no test executed. It also adds one line to stderr before the last line of the output; stdout and the exit code stay the
same. The test processes never see the variable.

```text
times: baseline 0.2s, 2 mapped runs (2 in fast mode) 0.0s, 3 confirmation runs 0.3s, total 0.6s
```

`; fast mode off: <reason>` at its end says why the forks did not answer or why their answers did not count.

```text
src/shop/tax.py:2:18 TWK006 noticed
src/shop/tax.py:2:23 TWK006 noticed
src/shop/config.py:5:12 TWK004 missed
src/shop/wait.py:5:11 TWK003 unknown timeout
src/shop/limits.py:10:12 TWK005 unexecuted
```

A line is `path:line:column RULE verdict`. The path is relative to the current directory and the
column is the 1-based column, in characters, where the mutation starts; together with the rule
they tell every mutation of a file apart. The lines keep the report's order, with `--diff` the changed
lines first, and a mutation no test executed stands in its place among them. A line holds no time, test name or pytest output, so two runs
that agree write the same bytes, with any `--jobs`.

`<file>.tests` next to it names the tests that noticed each mutation, in lines like
`src/shop/tax.py:2:18 TWK006 tests/test_tax.py::test_total`. Look there when a verdict changes between two runs:
a test that depends on the order, the time or the memory notices what it does not check. The first failure ends
a run and the order follows measured times, so two runs may name different tests. It is written just before
`<file>` appears.

| Verdict | Meaning |
|---|---|
| `noticed` | A test failed with the mutation |
| `noticed collect` | No test failed: pytest could not collect a test file or load a `conftest.py`, the failing process compiled the mutation, and a control run without it collected and ran tests |
| `missed` | Every test passed: a finding |
| `unexecuted` | No passing test executed the mutation, so it was not run |
| `unknown timeout` | The run took longer than its limit |
| `unknown collect` | pytest could not collect a test file or load a `conftest.py`, and the mutation was not compiled or the control run failed the same way |
| `unknown unfinished` | pytest did not finish its session |
| `unknown not-run` | An expected test did not pass or did not run; one whose id is gone counts if another parameter of its function passed instead |
| `unknown not-compiled` | No test process compiled the mutated file |

A file already at the path is removed when the check starts, `<file>.tests` too, and the new one appears only when the
check finishes: until then the lines go to `<file>.partial`, removed if the check fails or is
interrupted (`SIGKILL` leaves it). So a failed rerun never leaves the verdicts of an earlier run,
and `compare.py` fails on a missing file instead of reading an empty one as a run that chose no
mutation. A check with nothing to check (`--diff` without changes) writes an empty file. If the file
cannot be created, the check exits `2` before running any test and names the path.

## Comparing two builds

Build both revisions with `cargo build --release` and keep the two binaries. Run each twice on
the same tree, saving stderr next to the verdicts file under the same name (up to `0.8.1`, stdout has the
times: save it as `.stdout`):

```console
$ TOOWEAK_VERDICTS=runs/old-1.verdicts old/tooweak check 2> runs/old-1.stderr
$ TOOWEAK_VERDICTS=runs/old-2.verdicts old/tooweak check 2> runs/old-2.stderr
$ cmp runs/old-1.verdicts runs/old-2.verdicts
$ python scripts/compare.py runs/old-1.verdicts runs/new-1.verdicts
```

`cmp` of two repeats proves the build answers the same way twice; without that, a difference
between builds may be noise. `scripts/compare.py` takes two files, or two directories whose
`*.verdicts` files it matches by name, and prints a Markdown report: the counts of each verdict,
the time from the saved outputs (indicative only), and every mutation whose verdict changed:

| Transition | Section |
|---|---|
| `noticed` → `missed`; `noticed` or `missed` → `unknown`; executed → `unexecuted` | Blocks |
| `unknown` → `noticed` | Improvement |
| `missed` → `noticed`; `unknown` → `missed`; another `unknown` reason; `noticed` ↔ `noticed collect`; `unexecuted` → executed; added or removed | Needs a human |

It exits `1` when anything blocks, `2` when an input is missing, repeats a key or has a line it
cannot read, or when the two directories do not hold the same runs, else `0`. Sums alone hide two changes in opposite directions; the report lists each.

On the synthetic loads, `scripts/bench.py --verdicts DIR` writes a verdicts file and the output
of every run and fails when a build writes no verdicts file or the repeats of a load disagree; compare two such directories, one per
build. Paste the report into the pull request description: that is the record. Reports are not
committed.
