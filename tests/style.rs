//! The repository's own prose rules: no comment over 50 words and no docstring over 150.

use std::fs;
use std::path::Path;
use std::process::Command;

use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

const COMMENT_LIMIT: usize = 50;
const DOCSTRING_LIMIT: usize = 150;
const TOOPROLIX: &str = "tooprolix==0.8.1";

/// Every violation in one Rust source, as `line: message`.
///
/// A block is a run of comments of one style with only whitespace between them; a comment after code
/// is a block of its own. Words are counted as tooprolix counts them: punctuation separates and is not
/// a word.
fn violations(source: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let (mut offset, mut open, mut code_line) = (0, false, 0);
    for token in tokenize(source, FrontmatterAllowed::No) {
        let start = offset;
        offset += token.len as usize;
        let line = |end: usize| source[..end].matches('\n').count() + 1;
        match token.kind {
            TokenKind::Whitespace => {}
            TokenKind::LineComment { doc_style } | TokenKind::BlockComment { doc_style, .. } => {
                let words = source[start..offset]
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|word| !word.is_empty())
                    .count();
                match blocks.last_mut() {
                    Some((last, _, total)) if open && *last == doc_style => *total += words,
                    _ => blocks.push((doc_style, line(start), words)),
                }
                open = code_line != line(start);
            }
            _ => (open, code_line) = (false, line(offset)),
        }
    }
    blocks
        .into_iter()
        .filter_map(|(style, line, words)| {
            let (kind, limit) = match style {
                None => ("comment", COMMENT_LIMIT),
                Some(_) => ("docstring", DOCSTRING_LIMIT),
            };
            (words > limit).then(|| {
                format!("{line}: {kind} is {words} words long, over the {limit}-word limit")
            })
        })
        .collect()
}

#[test]
fn a_comment_may_hold_exactly_the_limit_and_slashes_in_a_string_are_none() {
    let source = |words| {
        let block = "// word\n".repeat(words);
        format!("let url = \"https://x\";\n{block}\n// end\n")
    };
    assert!(violations(&source(COMMENT_LIMIT - 1)).is_empty());
    assert_eq!(
        violations(&source(COMMENT_LIMIT)),
        ["2: comment is 51 words long, over the 50-word limit"]
    );
}

#[test]
fn a_comment_after_code_is_a_block_of_its_own() {
    let half = "word ".repeat(COMMENT_LIMIT / 2 + 1);
    let source = format!("// {half}\nf(); // {half}\n// {half}\ng(); /* {half} */\n");
    assert!(violations(&source).is_empty());
}

#[test]
fn a_docstring_may_hold_exactly_the_limit() {
    let doc = |words| format!("//! start\n\n{}fn f() {{}}\n", "/// word\n".repeat(words));
    assert!(violations(&doc(DOCSTRING_LIMIT)).is_empty());
    assert_eq!(
        violations(&doc(DOCSTRING_LIMIT + 1)),
        ["3: docstring is 151 words long, over the 150-word limit"]
    );
}

#[test]
fn rust_files_have_short_comments_and_docstrings() {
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

/// tooprolix reads the limits from `[tool.tooprolix]`; they must be those for Rust.
#[test]
fn python_files_have_short_comments_and_docstrings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config =
        fs::read_to_string(root.join("pyproject.toml")).expect("pyproject.toml is readable");
    for limit in [
        format!("\ncomment-max-volume = {COMMENT_LIMIT}\n"),
        format!("\ndocstring-max-volume = {DOCSTRING_LIMIT}\n"),
    ] {
        assert!(
            config.contains(&limit),
            "pyproject.toml no longer has{limit}"
        );
    }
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
