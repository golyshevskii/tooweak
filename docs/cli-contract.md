# `tooweak check`

```console
$ tooweak check [--diff <rev>] [--jobs <n>] [PATH...]
```

`tooweak` runs your tests once, then changes one expression at a time and reruns the tests that
executed it. A change after which every test still passes is printed. Your files are never
written: the changed text reaches the test processes through a `sitecustomize` module in a
temporary directory, and its bytecode is never cached.

Requirements: pytest on Python 3.12 or newer; `git` for `--diff`; macOS or Linux.

## Scope

Without `PATH`, every Python file under the current directory that the tests execute. Test
files, `conftest.py`, anything under `tests/`, `test/` or pytest's `testpaths`, hidden
directories and virtual environments are never changed.

With `--diff <rev>`, only two kinds of places: lines changed since the merge base of `<rev>` and
`HEAD`, and lines that changed or new tests execute. The working tree counts, including
untracked files git does not ignore. A test counts as changed when a changed or deleted line
falls inside its function; a change elsewhere in a test file changes every test in that file.
Changes to `conftest.py` are not tracked. Without any Python change, no test runs.

## Settings

`[tool.tooweak]` in `pyproject.toml` of the current directory:

```toml
[tool.tooweak]
pytest = ["uv", "run", "pytest", "tests", "-n", "4"]  # default: ["python", "-m", "pytest"]
exclude = ["src/generated"]
fast-mode = false  # default: true; false starts a new pytest process for every change
```

The command may carry paths and options: `tooweak` selects tests by node id after collection.
Any other key is an error.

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
| `TWK009` | `if x` → `if not x`, where `x` is a name, an attribute, a call or an item, except `TYPE_CHECKING` |

A logging call is `debug`, `info`, `warning`, `error`, `exception`, `critical` or `log` on a name
or attribute called `logging`, `log` or `logger` (any case, optional leading underscore), or on a
`getLogger(...)` result: `logger.info(...)`, `self._log.error(...)`,
`logging.getLogger(__name__).warning(...)`.

`# !TWK004` at the end of a line, or alone on the line above it, switches `TWK004` off for that
line.

## Verdicts and exit codes

Each change is run against the tests that executed its lines: first those that noticed an
earlier change in the same file, then the fastest in the first run. The first failing test
stops the run, whatever `--maxfail` the command sets, and the change is noticed. If they all
pass, every other test of the first run runs with the same change, in pytest's order; only a change
that survives it too, and that some test process compiled, is printed. A change that stops pytest
from collecting a test file or loading a `conftest.py` is noticed when the failing process
compiled it and a control run of the same tests without the change collects and runs them, one
control per file. A timeout (10 s plus twice the first run), a crash outside tests, a collection error the
control repeats, or tests that did not run give no reliable answer.

| Code | Meaning |
|---|---|
| `0` | No change went unnoticed and at least one was noticed, or nothing needed checking; stderr names each change without a reliable answer |
| `1` | At least one change was not noticed |
| `2` | No reliable answer: the tests fail or are missing without any change, no checked change got a reliable answer, a setting is wrong, or the run was interrupted; the reason is on stderr |

Ctrl-C, `SIGTERM` or `SIGHUP` kills the running tests with the processes in their process group and exits
`2`; a second one exits `2` at once, without waiting for them. Findings already on stdout stay valid;
in [fast mode](#fast-mode) the first one is printed only after a fork has tried every change.

A finding is one line of code: the rules, the line before, the line after each change the tests did
not notice, and up to three of the tests that executed it, with the number of the others. The last
line of stdout counts checked changes by verdict, the noticed ones only by a collection error in
parentheses when there are any, and changes no test executed, with the time of the first run, the
number and summed time of the runs with the mapped tests, those fast mode alone answered in
parentheses, and of the confirmation and control runs, and the time of the whole check.

## Fast mode

Unless `fast-mode = false`, one pytest process imports the project and collects the tests once. Each
change then gets a fork, a copy of that process, which replaces the code of the changed function
and runs the tests that executed it. Your verdicts must not depend on that, so forks never have the last word:

- A change no test noticed in a fork is checked by a new process with every test, in pytest's
  order. When that run gives no clear answer, the change is checked as without fast mode.
- A new process repeats the first noticed change of each file, and at the end one more fork, with
  nothing changed, runs the tests that noticed something. When either disagrees, no answer of the
  forks counts and every change gets a new process.
- A line that ran before the first test, code edited in memory and code that waits in a generator
  always get a new process.
- Fast mode is off for the whole check, and stderr says why, under `pytest-xdist`, when a thread
  runs or a file or a socket is open after the collection, and when the tests pass only
  without it or print nothing for five minutes in the first run. It is not used with `--jobs` above 1.

A fork is killed after 5 s plus five times what its tests took in the first run, or at the limit of
a new process when that is less. It tears its fixtures down but does not end the pytest session:
hooks such as `pytest_sessionfinish` run once, in the process the forks came from.

## Parallel checks

`--jobs <n>` checks `n` changes at once, each in its own test run (default: 1). The report
keeps the order it has with one job. The tests that noticed earlier changes run first, and with
several jobs which earlier changes have finished varies, so a test that depends on the
order of tests can give a different verdict. Each run is a separate pytest session, so tests
that share a fixed port, file or external service between sessions can fail each other and make
a change look noticed; keep the default for them. The time limit stays per run.

## Limits

- Under `pytest-xdist`, a collection error under a change gives no reliable answer: the workers
  compile the change, but the controller reports the error.
- A process started with `-I`, `-E` or `-S`, or with an environment of its own, runs the
  original code.
- Only the pytest processes are mapped: code run at import time, or only by a child Python
  process, counts as not executed and is never changed.
- An explicit `PATH` is walked as given, even inside a hidden directory or a virtual environment.
- A selected test that fails only outside the full run's order makes a change look noticed;
  tests run in a different order than in the first run. On the [public corpus](../corpus/README.md)
  that was 10 of the 2534 changes the tests noticed (0.4%), in two of its fifteen projects; five of
  them hid a finding.
- The confirmation leaves out the tests that already passed with the change: a test that would
  fail only after them in one session is not run after them.
- In fast mode, a change noticed only because the tests run in a fork is caught by the
  repeats described there, not by a repeat of every change: a test that keeps the code object of a
  changed function apart from the function can make one look noticed.
- In code pytest itself runs on, such as `pluggy`, a change can hide the failures it causes.
- "Executed" means a test ran a line of the expression, not the expression itself.
