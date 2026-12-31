use std::{
    io::{self, Read},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use crate::process::Child;

pub(crate) fn output(command: &mut Command, stop: Option<&AtomicBool>) -> io::Result<Output> {
    #[cfg(unix)]
    if stop.is_none() {
        return command.output();
    }
    output_inner(command, stop, None)
}

pub(crate) fn output_until(
    command: &mut Command,
    stop: &AtomicBool,
    deadline: Option<Instant>,
) -> io::Result<Output> {
    output_inner(command, Some(stop), deadline)
}

fn output_inner(
    command: &mut Command,
    stop: Option<&AtomicBool>,
    deadline: Option<Instant>,
) -> io::Result<Output> {
    let check_stop = || {
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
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
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = Child::spawn(command)?;
    let mut reaping = false;
    let result = (|| {
        let mut stdout = Capture::new(child.inner_stdout()?)?;
        let mut stderr = Capture::new(child.inner_stderr()?)?;
        let mut exited_at = None::<Instant>;
        loop {
            check_stop()?;
            stdout.drain()?;
            stderr.drain()?;
            if exited_at.is_none() && child.exited_without_reaping()? {
                exited_at = Some(Instant::now());
            }
            if let Some(at) = exited_at {
                if stdout.closed && stderr.closed {
                    break;
                }
                if at.elapsed() >= Duration::from_millis(250) {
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
        let _ = child.kill_tree();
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

#[cfg(unix)]
struct Capture<P> {
    pipe: P,
    bytes: Vec<u8>,
    closed: bool,
}

#[cfg(unix)]
impl<P: Read + std::os::fd::AsRawFd> Capture<P> {
    fn new(pipe: P) -> io::Result<Self> {
        let flags = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL) };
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
                Ok(n) => self.append(&buffer[..n])?,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.bytes.len() + bytes.len() > 2 * 1024 * 1024 {
            return Err(too_much_output());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

#[cfg(windows)]
struct Capture<P> {
    pipe: P,
    bytes: Vec<u8>,
    closed: bool,
}

#[cfg(windows)]
impl<P: Read + std::os::windows::io::AsRawHandle> Capture<P> {
    fn new(pipe: P) -> io::Result<Self> {
        Ok(Self {
            pipe,
            bytes: Vec::new(),
            closed: false,
        })
    }
    fn drain(&mut self) -> io::Result<()> {
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let mut buffer = [0u8; 8192];
        for _ in 0..8 {
            if self.closed {
                break;
            }
            let mut available = 0u32;
            let ok = unsafe {
                PeekNamedPipe(
                    self.pipe.as_raw_handle() as _,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut available,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(109) {
                    self.closed = true;
                    break;
                }
                return Err(error);
            }
            if available == 0 {
                break;
            }
            let limit = (available as usize).min(buffer.len());
            let count = self.pipe.read(&mut buffer[..limit])?;
            if count == 0 {
                self.closed = true;
                break;
            }
            if self.bytes.len() + count > 2 * 1024 * 1024 {
                return Err(too_much_output());
            }
            self.bytes.extend_from_slice(&buffer[..count]);
        }
        Ok(())
    }
}

fn too_much_output() -> io::Error {
    io::Error::other("The engine returned too much probe output.")
}
