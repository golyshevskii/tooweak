# Performance

`tooweak check` spends its time in your tests: what it controls is how many test runs a check makes
and how much each costs.

1. **Stop at the first failure**, whatever `--maxfail` the test command sets.
2. **Confirm with the other tests only.** A change the tests that executed it did not notice runs
   once more, with the rest of the tests; in fast mode, with all of them.
3. **Likeliest killer first**: the tests that noticed an earlier change of the file, then the fastest.
4. **[Fast mode](cli-contract.md#fast-mode)**, unless `fast-mode = false`: a noticed change costs a
   fork and its tests, not a pytest session. With `--diff`, new processes check the
   changed lines first: their answers come early and do not depend on forks, for one more run of the
   tests.
5. **`--jobs <n>`** checks `n` changes at once, without fast mode when `n` is above 1. Off by default: tests that share a
   port, a file or a service can fail each other.

When a change was noticed, a check ends with one more run of every test, without a change.

## Measurements

```console
$ cargo build --release
$ python scripts/bench.py --tooweak target/release/tooweak --jobs 1 --jobs 2 --jobs 4
```

Each generated project has 24 small functions, five changes each:

| Load | What it stands for |
|---|---|
| `fast` | Strong tests, no fixtures: a run costs about a pytest start |
| `slow-start` | A session fixture that takes 0.5 s, like a heavy service |
| `survivors` | Half the tests assert nothing; 40 unrelated tests take 2 s in all |
| `xdist` | As `slow-start`, with `-n 2` in the test command |
| `shared` | Five slow tests that check nothing run before the test that notices |
| `hot` | A helper that 40 slow tests run without checking it |

Seconds for a whole check, median of three runs, on a 10-core arm64 Mac with Python 3.13, pytest
9.2.0 and pytest-xdist 3.9.0. Each column adds a step; the last two replace fast mode with `--jobs`.

| Load | First run | Step 1 | + 2 | + 3 | + 4, fast mode | 5, `--jobs 2` | 5, `--jobs 4` |
|---|---|---|---|---|---|---|---|
| `fast` | 0.2 | 17.3 | 17.3 | 17.1 | 2.9 | 10.3 | 5.8 |
| `slow-start` | 0.7 | 82.5 | 82.5 | 82.4 | 69.2 | 42.7 | 22.3 |
| `survivors` | 2.6 | 106.7 | 106.5 | 105.4 | 96.2 | 52.6 | 27.7 |
| `xdist` | 0.9 | 110.0 | 109.9 | 110.3 | 112.0 | 58.8 | 31.6 |
| `shared` | 7.5 | 63.9 | 61.7 | 25.2 | 9.5 | 17.6 | 13.3 |
| `hot` | 2.6 | 45.2 | 32.9 | 32.0 | 28.4 | 18.0 | 11.1 |

Measured before that last run was added: it adds about one first run to a check. Since then a fork
also waits for a hanging change as long as a new process does.
The verdicts are the same in every column. Fast mode gains little where each fork pays a slow
session fixture or most changes go unnoticed, and nothing under `xdist`; there `--jobs` helps more.

`--verdicts DIR` saves the verdicts of every run and fails when two repeats of a load disagree; see
[verdicts.md](verdicts.md) for comparing two builds.
