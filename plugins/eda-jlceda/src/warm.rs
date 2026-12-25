//! One headless editor session shared by the non-writing steps on one workcopy (#232).
//!
//! On the official 294-part board, opening a session and waiting for the project tree takes
//! about 12 s and the first read in a session 12–19 s more; a later read in the same session
//! takes 6–8 s. The MCP server opens one session per workcopy for a call's target probe and
//! reads instead of one per step, and closes it at the end of the call. Only if asked
//! (`NEXTEDA_EDA_WARM_IDLE_SECS`) does it keep the session between calls: the editor keeps an
//! open folder project in two-way sync with the disk, and a workcopy the host deletes while a
//! session is open comes back within 2 s as a SQLite file the editor holds open.
//!
//! A session is reused only while the editor still lists it as ours with the same renderer and
//! path, no other session has the workcopy open, and the workcopy files are what they were when
//! it was opened; otherwise it is closed and a new one opened. Writes close it first, so an edit
//! always runs in, and is read back from, sessions opened for that purpose.
//!
//! Every session the adapter opens, kept or not, with or without a project, has a lease file,
//! locked for as long as its server holds the session, in a directory per CLI executable under
//! the temporary directory. A lease whose lock can be taken belongs to a server that is gone;
//! the next connection closes the session if the editor still lists it as ours. A session
//! without a lease is never touched: it may be the user's.
use crate::process::{Adapter, NORMAL};
use crate::project::{Hashes, Project};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Seconds the MCP server keeps a session open after a call; unset or `0` closes it at the end
/// of each call.
pub const IDLE_ENV: &str = "NEXTEDA_EDA_WARM_IDLE_SECS";

/// `None`: close the session at the end of each call.
pub(crate) fn parse_idle(value: Option<&str>) -> Result<Option<Duration>> {
    let Some(text) = value else {
        return Ok(None);
    };
    match text.trim().parse::<u64>() {
        Ok(0) => Ok(None),
        Ok(secs) => Ok(Some(Duration::from_secs(secs))),
        Err(_) => bail!("{IDLE_ENV} must be a whole number of seconds, got {text:?}"),
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Lease {
    pub(crate) endpoint: String,
    pub(crate) build: String,
    pub(crate) id: String,
    pub(crate) render: u64,
    pub(crate) path: Option<String>,
}

impl Lease {
    /// The editor lists this session as opened by the CLI, with our renderer and project path.
    pub(crate) fn matches(&self, row: &Value) -> bool {
        row["origin"] == "cli"
            && row["sessionId"] == self.id
            && row["renderId"] == self.render
            && self.path.as_deref().is_none_or(|p| {
                row["path"]
                    .as_str()
                    .is_some_and(|actual| Path::new(actual) == Path::new(p))
            })
    }
}

pub(crate) struct Warm {
    lease: Lease,
    file: LeaseFile,
    manifest: PathBuf,
    /// The workcopy files as they were when the session loaded them.
    inventory: Hashes,
    used: Instant,
}

impl Warm {
    pub(crate) fn idle_for(&self) -> Duration {
        self.used.elapsed()
    }
}

/// Locked while its server holds the session. Dropped without `remove` (a crash, a failed
/// close), it stays on disk unlocked for the next server to find.
pub(crate) struct LeaseFile {
    path: PathBuf,
    file: File,
}

impl LeaseFile {
    /// Written under another name and renamed, so a `.json` lease is never half written.
    fn create(dir: &Path, lease: &Lease) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let stem = uuid::Uuid::new_v4().simple().to_string();
        let staged = dir.join(format!("{stem}.tmp"));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&staged)?;
        file.try_lock().context("lock warm session lease")?;
        serde_json::to_writer(&mut file, lease)?;
        file.sync_all()?;
        let path = dir.join(format!("{stem}.json"));
        fs::rename(&staged, &path)?;
        Ok(Self { path, file })
    }

    pub(crate) fn remove(self) -> Result<()> {
        drop(self.file);
        Ok(fs::remove_file(&self.path)?)
    }
}

/// Leases of sessions opened through one CLI executable (one editor installation).
fn lease_dir(executable: &Path) -> PathBuf {
    let digest = Sha256::digest(executable.to_string_lossy().as_bytes());
    let key: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    std::env::temp_dir()
        .join("nexteda-eda-jlceda")
        .join("leases")
        .join(key)
}

impl Adapter {
    /// Lend this connection the server's kept session for one call, and share sessions
    /// between its non-writing steps.
    pub(crate) fn adopt_warm(&mut self, warm: Option<Warm>) {
        self.warm = warm;
        self.reuse_sessions = true;
    }

    pub(crate) fn take_warm(&mut self) -> Option<Warm> {
        self.warm.take()
    }

    /// The kept session, if any.
    pub(crate) fn warm_lease(&self) -> Option<&Lease> {
        self.warm.as_ref().map(|w| &w.lease)
    }

    /// Close the kept session and stop reusing sessions on this connection: an edit must run
    /// in, and be read back from, sessions opened for it.
    pub(crate) fn end_reuse(&mut self) -> Result<()> {
        self.reuse_sessions = false;
        self.release_warm()
    }

    /// Close the kept session, if any. If closing fails its lease stays behind, unlocked, for
    /// the next session opener to close.
    pub(crate) fn release_warm(&mut self) -> Result<()> {
        let Some(warm) = self.warm.take() else {
            return Ok(());
        };
        self.record(json!({"event":"warmRelease","session":warm.lease.id}))?;
        self.close_leased(&warm.lease)?;
        warm.file.remove()
    }

    /// Close a session we leased if the editor still lists it as open. A session listed under
    /// the same ID but another owner, renderer or path is left alone and reported.
    pub(crate) fn close_leased(&mut self, lease: &Lease) -> Result<()> {
        let rows = self.command(&["session", "list"], NORMAL)?;
        let rows = rows.as_array().context("invalid session list")?;
        if let Some(row) = rows
            .iter()
            .find(|r| r["sessionId"] == lease.id && r["status"] != "closed")
        {
            ensure!(
                lease.matches(row),
                "session {} is not ours as leased: {row}",
                lease.id
            );
            let ret = self.command(
                &["session", "close", "--session", &lease.id, "--destroy"],
                NORMAL,
            )?;
            ensure!(
                ret["sessionId"] == lease.id && ret["status"] == "closed",
                "session close unconfirmed: {ret}"
            );
        }
        Ok(())
    }

    /// Run `body` in the kept session for `p`, opening one if there is none or it may no longer
    /// show the files. The caller has just checked that `p`'s files match `p`'s baseline and
    /// that no other session has the workcopy open. The kept session's inventory is the one it
    /// was opened on, so files changed since, by the editor saving its own format or by anyone
    /// else, mean a new session.
    pub(crate) fn with_warm_session<T>(
        &mut self,
        p: &Project,
        path: &str,
        body: impl FnOnce(&mut Self, &str) -> Result<T>,
    ) -> Result<T> {
        ensure!(self.reuse_sessions, "session reuse is off");
        // Idleness is the reaper's business: it bounds resources, not what a session shows.
        if let Some(warm) = &self.warm {
            let current = warm.manifest == p.manifest && warm.inventory == *p.baseline();
            if !(current && self.warm_listed()?) {
                self.release_warm()?;
            }
        }
        if self.warm.is_none() {
            self.open_warm(p, path)?;
        }
        let id = self.warm_lease().context("kept session")?.id.clone();
        match body(self, &id) {
            Ok(value) => {
                if let Some(warm) = self.warm.as_mut() {
                    warm.used = Instant::now();
                }
                Ok(value)
            }
            // A session a call failed in is not kept.
            Err(error) => match self.release_warm() {
                Ok(()) => Err(error),
                Err(cleanup) => {
                    Err(error.context(format!("kept session cleanup also failed: {cleanup:#}")))
                }
            },
        }
    }

    fn warm_listed(&mut self) -> Result<bool> {
        let lease = self.warm_lease().context("kept session")?.clone();
        let rows = self.command(&["session", "list"], NORMAL)?;
        Ok(rows
            .as_array()
            .context("invalid session list")?
            .iter()
            .any(|row| row["status"] != "closed" && lease.matches(row)))
    }

    fn open_warm(&mut self, p: &Project, path: &str) -> Result<()> {
        let args = ["open", "--headless", "true", "--path", path];
        let (lease, file) = self.open_leased(&args, Some(path))?;
        self.record(json!({"event":"warmOpen","session":lease.id,"path":path}))?;
        self.warm = Some(Warm {
            lease,
            file,
            manifest: p.manifest.clone(),
            inventory: p.baseline().clone(),
            used: Instant::now(),
        });
        Ok(())
    }

    /// Open a hidden session and lease it, with or without a project: a server killed while it
    /// holds the session leaves the lease behind for the next one.
    pub(crate) fn open_leased(
        &mut self,
        args: &[&str],
        path: Option<&str>,
    ) -> Result<(Lease, LeaseFile)> {
        let opened = self.command(args, NORMAL)?;
        let id = opened["sessionId"]
            .as_str()
            .context("open returned no session ID")?
            .to_owned();
        let lease = Lease {
            endpoint: self.endpoint.clone(),
            build: self.build.clone(),
            id,
            render: opened["renderId"]
                .as_u64()
                .context("open returned no renderer")?,
            path: path.map(str::to_owned),
        };
        let hidden = opened["headless"] == true
            && path.is_none_or(|path| {
                opened["path"]
                    .as_str()
                    .is_some_and(|v| Path::new(v) == Path::new(path))
            });
        let file = if hidden {
            LeaseFile::create(&lease_dir(&self.executable), &lease)
        } else {
            Err(anyhow::anyhow!(
                "opened session does not match requested hidden project: {opened}"
            ))
        };
        match file {
            Ok(file) => Ok((lease, file)),
            Err(error) => match self.close_leased(&lease) {
                Ok(()) => Err(error),
                Err(cleanup) => {
                    Err(error.context(format!("session cleanup also failed: {cleanup:#}")))
                }
            },
        }
    }

    /// Close sessions leased by servers that are gone, before they make a workcopy look in use.
    /// A lease this process cannot lock belongs to a live server and is left alone. One that
    /// cannot be read, or whose session the editor lists under another owner, renderer or
    /// path, is reported and left for inspection.
    pub(crate) fn close_orphans(&mut self) -> Result<()> {
        let dir = lease_dir(&self.executable);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let file = match OpenOptions::new().read(true).write(true).open(&path) {
                Ok(file) => file,
                // Released by its owner since the listing.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if file.try_lock().is_err() {
                continue;
            }
            let closed = serde_json::from_reader::<_, Lease>(&file)
                .context("unreadable lease")
                .and_then(|lease| self.close_leased(&lease).map(|()| lease));
            match closed {
                Ok(lease) => {
                    self.record(json!({"event":"orphanClosed","session":lease.id}))?;
                    drop(file);
                    fs::remove_file(&path)?;
                }
                Err(error) => {
                    eprintln!(
                        "nexteda-eda-jlceda: left session lease {} in place: {error:#}",
                        path.display()
                    );
                    self.record(
                        json!({"event":"orphanKept","lease":path,"error":format!("{error:#}")}),
                    )?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lease() -> Lease {
        Lease {
            endpoint: "e".into(),
            build: "b".into(),
            id: "s".into(),
            render: 1,
            path: Some("test.eprj3".into()),
        }
    }

    #[test]
    fn session_must_match_the_persisted_owner() {
        let l = lease();
        let row = json!({"sessionId":"s","renderId":1,"origin":"cli","path":"test.eprj3"});
        assert!(l.matches(&row));
        for (key, val) in [
            ("origin", json!("user")),
            ("renderId", json!(2)),
            ("path", json!("other.eprj3")),
        ] {
            let mut changed = row.clone();
            changed[key] = val;
            assert!(!l.matches(&changed));
        }
    }

    #[test]
    fn a_lease_stays_locked_until_its_owner_lets_go() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = LeaseFile::create(dir.path(), &lease())?;
        let names: Vec<_> = fs::read_dir(dir.path())?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<std::io::Result<_>>()?;
        assert_eq!(names, [file.path.file_name().unwrap().to_owned()]);
        let other = OpenOptions::new().read(true).write(true).open(&file.path)?;
        assert!(
            other.try_lock().is_err(),
            "a live owner's lease must stay locked"
        );
        drop(other);
        let path = file.path.clone();
        drop(file);
        let orphan = OpenOptions::new().read(true).write(true).open(&path)?;
        orphan.try_lock()?;
        assert_eq!(serde_json::from_reader::<_, Lease>(&orphan)?, lease());
        Ok(())
    }

    #[test]
    fn idle_setting_defaults_turns_off_and_rejects_junk() -> Result<()> {
        assert_eq!(parse_idle(None)?, None);
        assert_eq!(parse_idle(Some(" 30 "))?, Some(Duration::from_secs(30)));
        assert_eq!(parse_idle(Some("0"))?, None);
        assert!(parse_idle(Some("2m")).is_err());
        Ok(())
    }
}
