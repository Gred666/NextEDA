//! Append-only logs in which later changes show (#452, `docs/证据链.md` C): `audit.jsonl`, and
//! `evidence.jsonl` with the conclusions from before each became a signed record of its own (#588,
//! [`crate::conclusions`]). Nothing is added to the latter any more.
//!
//! - Every line ends in the host's mark ([`crate::seal`]): a line written or edited by anything
//!   else has none, or a wrong one.
//! - Every line names the one before it (`prev`, a SHA-256) and the log it belongs to (`log`), so
//!   genuine lines that were taken out, moved or copied in from elsewhere show too.
//! - The last line has nothing after it to miss it. How many lines there were and which was last
//!   is kept in the user data directory ([`Vault`]).
//!
//! Nothing here refuses to open a log: what does not hold is named and the rest stays usable.

use crate::seal::{Mark, SealKey, hex, parse_hex};
use crate::workspace::ensure_regular_file_or_absent;
use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

type Hash = [u8; 32];

/// The format of the lines written here. Lines from before #452 carry no version.
const SCHEMA: u32 = 2;
/// Closes the list of lines that had no mark the first time.
const UNMARKED_END: &[u8] = b"end\n";
/// Start the file of anchors over at this size, in bytes.
const ANCHORS_AT_MOST: u64 = 16 << 10;
/// Remember so many earlier ends of a log apart; of older ones only how many lines went missing.
const MISSED_AT_MOST: usize = 16;
/// Some editors, and PowerShell 5.1, put this in front of a text file they save.
const BYTE_ORDER_MARK: &[u8] = b"\xEF\xBB\xBF";
/// How many places a message names.
const NAMED_AT_MOST: usize = 5;
/// JSON readers cannot tell numbers above 2^53 apart; this leaves the host as many again.
const HIGHEST_UNCHECKED: u64 = 1 << 52;

/// A record kept in such a log.
pub(crate) trait Logged: Serialize + DeserializeOwned {
    /// Keeps a line of one kind of log from passing in another.
    const KIND: &'static str;
    /// Grows from record to record.
    fn number(&self) -> u64;
    /// Called when the record is written.
    fn stamp(&mut self, unix_ms: u64);
}

/// What the host adds to a record it writes, before its mark.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Link {
    /// 0: from before there was one.
    schema_version: u32,
    /// Drawn at random for each log.
    log: String,
    /// SHA-256 of the line before this one.
    prev: String,
}

/// Whether a record can be relied on to be what NextEDA wrote.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Integrity {
    #[default]
    Sound,
    /// Was here before NextEDA marked its records: nobody can tell whether it was changed.
    BeforeMarks,
    /// Marked with another key, so this computer cannot check it.
    OtherKey,
    /// Signed, and not changed since, by a key nobody here has said the owner of.
    Unconfirmed,
    /// Marked here, by a NextEDA that knows more than this one.
    Newer,
    /// Not written by NextEDA, changed since, or copied here from elsewhere.
    Altered,
}

impl Integrity {
    pub fn is_sound(&self) -> bool {
        *self == Self::Sound
    }

    /// Why the record does not count, if it does not.
    pub fn problem(self) -> Option<&'static str> {
        match self {
            Self::Sound | Self::BeforeMarks => None,
            Self::OtherKey => Some(
                "recorded with another key (on another computer, or before this computer's key was lost), which this computer cannot check",
            ),
            Self::Unconfirmed => Some(
                "recorded on another computer, and nobody here has confirmed whose it is (workspace_confirm_signer)",
            ),
            Self::Newer => Some("written by a newer NextEDA; update NextEDA to use it"),
            Self::Altered => Some("not written by NextEDA, or changed since"),
        }
    }
}

/// A log as it was read.
pub(crate) struct Reading<T> {
    pub(crate) entries: Vec<(T, Integrity)>,
    /// What does not hold, for people and the model. Empty when all is well.
    pub(crate) problems: Vec<String>,
    lines: Vec<LineFacts>,
    /// Lines that should be here and are not, found just now.
    gone: u64,
    /// These and those missed at an earlier open, as [`Anchor`] keeps them.
    missed: Missed,
    /// Another log is here than the last time, which had so many lines.
    replaced: Option<u64>,
    log: Option<String>,
    tail: Tail,
}

impl<T: Logged> Reading<T> {
    /// For the next record. A line anyone may have written cannot use the numbers up.
    pub(crate) fn next_number(&self) -> u64 {
        let taken = self.entries.iter().filter_map(|(record, integrity)| {
            let number = record.number();
            match integrity {
                Integrity::Sound | Integrity::Newer => Some(number),
                Integrity::BeforeMarks | Integrity::OtherKey | Integrity::Unconfirmed => {
                    (number < HIGHEST_UNCHECKED).then_some(number)
                }
                Integrity::Altered => None,
            }
        });
        taken.max().unwrap_or(0) + 1
    }
}

struct LineFacts {
    /// Counted from 1, as an editor does.
    number: usize,
    hash: Hash,
    /// `None` when the line cannot be read.
    integrity: Option<Integrity>,
}

/// What follows the last newline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// Nothing, or only blanks.
    Clean,
    /// A whole record whose newline was never written: keep it, add the newline before appending.
    MissingNewline,
    /// A record cut short by a crash, power cut or full disk (#368), `len` bytes long.
    Torn { len: usize },
}

/// The key, and what is remembered about one project's logs, in the user data directory. Every
/// log handle holds one; the key is shared, not copied.
#[derive(Debug, Clone)]
pub(crate) struct Vault {
    key: Arc<SealKey>,
    dir: PathBuf,
}

impl Vault {
    /// `logs_dir` holds the logs (`.nexteda`, or the cache of a readonly session); canonical.
    pub(crate) fn open(data_dir: &Path, logs_dir: &Path) -> Result<Self> {
        let id = hex(&hash_of(logs_dir.to_string_lossy().as_bytes()));
        Ok(Self {
            key: Arc::new(SealKey::load_or_create(data_dir)?),
            dir: data_dir.join("logs").join(&id[..32]),
        })
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
}

/// One log and where what is remembered about it is.
#[derive(Debug, Clone)]
pub(crate) struct LogFile {
    pub(crate) name: &'static str,
    path: PathBuf,
    vault: Vault,
}

/// Added to the vault after every write; the last one holds. Nothing in the vault is written by
/// renaming, see [`SealKey::load_or_create`].
#[derive(Serialize, Deserialize)]
struct Anchor {
    log: String,
    lines: u64,
    /// SHA-256 of the last of them.
    head: String,
    #[serde(flatten)]
    missed: Missed,
}

/// Lines found missing so far.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Missed {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tips: Vec<Tip>,
    /// Of ends of the log no longer in `tips`.
    #[serde(default)]
    gone: u64,
}

/// Where a log once ended, and how many lines were missing when it no longer did. The log is in
/// the user's git: switching branches takes lines away and brings the same ones back.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Tip {
    lines: u64,
    head: String,
    gone: u64,
}

impl Tip {
    fn still_gone(&self, lines: &[LineFacts]) -> u64 {
        let head = parse_hex(self.head.as_bytes());
        let back = lines.iter().rposition(|l| Some(l.hash) == head);
        back.map_or(self.gone, |at| {
            self.gone.min(self.lines.saturating_sub(at as u64 + 1))
        })
    }
}

impl Missed {
    fn still_gone(&self, lines: &[LineFacts]) -> u64 {
        self.gone + self.tips.iter().map(|t| t.still_gone(lines)).sum::<u64>()
    }

    fn add(&mut self, tip: Tip) {
        self.tips
            .retain(|t| (t.lines, &t.head) != (tip.lines, &tip.head));
        self.tips.push(tip);
        if self.tips.len() > MISSED_AT_MOST {
            self.gone += self.tips.remove(0).gone;
        }
    }
}

/// What this computer remembers about a log it has opened before.
struct Seen {
    /// Lines that had no mark the first time, and how often each was there.
    unmarked: HashMap<Hash, u32>,
    /// `None` when it was damaged.
    anchor: Option<Anchor>,
}

impl LogFile {
    pub(crate) fn new(name: &'static str, dir: &Path, vault: &Vault) -> Self {
        Self {
            name,
            path: dir.join(name),
            vault: vault.clone(),
        }
    }

    /// Read it without changing it: another host may be appending right now.
    pub(crate) fn read<T: Logged>(&self) -> Result<Reading<T>> {
        // First what is remembered: a line written since then is no reason to miss one.
        let seen = self.seen()?;
        Ok(judge(&self.bytes()?, &self.vault.key, seen.as_ref()))
    }

    fn bytes(&self) -> Result<Vec<u8>> {
        read_if_there(&self.path)
    }

    fn anchor_path(vault: &Vault, name: &str) -> PathBuf {
        vault.dir.join(format!("{name}.last"))
    }

    fn unmarked_path(vault: &Vault, name: &str) -> PathBuf {
        vault.dir.join(format!("{name}.unmarked"))
    }

    fn notes_path(&self, of: &str) -> PathBuf {
        self.vault.dir.join(format!("{}.{of}", self.name))
    }

    /// What the records written here named ([`Log::note`]), whatever became of those records
    /// since.
    pub(crate) fn notes(&self, of: &str) -> Result<HashSet<String>> {
        Ok(self.read_notes(of)?.0)
    }

    /// Keep `items` named by records about to be written (`of` what), so that it stays known what
    /// they named when they are later changed or removed. Only new items are added.
    pub(crate) fn note(&self, of: &str, items: &[String]) -> Result<()> {
        let (known, torn) = self.read_notes(of)?;
        let mut new: Vec<&String> = items.iter().filter(|i| !known.contains(*i)).collect();
        new.sort_unstable();
        new.dedup();
        if new.is_empty() {
            return Ok(());
        }
        let path = self.notes_path(of);
        let told = || format!("note what the records name in {}", path.display());
        fs::create_dir_all(&self.vault.dir).with_context(told)?;
        let mut file = append_to(&path)?;
        // A line cut short stays one line of its own.
        let lines: String = (torn.then_some("\n").into_iter())
            .chain(new.iter().map(|i| i.as_str()).flat_map(|i| [i, "\n"]))
            .collect();
        file.write_all(lines.as_bytes())
            .and_then(|()| file.sync_data())
            .with_context(told)
    }

    /// And whether something follows the last newline.
    fn read_notes(&self, of: &str) -> Result<(HashSet<String>, bool)> {
        let path = self.notes_path(of);
        let bytes = read_if_there(&path)?;
        // Only whole lines: the host may have stopped while writing the last.
        let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let text = std::str::from_utf8(&bytes[..end])
            .with_context(|| format!("read {}: not UTF-8", path.display()))?;
        let notes = text.lines().filter(|l| !l.is_empty()).map(str::to_owned);
        Ok((notes.collect(), end < bytes.len()))
    }

    fn seen(&self) -> Result<Option<Seen>> {
        let unmarked = read_if_there(&Self::unmarked_path(&self.vault, self.name))?;
        // Cut short: the host stopped while writing it, the first time it opened the log.
        let Some(unmarked) = unmarked.strip_suffix(UNMARKED_END) else {
            return Ok(None);
        };
        let mut times = HashMap::new();
        for hash in unmarked.split(|b| *b == b'\n').filter_map(parse_hex) {
            *times.entry(hash).or_default() += 1;
        }
        let anchor = read_if_there(&Self::anchor_path(&self.vault, self.name))?;
        // The last whole line; a crash may have cut the one after it.
        let mut anchors = anchor.split(|b| *b == b'\n').rev();
        Ok(Some(Seen {
            unmarked: times,
            anchor: anchors.find_map(|line| serde_json::from_slice(line).ok()),
        }))
    }
}

fn read_if_there(path: &Path) -> Result<Vec<u8>> {
    if ensure_regular_file_or_absent(path)? {
        fs::read(path).with_context(|| format!("read {}", path.display()))
    } else {
        Ok(Vec::new())
    }
}

struct Line<T> {
    number: usize,
    hash: Hash,
    link: Link,
    mark: Mark,
    record: Option<T>,
}

fn judge<T: Logged>(bytes: &[u8], key: &SealKey, seen: Option<&Seen>) -> Reading<T> {
    let (lines, tail) = split::<T>(bytes, key);
    let marked = |l: &&Line<T>| l.mark != Mark::Missing;
    let first_marked = lines.iter().take_while(|l| !marked(l)).count();
    let first_log = lines
        .iter()
        .find(|l| l.mark == Mark::Ours)
        .or_else(|| lines.iter().find(marked))
        .map(|l| &l.link.log);
    let mut anchor = seen.and_then(|s| s.anchor.as_ref());
    // Another project's folder may have been moved here. Its log is as good as before. Only a line
    // marked here says so: anyone can write the name of another log.
    let another_log = |a: &&Anchor| {
        lines.iter().any(|l| l.mark == Mark::Ours)
            && !lines.iter().any(|l| marked(&l) && l.link.log == a.log)
    };
    let replaced = anchor.filter(another_log).map(|a| a.lines);
    if replaced.is_some() {
        anchor = None;
    }
    let log = anchor.map(|a| &a.log).or(first_log).cloned();
    let mut unmarked = seen.map(|s| s.unmarked.clone());
    let old_records = there_before_marks(&lines, first_marked);
    let mut problems = Vec::new();
    let mut facts: Vec<LineFacts> = Vec::with_capacity(lines.len());
    let mut entries = Vec::with_capacity(lines.len());
    let mut breaks = Vec::new();
    let mut highest = 0;
    for (i, line) in lines.into_iter().enumerate() {
        let number = line.record.as_ref().map(Logged::number);
        let integrity = match line.mark {
            Mark::OtherKey => Integrity::OtherKey,
            Mark::Wrong => Integrity::Altered,
            Mark::Missing => {
                let was_there = match &mut unmarked {
                    // As often as it was there: a copy put in later is not an old record.
                    Some(unmarked) => (unmarked.get_mut(&line.hash))
                        .is_some_and(|left| left.checked_sub(1).map(|n| *left = n).is_some()),
                    // The first time here: what the first marked line was written after.
                    None => i < old_records && line.link.schema_version == 0,
                };
                if was_there {
                    Integrity::BeforeMarks
                } else {
                    Integrity::Altered
                }
            }
            // Genuine, but of another log or already further up: put here by someone else.
            Mark::Ours
                if Some(&line.link.log) != log.as_ref() || number.is_some_and(|n| n <= highest) =>
            {
                Integrity::Altered
            }
            Mark::Ours if line.link.schema_version > SCHEMA => Integrity::Newer,
            Mark::Ours => Integrity::Sound,
        };
        if matches!(integrity, Integrity::Sound | Integrity::Newer) {
            highest = highest.max(number.unwrap_or(0));
        }
        let before = facts.last();
        // Next to a line that was changed or put in, the chain cannot hold.
        let explained = integrity == Integrity::Altered
            || before.is_some_and(|b| matches!(b.integrity, None | Some(Integrity::Altered)));
        let expected = before.map_or_else(|| hash_of(b""), |b| b.hash);
        if line.link.schema_version > 0
            && !explained
            && parse_hex(line.link.prev.as_bytes()) != Some(expected)
        {
            breaks.push(line.number);
        }
        let readable = line.record.is_some();
        facts.push(LineFacts {
            number: line.number,
            hash: line.hash,
            integrity: (readable || integrity == Integrity::Newer).then_some(integrity),
        });
        entries.extend(line.record.map(|record| (record, integrity)));
    }
    let mut say = |at: &[usize], what: &str| {
        if !at.is_empty() {
            problems.push(format!("{} {what}", named(at)));
        }
    };
    for integrity in [Integrity::Altered, Integrity::OtherKey, Integrity::Newer] {
        let at: Vec<usize> = facts
            .iter()
            .filter(|l| l.integrity == Some(integrity))
            .map(|l| l.number)
            .collect();
        say(
            &at,
            &format!("not counted: {}", integrity.problem().unwrap_or_default()),
        );
    }
    let unreadable: Vec<usize> = facts
        .iter()
        .filter(|l| l.integrity.is_none())
        .map(|l| l.number)
        .collect();
    say(&unreadable, "left out: cannot be read");
    say(
        &breaks,
        "not where it was written: something before it was removed, added or moved",
    );
    let found = anchor.and_then(|a| gone(a, &facts));
    let gone = found.as_ref().map_or(0, |tip| tip.gone);
    let mut missed = anchor.map(|a| a.missed.clone()).unwrap_or_default();
    // Added before counting: gone back to, an end already noted down is found once more.
    if let Some(tip) = found {
        missed.add(tip);
    }
    let ever = missed.still_gone(&facts);
    if ever > 0 {
        problems.push(format!(
            "{ever} {} NextEDA wrote here {} gone: deleted, or an older copy of the project was put back",
            if ever == 1 { "line" } else { "lines" },
            if ever == 1 { "is" } else { "are" },
        ));
    }
    Reading {
        entries,
        problems,
        lines: facts,
        gone,
        missed,
        replaced,
        log,
        tail,
    }
}

/// How many of the lines at the start, which have no mark, were there when the first mark was made.
/// A marked line names the one before it, so a line put in between later shows. The first mark
/// counts as well as the first one of this computer: anyone can make up one of another key.
fn there_before_marks<T>(lines: &[Line<T>], first_marked: usize) -> usize {
    let first_of_ours = lines.iter().position(|l| l.mark == Mark::Ours);
    [Some(first_marked), first_of_ours]
        .into_iter()
        .filter_map(|at| {
            let at = at?;
            let prev = parse_hex(lines.get(at)?.link.prev.as_bytes());
            let named = lines[..at].iter().rposition(|l| Some(l.hash) == prev);
            // Neither: the line it names is gone, which tells nothing of those that are left.
            named
                .map(|n| n + 1)
                .or((prev == Some(hash_of(b""))).then_some(0))
        })
        .fold(first_marked, usize::min)
}

/// How many of the lines there were are missing, at least.
fn gone(anchor: &Anchor, lines: &[LineFacts]) -> Option<Tip> {
    let head = parse_hex(anchor.head.as_bytes());
    let there = match lines.iter().rposition(|l| Some(l.hash) == head) {
        Some(at) => at as u64 + 1,
        None => {
            let last = usize::try_from(anchor.lines)
                .ok()
                .and_then(|n| lines.get(n.checked_sub(1)?));
            // The last line is still there, but changed: that is said of the line itself.
            let changed =
                last.is_some_and(|l| matches!(l.integrity, None | Some(Integrity::Altered)));
            (lines.len() as u64).min(anchor.lines.saturating_sub(u64::from(!changed)))
        }
    };
    let gone = anchor.lines.saturating_sub(there);
    (gone > 0).then(|| Tip {
        lines: anchor.lines,
        head: anchor.head.clone(),
        gone,
    })
}

fn split<T: Logged>(bytes: &[u8], key: &SealKey) -> (Vec<Line<T>>, Tail) {
    let line = |number: usize, raw: &[u8], record: Option<T>| Line {
        number,
        hash: hash_of(raw),
        link: serde_json::from_slice(raw).unwrap_or_default(),
        mark: key.check(T::KIND, raw),
        record,
    };
    let bytes = bytes.strip_prefix(BYTE_ORDER_MARK).unwrap_or(bytes);
    let body_end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let (body, rest) = bytes.split_at(body_end);
    let mut lines = Vec::new();
    let mut number = 0;
    for raw in body.split_inclusive(|b| *b == b'\n') {
        number += 1;
        // An editor or git may turn the line ends into CRLF.
        let raw = raw.trim_ascii();
        if !raw.is_empty() {
            lines.push(line(number, raw, serde_json::from_slice(raw).ok()));
        }
    }
    let raw = rest.trim_ascii();
    if raw.is_empty() {
        return (lines, Tail::Clean);
    }
    match serde_json::from_slice(raw) {
        Ok(record) => {
            lines.push(line(number + 1, raw, Some(record)));
            (lines, Tail::MissingNewline)
        }
        Err(_) => (lines, Tail::Torn { len: rest.len() }),
    }
}

fn hash_of(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

fn named(numbers: &[usize]) -> String {
    let shown: Vec<String> = numbers
        .iter()
        .take(NAMED_AT_MOST)
        .map(ToString::to_string)
        .collect();
    let more = numbers.len().saturating_sub(NAMED_AT_MOST);
    let rest = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    let what = if numbers.len() == 1 { "line" } else { "lines" };
    format!("{what} {}{rest}", shown.join(", "))
}

/// A log open for appending. The caller holds the workspace or cache lock.
#[derive(Debug)]
pub(crate) struct Log<T> {
    at: LogFile,
    file: File,
    id: String,
    /// Hash of the last line, and how many there are.
    head: Hash,
    lines: u64,
    missed: Missed,
    /// Half a record may be at the end, and it could not be taken back.
    spoiled: bool,
    kind: PhantomData<fn() -> T>,
}

/// What opening a log for appending did or found, for the audit log: action and status.
pub(crate) type Repairs = Vec<(&'static str, String)>;

impl<T: Logged> Log<T> {
    /// Cuts a torn last line off (keeping its bytes in `<file>.torn` beside it, which the runtime
    /// `.gitignore` keeps out of git) and remembers the log as it now stands. What it did or found
    /// goes into the audit log, so that nothing is dropped silently.
    ///
    /// `new_dir`: the folder the log is in was made just now, so what is remembered is about a
    /// project that is gone.
    pub(crate) fn open(at: LogFile, new_dir: bool) -> Result<(Self, Reading<T>, Repairs)> {
        let mut repairs = Vec::new();
        let mut seen = at.seen()?;
        if new_dir && let Some(old) = seen.take() {
            let lines = old.anchor.map_or(0, |a| a.lines);
            if lines > 0 {
                let status =
                    format!("an earlier log here had {lines} lines; its folder was removed");
                repairs.push(("log_started_over", status));
            }
        }
        let reading: Reading<T> = judge(&at.bytes()?, &at.vault.key, seen.as_ref());
        let mut file = append_to(&at.path)?;
        match reading.tail {
            Tail::Clean => {}
            Tail::MissingNewline => {
                file.write_all(b"\n")?;
                file.sync_data()?;
            }
            Tail::Torn { len } => repairs.push(("repair_jsonl_tail", cut_tail(&at.path, len)?)),
        }
        if reading.gone > 0 {
            repairs.push(("log_lines_gone", format!("{} lines", reading.gone)));
        }
        if let Some(lines) = reading.replaced {
            let status = format!("NextEDA last wrote another log here, of {lines} lines");
            repairs.push(("log_replaced", status));
        }
        let id = match &reading.log {
            Some(id) if !id.is_empty() => id.clone(),
            _ => random_id()?,
        };
        let log = Self {
            file,
            id,
            head: reading
                .lines
                .last()
                .map_or_else(|| hash_of(b""), |l| l.hash),
            lines: reading.lines.len() as u64,
            missed: reading.missed.clone(),
            at,
            spoiled: false,
            kind: PhantomData,
        };
        if seen.is_none() {
            let vault = &log.at.vault;
            let told = || {
                format!(
                    "NextEDA keeps a check on its records in {}; make that folder writable or set NEXTEDA_DATA_DIR",
                    vault.dir.display()
                )
            };
            fs::create_dir_all(&vault.dir).with_context(told)?;
            let mut unmarked: Vec<u8> = reading
                .lines
                .iter()
                .filter(|l| l.integrity == Some(Integrity::BeforeMarks))
                .flat_map(|l| (hex(&l.hash) + "\n").into_bytes())
                .collect();
            unmarked.extend_from_slice(UNMARKED_END);
            fs::write(LogFile::unmarked_path(vault, log.at.name), unmarked).with_context(told)?;
        }
        log.remember();
        Ok((log, reading, repairs))
    }

    /// Add these records, all or none.
    pub(crate) fn append(&mut self, records: &mut [T]) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        ensure!(
            !self.spoiled,
            "an earlier record could not be written whole; free some disk space and open the project again"
        );
        let (mut lines, mut head) = (Vec::new(), self.head);
        let now = unix_ms();
        for record in records.iter_mut() {
            record.stamp(now);
            let mut line = serde_json::to_vec(record)?;
            let link = serde_json::to_vec(&Link {
                schema_version: SCHEMA,
                log: self.id.clone(),
                prev: hex(&head),
            })?;
            // `{…}` and `{…}` make `{…,…}`.
            line.pop();
            line.push(b',');
            line.extend_from_slice(&link[1..]);
            let line = self.at.vault.key.seal(T::KIND, line)?;
            head = hash_of(&line);
            lines.extend_from_slice(&line);
            lines.push(b'\n');
        }
        let end = self.file.metadata()?.len();
        let written = self.file.write_all(&lines).and_then(|()| {
            #[cfg(test)]
            tests::before_sync()?;
            self.file.sync_data()
        });
        if let Err(err) = written {
            // Half a line would spoil the next one too. Appending alone may not shorten a file.
            let cut = OpenOptions::new().write(true).open(&self.at.path);
            self.spoiled = cut.and_then(|f| f.set_len(end)).is_err();
            return Err(err).context("write the log; is the disk full?");
        }
        self.head = head;
        self.lines += records.len() as u64;
        self.remember();
        Ok(())
    }

    /// No reason to fail when it does not work: the records stand, and only lines removed later
    /// may go unnoticed until it works again.
    fn remember(&self) {
        let anchor = Anchor {
            log: self.id.clone(),
            lines: self.lines,
            head: hex(&self.head),
            missed: self.missed.clone(),
        };
        let write = || -> Result<()> {
            let path = LogFile::anchor_path(&self.at.vault, self.at.name);
            let mut line = serde_json::to_vec(&anchor)?;
            line.push(b'\n');
            let mut file = append_to(&path)?;
            if file.metadata()?.len() > ANCHORS_AT_MOST {
                fs::write(&path, line)?;
            } else {
                file.write_all(&line)?;
            }
            Ok(())
        };
        if let Err(err) = write() {
            eprintln!(
                "nexteda-host warning: cannot note the last line of {}: {err:#}",
                self.at.name
            );
        }
    }
}

fn append_to(path: &Path) -> Result<File> {
    ensure_regular_file_or_absent(path)?;
    let opened = OpenOptions::new().create(true).append(true).open(path);
    opened.with_context(|| format!("open {}", path.display()))
}

/// Returns the audit status.
fn cut_tail(path: &Path, len: usize) -> Result<String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("log path has no file name")?;
    let bytes = fs::read(path)?;
    let keep = bytes.len() - len;
    let mut torn = append_to(&path.with_file_name(format!("{name}.torn")))?;
    torn.write_all(&bytes[keep..])?;
    torn.write_all(b"\n")?;
    torn.sync_data()?;
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(keep as u64)?;
    file.sync_data()?;
    let status = format!("dropped an incomplete last line ({len} bytes), kept in {name}.torn");
    // Also in the host's log, for whoever reads it before the audit log.
    eprintln!("nexteda-host warning: {}: {status}", path.display());
    Ok(status)
}

fn random_id() -> Result<String> {
    let mut id = [0; 8];
    getrandom::fill(&mut id).map_err(|e| anyhow::anyhow!("draw a number: {e}"))?;
    Ok(hex(&id))
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
