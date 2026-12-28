//! Bounded output capture for a desktop probe that can be stopped on close.

use std::{
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use crate::download::signal;

pub(crate) fn output(command: &mut Command, stop: Option<&AtomicBool>) -> io::Result<Output> {
    let Some(stop) = stop else {
        return command.output();
    };
    output_until(command, stop, None)
}

pub(crate) fn output_until(
    command: &mut Command,
    stop: &AtomicBool,
    deadline: Option<Instant>,
) -> io::Result<Output> {
    let check_stop = || {
        if stop.load(Ordering::Acquire) {
            Err(interrupted())
        } else if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The engine check timed out.",
            ))
        } else {
            Ok(())
        }
    };
    check_stop()?;
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut reaping = false;
    let result = (|| {
        let mut stdout = Capture::new(child.stdout.take().expect("stdout is piped"))?;
        let mut stderr = Capture::new(child.stderr.take().expect("stderr is piped"))?;
        let mut exited_at = None::<Instant>;
        loop {
            check_stop()?;
            stdout.drain()?;
            stderr.drain()?;
            if exited_at.is_none() && signal::exited_without_reaping(child.id())? {
                exited_at = Some(Instant::now());
            }
            if let Some(at) = exited_at {
                if stdout.closed && stderr.closed {
                    break;
                }
                if at.elapsed() >= Duration::from_millis(250) {
                    // A helper may keep a pipe open after the leader exits.
                    // Its group is still ours while the leader is unreaped.
                    return Err(io::Error::other("The engine left a probe pipe open."));
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        reaping = true;
        Ok(Output {
            status: child.wait()?,
            stdout: stdout.bytes,
            stderr: stderr.bytes,
        })
    })();
    if result.is_err() && !reaping {
        let _ = signal::to_group(child.id());
        let _ = child.wait();
    }
    result
}

fn interrupted() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "The engine check was cancelled.",
    )
}

struct Capture<P> {
    pipe: P,
    bytes: Vec<u8>,
    closed: bool,
}

impl<P: Read + AsRawFd> Capture<P> {
    fn new(pipe: P) -> io::Result<Self> {
        // SAFETY: pipe owns the file descriptor throughout both calls.
        let flags = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL) };
        // SAFETY: F_SETFL expects the integer flags as its third argument.
        if flags < 0
            || unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            pipe,
            bytes: Vec::new(),
            closed: false,
        })
    }

    fn drain(&mut self) -> io::Result<()> {
        let mut buffer = [0; 8192];
        for _ in 0..8 {
            if self.closed {
                break;
            }
            match self.pipe.read(&mut buffer) {
                Ok(0) => self.closed = true,
                Ok(n) => {
                    if self.bytes.len() + n > 2 * 1024 * 1024 {
                        return Err(io::Error::other(
                            "The engine returned too much probe output.",
                        ));
                    }
                    self.bytes.extend_from_slice(&buffer[..n]);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
