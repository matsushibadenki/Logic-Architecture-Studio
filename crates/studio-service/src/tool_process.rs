//! Own the native EDA process group until the stage leader has been reaped.
use std::{
    io,
    process::{Child, ExitStatus},
};

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn exited(child: &mut Child) -> io::Result<bool> {
    // Keep the leader waitable. Its PID cannot be recycled as another
    // process group's ID between observing exit and signalling the group.
    loop {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id() as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == 0 {
            // Zero-initialization also covers systems that leave info untouched
            // when the child has not yet exited.
            return Ok(unsafe { info.assume_init().si_pid() } != 0);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn exited(child: &mut Child) -> io::Result<bool> {
    child.try_wait().map(|status| status.is_some())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn finish(child: &mut Child, _abort: bool) -> io::Result<ExitStatus> {
    // The command was spawned with process_group(0), and exited() has
    // retained the leader even if a compiler or simulator has already exited.
    let group = -(child.id() as libc::pid_t);
    let result = unsafe { libc::kill(group, libc::SIGKILL) };
    if result == -1 {
        let error = io::Error::last_os_error();
        #[cfg(target_os = "macos")]
        if error.raw_os_error() == Some(libc::EPERM) && exited(child)? {
            // Darwin can report EPERM when only the zombie leader remains.
            // Reap it, then probe for existence without signalling anyone.
            let status = child.wait()?;
            if unsafe { libc::kill(group, 0) } == -1
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                return Ok(status);
            }
            return Err(error);
        }
        if error.raw_os_error() != Some(libc::ESRCH) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }
    child.wait()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn finish(child: &mut Child, abort: bool) -> io::Result<ExitStatus> {
    if abort && child.try_wait()?.is_none() {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = child.kill();
    }
    child.wait()
}
