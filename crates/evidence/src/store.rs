//! A folder of records, one file each, named after what was signed. Two copies of a project merge by
//! putting the files together. Nothing here refuses to open a folder: what does not hold is named
//! and the rest stays usable.

use crate::key::read_plain;
use crate::record::{Kind, Notary, Refused, Signed, Subject, project_of};
use anyhow::{Context, Result, anyhow, ensure};
use nexteda_crypto_ed25519::hex_encode;
use nexteda_sandbox::fs_util::ensure_real_dir;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

const PROJECT_FILE: &str = "project.json";
const MAX_RECORD_BYTES: u64 = 4 << 20;
/// A folder from elsewhere may hold anything. No project gets near this by itself.
const MAX_RECORDS: usize = 100_000;
const NAMED_AT_MOST: usize = 5;

#[derive(Serialize, Deserialize)]
struct ProjectFile {
    id: String,
}

/// The records of one project, and what this computer remembers of those it wrote.
#[derive(Debug)]
pub struct Store<T> {
    dir: PathBuf,
    /// The ids of what was written here, in the user data directory: a record that was deleted
    /// leaves nothing behind that could miss it.
    written: PathBuf,
    kind: Kind,
    notary: Notary,
    seen: Mutex<HashMap<String, Seen<T>>>,
}

/// A record as it was read, and the file it was read from.
#[derive(Debug)]
struct Seen<T> {
    size: u64,
    modified: Option<SystemTime>,
    record: Result<Arc<Signed<T>>, Refused>,
}

/// What a folder holds.
#[derive(Debug)]
pub struct Reading<T> {
    /// Oldest first.
    pub records: Vec<Arc<Signed<T>>>,
    /// Somebody changed, removed or put in something. Empty when all is well.
    pub alarms: Vec<String>,
    /// Left out for a reason that is nobody's doing.
    pub notes: Vec<String>,
}

impl<T: Serialize + DeserializeOwned + Clone> Store<T> {
    /// `dir` is made if it is missing. `memory` is this computer's own folder for this project.
    pub fn open(
        dir: &Path,
        memory: &Path,
        kind: Kind,
        notary: impl FnOnce(String) -> Notary,
    ) -> Result<Self> {
        ensure_real_dir(dir)?;
        fs::create_dir_all(memory).with_context(|| format!("make {}", memory.display()))?;
        let project = project_id(dir)?;
        Ok(Self {
            dir: dir.to_owned(),
            written: memory.join(format!("{}-{project}.written", kind_name(kind))),
            kind,
            notary: notary(project),
            seen: Mutex::default(),
        })
    }

    pub fn notary(&self) -> &Notary {
        &self.notary
    }

    /// Sign and write these records, all or none. The caller keeps other writers out.
    pub fn add(&self, records: Vec<(Vec<Subject>, T)>) -> Result<Vec<Signed<T>>> {
        let mut signed = Vec::with_capacity(records.len());
        let mut files = Vec::with_capacity(records.len());
        for (subject, body) in records {
            let sealed = self.notary.seal(self.kind, subject, &body)?;
            ensure!(
                sealed.bytes.len() as u64 <= MAX_RECORD_BYTES,
                "a record of {} bytes is too large",
                sealed.bytes.len()
            );
            files.push((self.dir.join(format!("{}.json", sealed.id)), sealed.bytes));
            signed.push(Signed {
                id: sealed.id,
                standing: crate::Standing::Own,
                public_key: self.notary.identity().public_key().to_owned(),
                signed_unix_ms: sealed.signed_unix_ms,
                body,
            });
        }
        ensure_real_dir(&self.dir)?;
        for (n, (path, bytes)) in files.iter().enumerate() {
            if let Err(err) = write_new(path, bytes) {
                for (path, _) in &files[..n] {
                    let _ = fs::remove_file(path);
                }
                return Err(err).with_context(|| format!("write {}", path.display()));
            }
        }
        let ids: String = signed.iter().map(|r| format!("{}\n", r.id)).collect();
        let noted = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.written)
            .and_then(|mut f| f.write_all(ids.as_bytes()));
        if let Err(err) = noted {
            // The records stand; only their removal may later go unnoticed.
            eprintln!(
                "nexteda warning: cannot note what was recorded in {}: {err}",
                self.written.display()
            );
        }
        Ok(signed)
    }

    /// Reads and checks only the files that are new or changed since the last time.
    pub fn read(&self) -> Result<Reading<T>> {
        // First what is remembered: a record written since then is no reason to miss one.
        let written = self.written_here()?;
        ensure_real_dir(&self.dir)?;
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let mut there = BTreeSet::new();
        let mut unread = 0;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".json").filter(|_| name != PROJECT_FILE) else {
                continue;
            };
            if there.len() == MAX_RECORDS {
                unread += 1;
                continue;
            }
            there.insert(id.to_owned());
            let meta = fs::symlink_metadata(entry.path())?;
            let modified = meta.modified().ok();
            let same = |s: &Seen<T>| s.size == meta.len() && s.modified == modified;
            if !seen.get(id).is_some_and(same) {
                let record = self.record(&entry.path(), id, meta.len()).map(Arc::new);
                let size = meta.len();
                seen.insert(
                    id.to_owned(),
                    Seen {
                        size,
                        modified,
                        record,
                    },
                );
            }
        }
        seen.retain(|id, _| there.contains(id));
        let mut records = Vec::new();
        let mut alarms: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        let mut notes: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for (id, one) in seen.iter() {
            match &one.record {
                Ok(record) => {
                    // The list of whose records count may have changed since it was read.
                    let standing = self.notary.standing(&record.public_key);
                    records.push(if record.standing == standing {
                        record.clone()
                    } else {
                        Arc::new(Signed {
                            standing,
                            ..Signed::clone(record)
                        })
                    });
                }
                Err(why) => {
                    let list = match why {
                        Refused::Newer => &mut notes,
                        Refused::Broken(_) | Refused::OtherProject => &mut alarms,
                    };
                    list.entry(why.to_string()).or_default().push(id);
                }
            }
        }
        records.sort_by(|a, b| (a.signed_unix_ms, &a.id).cmp(&(b.signed_unix_ms, &b.id)));
        let mut alarms = told(alarms);
        let gone = written.iter().filter(|id| !there.contains(*id)).count();
        if gone > 0 {
            alarms.push(format!(
                "{gone} of the records NextEDA wrote here {} gone: deleted, or an older copy of the project was put back",
                if gone == 1 { "is" } else { "are" }
            ));
        }
        if unread > 0 {
            alarms.push(format!(
                "{unread} files were not looked at: a project keeps at most {MAX_RECORDS} records"
            ));
        }
        Ok(Reading {
            records,
            alarms,
            notes: told(notes),
        })
    }

    fn record(&self, path: &Path, id: &str, size: u64) -> Result<Signed<T>, Refused> {
        let broken = |why: String| Refused::Broken(why);
        if size > MAX_RECORD_BYTES {
            return Err(broken("too large".to_owned()));
        }
        let bytes = read_plain(path)
            .and_then(|b| b.context("it is gone"))
            .map_err(|err| broken(format!("{err:#}")))?;
        let record: Signed<T> = self.notary.open(self.kind, &bytes)?;
        if record.id != id {
            // A second copy of a record would count twice.
            return Err(broken("not under its own name".to_owned()));
        }
        Ok(record)
    }

    fn written_here(&self) -> Result<Vec<String>> {
        let bytes = read_plain(&self.written)?.unwrap_or_default();
        // A line may have been cut short by a crash.
        Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|l| l.len() == 64)
            .map(str::to_owned)
            .collect())
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Activity => "activities",
        Kind::Conclusion => "conclusions",
        Kind::Delivery => "deliveries",
    }
}

fn told(by_reason: BTreeMap<String, Vec<&str>>) -> Vec<String> {
    by_reason
        .into_iter()
        .map(|(why, mut ids)| {
            ids.sort_unstable();
            let named: Vec<&str> = ids
                .iter()
                .take(NAMED_AT_MOST)
                .map(|id| id.get(..12).unwrap_or(id))
                .collect();
            let more = ids.len() - named.len();
            let rest = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            format!("not counted: {}{rest}: {why}", named.join(", "))
        })
        .collect()
}

/// Whoever reads at the same time finds the whole record or none.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let part = path.with_extension("part");
    write_in_place(&part, bytes)?;
    if fs::rename(&part, path).is_ok() {
        return Ok(());
    }
    // Where the user data directory is redirected no rename works (`docs/PITFALLS/host.md`).
    let _ = fs::remove_file(&part);
    write_in_place(path, bytes)
}

fn write_in_place(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_data())
        .inspect_err(|_| {
            let _ = fs::remove_file(path);
        })
}

/// Which project the folder belongs to: drawn the first time. If only the file with it is lost, the
/// records still say.
fn project_id(dir: &Path) -> Result<String> {
    let path = dir.join(PROJECT_FILE);
    let known = read_plain(&path)?.and_then(|b| serde_json::from_slice::<ProjectFile>(&b).ok());
    if let Some(file) = known.filter(|f| is_id(&f.id)) {
        return Ok(file.id);
    }
    let mut from_records: BTreeMap<String, usize> = BTreeMap::new();
    for entry in fs::read_dir(dir)?.take(MAX_RECORDS) {
        let path = entry?.path();
        if fs::symlink_metadata(&path)?.len() <= MAX_RECORD_BYTES
            && let Ok(Some(bytes)) = read_plain(&path)
            && let Some(id) = project_of(&bytes).filter(|id| is_id(id))
        {
            *from_records.entry(id).or_default() += 1;
        }
    }
    let id = match from_records.into_iter().max_by_key(|(_, n)| *n) {
        Some((id, _)) => id,
        None => {
            let mut id = [0u8; 16];
            getrandom::fill(&mut id).map_err(|e| anyhow!("draw a project id: {e}"))?;
            hex_encode(&id)
        }
    };
    let mut file = File::create(&path).with_context(|| format!("write {}", path.display()))?;
    file.write_all(&serde_json::to_vec(&ProjectFile { id: id.clone() })?)?;
    file.sync_data()?;
    Ok(id)
}

/// It becomes part of a file name.
fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
