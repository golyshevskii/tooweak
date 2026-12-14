<p align="center">
  <img src="assets/tooweak.gif" width="68" height="68" alt="">
</p>

<h1 align="center">tooweak</h1>

<p align="center">
  <strong>Green is not proof.</strong>
  <br>
  Deterministic detection of weak tests in Python repositories.
</p>

<p align="center">
  <img src="https://img.shields.io/pypi/v/tooweak?color=CCCCCC&labelColor=12130f" alt="PyPI">
  <img src="https://img.shields.io/python/required-version-toml?tomlFilePath=https%3A%2F%2Fraw.githubusercontent.com%2Fgolyshevskii%2Ftooweak%2Fmain%2Fpyproject.toml&color=CCCCCC&logo=python&labelColor=12130f" alt="Python">
  <img src="https://img.shields.io/badge/rust-powered-CCCCCC.svg?logo=rust&labelColor=12130f" alt="Powered by Rust">
</p>

Finds weak tests in Python code. `tooweak` changes one expression in your code, reruns the tests
that execute it, and reports the changes your tests did not notice.

> [!NOTE]
> Early development: nothing is released yet.

## Usage

```console
$ tooweak check --diff main
src/shop/config.py:5: TWK004 the tests passed with this change
  - return settings.get("currency") or (DEFAULT_CURRENCY)
  + return (DEFAULT_CURRENCY)
  executed by: tests/test_config.py::test_default_currency
checked 3 mutations: 2 noticed by the tests, 1 not noticed, 0 without a reliable answer; 0 not executed by any test; baseline 0.2s, 3 mapped runs 0.5s, 1 confirmation runs 0.2s, total 0.8s
```

Exit codes: `0` every checked change was noticed, `1` one was not, `2` no reliable answer.
Settings, rules and limits: [docs/cli-contract.md](docs/cli-contract.md).
`--jobs <n>` checks several changes at once; timings: [docs/performance.md](docs/performance.md).

## Development

```console
$ make check
```

The Rust toolchain is pinned in `rust-toolchain.toml`; `make help` lists the individual gates.
