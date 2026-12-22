# Performance

`tooweak check` spends its time in your tests, not in itself: parsing, choosing mutations and
reading the plugin's records take milliseconds. What it controls is how many test runs a check
makes and how much each costs. Without fast mode, every mutation is a fresh pytest session: its
start, imports, collection and session fixtures are paid again each time.

## What a check does to save time

1. **Stop at the first failure.** A failing test already means the change was noticed, so the
   mutant run stops there, whatever `--maxfail` the test command sets.
2. **Confirm with the other tests only.** A mutation that the mapped tests did not notice is run
   once more, against every other test of the first run; the mapped tests already passed with it.
   When every test is mapped, no confirmation run is needed. In fast mode that run always has every
   test.
3. **Likeliest killer first.** The mapped tests run starting with those that noticed an earlier
   mutation of the same file, then the fastest of the first run.
4. **Fast mode**, unless `fast-mode = false`. One process collects the tests; a change they
   notice costs a fork of it and those tests, not a pytest session. What forks may answer, and how
   it is verified: [Fast mode](cli-contract.md#fast-mode).
5. **`--jobs <n>`.** Checks `n` mutations at once, each in its own pytest session and temporary
   directory. Off by default: tests that share a fixed port, file or service between sessions can
   fail each other.

## Measurements

`scripts/bench.py` generates the projects and prints the table; run it with a release build:

```console
$ cargo build --release
$ python scripts/bench.py --tooweak target/release/tooweak --jobs 1 --jobs 2 --jobs 4
```

Each project has 24 small functions, five mutations each. The loads:

| Load | What it stands for |
|---|---|
| `fast` | Strong tests, no fixtures: a run costs about a pytest start |
| `slow-start` | A session fixture that takes 0.5 s, like a heavy service |
| `survivors` | Half the tests assert nothing; 40 unrelated tests take 2 s in all |
| `xdist` | As `slow-start`, with `-n 2` in the test command |
| `shared` | Five slow tests that check nothing run before the test that notices |
| `hot` | A helper that 40 slow tests run without checking it |

Total time of `tooweak check` in seconds, median of three runs, on a 10-core arm64 Mac with
Python 3.13, pytest 9.2.0 and pytest-xdist 3.9.0. Each column adds one step to the one before,
except that `--jobs` turns fast mode off; "first" is the first run, which every column pays once.

| Load | First run | Steps 1 | + 2 | + 3 | + 4, fast mode | + 5, `--jobs 2` | + 5, `--jobs 4` |
|---|---|---|---|---|---|---|---|
| `fast` | 0.2 | 17.3 | 17.3 | 17.1 | 2.9 | 10.3 | 5.8 |
| `slow-start` | 0.7 | 82.5 | 82.5 | 82.4 | 69.2 | 42.7 | 22.3 |
| `survivors` | 2.6 | 106.7 | 106.5 | 105.4 | 96.2 | 52.6 | 27.7 |
| `xdist` | 0.9 | 110.0 | 109.9 | 110.3 | 112.0 | 58.8 | 31.6 |
| `shared` | 7.5 | 63.9 | 61.7 | 25.2 | 9.5 | 17.6 | 13.3 |
| `hot` | 2.6 | 45.2 | 32.9 | 32.0 | 28.4 | 18.0 | 11.1 |

The verdicts are the same in every column.

- Step 2 helps where a surviving mutation is executed by a large share of the tests: on `hot`
  its confirmation runs drop from 12.6 s to 0.8 s. Where each place is executed by one test, as
  in `survivors`, it changes nothing.
- Step 3 helps where many tests execute a place and the one that notices it is not first: 2.5
  times on `shared`. With one test per place there is nothing to reorder.
- Step 4 helps where the tests notice the change and pytest starts slower than they run: 6 times on
  `fast`, 2.7 on `shared`. A fork pays the session fixtures again, and a change nobody notices
  still needs a new process with every test, so `slow-start` and `survivors` gain little. `xdist`
  runs without it.
- Step 5 with four jobs makes the check 2.9 to 3.8 times faster, `-n 2` included; on `shared`
  only 1.9 times, because the first run, which is not parallel, is 7.5 s of it.
- The floor without fast mode is one pytest session per mutation. On `fast` that is 0.14 s, and on
  `slow-start` 0.7 s, of which the fixture is 0.5 s.

With `--verdicts DIR`, the script also saves the verdicts file and stdout of every run in `DIR`
and fails when two repeats of a load disagree; see [verdicts.md](verdicts.md) for comparing two
builds with them.

The summary line reports the runs behind these numbers: the number and summed time of the runs
with the mapped tests and of the confirmation runs. With `--jobs`, the summed times exceed the
total.
