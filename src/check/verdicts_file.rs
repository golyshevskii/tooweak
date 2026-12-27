//! The file `TOOWEAK_VERDICTS` names, see `docs/verdicts.md`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use super::stopped;
use crate::run::Stop;

/// Writes the verdicts file and says the `times` that go with it, unless a signal came while the check
/// still ran or printed its warnings.
pub(super) fn publish(
    verdicts: Option<Verdicts>,
    lines: &str,
    times: &str,
    interrupted: &AtomicBool,
    err: &mut impl Write,
) -> Result<(), String> {
    if interrupted.load(Ordering::Relaxed) {
        return Err(stopped(Stop::Interrupted));
    }
    if let Some(verdicts) = verdicts {
        verdicts.write(lines)?;
        let _ = writeln!(err, "{times}");
    }
    Ok(())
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
    fn write(mut self, text: &str) -> Result<(), String> {
        if let Some(file) = &mut self.file {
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
        }
    }
}

/// The file `TOOWEAK_VERDICTS` names, with the verdicts of an earlier run removed.
pub(super) fn verdicts_file() -> Result<Option<Verdicts>, String> {
    let Some(path) = std::env::var_os("TOOWEAK_VERDICTS").map(PathBuf::from) else {
        return Ok(None);
    };
    match fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(cannot_write(&path, &error));
        }
        _ => {}
    }
    let mut partial = path.clone().into_os_string();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let file = fs::File::create(&partial).map_err(|error| cannot_write(&path, &error))?;
    Ok(Some(Verdicts {
        path,
        partial,
        file: Some(file),
    }))
}

fn cannot_write(path: &Path, error: &std::io::Error) -> String {
    format!("cannot write the verdicts file {}: {error}", path.display())
}
