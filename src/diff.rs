//! What changed since the merge base of a revision and `HEAD`, through the `git` executable.
//!
//! The working tree is compared with the merge base, so uncommitted edits count. An untracked
//! file that git does not ignore is changed in full. A hunk that only deletes lines leaves a
//! deletion point at the line before it, so a test that lost an `assert` still counts as changed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The changed Python files of a repository.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Changes {
    /// The files that still exist, by canonical path.
    pub(crate) files: BTreeMap<PathBuf, FileChanges>,
    deleted: bool,
}

impl Changes {
    pub(crate) fn nothing(&self) -> Option<&'static str> {
        match (self.files.is_empty(), self.deleted) {
            (false, _) => None,
            (true, false) => Some("no Python file changed"),
            (true, true) => Some("Python files were only deleted"),
        }
    }
}

/// The changes of one file, in the new version's 1-based lines.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct FileChanges {
    /// Inclusive ranges of added or modified lines. Where text came and nothing went, the blank lines
    /// around it are left out: a new test does not change its neighbours.
    pub(crate) lines: Vec<(u32, u32)>,
    /// Lines after which lines were deleted; `0` means before the first line.
    pub(crate) deleted_after: Vec<u32>,
    /// Lines from which on the first function lost a decorator.
    pub(crate) undecorated: Vec<u32>,
    pub(crate) removed: Vec<Removed>,
}

/// The text one hunk removed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Removed {
    /// How many lines of the new version stand before it.
    pub(crate) after: u32,
    /// Whether other text came in its place.
    pub(crate) replaced: bool,
    pub(crate) text: String,
}

impl FileChanges {
    pub(crate) fn touches(&self, span: (u32, u32), with_deletions: bool) -> bool {
        self.lines
            .iter()
            .any(|&(first, last)| first <= span.1 && span.0 <= last)
            || (with_deletions
                && self
                    .deleted_after
                    .iter()
                    .any(|&line| span.0 <= line.max(1) && line.max(1) <= span.1))
    }

    /// The first changed line in the inclusive line range `span`.
    pub(crate) fn first_in(&self, span: (u32, u32)) -> Option<u32> {
        self.lines
            .iter()
            .filter(|(first, last)| *first <= span.1 && span.0 <= *last)
            .map(|(first, _)| *first.max(&span.0))
            .min()
    }

    /// The changed ranges and, as one line each, the places of deletions.
    pub(crate) fn ranges(&self) -> impl Iterator<Item = (u32, u32)> {
        let deleted = self.deleted_after.iter().map(|&line| line.max(1));
        self.lines
            .iter()
            .copied()
            .chain(deleted.map(|line| (line, line)))
    }

    /// Whether a change lies in none of the inclusive line ranges `spans`.
    pub(crate) fn outside(&self, spans: &[(u32, u32)]) -> bool {
        self.ranges()
            .any(|(first, last)| !spans.iter().any(|span| span.0 <= first && last <= span.1))
    }
}

pub(crate) fn changes(dir: &Path, rev: &str) -> Result<Changes, String> {
    let top = PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?.trim_end());
    let base = git(dir, &["merge-base", rev, "HEAD"]).map_err(|error| {
        let silent = error.ends_with(": ");
        let joint = if silent { "" } else { "; " };
        match git(dir, &["rev-parse", "--is-shallow-repository"]) {
            Ok(shallow) if shallow.trim() == "true" => format!(
                "{error}{joint}this clone is shallow, fetch its history first: \
                 `git fetch --unshallow`"
            ),
            _ if silent => format!("{error}{rev} and HEAD have no common commit"),
            _ => error,
        }
    })?;
    let diff = git(
        &top,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "-U0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--text",
            "--inter-hunk-context=0",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            base.trim_end(),
            "--",
            "*.py",
        ],
    )?;
    let (changed, deleted) = parse(&diff);
    let mut found = BTreeMap::new();
    for (name, file) in changed {
        if let Some(path) = regular(&top.join(name)) {
            found.insert(path, file);
        }
    }
    let untracked = git(
        &top,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            "*.py",
        ],
    )?;
    for name in untracked.split('\0').filter(|name| !name.is_empty()) {
        if let Some(path) = regular(&top.join(name)) {
            found.insert(
                path,
                FileChanges {
                    lines: vec![(1, u32::MAX)],
                    ..FileChanges::default()
                },
            );
        }
    }
    Ok(Changes {
        files: found,
        deleted,
    })
}

fn regular(path: &Path) -> Option<PathBuf> {
    // Git compares the name a link holds, not the file behind it.
    if path.is_symlink() {
        return None;
    }
    path.canonicalize().ok()
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIFF_OPTS")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .env_remove("GIT_GLOB_PATHSPECS")
        .env_remove("GIT_NOGLOB_PATHSPECS")
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !out.status.success() {
        let (args, stderr) = (args.join(" "), String::from_utf8_lossy(&out.stderr));
        return Err(match stderr.trim() {
            lines if lines.contains('\n') => {
                format!("{lines}\n`git {args}` failed (its output is above)")
            }
            line => format!("`git {args}` failed: {line}"),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Each file of a `git diff -U0` with its changes, by the path after `b/`, and whether it deletes one.
fn parse(diff: &str) -> (Vec<(String, FileChanges)>, bool) {
    let mut files: Vec<(String, FileChanges)> = Vec::new();
    let mut deleted = false;
    let mut current = false;
    let mut header = false;
    let mut inserted = None;
    let mut blank = false;
    let mut after = 0;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            header = true;
            current = false;
            inserted = None;
        } else if line.starts_with("@@ ") {
            header = false;
        }
        deleted |= header && line.starts_with("deleted file mode ");
        if let (false, true, Some(text)) = (header, current, line.strip_prefix('-')) {
            let word = text.split_whitespace().next().unwrap_or_default();
            if let Some((_, file)) = files.last_mut() {
                if matches!(word, "def" | "async" | "class") {
                    file.undecorated.retain(|&line| line != after);
                } else if word.starts_with('@') && !file.undecorated.contains(&after) {
                    file.undecorated.push(after);
                }
                if let Some(removed) = file.removed.last_mut() {
                    removed.text.push_str(text);
                    removed.text.push('\n');
                }
            }
        }
        if let (true, Some(name)) = (header, line.strip_prefix("+++ ")) {
            let name = unquoted(name.trim_end_matches('\t'));
            current = name.starts_with("b/");
            if current {
                files.push((name[2..].to_owned(), FileChanges::default()));
            }
        } else if let (true, Some(hunk)) = (current, line.strip_prefix("@@ ")) {
            let side = |sign: char| {
                hunk.split(' ')
                    .find_map(|part| part.strip_prefix(sign))
                    .and_then(range)
            };
            let Some((start, count)) = side('+') else {
                continue;
            };
            let removed = side('-').is_none_or(|(_, count)| count > 0);
            inserted = (!removed).then_some(start);
            blank = true;
            after = start + count.max(1);
            if let Some((_, file)) = files.last_mut() {
                if count == 0 {
                    file.deleted_after.push(start);
                } else {
                    file.lines.push((start, start + count - 1));
                }
                if removed {
                    file.removed.push(Removed {
                        after: start - u32::from(count > 0),
                        replaced: count > 0,
                        text: String::new(),
                    });
                }
            }
        } else if let (Some(number), Some(text)) = (inserted, line.strip_prefix('+')) {
            inserted = Some(number + 1);
            if let (false, Some((_, file))) = (text.trim().is_empty(), files.last_mut()) {
                if blank {
                    file.lines.pop();
                    blank = false;
                }
                file.lines.push((number, number));
            }
        }
    }
    (files, deleted)
}

/// The path git wrote as `name`: one with a quote, a backslash or a control character stands in quotes,
/// with escapes as in C.
fn unquoted(name: &str) -> String {
    let Some(quoted) = name
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return name.to_owned();
    };
    let mut path = String::new();
    let mut rest = quoted.chars();
    while let Some(next) = rest.next() {
        path.push(match next {
            '\\' => match rest.next() {
                Some('a') => '\u{7}',
                Some('b') => '\u{8}',
                Some('t') => '\t',
                Some('n') => '\n',
                Some('v') => '\u{b}',
                Some('f') => '\u{c}',
                Some('r') => '\r',
                Some(high @ '0'..='3') => {
                    let octal: String = [Some(high), rest.next(), rest.next()]
                        .into_iter()
                        .flatten()
                        .collect();
                    u8::from_str_radix(&octal, 8).map_or('\u{fffd}', char::from)
                }
                Some(escaped) => escaped,
                None => '\\',
            },
            plain => plain,
        });
    }
    path
}

/// `start[,count]` of one side of a hunk header; the count defaults to one.
fn range(text: &str) -> Option<(u32, u32)> {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    Some((start.parse().ok()?, count.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "\
diff --git a/src/cart.py b/src/cart.py
index 1..2 100644
--- a/src/cart.py
+++ b/src/cart.py
@@ -9 +9 @@ def shipping(total: int) -> int:
--- x
+++ a
@@ -20,0 +21,3 @@ def other():
+++ a
+    b
+    c
diff --git a/tests/test_cart.py b/tests/test_cart.py
--- a/tests/test_cart.py
+++ b/tests/test_cart.py
@@ -12,2 +11,0 @@ def test_discount():
-    assert x
-    assert y
@@ -1 +0,0 @@
-import os
diff --git a/with space/m.py b/with space/m.py
--- a/with space/m.py	
+++ b/with space/m.py	
@@ -3 +3 @@
-x = 1
+x = 2
diff --git a/tests/test_new.py b/tests/test_new.py
--- a/tests/test_new.py
+++ b/tests/test_new.py
@@ -9,0 +10,5 @@ def test_old():
+
+  \t
+def test_new():
+
+    assert x
@@ -20,0 +26 @@ def test_old():
+
@@ -30 +36,2 @@ def test_old():
-FREE = 1
+
+x = 1
diff --git a/old.py b/old.py
deleted file mode 100644
--- a/old.py
+++ /dev/null
@@ -1 +0,0 @@
-x = 1
";

    #[test]
    fn hunks_become_line_ranges_and_deletion_points() {
        let (files, deleted) = parse(DIFF);
        assert!(deleted, "old.py");
        let removed = |after, replaced, text: &str| Removed {
            after,
            replaced,
            text: text.to_owned(),
        };
        assert_eq!(
            files,
            [
                (
                    "src/cart.py".to_owned(),
                    FileChanges {
                        lines: vec![(9, 9), (21, 21), (22, 22), (23, 23)],
                        deleted_after: vec![],
                        undecorated: vec![],
                        removed: vec![removed(8, true, "-- x\n")],
                    }
                ),
                (
                    "tests/test_cart.py".to_owned(),
                    FileChanges {
                        lines: vec![],
                        deleted_after: vec![11, 0],
                        undecorated: vec![],
                        removed: vec![
                            removed(11, false, "    assert x\n    assert y\n"),
                            removed(0, false, "import os\n"),
                        ],
                    }
                ),
                (
                    "with space/m.py".to_owned(),
                    FileChanges {
                        lines: vec![(3, 3)],
                        deleted_after: vec![],
                        undecorated: vec![],
                        removed: vec![removed(2, true, "x = 1\n")],
                    }
                ),
                (
                    "tests/test_new.py".to_owned(),
                    FileChanges {
                        lines: vec![(12, 12), (14, 14), (26, 26), (36, 37)],
                        deleted_after: vec![],
                        undecorated: vec![],
                        removed: vec![removed(35, true, "FREE = 1\n")],
                    }
                ),
            ]
        );
    }

    #[test]
    fn a_path_in_quotes_is_read_as_git_wrote_it() {
        for (quoted, name) in [
            (r#""b/a\"b.py""#, "a\"b.py"),
            (r#""b/a\\b\tc.py""#, "a\\b\tc.py"),
            (r#""b/a\001\177é.py""#, "a\u{1}\u{7f}é.py"),
            ("b/a b.py\t", "a b.py"),
            ("\"b/a\\\" b.py\"\t", "a\" b.py"),
        ] {
            let diff = format!("diff --git x y\n--- x\n+++ {quoted}\n@@ -1 +1 @@\n-x\n+y\n");
            let (files, _) = parse(&diff);
            assert_eq!(files[0].0, name);
            assert_eq!(files[0].1.lines, [(1, 1)]);
        }
    }

    #[test]
    fn a_removed_decorator_belongs_to_the_function_below_the_hunk() {
        let undecorated = |hunk: &str| {
            let diff = format!("diff --git a/t.py b/t.py\n--- a/t.py\n+++ b/t.py\n{hunk}");
            parse(&diff).0.remove(0).1.undecorated
        };
        assert_eq!(undecorated("@@ -8 +7,0 @@\n-    @skip\n"), [8]);
        assert_eq!(
            undecorated("@@ -8,2 +8 @@\n-    x\n-    @skip(\n+    y\n"),
            [9]
        );
        assert_eq!(
            undecorated("@@ -8,3 +7,0 @@\n-@skip\n-def test_x():\n-    pass\n"),
            [0; 0]
        );
        assert_eq!(undecorated("@@ -8 +8 @@\n-x\n+@skip\n"), [0; 0]);
    }

    #[test]
    fn a_span_is_touched_by_overlap_or_by_a_deletion_inside_it() {
        let file = FileChanges {
            lines: vec![(9, 9)],
            deleted_after: vec![14, 0],
            ..FileChanges::default()
        };
        assert!(file.touches((5, 9), false));
        assert!(!file.touches((10, 13), true));
        assert!(!file.touches((12, 20), false));
        assert!(file.touches((12, 20), true));
        assert!(file.touches((1, 3), true));
    }
}
