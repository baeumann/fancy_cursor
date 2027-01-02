//! Ties add-on processes to the life of the base application.
//!
//! On Windows they are put into a job object with "kill on close": when the base process ends for any reason
//! (also a crash or Task Manager), the system closes the handle and ends the add-ons.  Elsewhere the add-on
//! host stops its children on shutdown, and connected add-ons exit when the API disappears.

use std::process::Child;

/// Puts `child` under the base application's control.  Returns whether the system guarantees its cleanup.
#[cfg(windows)]
pub fn adopt_child(child: &Child) -> bool {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// The job handle, never closed on purpose: the system closes it when this process ends.
    static JOB: OnceLock<Option<usize>> = OnceLock::new();

    let job = JOB.get_or_init(|| {
        // SAFETY: an unnamed job with default security; the information structure is fully initialised.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            );
            (ok != 0).then_some(job as usize)
        }
    });
    let Some(job) = *job else {
        return false;
    };
    // SAFETY: both handles are valid while `child` is borrowed.
    unsafe { AssignProcessToJobObject(job as _, child.as_raw_handle().cast()) != 0 }
}

/// Puts `child` under the base application's control.  Returns whether the system guarantees its cleanup.
#[cfg(not(windows))]
pub fn adopt_child(_child: &Child) -> bool {
    false
}
