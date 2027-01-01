//! Which mutations a check tries: the files, the changed tests and lines of `--diff`, and the tests
//! that executed each mutation.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::text::{at_lines, counted, five_files, key, shown};
use crate::config::Config;
use crate::diff::FileChanges;
use crate::mutate::{self, Function, Mutation};
use crate::run::{Fixture, Ran, TestInfo};

/// A mutation chosen for checking, with the tests that executed its span.
pub(super) struct Place<'a> {
    pub(super) path: PathBuf,
    /// The text the mutation's offsets refer to, shared by the places of one file.
    pub(super) source: Arc<str>,
    pub(super) mutation: Mutation,
    // Borrowed: a suite of thousands of tests can execute thousands of places.
    pub(super) tests: Vec<&'a String>,
    /// The shared fixtures whose setup executed its span.
    pub(super) fixtures: Vec<&'a Fixture>,
    /// Whether `--diff` found a changed line in the span of a mutation of this one's line.
    pub(super) changed: bool,
}

impl Place<'_> {
    pub(super) fn shares_line(&self, other: &Place<'_>) -> bool {
        self.path == other.path && self.mutation.line == other.mutation.line
    }
}

pub(super) struct Chosen<'a> {
    /// In the order of the report: with `--diff`, the lines with a changed place come first.
    pub(super) places: Vec<Place<'a>>,
    /// The verdicts file's line of each chosen mutation no test executed, with its position among
    /// the chosen mutations.
    pub(super) unexecuted: Vec<(usize, String)>,
    /// How many of `unexecuted` lie in functions, with `--diff` all in changed code. An import runs the others.
    pub(super) unexecuted_in_functions: usize,
    /// What to say once the check no longer starts again.
    pub(super) warnings: Vec<String>,
    /// How many files do not parse or are not UTF-8.
    pub(super) skipped: usize,
    /// Whether there is a file that is neither a test file nor excluded.
    pub(super) any_code: bool,
}

/// What a check looks at.
#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    /// The revision of `--diff`.
    pub(super) rev: Option<&'a str>,
    /// `--diff-only`.
    pub(super) only: bool,
}

impl Scope<'_> {
    /// Whether the check goes on after the changed code, so that messages must tell the two apart.
    pub(super) fn both(self) -> bool {
        self.rev.is_some() && !self.only
    }
}

/// The passing tests of the baseline and the lines each executed, by file.
type Coverage<'a> = BTreeMap<&'a Path, Vec<(&'a String, &'a BTreeSet<u32>)>>;

/// Whether a change touches a mutation in `files`.
pub(super) fn touched(files: &[PathBuf], changes: Option<&BTreeMap<PathBuf, FileChanges>>) -> bool {
    files.iter().any(|file| {
        let change = changes.and_then(|changes| changes.get(file));
        change.is_some_and(|change| {
            let source = fs::read_to_string(file).unwrap_or_default();
            mutate::mutations(&source).is_ok_and(|found| {
                let mut spans = found.iter().map(|mutation| mutation.span);
                spans.any(|span| change.touches(span, false))
            })
        })
    })
}

/// The files whose lines the baseline records: those that may be mutated and every changed one but
/// `conftest.py`.
pub(super) fn watched(
    files: &[PathBuf],
    changes: Option<&BTreeMap<PathBuf, FileChanges>>,
) -> Vec<PathBuf> {
    // Only pytest knows its `testpaths`, so any changed file may hold tests. The fixtures of `conftest.py`
    // run around every test.
    let edited = changes
        .into_iter()
        .flat_map(BTreeMap::keys)
        .filter(|path| !path.ends_with("conftest.py"));
    let all: BTreeSet<&PathBuf> = files.iter().chain(edited).collect();
    all.into_iter().cloned().collect()
}

/// The text of a file and its mutations.
type Source = (Arc<str>, Vec<Mutation>);

/// The inner error says why tooweak cannot parse the file.
fn read(path: &Path) -> Result<Result<Source, String>, String> {
    let bytes =
        fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(String::from_utf8(bytes)
        .map_err(|_| "not UTF-8".to_owned())
        .and_then(|source| mutate::mutations(&source).map(|found| (source.into(), found))))
}

/// The mutations to check, with the tests that executed each, those no test executed, and the files
/// with few to check.
///
/// With `changes`, only a mutation on a changed line or executed by a changed test or a shared fixture
/// it used is chosen; with `diff_only`, none outside the changed lines.
pub(super) fn choose<'a>(
    dir: &Path,
    files: &[PathBuf],
    baseline: &'a Ran,
    passed: &BTreeSet<String>,
    changes: Option<&BTreeMap<PathBuf, FileChanges>>,
    diff_only: bool,
) -> Result<Chosen<'a>, String> {
    let tests_changed = changes.map(|changes| changed_tests(dir, baseline, changes));
    let coverage = coverage(baseline, passed);
    let shared = shared(baseline, tests_changed.as_ref());
    let mut found: Vec<Place<'_>> = Vec::new();
    let (mut unchecked, mut warnings, mut skipped) = (Vec::new(), Vec::new(), 0);
    let code_files: Vec<&PathBuf> = files
        .iter()
        .filter(|file| {
            !baseline.tests.values().any(|test| test.lies_in(file))
                && !baseline.testpaths.iter().any(|root| file.starts_with(root))
        })
        .collect();
    let any_code = !code_files.is_empty();
    let none_ran = any_code
        && !code_files.iter().any(|file| {
            coverage.contains_key(file.as_path()) || !behind(&shared, file, WHOLE).is_empty()
        });
    if none_ran {
        warnings.push(
            "no passing test ran any of the Python files to check; files under pytest's `testpaths` are \
             never changed, and a project the tests import from `site-packages` needs an editable \
             install"
                .to_owned(),
        );
    }
    for path in code_files {
        let executed = coverage.get(path.as_path()).map_or(&[][..], Vec::as_slice);
        let here = behind(&shared, path, WHOLE);
        let change = changes.and_then(|changes| changes.get(path));
        if let (None, Some(changed)) = (change, &tests_changed)
            && (diff_only
                || !(here.iter().any(|(_, used)| *used)
                    || executed.iter().any(|(test, _)| changed.contains(*test))))
        {
            continue;
        }
        let (source, mutations) = match read(path)? {
            Ok(found) => found,
            Err(why) => {
                warnings.push(format!("{} skipped: {why}", shown(dir, path)));
                skipped += 1;
                continue;
            }
        };
        let earlier = found.len();
        for mutation in mutations {
            let mut tests = covering(executed, mutation.span);
            let here = behind(&here, path, mutation.span);
            // The test that set the fixture up was skipped.
            if tests.is_empty() {
                let users: BTreeSet<_> =
                    here.iter().flat_map(|(shared, _)| &shared.tests).collect();
                tests.extend(users);
            }
            let edited = change.is_some_and(|file| file.touches(mutation.span, false));
            let chosen = edited
                || here.iter().any(|(_, used)| *used)
                || tests_changed
                    .as_ref()
                    .is_none_or(|changed| tests.iter().any(|test| changed.contains(*test)));
            if chosen {
                found.push(Place {
                    path: path.clone(),
                    source: Arc::clone(&source),
                    mutation,
                    tests,
                    fixtures: here.into_iter().map(|(shared, _)| shared).collect(),
                    changed: edited,
                });
            }
        }
        let (name, here) = (shown(dir, path), &found[earlier..]);
        unchecked.extend(match change {
            Some(file) => unexecuted_lines(&name, here, file),
            None if none_ran || changes.is_some() => None,
            None => mostly_unexecuted(&name, here),
        });
    }
    changed_first(&mut found);
    found.retain(|place| place.changed || !diff_only);
    let unexecuted = found.iter().filter(|place| place.tests.is_empty());
    let unexecuted_in_functions = unexecuted
        .filter(|place| place.mutation.in_function)
        .count();
    let (places, unexecuted) = executed_apart(dir, found);
    warnings.extend(no_test_runs(unchecked, changes.is_some()));
    Ok(Chosen {
        places,
        unexecuted,
        unexecuted_in_functions,
        warnings,
        skipped,
        any_code,
    })
}

fn coverage<'a>(baseline: &'a Ran, passed: &BTreeSet<String>) -> Coverage<'a> {
    let mut found: Coverage<'a> = BTreeMap::new();
    for (test, files) in &baseline.lines {
        if passed.contains(test) {
            for (path, lines) in files {
                found.entry(path).or_default().push((test, lines));
            }
        }
    }
    found
}

/// A shared fixture and whether a changed test used it.
type Shared<'a> = (&'a Fixture, bool);

fn shared<'a>(baseline: &'a Ran, changed: Option<&BTreeSet<String>>) -> Vec<Shared<'a>> {
    let used = |fixture: &Fixture| changed.is_some_and(|tests| !tests.is_disjoint(&fixture.tests));
    let fixtures = baseline.fixtures.iter();
    fixtures.map(|fixture| (fixture, used(fixture))).collect()
}

const WHOLE: (u32, u32) = (0, u32::MAX);

/// Those of `shared` that ran a line of `span` in the file at `path`.
fn behind<'a>(shared: &[Shared<'a>], path: &Path, span: (u32, u32)) -> Vec<Shared<'a>> {
    let ran = |fixture: &Fixture| {
        fixture
            .lines
            .get(path)
            .is_some_and(|lines| runs(lines, span))
    };
    let found = shared.iter().filter(|(fixture, _)| ran(fixture));
    found.copied().collect()
}

/// The warning about `files`, each after its number of mutations or lines without a test, if there are any.
fn no_test_runs(mut files: Vec<(usize, String)>, diff: bool) -> Option<String> {
    files.sort_by_key(|(unexecuted, _)| Reverse(*unexecuted));
    let files: Vec<String> = files.into_iter().map(|(_, file)| file).collect();
    let what = if diff {
        "these changed lines"
    } else {
        "most of this code"
    };
    (!files.is_empty()).then(|| {
        let files = five_files(&files);
        format!(
            "no passing test runs {what} inside pytest (a child process does not count): {files}"
        )
    })
}

/// What to say of a file with these `places` if no passing test executed most of its mutations in
/// functions, after the number of these.
fn mostly_unexecuted(file: &str, places: &[Place<'_>]) -> Option<(usize, String)> {
    let (mut all, mut unexecuted) = (0, 0);
    for place in places.iter().filter(|place| place.mutation.in_function) {
        all += 1;
        unexecuted += usize::from(place.tests.is_empty());
    }
    (unexecuted > all / 2).then(|| {
        let all = counted(all, "mutation");
        let said = format!("{file} ({unexecuted} of {all} in functions)");
        (unexecuted, said)
    })
}

/// The same with `--diff`: the changed lines of `file` on which only places no test executed lie. An
/// expression that starts on an unchanged line counts for its first changed one.
fn unexecuted_lines(
    file: &str,
    places: &[Place<'_>],
    changes: &FileChanges,
) -> Option<(usize, String)> {
    let lines = |executed: bool| -> BTreeSet<u32> {
        places
            .iter()
            .filter(|place| place.mutation.in_function && place.tests.is_empty() != executed)
            .filter_map(|place| {
                let (line, span) = (place.mutation.line, place.mutation.span);
                let own = changes.first_in((line, span.1));
                own.or_else(|| changes.first_in(span))
            })
            .collect()
    };
    let unexecuted = &lines(false) - &lines(true);
    (!unexecuted.is_empty()).then(|| (unexecuted.len(), at_lines(file, &unexecuted)))
}

/// The places a test executed, and the verdicts file's line of each other with its position in `found`.
fn executed_apart<'a>(dir: &Path, found: Vec<Place<'a>>) -> (Vec<Place<'a>>, Vec<(usize, String)>) {
    let mut places = Vec::new();
    let mut unexecuted = Vec::new();
    for (position, place) in found.into_iter().enumerate() {
        if place.tests.is_empty() {
            let line = format!("{} unexecuted\n", key(dir, &place.path, &place.mutation));
            unexecuted.push((position, line));
        } else {
            places.push(place);
        }
    }
    (places, unexecuted)
}

/// Moves each line with a changed place, all its places together, before the others.
fn changed_first(places: &mut [Place<'_>]) {
    for line in places.chunk_by_mut(Place::shares_line) {
        let changed = line.iter().any(|place| place.changed);
        for place in line {
            place.changed = changed;
        }
    }
    places.sort_by_key(|place| !place.changed);
}

fn runs(lines: &BTreeSet<u32>, span: (u32, u32)) -> bool {
    lines.range(span.0..=span.1).next().is_some()
}

/// The tests in `executed` that ran a line of `span`, in node id order.
fn covering<'a>(executed: &[(&'a String, &BTreeSet<u32>)], span: (u32, u32)) -> Vec<&'a String> {
    executed
        .iter()
        .filter(|(_, lines)| runs(lines, span))
        .map(|(test, _)| *test)
        .collect()
}

/// The tests that changed: those of [`changed_here`] and those that call a function [`changed_calls`]
/// names, in every changed test file and helper.
fn changed_tests(
    dir: &Path,
    baseline: &Ran,
    changes: &BTreeMap<PathBuf, FileChanges>,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (path, file) in changes {
        let here: Vec<(&String, &TestInfo)> = baseline
            .tests
            .iter()
            .filter(|(_, test)| test.lies_in(path))
            .collect();
        let relative = path.strip_prefix(dir).unwrap_or(path);
        if here.is_empty()
            && !is_test_file(relative)
            && !baseline.testpaths.iter().any(|root| path.starts_with(root))
        {
            continue;
        }
        let source = fs::read_to_string(path).unwrap_or_default();
        let functions = mutate::functions(&source).unwrap_or_default();
        let apart = removed_apart(&source, &functions, file);
        let undecorated: Vec<Function> = file
            .undecorated
            .iter()
            .filter_map(|&line| {
                let below = functions.iter().filter(|function| function.whole.0 >= line);
                below.min_by_key(|function| function.whole.0).copied()
            })
            .collect();
        found.extend(changed_here(path, file, &here, &undecorated, apart));
        let calls = changed_calls(file, &functions, undecorated, apart);
        let called = |files: &BTreeMap<PathBuf, BTreeSet<u32>>| {
            let lines = files.get(path);
            lines.is_some_and(|lines| calls.iter().any(|function| runs(lines, function.body)))
        };
        let callers = baseline.lines.iter().filter(|(_, files)| called(files));
        found.extend(callers.map(|(test, _)| test.clone()));
        let fixtures = baseline
            .fixtures
            .iter()
            .filter(|fixture| called(&fixture.lines));
        found.extend(fixtures.flat_map(|fixture| fixture.tests.iter().cloned()));
    }
    found
}

/// Whether a hunk removed text that was not all inside one function of the old version. In the new one
/// its place can be the last line of the function above, so the old one is put together and parsed.
fn removed_apart(source: &str, functions: &[Function], file: &FileChanges) -> bool {
    let code = |line: &str| !matches!(line.trim_start().chars().next(), None | Some('#'));
    let mut rest = source.split_inclusive('\n');
    let mut old = String::new();
    let (mut read, mut written) = (0, 0);
    let mut removed = Vec::new();
    for hunk in &file.hunks {
        let kept = hunk.after.saturating_sub(read);
        old.extend(rest.by_ref().take(kept as usize));
        written += kept;
        // Not a new function in the place of an old one, but a part of the function above.
        let continues = hunk.added == 0
            || functions
                .iter()
                .any(|function| function.whole.0 <= hunk.after && hunk.after < function.whole.1);
        let mut first = continues.then_some(written);
        let mut last = None;
        for line in hunk.removed.lines() {
            written += 1;
            if code(line) {
                first = first.or(Some(written));
                last = Some(written);
            }
        }
        removed.extend(first.zip(last));
        old.push_str(&hunk.removed);
        rest.by_ref().take(hunk.added as usize).for_each(drop);
        read = hunk.after + hunk.added;
    }
    if removed.is_empty() {
        return false;
    }
    old.extend(rest);
    mutate::functions(&old).is_some_and(|functions| {
        let inside = |&(first, last): &(u32, u32)| {
            let mut wholes = functions.iter().map(|function| function.whole);
            wholes.any(|whole| whole.0 <= first && last <= whole.1)
        };
        !removed.iter().all(inside)
    })
}

/// Of the tests in `here`, those of the file at `path`, the ones whose function a change touches, or
/// all when it lies outside their functions or removed text `apart` from them.
fn changed_here(
    path: &Path,
    file: &FileChanges,
    here: &[(&String, &TestInfo)],
    undecorated: &[Function],
    apart: bool,
) -> Vec<String> {
    let span = |test: &TestInfo| test.span.filter(|_| test.defined == path);
    let spans: Vec<(u32, u32)> = here.iter().filter_map(|(_, test)| span(test)).collect();
    let outside = apart || file.outside(&spans);
    let changed = |span: (u32, u32)| {
        file.touches(span, true) || undecorated.iter().any(|function| function.whole == span)
    };
    here.iter()
        .filter(|(_, test)| outside || span(test).is_some_and(changed))
        .map(|(id, _)| (*id).clone())
        .collect()
}

/// The innermost function around each changed line, or all when one lies outside `functions` or text
/// `apart` from them was removed.
fn changed_calls(
    file: &FileChanges,
    functions: &[Function],
    undecorated: Vec<Function>,
    apart: bool,
) -> Vec<Function> {
    let wholes: Vec<(u32, u32)> = functions.iter().map(|function| function.whole).collect();
    if apart || file.outside(&wholes) {
        return functions.to_vec();
    }
    let innermost = |line: u32| {
        functions
            .iter()
            .filter(|function| (function.whole.0..=function.whole.1).contains(&line))
            .min_by_key(|function| function.whole.1 - function.whole.0)
    };
    let mut found = undecorated;
    found.extend(
        file.ranges()
            .flat_map(|(first, last)| first..=last)
            .filter_map(innermost),
    );
    found
}

/// The Python files under `paths` that may be mutated, canonical and sorted.
pub(super) fn candidates(
    dir: &Path,
    paths: &[PathBuf],
    config: &Config,
) -> Result<Vec<PathBuf>, String> {
    let roots = if paths.is_empty() {
        vec![dir.to_path_buf()]
    } else {
        paths
            .iter()
            .map(|path| {
                dir.join(path)
                    .canonicalize()
                    .map_err(|error| format!("{}: {error}", path.display()))
            })
            .collect::<Result<_, _>>()?
    };
    let mut found = BTreeSet::new();
    for root in roots {
        walk(&root, &mut found, true);
    }
    Ok(found
        .into_iter()
        .filter(|file| {
            !config
                .exclude
                .iter()
                .any(|excluded| file.starts_with(excluded))
        })
        .filter(|file| !is_test_file(file.strip_prefix(dir).unwrap_or(file)))
        .collect())
}

/// Skips hidden directories, `__pycache__`, `node_modules` and virtual environments below `root`.
fn walk(path: &Path, found: &mut BTreeSet<PathBuf>, root: bool) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if path.is_file() {
        if let (true, Ok(real)) = (
            path.extension().is_some_and(|ext| ext == "py"),
            path.canonicalize(),
        ) {
            found.insert(real);
        }
        return;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let skipped = name.starts_with('.')
        || name == "__pycache__"
        || name == "node_modules"
        || path.join("pyvenv.cfg").exists()
        || path.join("conda-meta").exists();
    if !meta.is_dir() || (skipped && !root) {
        return;
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            walk(&entry.path(), found, false);
        }
    }
}

fn is_test_file(relative: &Path) -> bool {
    let name = relative.file_name().unwrap_or_default().to_string_lossy();
    name == "conftest.py"
        || name.starts_with("test_")
        || name.ends_with("_test.py")
        || relative
            .parent()
            .into_iter()
            .flat_map(Path::components)
            .any(|part| part.as_os_str() == "tests" || part.as_os_str() == "test")
}

#[cfg(test)]
mod tests {
    use super::super::tests::{place, ran};
    use super::super::verdict::Judged;
    use super::*;
    use crate::run::{Ended, Outcome};

    #[test]
    fn the_places_share_the_names_of_their_tests() {
        let (name, lines) = ("t".to_owned(), BTreeSet::from([1]));
        let tests = covering(&[(&name, &lines)], (1, 1));
        assert_eq!(tests[0].as_ptr(), name.as_ptr(), "a copy for every place");

        let names = ["a", "b"].map(String::from);
        let outcomes = [("a", Outcome::Passed), ("b", Outcome::Failed)];
        let ran = ran(&outcomes, true, Ended::Exited(Some(1)));
        let killers = Judged::mapped(&ran, &place(&names)).killed_by;
        assert_eq!(killers.len(), 1);
        assert_eq!(
            killers[0].as_ptr(),
            names[1].as_ptr(),
            "a copy for every answer"
        );
    }

    #[test]
    fn test_files_are_recognised_by_name_and_directory() {
        for test in [
            "conftest.py",
            "src/conftest.py",
            "test_a.py",
            "a_test.py",
            "tests/helpers.py",
            "src/test/data.py",
        ] {
            assert!(is_test_file(Path::new(test)), "{test}");
        }
        for code in [
            "a.py",
            "src/testing.py",
            "contest.py",
            "tests.py",
            "attest/a.py",
        ] {
            assert!(!is_test_file(Path::new(code)), "{code}");
        }
    }

    #[test]
    fn the_walk_skips_tests_caches_hidden_and_virtual_environment_directories() {
        let root = tempfile::tempdir().expect("a temp dir");
        let dir = root.path().join(".project");
        for file in [
            "src/a.py",
            "src/b.txt",
            "src/gen/g.py",
            "src/__pycache__/c.py",
            "src/.hidden/d.py",
            "node_modules/e.py",
            "venv/lib/f.py",
            "conda/lib/i.py",
            "conda/conda-meta/history",
            "tests/test_h.py",
        ] {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().expect("a parent")).expect("created");
            fs::write(path, "").expect("written");
        }
        fs::write(dir.join("venv/pyvenv.cfg"), "").expect("written");
        let dir = dir.canonicalize().expect("canonical");
        let config = Config {
            exclude: vec![dir.join("src/gen")],
            ..Config::default()
        };
        let found = candidates(&dir, &[], &config).expect("walked");
        assert_eq!(found, [dir.join("src/a.py")]);
        assert_eq!(
            candidates(&dir, &["src/gen/g.py".into()], &Config::default()).expect("walked"),
            [dir.join("src/gen/g.py")]
        );
        assert!(candidates(&dir, &["missing".into()], &config).is_err());
    }
}
