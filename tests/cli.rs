//! The executable's contract: what it prints and how it exits.

use std::process::{Command, Output, Stdio};

fn tooweak(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tooweak"))
        .args(args)
        .output()
        .expect("the tooweak binary runs")
}

#[test]
fn version_goes_to_stdout_and_exits_zero() {
    let out = tooweak(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        concat!("tooweak ", env!("CARGO_PKG_VERSION"), "\n")
    );
}

#[test]
fn help_goes_to_stdout_and_exits_zero() {
    let out = tooweak(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("Usage: tooweak"));
}

#[test]
fn anything_else_names_the_argument_and_exits_two() {
    for args in [&["--nope"][..], &["check", "--nope"], &["run"], &[]] {
        let out = tooweak(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.starts_with("error: ") && stderr.ends_with("; see `tooweak --help`\n"),
            "{args:?}: {stderr}"
        );
        assert_eq!(stderr.lines().count(), 1, "{args:?}: {stderr}");
        if let Some(last) = args.last() {
            assert!(stderr.contains(&format!("`{last}`")), "{args:?}: {stderr}");
        }
    }
}

#[test]
fn a_closed_stdout_pipe_is_not_a_failure() {
    for flag in ["--help", "--version"] {
        let (reader, writer) = std::io::pipe().expect("a pipe opens");
        drop(reader);
        let out = Command::new(env!("CARGO_BIN_EXE_tooweak"))
            .arg(flag)
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("the tooweak binary runs");
        assert_eq!(out.status.code(), Some(0), "{flag}");
        assert!(
            out.stderr.is_empty(),
            "{flag}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
