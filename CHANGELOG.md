# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.10.3](https://github.com/golyshevskii/tooweak/compare/v0.10.2...v0.10.3) - 2027-01-01

### Fixed

- *(diff)* check the code behind a shared fixture for every test that uses it ([#58](https://github.com/golyshevskii/tooweak/pull/58))
- *(check)* accept a test that passed under a new parameter id ([#56](https://github.com/golyshevskii/tooweak/pull/56))

### Other

- *(corpus)* take the baseline of 0.10.3 ([#59](https://github.com/golyshevskii/tooweak/pull/59))

## [0.10.2](https://github.com/golyshevskii/tooweak/compare/v0.10.1...v0.10.2) - 2026-12-31

### Fixed

- *(diff)* count every test when text below the last one is removed ([#53](https://github.com/golyshevskii/tooweak/pull/53))
- *(check)* report a mutation as not noticed only when every test passes in one session ([#52](https://github.com/golyshevskii/tooweak/pull/52))
- *(check)* keep `+` and `-` in the next value of a `while` loop variable ([#50](https://github.com/golyshevskii/tooweak/pull/50))

## [0.10.1](https://github.com/golyshevskii/tooweak/compare/v0.10.0...v0.10.1) - 2026-12-30

### Other

- *(readme)* shorten the introduction and replace the logo ([#46](https://github.com/golyshevskii/tooweak/pull/46))
- *(corpus)* add ten held-out projects and take the baseline of 0.10.0 ([#45](https://github.com/golyshevskii/tooweak/pull/45))
- *(corpus)* take uv 0.14.0, which drops a compromised certificate authority ([#44](https://github.com/golyshevskii/tooweak/pull/44))
- *(issues)* add a template with rules for people and AI agents ([#42](https://github.com/golyshevskii/tooweak/pull/42))

## [0.10.0](https://github.com/golyshevskii/tooweak/compare/v0.9.1...v0.10.0) - 2026-12-30

### Added

- *(check)* [**breaking**] mutate `+=` and `-=` ([#36](https://github.com/golyshevskii/tooweak/pull/36))

### Fixed

- *(check)* name every timed-out mutation with its rule ([#40](https://github.com/golyshevskii/tooweak/pull/40))

## [0.9.1](https://github.com/golyshevskii/tooweak/compare/v0.9.0...v0.9.1) - 2026-12-28

### Fixed

- *(check)* run the mutated text in a file run by its path ([#35](https://github.com/golyshevskii/tooweak/pull/35))

### Other

- *(readme)* put the reasons first and drop what the CLI contract repeats ([#39](https://github.com/golyshevskii/tooweak/pull/39))
- *(check)* split check.rs into modules and shorten its argument lists ([#38](https://github.com/golyshevskii/tooweak/pull/38))

## [0.9.0](https://github.com/golyshevskii/tooweak/compare/v0.8.1...v0.9.0) - 2026-12-27

### Added

- *(check)* say only what changes the next step while a check runs ([#33](https://github.com/golyshevskii/tooweak/pull/33))
- *(check)* [**breaking**] answer in the last line, name the rule of each mutation, group what got no answer ([#32](https://github.com/golyshevskii/tooweak/pull/32))

### Fixed

- *(check)* print the result only once it counts, and name the right cause of an error ([#31](https://github.com/golyshevskii/tooweak/pull/31))

## [0.8.1](https://github.com/golyshevskii/tooweak/compare/v0.8.0...v0.8.1) - 2026-12-27

### Added

- *(diff)* name the changed lines that no passing test ran ([#28](https://github.com/golyshevskii/tooweak/pull/28))
- *(diff)* stop after the changed lines with --diff-only ([#26](https://github.com/golyshevskii/tooweak/pull/26))
- *(check)* name the gaps in what was checked ([#25](https://github.com/golyshevskii/tooweak/pull/25))

### Fixed

- *(check)* stop copying the names of tests for every mutation ([#27](https://github.com/golyshevskii/tooweak/pull/27))

### Other

- guard how test processes are killed and the change is served ([#30](https://github.com/golyshevskii/tooweak/pull/30))
- limit comments to 50 words and docstrings to 150 ([#29](https://github.com/golyshevskii/tooweak/pull/29))
- *(corpus)* add five projects, baseline on 0.8.0 ([#24](https://github.com/golyshevskii/tooweak/pull/24))
- update release-plz to 0.5.0 ([#22](https://github.com/golyshevskii/tooweak/pull/22))

## [0.8.0](https://github.com/golyshevskii/tooweak/compare/v0.7.1...v0.8.0) - 2026-12-26

### Added

- *(mutate)* [**breaking**] swap any and all ([#20](https://github.com/golyshevskii/tooweak/pull/20))
- *(diff)* answer about the changed lines first ([#19](https://github.com/golyshevskii/tooweak/pull/19))
- *(check)* say what a check does and what it left out ([#18](https://github.com/golyshevskii/tooweak/pull/18))

## [0.7.1](https://github.com/golyshevskii/tooweak/compare/v0.7.0...v0.7.1) - 2026-12-24

### Fixed

- *(check)* leave the environment as the project first saw it ([#16](https://github.com/golyshevskii/tooweak/pull/16))
- *(diff)* find a changed file whatever git makes of its path ([#15](https://github.com/golyshevskii/tooweak/pull/15))
- *(mutate)* let a reason follow a suppression comment ([#14](https://github.com/golyshevskii/tooweak/pull/14))

## [0.7.0](https://github.com/golyshevskii/tooweak/compare/v0.6.1...v0.7.0) - 2026-12-24

### Fixed

- *(config)* [**breaking**] refuse an exclude entry that does not exist ([#12](https://github.com/golyshevskii/tooweak/pull/12))
- *(diff)* follow changes in inherited tests, helpers and decorators ([#11](https://github.com/golyshevskii/tooweak/pull/11))
- *(check)* stop calling a check green when it lost a test or a slow change ([#10](https://github.com/golyshevskii/tooweak/pull/10))
- *(check)* serve the change to import hooks, mocked files and source readers ([#9](https://github.com/golyshevskii/tooweak/pull/9))

## [0.6.1](https://github.com/golyshevskii/tooweak/compare/v0.6.0...v0.6.1) - 2026-12-23

### Fixed

- *(check)* stop calling every change noticed once a change breaks the tests ([#8](https://github.com/golyshevskii/tooweak/pull/8))
- *(corpus)* share the lock between checkouts and refuse inputs that hide a regression ([#7](https://github.com/golyshevskii/tooweak/pull/7))

### Other

- *(corpus)* move the baseline to 0.6.0 ([#5](https://github.com/golyshevskii/tooweak/pull/5))

## [0.6.0](https://github.com/golyshevskii/tooweak/compare/v0.5.0...v0.6.0) - 2026-12-22

### Fixed

- *(check)* [**breaking**] a new test no longer makes the other tests of its file changed
- *(check)* close the gaps a first run on a new project shows

### Other

- license under MIT OR Apache-2.0, move to beta ([#4](https://github.com/golyshevskii/tooweak/pull/4))
- check pull request titles on the pull_request event ([#2](https://github.com/golyshevskii/tooweak/pull/2))
- *(release)* fetch without a token, the repository is public
- *(readme)* show the logo again and walk through a first check
- publish wheels and an sdist to PyPI from the release tag

## [0.5.0](https://github.com/golyshevskii/tooweak/compare/v0.4.0...v0.5.0) - 2026-12-22

### Added

- *(check)* [**breaking**] start pytest once per check, negate plain conditions

## [0.4.0](https://github.com/golyshevskii/tooweak/compare/v0.3.1...v0.4.0) - 2026-12-22

### Added

- *(check)* [**breaking**] flip True and False arguments, report one finding per line

## [0.3.1](https://github.com/golyshevskii/tooweak/compare/v0.3.0...v0.3.1) - 2026-12-21

### Other

- *(corpus)* move the baseline to 0.3.0 and measure stability over four runs
- *(corpus)* record the results of the work against its goals

## [0.3.0](https://github.com/golyshevskii/tooweak/compare/v0.2.1...v0.3.0) - 2026-12-21

### Added

- *(check)* [**breaking**] leave return False, return 0 and return {} alone

### Other

- *(corpus)* label the held-out findings and settle the noisy ones again

## [0.2.1](https://github.com/golyshevskii/tooweak/compare/v0.2.0...v0.2.1) - 2026-12-19

### Fixed

- *(corpus)* remove the caches of earlier runs before each run

## [0.2.0](https://github.com/golyshevskii/tooweak/compare/v0.1.7...v0.2.0) - 2026-12-19

### Added

- *(check)* [**breaking**] count a collection error the mutation caused as noticed

## [0.1.7](https://github.com/golyshevskii/tooweak/compare/v0.1.6...v0.1.7) - 2026-12-19

### Other

- *(corpus)* report mutations without an answer by reason and the time per mutation

## [0.1.6](https://github.com/golyshevskii/tooweak/compare/v0.1.5...v0.1.6) - 2026-12-18

### Fixed

- *(check)* check mutations in modules pytest loads as plugins

### Other

- *(corpus)* label a sample of 100 baseline findings
- *(release)* let release-plz fetch main when it updates a Release PR

## [0.1.5](https://github.com/golyshevskii/tooweak/compare/v0.1.4...v0.1.5) - 2026-12-18

### Other

- *(corpus)* add a pinned public corpus to compare builds
- *(readme)* shrink the TWK logo gif
- *(readme)* replace the logo with the TWK wordmark

## [0.1.4](https://github.com/golyshevskii/tooweak/compare/v0.1.3...v0.1.4) - 2026-12-14

### Other

- *(check)* guard every mutation's verdict against regressions

## [0.1.3](https://github.com/golyshevskii/tooweak/compare/v0.1.2...v0.1.3) - 2026-12-14

### Other

- *(check)* make the fail-fast test independent of the order of tests

## [0.1.2](https://github.com/golyshevskii/tooweak/compare/v0.1.1...v0.1.2) - 2026-12-14

### Added

- *(check)* check mutations faster and several at once with --jobs

## [0.1.1](https://github.com/golyshevskii/tooweak/compare/v0.1.0...v0.1.1) - 2026-12-13

### Other

- *(check)* stop a mutant run at its first failing test

## [0.1.0](https://github.com/golyshevskii/tooweak/releases/tag/v0.1.0) - 2026-12-13

### Added

- *(check)* add the check command

### Other

- tag releases with release-plz, starting at 0.1.0
- initialize the crate, wheel packaging and CI
- Initial commit
