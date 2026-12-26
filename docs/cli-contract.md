# `tooweak check`

```console
$ tooweak check [--diff <rev> [--diff-only]] [--jobs <n>] [PATH...]
```

Runs your tests once, then changes one expression at a time, reruns the tests that executed it and
prints each change they all pass with. Your files are never edited: only the test processes see the
changed text. **It really runs**, side effects included: with a negated guard, `if dry_run: return`
before `shutil.rmtree(path)` deletes for real. Use a container or a copy when your tests can reach
something you cannot lose. Needs Python 3.12 or newer, pytest, macOS or Linux, and `git` for `--diff`.

## Scope

Every Python file under the current directory, or under `PATH`, that the tests execute, except:

- test files: `test_*.py`, `*_test.py`, any file with a test function (a doctest is none),
  `conftest.py`, and all under `tests/`, `test/` or pytest's `testpaths`;
- hidden directories, `node_modules` and virtual environments, unless `PATH` lies inside one;
- files that are not UTF-8 or do not parse: stderr warns.

`--diff <rev>` checks the lines changed since the merge base of `<rev>` and `HEAD` first, then the
lines that changed or new tests execute. Uncommitted and untracked files count. With `--diff-only`
it stops after the first part (a changed test adds mutations to it too); exit code and counts omit the rest.
- An edit inside a test changes that test; elsewhere in a test file, every test in it.
- An edit inside a function of a helper in a test directory changes the tests that run it; elsewhere
  in the helper, every test that runs any of its functions.
- Edits to `conftest.py` and doctests, and what a deleted test used to run, are not tracked.
- A shallow clone lacks the merge base: set `fetch-depth: 0` for `actions/checkout`.

## Settings

```toml
[tool.tooweak]  # in pyproject.toml of the current directory; any other key is an error
pytest = ["uv", "run", "pytest", "tests", "-n", "4"]  # default: ["python", "-m", "pytest"]
exclude = ["src/generated"]  # files and directories, not patterns; one that does not exist is an error
fast-mode = false  # default: true; false starts a new pytest process for every change
diff-only = true  # default: false; true adds `--diff-only` to every check with `--diff`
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
| `TWK010` | `any(x)` ↔ `all(x)` with one positional argument, not unpacked, except in a file that binds either name or has `import *` |

A logging call is `debug`, `info`, `warning`, `error`, `exception`, `critical` or `log` on
`logging`, `log` or `logger` (any case, `_logger` too) or on `getLogger(...)`. `# !TWK004` at the end
of a line, or alone on the line above, switches the rule off there; `# !TWK004 !TWK005: why` two.

## Verdicts and exit codes

- **Noticed**: a test fails, or the change breaks the collection. The first failure ends the run.
- **Not noticed**: every test passes. This is a finding.
- **No reliable answer**: a timeout (10 s plus twice the first run), a crash outside tests, tests that
  did not run or never loaded the change, or a collection error it did not cause.

| Code | Meaning |
|---|---|
| `0` | Every change with a reliable answer was noticed, or there was nothing to check |
| `1` | At least one change was not noticed |
| `2` | No reliable answer at all, tests that fail without a change, a wrong setting, or an interrupt |

If a change was noticed, every test runs once more without one at the end: a test that no longer
passes, say because a change broke a database file, makes the exit code `2`.
Ctrl-C, `SIGTERM` and `SIGHUP` stop the tests too; `SIGKILL` leaves them running.

## Messages

Stdout has the findings, one per line of code, and a last line with the counts and times. Stderr has the
rest: the number of changes, a counter (in a file, at most a line a minute), changes without a reliable
answer and why, and what no passing test executed in functions (child processes of a test do not count):
files with most mutations there or, with `--diff`, changed lines, after `changed lines done: 9 checked, ...`.

## Fast mode

One pytest process collects the tests, and each change runs in a fork of it. New processes check the
changed lines of `--diff`, confirm every finding and recheck a sample of the forks: if one disagrees,
no answer of a fork counts. Fast mode is off with `--jobs` above 1 and, with the reason on stderr,
under `pytest-xdist`, without a Unix socket in the temporary directory, or when the collection leaves
a thread, a file or a socket open. Set `fast-mode = false` for tests that skip themselves in a fork
or need hooks such as `pytest_sessionfinish`, which do not run there.

## Limits

- Tests that share a port, a file or an order can make a change look noticed, above all with `--jobs`.
- Code that runs only at collection, as most module-level code, or in a child process is not checked.
- A child process with `-I`, `-E`, `-S` or its own environment, and a file run by its path, run the
  original code; so does code that reads its own source file.
- A project installed without `-e` runs from `site-packages`: nothing is checked, stderr says so.
- Files your test command writes, such as `.coverage`, hold the last run. `--junitxml` is ignored.
