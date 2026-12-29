//! The file `TOOWEAK_VERDICTS` names and `<file>.tests` next to it, see `docs/verdicts.md`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::run::Stop;

/// Writes the verdicts file and the tests next to it, unless a signal came while the check still ran or
/// printed its warnings. Returns whether there is one.
pub(super) fn publish(
    verdicts: Option<Verdicts>,
    lines: &str,
    tests: &str,
    interrupted: &AtomicBool,
) -> Result<bool, String> {
    if interrupted.load(Ordering::Relaxed) {
        return Err(Stop::Interrupted.into());
    }
    match verdicts {
        Some(verdicts) => verdicts.write(lines, tests).map(|()| true),
        None => Ok(false),
    }
}

/// The file `TOOWEAK_VERDICTS` names. It appears only when the check finishes: the verdicts go
/// to `<path>.partial`, renamed once complete and removed when dropped unwritten, so a check
/// that failed, was interrupted or was killed never leaves a file that reads as a finished run.
pub(super) struct Verdicts {
    path: PathBuf,
    partial: PathBuf,
    file: Option<fs::File>,
}

impl Verdicts {
    fn write(mut self, text: &str, tests: &str) -> Result<(), String> {
        if let Some(file) = &mut self.file {
            let names = beside(&self.path, ".tests");
            fs::write(&names, tests).map_err(|error| cannot_write(&names, &error))?;
            file.write_all(text.as_bytes())
                .and_then(|()| fs::rename(&self.partial, &self.path))
                .map_err(|error| cannot_write(&self.path, &error))?;
        }
        self.file = None;
        Ok(())
    }
}

impl Drop for Verdicts {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            let _ = fs::remove_file(&self.partial);
            let _ = fs::remove_file(beside(&self.path, ".tests"));
        }
    }
}

/// The file `TOOWEAK_VERDICTS` names, with the verdicts of an earlier run removed.
pub(super) fn verdicts_file() -> Result<Option<Verdicts>, String> {
    let Some(path) = std::env::var_os("TOOWEAK_VERDICTS").map(PathBuf::from) else {
        return Ok(None);
    };
    for old in [&path, &beside(&path, ".tests")] {
        match fs::remove_file(old) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(cannot_write(old, &error));
            }
            _ => {}
        }
    }
    let partial = beside(&path, ".partial");
    let file = fs::File::create(&partial).map_err(|error| cannot_write(&path, &error))?;
    Ok(Some(Verdicts {
        path,
        partial,
        file: Some(file),
    }))
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn cannot_write(path: &Path, error: &std::io::Error) -> String {
    format!("cannot write the verdicts file {}: {error}", path.display())
}
