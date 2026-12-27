<p align="center">
  <img src="assets/TWK.gif" width="132" height="48" alt="">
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
tells you that the line ran. `tooweak` makes one small change (a mutation) at a time, reruns the tests
that execute it, and shows each mutation they missed. This is called mutation testing.

## Quick start

You need Python 3.12 or newer with pytest, on macOS or Linux, and tests that pass.

> **The mutated code really runs.** A reversed condition can delete files or send real requests. Keep
> files, databases and services you cannot lose out of reach of your tests.

Wheels are ready for macOS on Apple silicon and for Linux with glibc on x86-64 and ARM64. Elsewhere, as on
an Intel Mac or Alpine, the installer builds `tooweak` from source and needs Rust 1.98.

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

The default is `"EUR"`, and the only test checks that default. It still passes when `currency()` ignores
the currency the user chose. Add a test for another one:

```python
def test_chosen_currency() -> None:
    assert currency({"currency": "USD"}) == "USD"
```

Now the tests notice all three mutations:

```console
$ uv run tooweak check --diff main
ok: 3 mutations, all noticed by the tests (0.7s)
```

When that takes too long, as in CI, stop after the lines you changed:

```console
$ uv run tooweak check --diff origin/main --diff-only
```

This misses most of what `--diff` finds, as it leaves out the unchanged code that your new tests run: on
the [public corpus](corpus/README.md), 2 of the 92 mutations worth a test were on changed lines. `diff-only = true` in `[tool.tooweak]` adds the
option to every check with `--diff`.

Leave out `--diff` to check the code your tests execute in the whole project, or pass a path:

```console
$ uv run tooweak check src/shop
```

Exit codes are the contract: `0` no mutation went unnoticed, `1` at least one did, `2` the check failed or
no mutation got a reliable answer. With `0` some may be unchecked: the last line starts with `ok:` only
when the tests noticed every mutation. See the
[CLI contract](docs/cli-contract.md#verdicts-and-exit-codes).

## Rules at a glance

| Code | Mutation |
| --- | --- |
| `TWK001` | `<` ↔ `<=`, `>` ↔ `>=` |
| `TWK002` | `==` ↔ `!=`, `is` ↔ `is not`, `in` ↔ `not in` |
| `TWK003` | `and` ↔ `or`, `not x` → `x` |
| `TWK004` | `a or b` → `b` |
| `TWK005` | `return <value>` → `return None`, except `False`, `0` and `{}` |
| `TWK006` | `+` ↔ `-`, `*` ↔ `/` |
| `TWK007` | a call on its own line → `pass`, except logging |
| `TWK008` | `True` ↔ `False` as an argument, except of logging |
| `TWK009` | `if x` → `if not x` for a simple condition |
| `TWK010` | `any(x)` ↔ `all(x)` |

Some mutations are not worth a test. Switch a rule off for one line with a marker at its end, or alone on
the line above:

```python
def trace(request_id: str | None) -> None:
    print("request", request_id or "unknown")  # !TWK004
```

`tooweak` runs `python -m pytest`. When your tests need another command, as under `uvx tooweak check`,
set it in `pyproject.toml`:

```toml
[tool.tooweak]
pytest = ["uv", "run", "pytest"]
exclude = ["src/generated"]  # paths that exist, never mutated
```

The details are in the [rules](docs/cli-contract.md#rules) and the [limits](docs/cli-contract.md#limits).

## Validation

Builds are compared, mutation by mutation, on a [public corpus](corpus/README.md): one pull request from each
of twenty pinned Python projects. On `0.8.0`, `tooweak` reported 192 missed mutations there, and
[92 of them](corpus/baseline/metrics.md) were judged worth a new or better test. Most of the rest changed
nothing you could observe, or nothing that matters; 15 were [false](corpus/README.md#state-of-080), all of
one kind, fixed after `0.9.0`: a test that runs the program by its path did catch them. Two models judged
each mutation on its own, and the project owner settled the disagreements.

## Why tooweak

- **Concrete.** A finding is a line, the mutations your tests missed there, and the test that ran it if only one did.
- **Made for pull requests.** `--diff` checks the lines you changed first, then the code your new and changed tests run.
- **Confirmed.** A mutation is reported only when every test that passed before still passes with it.
- **Local.** `tooweak` needs no model, network or account, and never edits your source files.

## Documentation

| Document | What is in it |
| --- | --- |
| [CLI contract](docs/cli-contract.md) | Scope, settings, rules, verdicts, exit codes, fast mode, limits |
| [Performance](docs/performance.md) | Where the time goes, `--jobs`, measurements |
| [Public corpus](corpus/README.md) | The pinned projects, how builds are compared, the results |
| [Verdicts](docs/verdicts.md) | Comparing two builds of tooweak |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Pull requests, releases and gates; `make help` lists the tasks |

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
