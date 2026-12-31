use std::{
    io,
    process::{Child as StdChild, ChildStderr, ChildStdout, Command, ExitStatus},
};

#[cfg(windows)]
mod windows;

pub(crate) struct Child {
    inner: StdChild,
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
    #[cfg(windows)]
    paused_threads: Vec<std::os::windows::io::OwnedHandle>,
    #[cfg(windows)]
    paused: bool,
}

impl Child {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let inner = command.process_group(0).spawn()?;
            Ok(Self { inner })
        }
        #[cfg(windows)]
        {
            windows::spawn(command)
        }
    }

    #[cfg(unix)]
    pub(crate) fn id(&self) -> u32 {
        self.inner.id()
    }
    pub(crate) fn inner_stdout(&mut self) -> io::Result<ChildStdout> {
        self.inner
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("The child stdout pipe is missing."))
    }
    pub(crate) fn inner_stderr(&mut self) -> io::Result<ChildStderr> {
        self.inner
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("The child stderr pipe is missing."))
    }

    pub(crate) fn exited_without_reaping(&mut self) -> io::Result<bool> {
        #[cfg(unix)]
        {
            crate::download::signal::exited_without_reaping(self.id())
        }
        #[cfg(windows)]
        {
            Ok(self.inner.try_wait()?.is_some())
        }
    }

    pub(crate) fn kill_tree(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        {
            crate::download::signal::to_group(self.id())
        }
        #[cfg(windows)]
        {
            windows::terminate_job(&self.job)
        }
    }

    pub(crate) fn kill_leader(&mut self) -> io::Result<()> {
        self.inner.kill()
    }

    pub(crate) fn set_paused(&mut self, paused: bool) -> io::Result<()> {
        #[cfg(unix)]
        {
            let signal = if paused { libc::SIGSTOP } else { libc::SIGCONT };
            crate::download::signal::send(self.id(), signal)
        }
        #[cfg(windows)]
        {
            windows::set_paused(self, paused)
        }
    }

    pub(crate) fn abort(&mut self) {
        let terminated = self.kill_tree();
        #[cfg(unix)]
        {
            let _ = terminated;
            let _ = self.wait();
        }
        #[cfg(windows)]
        {
            if terminated.is_err() {
                let _ = self.kill_leader();
            }
            windows::wait_for_terminated_leader(&self.inner);
        }
    }

    pub(crate) fn wait(&mut self) -> io::Result<ExitStatus> {
        self.inner.wait()
    }
}
