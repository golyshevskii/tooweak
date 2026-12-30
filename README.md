<p align="center">
  <img src="assets/TWK.gif" width="132" height="48" alt="tooweak">
</p>

<p align="center">
  <strong>Green is not proof.</strong>
  <br>
  Finds weak tests in Python repositories.
</p>

<p align="center">
  <img src="https://img.shields.io/pypi/v/tooweak?color=CCCCCC&labelColor=12130f" alt="PyPI">
  <img src="https://img.shields.io/python/required-version-toml?tomlFilePath=https%3A%2F%2Fraw.githubusercontent.com%2Fgolyshevskii%2Ftooweak%2Fmain%2Fpyproject.toml&color=CCCCCC&logo=python&labelColor=12130f" alt="Python">
  <img src="https://img.shields.io/badge/rust-powered-CCCCCC.svg?logo=rust&labelColor=12130f" alt="Powered by Rust">
</p>

Would your tests fail if a function ignored its input and always returned the default? Coverage only
tells you that the line ran. In a Python project tested with pytest, `tooweak` makes one small change (a
mutation) at a time, reruns the tests that execute it, and shows each mutation they missed. This is called
mutation testing.

- **Made for pull requests.** `--diff` checks the lines you changed first, then the code your new and changed tests run.
- **Confirmed.** A mutation is reported only when every test that passed before still passes with it.
- **Local.** `tooweak` needs no model, network or account, and never edits your source files.

## Quick start

You need Python 3.12 or newer, macOS or Linux, and tests that pass.

> **The mutated code really runs.** A reversed condition can delete files or send real requests. Keep
> files, databases and services you cannot lose out of reach of your tests.

Add `tooweak` next to pytest with [**uv**](https://docs.astral.sh/uv/), and check what your branch
changed since `main`:

```console
$ uv add --dev tooweak
$ uv run tooweak check --diff main
src/shop/config.py:5: mutation in changed code not noticed by the tests
  -        return settings.get("currency") or DEFAULT_CURRENCY
  + TWK004 return DEFAULT_CURRENCY
  run by tests/test_config.py::test_default_currency
3 mutations: 1 not noticed by the tests (1 in changed code), 2 noticed (0.9s)
```

The only test checks the default, `"EUR"`. It still passes when `currency()` ignores the currency the user
chose. Add a test for another one:

```python
def test_chosen_currency() -> None:
    assert currency({"currency": "USD"}) == "USD"
```

Now the same check ends with `ok: 3 mutations, all noticed by the tests (0.7s)`. When a mutation is not worth a test,
switch its rule off for that line: put `# !TWK004` at the end.

## Usage

| Command | What it checks |
| --- | --- |
| `uv run tooweak check --diff main` | The lines changed since `main`, then the other code that new and changed tests run |
| `uv run tooweak check --diff main --diff-only` | The changed lines only: faster, but it skips that other code |
| `uv run tooweak check [PATH...]` | The code your tests execute under the current directory, or under `PATH` |

| Exit code | Meaning |
| --- | --- |
| `0` | No mutation went unnoticed. Some may be unchecked, unless the last line starts with `ok:` |
| `1` | At least one mutation went unnoticed |
| `2` | The check failed, or no mutation got a reliable answer |

In CI, `--diff` needs the Git history: set `fetch-depth: 0` for `actions/checkout`.

`tooweak` runs `python -m pytest`. Set another command in
[`[tool.tooweak]`](docs/cli-contract.md#settings) of `pyproject.toml`.

## What to expect

- **Mutations.** Ten [rules](docs/cli-contract.md#rules) make changes such as `<` → `<=`, `and` → `or`,
  `a or b` → `b`, `return x` → `return None`, `if x` → `if not x`, and a call → `pass`.
- **Findings.** On one pull request from each of [thirty public projects](corpus/README.md), `0.10.0` reported 302
  mutations. Two models and the project owner judged 190 of them worth a new or better test, 55 of those in one project. Most of the
  rest changed nothing you could observe, or nothing that matters.
- **Time.** Tests run again for every mutation, so a slow suite makes a slow check. See
  [performance](docs/performance.md).
- **Limits.** Code that runs only at import or only in a child process is [not checked](docs/cli-contract.md#limits).

## Documentation

- [CLI contract](docs/cli-contract.md): scope, settings, rules, verdicts, exit codes, limits
- [Performance](docs/performance.md): where the time goes, `--jobs`, measurements
- [Public corpus](corpus/README.md): the pinned projects, how builds are compared, the results
- [Contributing](CONTRIBUTING.md): pull requests, releases and gates

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
