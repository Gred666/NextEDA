//! A program and everything it starts end together: with the call at the latest. One that is known
//! to leave something running ends alone.

use std::io::{Read, Result};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

pub struct Running {
    child: Child,
    stays: bool,
}

impl Running {
    /// `stays` is whether what it starts goes on without it.
    pub fn start(command: &mut Command, stays: bool) -> Result<Self> {
        let child = system::spawn(command, stays)?;
        Ok(Self { child, stays })
    }

    pub fn stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.stdout.take().map(|pipe| Box::new(pipe) as _)
    }

    pub fn stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.stderr.take().map(|pipe| Box::new(pipe) as _)
    }

    /// `None` when it was still running after `limit`.
    pub fn wait(&mut self, limit: Duration) -> Option<ExitStatus> {
        let until = Instant::now() + limit;
        let mut pause = Duration::from_millis(1);
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status);
            }
            let left = until.checked_duration_since(Instant::now())?;
            std::thread::sleep(pause.min(left));
            pause = (pause * 2).min(Duration::from_millis(20));
        }
    }

    /// Ends whatever is left of it.
    pub fn end(&mut self) {
        system::end(&mut self.child, self.stays);
        let _ = self.child.wait();
    }
}

pub use system::{end_all, end_with_this_program};

#[cfg(unix)]
mod system {
    use std::collections::BTreeMap;
    use std::io::Result;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// What runs now, each the first of a process group, and whether the rest of its group stays.
    /// `None` once the call is over.
    static RUNNING: Mutex<Option<BTreeMap<i32, bool>>> = Mutex::new(Some(BTreeMap::new()));

    fn running() -> MutexGuard<'static, Option<BTreeMap<i32, bool>>> {
        RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn end_with_this_program(_: bool) -> Result<()> {
        Ok(())
    }

    pub fn spawn(command: &mut Command, stays: bool) -> Result<Child> {
        command.process_group(0);
        // Held while it starts, so that a call that ends meanwhile still finds it.
        let mut running = running();
        let Some(running) = running.as_mut() else {
            return Err(std::io::Error::other("这次调用已经结束"));
        };
        let child = command.spawn()?;
        running.insert(child.id().cast_signed(), stays);
        Ok(child)
    }

    fn kill(first: i32, stays: bool) {
        let whom = if stays { first } else { -first };
        // SAFETY: plain system call.
        unsafe { libc::kill(whom, libc::SIGKILL) };
    }

    pub fn end(child: &mut Child, stays: bool) {
        let first = child.id().cast_signed();
        if stays {
            // Knows whether it has ended, and its number may be another program's.
            let _ = child.kill();
        } else {
            kill(first, stays);
        }
        if let Some(running) = running().as_mut() {
            running.remove(&first);
        }
    }

    pub fn end_all() {
        for (first, stays) in running().take().into_iter().flatten() {
            kill(first, stays);
        }
    }
}

#[cfg(windows)]
mod system {
    use std::collections::BTreeMap;
    use std::io::{Error, Result};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, GetCurrentProcess, TerminateProcess,
    };

    /// The programs outside the job, by number, with their handles. `None` once the call is over.
    static OUTSIDE: Mutex<Option<BTreeMap<u32, usize>>> = Mutex::new(Some(BTreeMap::new()));

    fn outside() -> MutexGuard<'static, Option<BTreeMap<u32, usize>>> {
        OUTSIDE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts this program into a job that ends all in it when its last handle closes. The only
    /// handle is this program's, and what it starts is in the job from its first moment. With
    /// `some_stay` it can start a program outside.
    pub fn end_with_this_program(some_stay: bool) -> Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if some_stay {
            limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        }
        // SAFETY: plain Win32 calls; the job is left open on purpose.
        let done = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            !job.is_null()
                && SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                ) != 0
                && AssignProcessToJobObject(job, GetCurrentProcess()) != 0
        };
        if done {
            Ok(())
        } else {
            Err(Error::last_os_error())
        }
    }

    pub fn spawn(command: &mut Command, stays: bool) -> Result<Child> {
        if !stays {
            return command.creation_flags(CREATE_NO_WINDOW).spawn();
        }
        command.creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
        // Held while it starts, so that a call that ends meanwhile still finds it.
        let mut outside = outside();
        let Some(outside) = outside.as_mut() else {
            return Err(Error::other("这次调用已经结束"));
        };
        let child = command.spawn()?;
        outside.insert(child.id(), child.as_raw_handle() as usize);
        Ok(child)
    }

    /// What one in the job started itself goes when this program ends.
    pub fn end(child: &mut Child, _: bool) {
        let _ = child.kill();
        if let Some(outside) = outside().as_mut() {
            outside.remove(&child.id());
        }
    }

    pub fn end_all() {
        for handle in outside().take().into_iter().flat_map(BTreeMap::into_values) {
            // SAFETY: the handle is open as long as it is listed.
            unsafe { TerminateProcess(handle as HANDLE, 1) };
        }
        std::process::exit(0);
    }
}
