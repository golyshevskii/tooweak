# Contributing to tooweak

## Pull request titles and release versions

Every ordinary pull request title must follow
[Conventional Commits](https://www.conventionalcommits.org/):

```text
<type>(<optional scope>)!: <imperative summary>
```

The `!` is optional and marks a breaking change. Allowed types are `feat`, `fix`, `perf`,
`refactor`, `test`, `docs`, `chore`, `ci` and `build`.

release-plz derives the next version from the commits that land on `main`:

- ordinary pull requests are **squash-merged**, so the checked PR title is the landed commit;
- `release-plz-*` Release PRs use a **merge commit**, preserving the exact reviewed release commit;
- rebase merge is disabled.

| landed commit | while the crate is `0.x` | after `1.0.0` |
|---|---|---|
| `fix:` and other non-breaking types | patch | patch |
| `feat:` | patch | minor |
| `feat!:` / `fix!:` / `BREAKING CHANGE:` | minor | major |

## Never edit versions or the changelog by hand

release-plz writes `[package] version` in `Cargo.toml` and `CHANGELOG.md`; `pyproject.toml` takes
the version from `Cargo.toml`. Merging the Release PR creates the tag `vX.Y.Z` and the GitHub
release. The tag starts `build-artifacts.yml`: it builds the sdist and the wheels, installs and runs
each, and publishes them to PyPI once the `pypi` environment is approved. Nothing goes to crates.io.

After a change to `Cargo.lock`, regenerate the licences the wheel carries, with cargo-about 0.9.1:
`cargo about generate --fail --output-file THIRD-PARTY-LICENSES.html about.hbs`.

## No comments, no docstrings

Rust and Python files hold neither, and `tests/style.rs` and `tests/python/test_style.py` check it.
A reason goes into a name; one that a name cannot hold becomes a test that fails without it. What a
user or a maintainer needs to know goes into `docs/` or `corpus/README.md`.

## A change to what `check` decides

A pull request that changes how mutations are chosen, run or judged shows that no verdict got
worse: compare the verdicts of `main` and the branch as [docs/verdicts.md](docs/verdicts.md)
describes, on the synthetic loads of `scripts/bench.py`, and paste the report into the
description. A blocking transition needs a fix; each one that needs a human needs a sentence.

Such a pull request also runs the `reference` set of the [public corpus](corpus/README.md), and
the `random` set too when it changes the rules, the scope or how the tests run, and pastes
`corpus/report.py`'s report. A confirmed block needs a fix or a line in `corpus/explanations.txt`.

## Verdict cases

`tests/fixtures/<case>/` with an `expected` file is a verdict case: a small synthetic pytest
project, with its own test command in `[tool.tooweak]` when the default does not fit. The
`verdict_cases` test runs `tooweak check` on a copy of each and compares the verdicts with `expected`, written by hand
before the first run:

```text
# Under the mutation one test fails at once and a slower one hangs: the mutant run stops at the
# first failure, so the hanging test never starts.
src/limits.py:2 TWK005 noticed
```

- `#` lines name the one mechanism the case pins; at least one is required.
- An expectation is a line of the verdicts file. The column may be left out when the line and
  rule match one mutation; otherwise the test asks for it. Mutations not listed are not checked.
- `want <verdict>` after the verdict, as in `src/a.py:2 TWK005 missed want noticed`, marks a
  verdict known to be wrong: debt. The test fails once the verdict
  becomes the wanted one, so the fix cannot go unnoticed: write the new verdict, drop `want`.
- At most 12 expectations per case.

A case grows out of a finding in a run, public or private:

1. Name the mechanism in one sentence.
2. If an existing case's description covers it, add a line to its `expected`; otherwise write a
   new case from scratch, with made-up names and data, never code copied from a private project.
3. Show the case red on a broken build (the fix reverted, or tooweak's code mutated), or mark the
   line `want`.
4. Check the diff for private names, then commit.

A case must not repeat another's mechanism, and a verdict that depends on the order of tests
that take the same time is not accepted.
