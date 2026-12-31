use std::{
    io,
    mem::{size_of, zeroed},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::Command,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        CompareObjectHandles, ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    },
    System::{
        Diagnostics::{
            Debug::{CONTEXT, GetThreadContext},
            ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
            },
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, GetProcessIdOfThread, OpenProcess, OpenThread,
            PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, SuspendThread,
            THREAD_GET_CONTEXT, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME, THREAD_SYNCHRONIZE,
            WaitForSingleObject,
        },
    },
};

// SAFETY: Only call with an owned handle returned by a Win32 constructor.
unsafe fn own_handle(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: The caller transfers ownership and the handle is valid.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

pub(super) fn spawn(command: &mut Command) -> io::Result<super::Child> {
    // SAFETY: A null name and attributes create a private, non-inheritable job.
    let job = unsafe { own_handle(CreateJobObjectW(null(), null())) }?;
    // SAFETY: This Win32 data structure accepts a zero-initialized configuration.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: The structure remains valid for the call, and the job handle is owned.
    let configured = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if configured == 0 {
        return Err(io::Error::last_os_error());
    }
    // Do not let the engine execute until its descendants are contained.
    let mut inner = command
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .spawn()?;
    let result = (|| {
        // SAFETY: The retained handles refer to the newly created job and suspended child.
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), inner.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let thread = startup_thread(inner.id())?;
        // SAFETY: The open handle refers to the one startup thread of this child.
        let resumed = unsafe { ResumeThread(thread.as_raw_handle()) };
        match resumed {
            1 => Ok(()),
            u32::MAX => Err(io::Error::last_os_error()),
            _ => Err(io::Error::other("Unexpected startup thread suspend count.")),
        }
    })();
    if let Err(error) = result {
        let _ = terminate_job(&job);
        let _ = inner.kill();
        wait_for_terminated_leader(&inner);
        return Err(error);
    }
    Ok(super::Child {
        inner,
        job,
        paused_threads: Vec::new(),
        paused: false,
    })
}

fn startup_thread(pid: u32) -> io::Result<OwnedHandle> {
    // SAFETY: The snapshot and entries are owned by this function.
    let snapshot = unsafe { own_handle(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)) }?;
    let mut entry: THREADENTRY32 = unsafe { zeroed() };
    let entry_size = size_of::<THREADENTRY32>() as u32;
    entry.dwSize = entry_size;
    let mut found = None;
    let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        if entry.dwSize == entry_size
            && entry.th32OwnerProcessID == pid
            && found.replace(entry.th32ThreadID).is_some()
        {
            return Err(io::Error::other(
                "The suspended child did not have a unique startup thread.",
            ));
        }
        entry.dwSize = entry_size;
        more = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    let thread_id = found
        .ok_or_else(|| io::Error::other("Could not find the suspended child startup thread."))?;
    // SAFETY: Open and retain the handle, then verify its owner before modifying it.
    let thread = unsafe {
        own_handle(OpenThread(
            THREAD_QUERY_LIMITED_INFORMATION | THREAD_SUSPEND_RESUME,
            0,
            thread_id,
        ))
    }?;
    if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid {
        return Err(io::Error::other(
            "The startup thread no longer belongs to the child.",
        ));
    }
    Ok(thread)
}

pub(super) fn set_paused(child: &mut super::Child, paused: bool) -> io::Result<()> {
    if paused == child.paused {
        return Ok(());
    }
    if !paused {
        if let Err(error) = resume_held(&mut child.paused_threads) {
            let _ = terminate_job(&child.job);
            return Err(error);
        }
        child.paused = false;
        return Ok(());
    }

    let mut held: Vec<OwnedHandle> = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(500);
    let result = (|| {
        for _ in 0..64 {
            let members = job_processes(&child.job)?;
            if members.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "The Windows job has exited.",
                ));
            }
            let snapshot = thread_ids()?;
            let mut changed = false;
            let mut unaccounted = false;
            for pid in &members {
                if Instant::now() >= deadline {
                    return Err(pause_timeout());
                }
                let pid = *pid;
                // Pin each process identity and verify it is still in this job before
                // inspecting or changing any of its threads.
                // SAFETY: OpenProcess returns an owned process handle or null.
                let process = match unsafe {
                    own_handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))
                } {
                    Ok(process) => process,
                    Err(_) => {
                        unaccounted = true;
                        continue;
                    }
                };
                if !in_job(process.as_raw_handle(), child.job.as_raw_handle())? {
                    unaccounted = true;
                    continue;
                }
                let mut threads = snapshot
                    .iter()
                    .filter(|&&(_, owner)| owner == pid)
                    .peekable();
                if threads.peek().is_none() {
                    unaccounted = true;
                }
                for &(tid, _) in threads {
                    if Instant::now() >= deadline {
                        return Err(pause_timeout());
                    }
                    // SAFETY: Retain the thread handle and verify its owner before suspension.
                    let rights = THREAD_QUERY_LIMITED_INFORMATION
                        | THREAD_SUSPEND_RESUME
                        | THREAD_SYNCHRONIZE
                        | THREAD_GET_CONTEXT;
                    let thread = match unsafe { own_handle(OpenThread(rights, 0, tid)) } {
                        Ok(thread) => thread,
                        Err(_) => {
                            unaccounted = true;
                            continue;
                        }
                    };
                    if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid
                        || !in_job(process.as_raw_handle(), child.job.as_raw_handle())?
                    {
                        unaccounted = true;
                        continue;
                    }
                    // Compare live kernel objects, not numeric IDs that can be reused.
                    // SAFETY: Both handles remain open throughout the comparison.
                    if held.iter().any(|owned| unsafe {
                        CompareObjectHandles(owned.as_raw_handle(), thread.as_raw_handle()) != 0
                    }) {
                        continue;
                    }
                    // SAFETY: The retained, owner-checked handle is a member of our job.
                    if unsafe { SuspendThread(thread.as_raw_handle()) } == u32::MAX {
                        unaccounted = true;
                        continue;
                    }
                    // Record exactly one increment, even for previously suspended threads.
                    held.push(thread);
                    confirm_suspension(held.last().expect("just retained"))?;
                    changed = true;
                }
            }
            if !changed && !unaccounted {
                let mut latest = job_processes(&child.job)?;
                let mut examined = members;
                latest.sort_unstable();
                examined.sort_unstable();
                if latest == examined {
                    return Ok(());
                }
            }
        }
        Err(pause_timeout())
    })();
    if let Err(error) = result {
        if resume_held(&mut held).is_err() {
            let _ = terminate_job(&child.job);
        }
        return Err(error);
    }
    child.paused_threads = held;
    child.paused = true;
    Ok(())
}

fn confirm_suspension(thread: &OwnedHandle) -> io::Result<()> {
    #[cfg(target_arch = "x86_64")]
    use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_AMD64 as CONTEXT_CONTROL;
    #[cfg(target_arch = "x86")]
    use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_X86 as CONTEXT_CONTROL;
    #[cfg(target_arch = "aarch64")]
    use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT_CONTROL_ARM64 as CONTEXT_CONTROL;

    #[repr(align(16))]
    struct AlignedContext(CONTEXT);
    // SAFETY: This Win32 register structure can be initialized to zero before setting ContextFlags.
    let mut context = AlignedContext(unsafe { zeroed() });
    context.0.ContextFlags = CONTEXT_CONTROL;
    // SuspendThread only sends a request. Reading the context synchronizes with
    // the suspension before the next snapshot can certify a quiescent job.
    // SAFETY: The owned thread was suspended and the aligned out buffer is valid.
    if unsafe { GetThreadContext(thread.as_raw_handle(), &mut context.0) } == 0 {
        let error = io::Error::last_os_error();
        // SAFETY: This exact thread handle has SYNCHRONIZE access.
        if unsafe { WaitForSingleObject(thread.as_raw_handle(), 0) } != WAIT_OBJECT_0 {
            return Err(error);
        }
    }
    Ok(())
}

fn pause_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Windows job threads did not stabilize while pausing.",
    )
}

fn resume_held(threads: &mut Vec<OwnedHandle>) -> io::Result<()> {
    let mut first_error = None;
    for thread in threads.drain(..) {
        // SAFETY: This exact owned handle was suspended by this operation.
        if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
            let error = io::Error::last_os_error();
            // SAFETY: The held thread handle has SYNCHRONIZE access; a zero wait
            // distinguishes a terminated thread from a failed resume of a live one.
            if unsafe { WaitForSingleObject(thread.as_raw_handle(), 0) } != WAIT_OBJECT_0 {
                first_error.get_or_insert(error);
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn in_job(process: HANDLE, job: HANDLE) -> io::Result<bool> {
    let mut result = 0;
    // SAFETY: Both handles are pinned and the output pointer is valid.
    if unsafe { IsProcessInJob(process, job, &mut result) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result != 0)
    }
}

#[repr(C)]
struct ProcessIdList {
    assigned: u32,
    listed: u32,
    ids: [usize; 1024],
}

fn job_processes(job: &OwnedHandle) -> io::Result<Vec<u32>> {
    let mut list = ProcessIdList {
        assigned: 0,
        listed: 0,
        ids: [0; 1024],
    };
    // SAFETY: The fixed C-layout buffer exactly reserves the header plus 1024 native IDs.
    let ok = unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicProcessIdList,
            (&raw mut list).cast(),
            size_of::<ProcessIdList>() as u32,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if list.listed > 1024 || list.assigned > list.listed {
        return Err(io::Error::other(
            "The Windows job process snapshot was incomplete.",
        ));
    }
    Ok(list.ids[..list.listed as usize]
        .iter()
        .map(|pid| *pid as u32)
        .collect())
}

fn thread_ids() -> io::Result<Vec<(u32, u32)>> {
    // SAFETY: The snapshot and entries are owned by this function.
    let snapshot = unsafe { own_handle(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)) }?;
    let mut entry: THREADENTRY32 = unsafe { zeroed() };
    let expected = size_of::<THREADENTRY32>() as u32;
    entry.dwSize = expected;
    let mut result = Vec::new();
    let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        if entry.dwSize == expected {
            result.push((entry.th32ThreadID, entry.th32OwnerProcessID));
        }
        entry.dwSize = expected;
        more = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    if io::Error::last_os_error().raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

pub(super) fn wait_for_terminated_leader(child: &std::process::Child) {
    // SAFETY: The child retains a waitable process handle. On timeout the job's
    // kill-on-close guard is still in effect, and Windows needs no Unix-style reap.
    unsafe { WaitForSingleObject(child.as_raw_handle(), 250) };
}

pub(super) fn terminate_job(job: &OwnedHandle) -> io::Result<()> {
    // SAFETY: The job handle remains open for the call.
    if unsafe { TerminateJobObject(job.as_raw_handle(), 1) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
