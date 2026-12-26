use std::fs;
use std::path::Path;
use std::process::Command;

use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

const TOOPROLIX: &str = "tooprolix==0.8.1";

fn violations(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut offset = 0;
    let mut previous = "";
    for token in tokenize(source, FrontmatterAllowed::No) {
        let start = offset;
        offset += token.len as usize;
        let text = &source[start..offset];
        let line = source[..start].matches('\n').count() + 1;
        match token.kind {
            TokenKind::Whitespace => {}
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => {
                found.push(format!("{line}: comment"));
            }
            _ => {
                if text == "doc" && previous == "[" {
                    found.push(format!("{line}: doc attribute"));
                }
                previous = text;
            }
        }
    }
    found
}

#[test]
fn a_comment_is_a_violation_but_slashes_in_a_string_are_not() {
    let source = "let url = \"https://x\"; // why\n/* block */\nfn f() {}\n";
    assert_eq!(violations(source), ["1: comment", "2: comment"]);
}

#[test]
fn a_docstring_is_a_violation_in_every_form() {
    let source = "//! a\n/*! b */\n#![doc = \"c\"]\n/// d\n/** e */\n#[doc = \"f\"]\nfn doc() {}\n";
    assert_eq!(
        violations(source),
        [
            "1: comment",
            "2: comment",
            "3: doc attribute",
            "4: comment",
            "5: comment",
            "6: doc attribute"
        ]
    );
}

#[test]
fn rust_files_have_no_comments_and_no_docstrings() {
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

#[test]
fn python_files_have_no_comments_and_no_docstrings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config =
        fs::read_to_string(root.join("pyproject.toml")).expect("pyproject.toml is readable");
    for limit in ["\ncomment-max-volume = 0\n", "\ndocstring-max-volume = 0\n"] {
        assert!(
            config.contains(limit),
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
