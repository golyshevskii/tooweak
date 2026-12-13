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
release. Nothing is published to crates.io or PyPI yet.
