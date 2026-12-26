//! A Windows job object: a process and all that comes from it, also what has lost its parent.

use std::ffi::c_void;
use std::io::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr::null;

/// The system ends what is in the job when the last handle to it is closed.
/// The daemon has the only one, so a daemon that dies takes its sessions with it.
pub struct Job(OwnedHandle);

impl Job {
    /// Puts a process that was started just now into a job of its own.
    /// What it has started before that is not in it.
    pub fn of(process: RawHandle) -> Result<Job> {
        let done = |ok: i32| if ok == 0 { Err(Error::last_os_error()) } else { Ok(()) };
        // Without a name, and a child does not inherit the handle.
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(Error::last_os_error());
        }
        let job = Job(unsafe { OwnedHandle::from_raw_handle(handle) });
        // No limit lets a process leave the job: Git Bash and Node would make use of it for the commands they start.
        let limits = ExtendedLimits { basic: BasicLimits { limit_flags: KILL_ON_JOB_CLOSE, ..Default::default() }, ..Default::default() };
        done(unsafe { SetInformationJobObject(handle, EXTENDED_LIMIT_INFORMATION, (&raw const limits).cast(), size_of::<ExtendedLimits>() as u32) })?;
        done(unsafe { AssignProcessToJobObject(handle, process) })?;
        Ok(job)
    }

    /// Ends every process in the job.
    pub fn end(&self) {
        let _ = unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }
}

const EXTENDED_LIMIT_INFORMATION: i32 = 9;
const KILL_ON_JOB_CLOSE: u32 = 0x2000;

/// JOBOBJECT_BASIC_LIMIT_INFORMATION
#[repr(C)]
#[derive(Default)]
struct BasicLimits {
    per_process_user_time: i64,
    per_job_user_time: i64,
    limit_flags: u32,
    minimum_working_set: usize,
    maximum_working_set: usize,
    active_processes: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

/// JOBOBJECT_EXTENDED_LIMIT_INFORMATION
#[repr(C)]
#[derive(Default)]
struct ExtendedLimits {
    basic: BasicLimits,
    /// IO_COUNTERS
    io: [u64; 6],
    process_memory: usize,
    job_memory: usize,
    peak_process_memory: usize,
    peak_job_memory: usize,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<BasicLimits>() == 64 && size_of::<ExtendedLimits>() == 144);

unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
    fn SetInformationJobObject(job: RawHandle, class: i32, information: *const c_void, length: u32) -> i32;
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
    fn TerminateJobObject(job: RawHandle, exit_code: u32) -> i32;
}
