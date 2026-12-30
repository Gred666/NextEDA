//! A program and everything it starts end together: with the call at the latest.

use std::io::{Read, Result};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

pub struct Running {
    child: Child,
}

impl Running {
    pub fn start(command: &mut Command) -> Result<Self> {
        system::prepare(command);
        let child = system::spawn(command)?;
        Ok(Self { child })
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
        system::end(&mut self.child);
        let _ = self.child.wait();
    }
}

pub use system::{end_all, end_with_this_program};

#[cfg(unix)]
mod system {
    use std::io::Result;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// The process group of what runs now. Also `None` once the call is over.
    static GROUP: Mutex<State> = Mutex::new(State::Idle);

    enum State {
        Idle,
        Running(i32),
        Over,
    }

    fn state() -> MutexGuard<'static, State> {
        GROUP.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn end_with_this_program() -> Result<()> {
        Ok(())
    }

    pub fn prepare(command: &mut Command) {
        command.process_group(0);
    }

    pub fn spawn(command: &mut Command) -> Result<Child> {
        // Held while it starts, so that a call that ends meanwhile still finds it.
        let mut state = state();
        if matches!(*state, State::Over) {
            return Err(std::io::Error::other("这次调用已经结束"));
        }
        let child = command.spawn()?;
        *state = State::Running(child.id().cast_signed());
        Ok(child)
    }

    fn kill(group: i32) {
        // SAFETY: plain system call.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }

    pub fn end(child: &mut Child) {
        kill(child.id().cast_signed());
        let mut state = state();
        if matches!(*state, State::Running(_)) {
            *state = State::Idle;
        }
    }

    pub fn end_all() {
        if let State::Running(group) = std::mem::replace(&mut *state(), State::Over) {
            kill(group);
        }
    }
}

#[cfg(windows)]
mod system {
    use std::io::{Error, Result};
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, GetCurrentProcess};

    /// Puts this program into a job that ends all in it when its last handle closes. The only
    /// handle is this program's, and what it starts is in the job from its first moment.
    pub fn end_with_this_program() -> Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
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

    pub fn prepare(command: &mut Command) {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    pub fn spawn(command: &mut Command) -> Result<Child> {
        command.spawn()
    }

    /// What it started itself goes when this program ends.
    pub fn end(child: &mut Child) {
        let _ = child.kill();
    }

    pub fn end_all() {
        std::process::exit(0);
    }
}
