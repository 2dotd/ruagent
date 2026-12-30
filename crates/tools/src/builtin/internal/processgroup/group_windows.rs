//! Port of `group_windows.go`: the child is assigned to a job object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so closing the job ends every
//! process the shell spawned.

use std::io;
use std::sync::Mutex;

use tokio::process::{Child, Command};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

/// Go `Group`: the retained job handle; `None` once released or closed
/// (Go `sync.Once`). Dropping an unreleased group leaks the handle, as Go
/// does, so its members keep running.
#[derive(Debug, Default)]
pub struct Group {
    // Stored as an address: raw `HANDLE` pointers are not `Send`.
    job: Mutex<Option<usize>>,
}

/// Go returns a nil `SysProcAttr` on Windows.
pub fn configure(_cmd: &mut Command) {}

pub(super) fn attach(child: &Child) -> io::Result<Group> {
    let pid = child
        .id()
        .ok_or_else(|| io::Error::other("process already exited"))?;
    // SAFETY: plain Win32 calls; every handle opened here is closed on all
    // paths except the job handle, which the returned Group owns.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        if let Err(e) = set_limits(job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE) {
            CloseHandle(job);
            return Err(e);
        }
        let handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            let e = io::Error::last_os_error();
            CloseHandle(job);
            return Err(e);
        }
        let assigned = AssignProcessToJobObject(job, handle);
        let e = io::Error::last_os_error();
        CloseHandle(handle);
        if assigned == 0 {
            CloseHandle(job);
            return Err(e);
        }
        Ok(Group {
            job: Mutex::new(Some(job as usize)),
        })
    }
}

/// Go `setLimits`.
unsafe fn set_limits(job: HANDLE, flags: u32) -> io::Result<()> {
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
    info.BasicLimitInformation.LimitFlags = flags;
    let ok = SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        std::ptr::addr_of!(info).cast(),
        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
    );
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Go `Terminate`: closing the job kills its members; the tree is then
/// ended with `taskkill` (Go `proc.Kill` only reaches the direct child,
/// which is enough once the job is closed; without a job, `/T` still
/// reaches descendants).
pub fn terminate(pid: u32, group: Option<&Group>, _force: bool) -> io::Result<()> {
    if let Some(group) = group {
        group.close();
    }
    std::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|_| ())
}

impl Group {
    fn take(&self) -> Option<HANDLE> {
        self.job
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .map(|h| h as HANDLE)
    }

    /// Lets detached descendants survive a normal shell exit (`Release`).
    pub fn release(&self) {
        if let Some(job) = self.take() {
            // SAFETY: `job` came from CreateJobObjectW and is closed once.
            unsafe {
                let _ = set_limits(job, 0);
                CloseHandle(job);
            }
        }
    }

    /// Terminates remaining members and reports whether it closed a retained
    /// job (`Close`).
    pub fn close(&self) -> bool {
        match self.take() {
            // SAFETY: `job` came from CreateJobObjectW and is closed once.
            Some(job) => unsafe { CloseHandle(job) != 0 },
            None => false,
        }
    }
}
