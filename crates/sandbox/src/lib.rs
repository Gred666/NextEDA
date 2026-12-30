//! OS-level process isolation primitives for NextEDA (#595):
//! - [`sandbox`]: per-call staged input copies, abandoned-claim sweeping, and (Windows)
//!   AppContainer profile lifecycle + capability ACL grants.
//! - [`guard`] (Windows): restricted-token command guard, NTFS DACL hardening, and process
//!   protection against untrusted child commands.
//! - [`fs_util`]: symlink/reparse checks, handle-verified contained file opens, portable paths,
//!   and run-id generation shared with the host.

pub mod fs_util;
#[cfg(windows)]
pub mod guard;
pub mod sandbox;
