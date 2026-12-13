//! The repository's own prose rules: no comments, and no docstring over 200 words.

use std::fs;
use std::path::Path;
use std::process::Command;

use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

const DOCSTRING_LIMIT: usize = 200;
const TOOPROLIX: &str = "tooprolix==0.7.1";

/// Every violation in one Rust source, as `line: message`.
///
/// A docstring is a run of doc comments of one style with only whitespace between them. Its words
/// are counted as tooprolix counts them: punctuation separates and is not a word.
fn violations(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut docstrings = Vec::new();
    let (mut offset, mut open) = (0, false);
    for token in tokenize(source, FrontmatterAllowed::No) {
        let start = offset;
        offset += token.len as usize;
        let line = source[..start].matches('\n').count() + 1;
        match token.kind {
            TokenKind::Whitespace => {}
            TokenKind::LineComment {
                doc_style: Some(style),
            }
            | TokenKind::BlockComment {
                doc_style: Some(style),
                ..
            } => {
                let words = source[start..offset]
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|word| !word.is_empty())
                    .count();
                match docstrings.last_mut() {
                    Some((last, _, total)) if open && *last == style => *total += words,
                    _ => docstrings.push((style, line, words)),
                }
                open = true;
            }
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => {
                found.push(format!("{line}: comment"));
                open = false;
            }
            _ => open = false,
        }
    }
    for (_, line, words) in docstrings {
        if words > DOCSTRING_LIMIT {
            found.push(format!(
                "{line}: docstring is {words} words long, over the {DOCSTRING_LIMIT}-word limit"
            ));
        }
    }
    found
}

#[test]
fn a_comment_is_a_violation_but_slashes_in_a_string_are_not() {
    let source = "let url = \"https://x\"; // why\n/* block */\n/// doc\nfn f() {}\n";
    assert_eq!(violations(source), ["1: comment", "2: comment"]);
}

#[test]
fn a_docstring_may_hold_exactly_the_limit() {
    let doc = |words| format!("//! start\n\n{}fn f() {{}}\n", "/// word\n".repeat(words));
    assert!(violations(&doc(DOCSTRING_LIMIT)).is_empty());
    assert_eq!(
        violations(&doc(DOCSTRING_LIMIT + 1)),
        ["3: docstring is 201 words long, over the 200-word limit"]
    );
}

#[test]
fn rust_files_have_no_comments_and_short_docstrings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let listed = Command::new("git")
        .args(["ls-files", "-z", "-co", "--exclude-standard", "*.rs"])
        .current_dir(root)
        .output()
        .expect("git runs");
    assert!(listed.status.success(), "git ls-files failed");
    let names = String::from_utf8(listed.stdout).expect("file names are UTF-8");
    let mut files = 0;
    let mut found = Vec::new();
    for name in names.split('\0').filter(|name| !name.is_empty()) {
        let source = fs::read_to_string(root.join(name)).expect("a listed file is readable");
        files += 1;
        found.extend(
            violations(&source)
                .into_iter()
                .map(|violation| format!("{name}:{violation}")),
        );
    }
    assert!(
        files > 0,
        "git listed no Rust files, so nothing was checked"
    );
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

/// tooprolix reads the limits from `[tool.tooprolix]`: zero words of comment, 200 of docstring.
#[test]
fn python_files_have_no_comments_and_short_docstrings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config =
        fs::read_to_string(root.join("pyproject.toml")).expect("pyproject.toml is readable");
    assert!(
        config.contains("comment-max-volume = 0"),
        "pyproject.toml no longer forbids Python comments"
    );
    let out = Command::new("uvx")
        .args([TOOPROLIX, "check", "."])
        .current_dir(root)
        .output()
        .expect("uvx runs");
    assert!(
        out.status.success(),
        "\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
