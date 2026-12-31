# Performance

`tooweak check` spends its time in your tests: what it controls is how many test runs a check makes
and how much each costs.

1. **Stop at the first failure**, whatever `--maxfail` the test command sets.
2. **Confirm only what looks unnoticed.** A change the tests that executed it did not notice runs once more,
   with every test in one pytest session: tests that pass apart can fail together.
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

Each generated project has 24 small functions and 96 to 125 mutations that some test runs:

| Load | What it stands for |
|---|---|
| `fast` | Strong tests, no fixtures: a run costs about a pytest start |
| `slow-start` | A session fixture that takes 0.5 s, like a heavy service |
| `survivors` | Half the tests of the functions assert nothing; 40 unrelated tests take 2 s in all |
| `xdist` | As `slow-start`, with `-n 2` in the test command |
| `shared` | Five slow tests that check nothing run before the test that notices |
| `hot` | A helper that 40 slow tests run without checking it |

Seconds for a whole check with `0.10.0`, median of three runs, on a 10-core arm64 Mac with Python 3.13, pytest
9.2.0 and pytest-xdist 3.9.0. One job runs in fast mode, except under `xdist`; more jobs run without it.

| Load | First run | `--jobs 1` | `--jobs 2` | `--jobs 4` |
|---|---|---|---|---|
| `fast` | 0.2 | 2.9 | 10.8 | 5.9 |
| `slow-start` | 0.7 | 70.7 | 43.6 | 23.1 |
| `survivors` | 2.4 | 98.7 | 57.2 | 31.1 |
| `xdist` | 0.9 | 113.4 | 60.7 | 33.2 |
| `shared` | 7.0 | 17.1 | 25.8 | 20.6 |
| `hot` | 2.5 | 31.0 | 23.0 | 14.7 |

Fast mode wins where the tests that notice a mutation are quick. Where each fork pays a slow session fixture or slow
tests, many mutations go unnoticed, or `xdist` keeps fast mode off, `--jobs` helps more. Every column notices the same
number of mutations, except that `xdist` with `--jobs 4` left 2 of 120 without a reliable answer in one run of three.

`--verdicts DIR` saves the verdicts of every run and fails when two repeats of a load disagree; see
[verdicts.md](verdicts.md) for comparing two builds.
