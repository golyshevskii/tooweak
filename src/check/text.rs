//! How messages name counts, tests, files and mutations.

use std::borrow::Borrow;
use std::collections::BTreeSet;
use std::path::Path;

use crate::mutate::{Mutation, Rule};

/// `1 test` or `2 tests`.
pub(super) fn counted(count: usize, what: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {what}{plural}")
}

/// The node id of the function of `test`, without its parameters.
pub(super) fn function(test: &str) -> &str {
    // A directory may have a bracket in its name.
    let name = test.find("::").unwrap_or(0);
    test[name..]
        .find('[')
        .map_or(test, |bracket| &test[..name + bracket])
}

/// The first five of `names` and how many more there are.
pub(super) fn first_five(names: &[impl Borrow<str>]) -> String {
    let first = names[..names.len().min(5)].join(", ");
    match names.len().saturating_sub(5) {
        0 => first,
        more => format!("{first} and {more} more"),
    }
}

/// At most five of `files`, each with what is said about it, and how many more there are.
pub(super) fn five_files(files: &[String]) -> String {
    let first = files[..files.len().min(5)].join("; ");
    match files.len().saturating_sub(5) {
        0 => first,
        more => format!("{first}; and {}", counted(more, "more file")),
    }
}

/// `file:1, 2`, at most five lines.
pub(super) fn at_lines(file: &str, lines: &BTreeSet<u32>) -> String {
    let first: Vec<String> = lines.iter().take(5).map(u32::to_string).collect();
    let more = if lines.len() > 5 { ", ..." } else { "" };
    format!("{file}:{}{more}", first.join(", "))
}

/// `file:1 TWK001, 2 TWK003`: every line with its rule, all that a `# !TWK001` there needs.
pub(super) fn at_rules(file: &str, places: &BTreeSet<(u32, Rule)>) -> String {
    let places = places.iter().map(|(line, rule)| format!("{line} {rule}"));
    format!("{file}:{}", places.collect::<Vec<_>>().join(", "))
}

/// `path:line:column RULE`, the key of a mutation in the verdicts file.
pub(super) fn key(dir: &Path, path: &Path, mutation: &Mutation) -> String {
    format!(
        "{}:{}:{} {}",
        shown(dir, path),
        mutation.line,
        mutation.column,
        mutation.rule
    )
}

pub(super) fn shown(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir).unwrap_or(path).display().to_string()
}
