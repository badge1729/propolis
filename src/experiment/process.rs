//! Child process ownership shared by experiments and the Lean worker.
use std::{
    io,
    process::{Child, Command},
};

/// A supervised subprocess, including its descendants. Dropping the handle
/// terminates the tree and reaps the process, including on an early error.
pub(crate) struct Group {
    pub(crate) child: Child,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
    #[cfg(unix)]
    group: Option<i32>,
}

impl Drop for Group {
    fn drop(&mut self) {
        self.stop_tree();
        // Also covers partial startup failures before the group was assigned.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
impl Group {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;
        let child = command.process_group(0).spawn()?;
        Ok(Self {
            group: Some(child.id() as i32),
            child,
        })
    }
    pub(super) fn stop_tree(&mut self) {
        if let Some(id) = self.group.take() {
            // SAFETY: the child was started as leader of a new process group.
            unsafe {
                libc::kill(-id, libc::SIGKILL);
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
    };

    fn create_job() -> io::Result<OwnedHandle> {
        // SAFETY: Both parameters are optional. A new unnamed job returns
        // a uniquely owned, non-inheritable handle or null on failure.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The successful call above transfers ownership to us once.
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: The job and the initialized limits structure both live
        // throughout this call; the information class and buffer size match.
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    // ChildExt::main_thread_handle is nightly-only. The suspended child has
    // a single thread, which the stable Windows snapshot APIs can identify.
    fn resume(child: &Child) -> io::Result<()> {
        // SAFETY: The thread snapshot API ignores the optional process ID.
        let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: A successful snapshot is an owned CloseHandle handle.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        // SAFETY: `entry` is sized for THREADENTRY32 and writable. The
        // snapshot remains alive until the end of enumeration.
        let mut ok = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        while ok != 0 {
            if entry.th32OwnerProcessID == child.id() {
                // SAFETY: Open by numeric ID, requesting only resume rights.
                let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if raw.is_null() {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: OpenThread transferred a non-null handle to us.
                let thread = unsafe { OwnedHandle::from_raw_handle(raw) };
                // SAFETY: The owned thread has resume rights and stays open for this call.
                if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                return Ok(());
            }
            // Windows may shorten dwSize on return.
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            // SAFETY: The snapshot is live and entry again exposes the full buffer.
            ok = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        Err(io::Error::last_os_error())
    }

    impl Group {
        pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
            let job = create_job()?;
            let handle = job.as_raw_handle();
            // Do not allow a child to fork before it belongs to the job.
            // Put it under our Drop guard before the first fallible OS call.
            let child = command
                .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
                .spawn()?;
            let process = Self {
                child,
                job: Some(job),
            };
            // SAFETY: The job and child process handles are both owned by
            // `process` for this call. Windows borrows, never consumes them.
            if unsafe { AssignProcessToJobObject(handle, process.child.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            resume(&process.child)?;
            Ok(process)
        }

        pub(in crate::experiment) fn stop_tree(&mut self) {
            drop(self.job.take());
        }
    }
}
