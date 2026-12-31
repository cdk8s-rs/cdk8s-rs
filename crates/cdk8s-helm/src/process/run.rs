//! One child process, run to completion under a deadline.

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::HelmError;

/// How often the exit status is polled while the pipes are read.
const POLL: Duration = Duration::from_millis(5);

/// What to run. The environment is exactly `env`: nothing is inherited.
#[derive(Debug)]
pub(crate) struct Invocation {
    pub(crate) executable: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) env: Vec<(OsString, OsString)>,
    pub(crate) current_dir: PathBuf,
    pub(crate) stdin: Vec<u8>,
}

/// The deadline and the output caps of one run.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) timeout: Duration,
    pub(crate) stdout: usize,
    pub(crate) stderr: usize,
}

impl Default for Limits {
    /// 120 s; 64 MiB of stdout, ten times the largest chart measured
    /// (kube-prometheus-stack); 1 MiB of stderr.
    fn default() -> Self {
        Self { timeout: Duration::from_secs(120), stdout: 64 << 20, stderr: 1 << 20 }
    }
}

/// A process that ran to completion, successfully or not.
#[derive(Debug)]
pub(crate) struct Output {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stream {
    Stdout,
    Stderr,
}

impl Stream {
    fn name(self) -> &'static str {
        match self {
            Stream::Stdout => "stdout",
            Stream::Stderr => "stderr",
        }
    }
}

enum Reading {
    Done(Vec<u8>),
    TooLarge,
    Failed(std::io::Error),
}

/// Runs `invocation` to completion. Stdin is written on one thread while
/// stdout and stderr are read on two others, so a child that fills a pipe
/// never blocks. The deadline covers everything, the pipes included: a
/// grandchild that keeps them open is a timeout. On a timeout or an output
/// over its cap, the child's process group is killed (unix), which also
/// closes the pipes.
pub(crate) fn run(invocation: &Invocation, limits: &Limits) -> Result<Output, HelmError> {
    let deadline = Instant::now() + limits.timeout;
    let mut command = Command::new(&invocation.executable);
    command
        .args(&invocation.args)
        .env_clear()
        .envs(invocation.env.iter().map(|(k, v)| (k, v)))
        .current_dir(&invocation.current_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(|error| match error.kind() {
        ErrorKind::NotFound => HelmError::NotFound(invocation.executable.clone()),
        _ => HelmError::Spawn { executable: invocation.executable.clone(), error },
    })?;

    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    for (stream, pipe, limit) in [
        (Stream::Stdout, Box::new(stdout) as Box<dyn Read + Send>, limits.stdout),
        (Stream::Stderr, Box::new(stderr), limits.stderr),
    ] {
        let tx = tx.clone();
        thread::spawn(move || {
            let _ = tx.send((stream, read_capped(pipe, limit)));
        });
    }
    drop(tx);
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let input = invocation.stdin.clone();
    let writer = thread::spawn(move || match stdin.write_all(&input) {
        // The child exited, or closed stdin, before reading everything:
        // its exit status says what happened.
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        other => other,
    });

    let mut out = None;
    let mut err = None;
    let mut status = None;
    loop {
        match rx.recv_timeout(POLL) {
            Ok((stream, Reading::Done(bytes))) => match stream {
                Stream::Stdout => out = Some(bytes),
                Stream::Stderr => err = Some(bytes),
            },
            Ok((stream, Reading::TooLarge)) => {
                stop(&mut child);
                let limit = if stream == Stream::Stdout { limits.stdout } else { limits.stderr };
                return Err(HelmError::OutputTooLarge { stream: stream.name(), limit });
            }
            Ok((stream, Reading::Failed(error))) => {
                stop(&mut child);
                return Err(HelmError::Pipe { stream: stream.name(), error });
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => thread::sleep(POLL),
        }
        if status.is_none() {
            status = child.try_wait().map_err(|error| HelmError::Pipe { stream: "exit status", error })?;
        }
        if let (Some(status), Some(_), Some(_)) = (status, &out, &err) {
            let written = writer.join().unwrap_or_else(|_| Err(std::io::Error::other("the writer thread panicked")));
            written.map_err(|error| HelmError::Pipe { stream: "stdin", error })?;
            return Ok(Output {
                status,
                stdout: out.take().unwrap_or_default(),
                stderr: err.take().unwrap_or_default(),
            });
        }
        if Instant::now() >= deadline {
            stop(&mut child);
            return Err(HelmError::Timeout(limits.timeout));
        }
    }
}

/// Reads `pipe` to its end, or stops at `limit` bytes.
fn read_capped(mut pipe: Box<dyn Read + Send>, limit: usize) -> Reading {
    let mut bytes = Vec::new();
    let mut chunk = [0; 64 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => return Reading::Done(bytes),
            Ok(n) if bytes.len() + n > limit => return Reading::TooLarge,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Reading::Failed(error),
        }
    }
}

/// Kills the child and everything it started, then reaps it. The reader and
/// writer threads end when the pipes close; they are not waited for.
fn stop(child: &mut Child) {
    #[cfg(unix)]
    {
        // The child leads its own group (`process_group(0)`).
        let group = rustix::process::Pid::from_child(child);
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}
