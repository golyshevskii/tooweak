//! The test command kept alive: it collects the tests once and forks for each request.
//!
//! The first request is the baseline. When the plugin finds a fork unsafe, the same process runs
//! the baseline itself and no [`Server`] is left. The requests and answers are lines on a Unix
//! socket in the workspace, see `python/_tooweak_fork.py`.

use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::run::{Dirs, Ended, Mode, Ran, Runner, Stop, kill_group};

/// How long the server may take to end its session, or to report a fork that was killed.
const PATIENCE: Duration = Duration::from_secs(10);

/// Why no fork answers when the socket closes or stays silent.
pub(crate) const BROKEN: &str = "the process that forks broke down or hangs";

/// What one fork must do.
#[derive(Serialize)]
struct Request<'a> {
    out: &'a Path,
    map: bool,
    target: Option<&'a Path>,
    patch: &'a Path,
    marks: &'a Path,
    span: (u32, u32),
    select: Option<&'a [String]>,
    ordered: bool,
}

/// A mutation for a fork: the text of `target` with it, its lines and the tests to run in order.
pub(crate) struct Mutant<'a> {
    pub(crate) target: &'a Path,
    pub(crate) text: &'a str,
    pub(crate) span: (u32, u32),
    pub(crate) select: &'a [String],
}

/// The process that forks. Dropped before [`Server::finish`], it is killed with its fork.
pub(crate) struct Server<'a> {
    runner: &'a Runner<'a>,
    dirs: Dirs,
    stream: BufReader<UnixStream>,
    group: u32,
    /// The group of the fork that runs now, killed with the server.
    fork: Option<u32>,
    exited: Receiver<Option<i32>>,
    ended: bool,
    /// How long a run without a timeout may print nothing.
    silence: Duration,
}

impl<'a> Runner<'a> {
    /// The baseline, in a fork of a process that stays, or without a server in the process itself. The
    /// fork runs only the tests of `select`, if given, and then does not record the lines. A fork that prints nothing for `silence` hangs and is killed.
    ///
    /// # Errors
    ///
    /// Those of [`Runner::run`].
    pub(crate) fn serve(
        &'a self,
        files: &[PathBuf],
        select: Option<&[String]>,
        silence: Duration,
    ) -> Result<(Ran, Option<Server<'a>>), Stop> {
        let failed = |error: io::Error| Stop::Failed(error.to_string());
        let mode = Mode::Map { files };
        let socket = self.workspace.path("s");
        let listener = match UnixListener::bind(&socket) {
            Ok(listener) => listener,
            Err(error) => {
                let mut ran = self.run(&mode, None)?;
                ran.refused = Some(format!("no socket at {}: {error}", socket.display()));
                return Ok((ran, None));
            }
        };
        listener.set_nonblocking(true).map_err(failed)?;
        let (mut command, dirs) = self.command(&mode, "server")?;
        command.envs([
            ("TOOWEAK_SERVE", &socket),
            ("TOOWEAK_FORK", &self.workspace.path("forked")),
        ]);
        let started = Instant::now();
        let (group, exited) = self.spawn(&mut command)?;
        let stream = loop {
            if let Ok((stream, _)) = listener.accept() {
                break stream;
            }
            match exited.recv_timeout(Duration::from_millis(5)) {
                Err(RecvTimeoutError::Timeout) => {}
                code => {
                    let ended = Ended::Exited(code.ok().flatten());
                    return Ok((dirs.ran(ended, started.elapsed()).map_err(failed)?, None));
                }
            }
            if self.interrupted.load(Ordering::Relaxed) {
                kill_group(group);
                return Err(Stop::Interrupted);
            }
        };
        stream.set_nonblocking(false).map_err(failed)?;
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .and_then(|()| stream.set_write_timeout(Some(PATIENCE)))
            .map_err(failed)?;
        let mut server = Server {
            runner: self,
            dirs,
            stream: BufReader::new(stream),
            group,
            fork: None,
            exited,
            ended: false,
            silence,
        };
        if let Some(mut ran) = server.ask(None, select, None)? {
            ran.elapsed = started.elapsed();
            return Ok((ran, Some(server)));
        }
        drop(server);
        let mut ran = self.run(&mode, None)?;
        ran.refused = Some(BROKEN.to_owned());
        Ok((ran, None))
    }
}

impl Server<'_> {
    /// The run of `mutant` in a fork, killed after `timeout`; `None` when the server broke down.
    ///
    /// # Errors
    ///
    /// Those of [`Runner::run`].
    pub(crate) fn mutant(
        &mut self,
        mutant: &Mutant<'_>,
        timeout: Duration,
    ) -> Result<Option<Ran>, Stop> {
        self.ask(Some(mutant), Some(mutant.select), Some(timeout))
    }

    /// The run of `select` in a fork without a mutation, in pytest's order.
    ///
    /// # Errors
    ///
    /// Those of [`Runner::run`].
    pub(crate) fn control(
        &mut self,
        select: &[String],
        timeout: Duration,
    ) -> Result<Option<Ran>, Stop> {
        self.ask(None, Some(select), Some(timeout))
    }

    fn ask(
        &mut self,
        mutant: Option<&Mutant<'_>>,
        select: Option<&[String]>,
        timeout: Option<Duration>,
    ) -> Result<Option<Ran>, Stop> {
        let failed = |error: io::Error| Stop::Failed(error.to_string());
        let mut dirs = self.runner.workspace.dirs("fork").map_err(failed)?;
        dirs.log.clone_from(&self.dirs.log);
        let patch = self.runner.workspace.path("fork.txt");
        if let Some(mutant) = mutant {
            std::fs::write(&patch, mutant.text).map_err(failed)?;
        }
        let request = Request {
            out: &dirs.out,
            map: select.is_none(),
            target: mutant.map(|mutant| mutant.target),
            patch: &patch,
            marks: &dirs.marks,
            span: mutant.map_or((0, 0), |mutant| mutant.span),
            select,
            ordered: mutant.is_some(),
        };
        let mut line = serde_json::to_vec(&request).map_err(|error| failed(error.into()))?;
        line.push(b'\n');
        let started = Instant::now();
        if self.stream.get_mut().write_all(&line).is_err() {
            return Ok(None);
        }
        let Some(pid) = self.number(Some(PATIENCE))? else {
            return Ok(None);
        };
        // The fork waits for the `+`, so whatever happens next, it is killed with the server.
        self.fork = u32::try_from(pid).ok();
        if self.stream.get_mut().write_all(b"+").is_err() {
            return Ok(None);
        }
        let ended = if let Some(code) = self.number(timeout)? {
            Ended::Exited(Some(code))
        } else {
            if let Some(fork) = self.fork {
                kill_group(fork);
            }
            if self.number(Some(PATIENCE))?.is_none() {
                return Ok(None);
            }
            Ended::TimedOut
        };
        self.fork = None;
        dirs.ran(ended, started.elapsed()).map(Some).map_err(failed)
    }

    /// The number on the server's next line; `None` when it hung up or `timeout` passed. Without a
    /// `timeout`, the wait ends once the tests print nothing for [`Server::silence`].
    fn number(&mut self, timeout: Option<Duration>) -> Result<Option<i32>, Stop> {
        let started = Instant::now();
        let mut line = Vec::new();
        let (mut printed, mut last) = (0, started);
        loop {
            match self.stream.read_until(b'\n', &mut line) {
                Ok(_) => {
                    return Ok(std::str::from_utf8(&line)
                        .ok()
                        .and_then(|text| text.trim().parse().ok()));
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(_) => return Ok(None),
            }
            if self.runner.interrupted.load(Ordering::Relaxed) {
                return Err(Stop::Interrupted);
            }
            if timeout.is_none() {
                let size = std::fs::metadata(&self.dirs.log).map_or(0, |log| log.len());
                if size != printed {
                    (printed, last) = (size, Instant::now());
                }
            }
            if timeout.map_or(last.elapsed() >= self.silence, |limit| {
                started.elapsed() >= limit
            }) {
                return Ok(None);
            }
        }
    }

    /// Lets the server end its session, and with it whatever its plugins made; `false` unless it ends
    /// as a finished session: soon, with exit code `0` or `1` and the plugin's record.
    pub(crate) fn finish(mut self) -> bool {
        let _ = self.stream.get_ref().shutdown(std::net::Shutdown::Both);
        let Ok(code) = self.exited.recv_timeout(PATIENCE) else {
            return false;
        };
        self.ended = true;
        let ran = self.dirs.ran(Ended::Exited(code), Duration::ZERO);
        ran.is_ok_and(|ran| ran.recorded && ran.completed())
    }
}

impl Drop for Server<'_> {
    fn drop(&mut self) {
        if let Some(fork) = self.fork {
            kill_group(fork);
        }
        if !self.ended {
            kill_group(self.group);
            let _ = self.exited.recv_timeout(PATIENCE);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::run::Workspace;

    /// Stands for pytest: its "fork" prints for a second and ends after `argv[1]` seconds.
    const PRINTS: &str = "
import os, socket, subprocess, sys, time
fork = subprocess.Popen(['sleep', sys.argv[1]], start_new_session=True)
stream = socket.socket(socket.AF_UNIX)
stream.connect(os.environ['TOOWEAK_SERVE'])
stream.recv(65536)
stream.sendall(b'%d\\n' % fork.pid)
assert stream.recv(1) == b'+'
for _ in range(10):
    print('.', flush=True)
    time.sleep(0.1)
stream.sendall(b'%d\\n' % fork.wait())
stream.recv(1)
";

    #[test]
    fn a_baseline_that_falls_silent_in_a_fork_is_killed() {
        for (seconds, ended) in [("1.2", Ended::Exited(Some(0))), ("600", Ended::TimedOut)] {
            let workspace = Workspace::new().expect("a workspace");
            let dir = tempfile::tempdir().expect("a temp dir");
            let command = ["python3", "-c", PRINTS, seconds].map(String::from);
            let runner = Runner {
                command: &command,
                dir: dir.path(),
                workspace: &workspace,
                interrupted: Arc::new(AtomicBool::new(false)),
            };
            let (ran, server) = runner
                .serve(&[], None, Duration::from_millis(600))
                .expect("the run ends");
            assert_eq!(ran.ended, Some(ended), "{}", ran.output);
            server.expect("the server answered").finish();
        }
    }
}
