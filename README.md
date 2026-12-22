<p align="center">
  <img src="https://raw.githubusercontent.com/golyshevskii/tooweak/main/assets/TWK.gif" width="132" height="48" alt="">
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

`tooweak` changes one expression in your code, reruns the tests that execute it, and reports the changes your tests did not notice.

## Usage

Install it next to pytest, in the environment that runs your tests. Python 3.12 or newer, macOS or Linux.

```console
$ uv add --dev tooweak
$ uv run tooweak check --diff main
src/shop/config.py:5: TWK004 the tests passed with this change
  - return settings.get("currency") or DEFAULT_CURRENCY
  + return DEFAULT_CURRENCY
  executed by: tests/test_config.py::test_default_currency
checked 3 mutations: 2 noticed by the tests, 1 not noticed, 0 without a reliable answer; 0 not executed by any test; baseline 0.5s, 3 mapped runs (2 in fast mode) 0.1s, 2 confirmation runs 0.9s, total 1.6s
```

**The changed code really runs.** A guard that is negated or removed can delete files or send requests
your tests never do: use a container or a copy when the code they run can reach something you cannot lose.

`uvx tooweak` runs outside your environment; tell it how to start your tests, with
`pytest = ["uv", "run", "pytest"]` under `[tool.tooweak]` in `pyproject.toml`.

Exit codes: `0` no change went unnoticed, `1` at least one did, `2` no reliable answer at all.
Settings, rules and limits: [docs/cli-contract.md](https://github.com/golyshevskii/tooweak/blob/main/docs/cli-contract.md).
`--jobs <n>` checks several changes at once; timings: [docs/performance.md](https://github.com/golyshevskii/tooweak/blob/main/docs/performance.md).

## Development

```console
$ make check
```

The Rust toolchain is pinned in `rust-toolchain.toml`; `make help` lists the individual gates.
