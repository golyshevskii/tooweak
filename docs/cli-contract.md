# `tooweak check`

```console
$ tooweak check [--diff <rev>] [--jobs <n>] [PATH...]
```

Runs your tests once, then changes one expression at a time and reruns the tests that executed it.
A change after which every test still passes is printed. tooweak never edits your files: a
`sitecustomize` module in a temporary directory serves the changed text to the test processes.
**That text really runs**, side effects included: with a negated guard, `if dry_run: return` before
`shutil.rmtree(path)` deletes what your tests never would. Use a container or a copy when the code
your tests execute can reach files, databases or services you cannot lose.
Needs pytest on Python 3.12 or newer, macOS or Linux, and `git` for `--diff`.

## Scope

Without `PATH`, every Python file under the current directory that the tests execute. Never changed:
test files (`test_*.py`, `*_test.py` and any file with a test function pytest collects or inherits),
`conftest.py`, anything under `tests/`, `test/` or pytest's `testpaths`, hidden directories,
`node_modules` and virtual environments, conda's too. A module whose only tests are doctests is
checked. When no passing test executes any other file, as with a project installed into
`site-packages` without `-e`, stderr says so and the exit code is `0`. A file that is not UTF-8 or
does not parse is skipped with a warning on stderr.

With `--diff <rev>`, only lines changed since the merge base of `<rev>` and `HEAD`, and lines that
changed or new tests execute. The changed lines are checked and reported first, so your own lines have
their answer long before the rest. The working tree counts, with untracked files git does not ignore. A
change inside a test function, its decorators included, changes that test, elsewhere in a test file
every test in it. The blank lines around a new test do not count. A change inside a function of a
helper, another file of the test directories, changes the tests that run it, elsewhere in a helper
every test that runs any of its functions. Changes to `conftest.py` and to doctests are not tracked,
nor is what a deleted test used to run. Without any Python change, no test runs. A shallow clone
lacks the merge base: in GitHub Actions, set `fetch-depth: 0` for `actions/checkout`.

## Settings

```toml
[tool.tooweak]  # in pyproject.toml of the current directory; any other key is an error
pytest = ["uv", "run", "pytest", "tests", "-n", "4"]  # default: ["python", "-m", "pytest"]
exclude = ["src/generated"]  # files and directories, not patterns; one that does not exist is an error
fast-mode = false  # default: true; false starts a new pytest process for every change
```

## Rules

| Code | Change |
|---|---|
| `TWK001` | `<` ↔ `<=`, `>` ↔ `>=` |
| `TWK002` | `==` ↔ `!=`, `is` ↔ `is not`, `in` ↔ `not in` |
| `TWK003` | `and` ↔ `or`, `not x` → `x` |
| `TWK004` | `a or b` → `b` |
| `TWK005` | `return <value>` → `return None`, except `return False`, `return 0` and `return {}` |
| `TWK006` | `+` ↔ `-`, `*` ↔ `/` |
| `TWK007` | a call statement → `pass`, except logging calls |
| `TWK008` | `True` ↔ `False` as an argument, except of a logging call |
| `TWK009` | `if x` → `if not x` for a name, an attribute, a call or an item, except `TYPE_CHECKING` |

A logging call is `debug`, `info`, `warning`, `error`, `exception`, `critical` or `log` on
`logging`, `log` or `logger` (any case, optional leading underscore) or on `getLogger(...)`.
`# !TWK004` at the end of a line, or alone on the line above, switches `TWK004` off for that line;
`# !TWK004 !TWK005` switches off both. A reason may follow the last one:
`# !TWK004: zero is fine`.

## Verdicts and exit codes

- **Noticed**: a test that executed the changed lines, or any other test, fails, one that only the
  change adds included, such as a new parameter.
  The first failure stops the run, whatever `--maxfail` says; under `pytest-xdist`, tests already
  running still finish. A collection error counts when the failing process compiled the change and
  the same tests are collected without it. No failure counts when no test process compiled the
  change.
- **Not noticed**: every test passes, and some test process compiled the change. It is printed.
- **No reliable answer**: a timeout (10 s plus twice the first run), a crash outside tests, a
  collection error without the change too, or tests that did not run.

| Code | Meaning |
|---|---|
| `0` | Every change with a reliable answer was noticed, or nothing needed checking; stderr names the others |
| `1` | At least one change was not noticed |
| `2` | No change got a reliable answer, the tests fail or are missing without any change, before the check or after it, a setting is wrong, or the run was interrupted; stderr says why |

When a change was noticed, every test runs once more without one at the end, and each must pass again,
of a parametrized test as many as before the check: a change that broke what the tests need, such as a
database file, would make every later one look noticed.

Ctrl-C, `SIGTERM` or `SIGHUP` kills the running tests and exits `2`; `SIGKILL` leaves them running.
Processes the tests leave running in pytest's process group are killed when it ends. A finding is
one line of code: its rules, the line before and after each change, and up to three tests that
executed it. The last line of stdout has the counts and times of the whole check.

## Messages

Findings and the last line go to stdout, everything else to stderr:

- Before the first change, unless there is nothing to check: `checking 183 mutations; one run of the
  tests took 4.2s`, with `--diff` `checking 183 mutations, 9 of them on changed lines; one run …`.
  An expression of several lines counts when any of them changed, with the other mutations that start on
  its line.
- With `--diff`, once every mutation on the changed lines has an answer: `changed lines done: 9 checked,
  1 not noticed`. Their findings are above it, those in other code below. Without such a mutation, as
  when only tests changed, there is no such line.
- On a terminal only, `[n/m] path:line: rule` for each change, once, when it gets its first answer. A
  check that starts again without fast mode counts again too.
- `path:line: rule no reliable answer: <reason>`, and below it the line before and after the change.
- At the end, without `--diff`: `warning: nothing checked in src/child.py: no passing test executed a
  mutation site in the pytest process`. It names files with something to change inside a `def`,
  such as a module only a child process runs: five at most, then `and <n> more`.

## Fast mode

One pytest process collects the tests once; each change gets a fork of it, which runs the tests that
executed the changed code. With `--diff`, the changed lines come before that: new processes check them,
each survivor against every test, and only then does the process start that forks, with one more run of
the tests. A new process verifies the forks:

- It runs every test with each change no test noticed; without a clear answer, the change is checked
  as with `fast-mode = false`. So outside the changed lines of `--diff`, a finding is printed only
  after a fork has tried every change.
- It repeats the first noticed change of each file, and a last fork without a change runs the tests
  that noticed something. If either disagrees, no answer of a fork counts: the check starts again
  without fast mode, or goes on without it when the changed lines are done.
- It checks changes to lines that ran before the first test, code edited in memory and suspended
  generators.
- It runs every test once more at the end, so a test that is skipped outside a fork, by its process id
  for one, counts as lost: set `fast-mode = false`.

Fast mode is off with `--jobs` above 1 and, with the reason on stderr, without a Unix socket in the
temporary directory, as in a strict sandbox or when the path is too long for one, under
`pytest-xdist`, with a thread running or a file or socket open after the collection, and when the
first run fails or prints nothing for five minutes only in a fork. Hooks such as
`pytest_sessionfinish` do not run in a fork.

## Limits

- `--jobs <n>` checks `n` changes at once, each in its own pytest session, and reports them in the
  same order. Tests that share a port, a file or a service, or depend on their order, can then make
  a change look noticed.
- A test that fails only in another order, or without the other tests, makes a change look noticed.
  In fast mode, so does one that keeps the old code object of a function. Without fast mode, a
  failure only after the tests of the change is missed.
- In code pytest itself runs on, such as `pluggy`, a change can hide the failures it causes.
- Code that runs only while the tests are collected, as most module-level code does, or in a child
  process counts as not executed: never changed.
- Files your test command writes, such as `.coverage` and `coverage.xml`, hold the last run of the
  check afterwards. Turn them off in the `pytest` setting, as `--no-cov` does for `pytest-cov`.
  `--junitxml` is ignored.
- A child process started with `-I`, `-E`, `-S` or its own environment runs the original code, and so
  does a file run by its path, as in `python app.py` or `runpy.run_path`: a change only such a run
  notices is reported as not noticed.
- `inspect`, `traceback` and `linecache` see the changed text. Code that opens its own source file by
  itself reads the original.
- Under `pytest-xdist`, a collection error under a change gives no reliable answer.
- An explicit `PATH` is walked as given, even inside a hidden directory or a virtual environment.
- "Executed" means a test ran a line of the expression, not the expression itself.
