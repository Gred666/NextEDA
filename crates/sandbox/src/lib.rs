//! OS-level process isolation primitives for NextEDA (#595, #616):
//! - [`sandbox`]: per-call staged input copies, abandoned-claim sweeping, Windows AppContainer
//!   profile lifecycle + capability ACL grants, and Linux Landlock + seccomp-bpf containment.
//! - [`guard`] (Windows): restricted-token command guard, NTFS DACL hardening, and process
//!   protection against untrusted child commands.
//! - [`fs_util`]: symlink/reparse checks, handle-verified contained file opens, portable paths,
//!   and run-id generation shared with the host.

pub mod fs_util;
#[cfg(windows)]
pub mod guard;
pub mod sandbox;

/// Keeps this program's own three streams from what it starts, which gets those it is given. On
/// Windows a program is also handed, unseen, whatever its parent was given; one that stays, like
/// an editor's service, would hold the pipes to our caller open, who then waits for it to end.
pub fn keep_own_streams() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: plain Win32 calls. A stream that this program does not have is refused.
            unsafe { SetHandleInformation(GetStdHandle(stream), HANDLE_FLAG_INHERIT, 0) };
        }
    }
}
