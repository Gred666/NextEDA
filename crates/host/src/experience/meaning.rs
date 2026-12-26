//! Search by meaning: which texts have vectors, the file that keeps them and who is nearest to a
//! question. The vectors come from the `textEmbedding` plugin (see [`crate::text_embedding`]).
//!
//! The file sits beside the library, not in it: it can be computed again at any time, so it is
//! never backed up or exported and is thrown away when damaged.

use anyhow::{Context, Result};
use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

const VECTOR_FILE: &str = "vectors.db";
/// How many of the nearest go into the fusion, and how many of those the words did not find at
/// all. Measured: `docs/经验库.md`, 混合检索.
const NEAREST: usize = 30;
const MEANING_ONLY: usize = 3;
/// How long to wait for another host that is writing: a question goes without rather than keep a
/// person waiting, filling in the vectors has time.
pub(super) const QUESTION_WAIT: Duration = Duration::from_millis(200);
pub(super) const FILL_WAIT: Duration = Duration::from_secs(5);

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS model (digest TEXT NOT NULL, dimensions INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS vectors (hash BLOB PRIMARY KEY, vector BLOB NOT NULL);
";

/// What made a vector. Vectors of different models cannot be compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub digest: String,
    pub dimensions: u32,
}

/// Why a question went without the installed plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unused {
    Starting,
    TimedOut,
    Failed,
}

impl Unused {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::TimedOut => "timedOut",
            Self::Failed => "failed",
        }
    }
}

/// What the plugin said about a question.
#[derive(Debug, Clone, Default)]
pub enum Meaning {
    /// No plugin is installed, or there is nothing to ask it.
    #[default]
    Off,
    Unused(Unused),
    Question {
        model: Model,
        vector: Vec<f32>,
    },
}

type TextHash = [u8; 32];
pub(super) type Vectors = HashMap<TextHash, Vec<f32>>;

fn hash(text: &str) -> TextHash {
    Sha256::digest(text.as_bytes()).into()
}

/// A record that counts, or a preference the project may see: its owner and the text its vector
/// stands for.
pub(super) struct Entry {
    pub(super) id: i64,
    pub(super) text: String,
    /// Records only: revoked ones do not count unless asked for.
    pub(super) revoked: bool,
    /// Preferences only: the project it is limited to.
    pub(super) project: Option<String>,
}

/// One entry per record, under its part.
pub(super) fn records(conn: &Connection) -> Result<Vec<Entry>> {
    Ok(conn
        .prepare(
            "SELECT p.id, concat_ws(' ', p.manufacturer, p.mpn, p.package, r.conditions,
               r.symptom, r.cause, r.measurement, nullif(r.voltage, '—'), nullif(r.load, '—'),
               nullif(r.temperature, '—')), r.revoked_at_ms IS NOT NULL
             FROM records r JOIN parts p ON p.id = r.part_id",
        )?
        .query_map([], |row| {
            Ok(Entry {
                id: row.get(0)?,
                text: row.get(1)?,
                revoked: row.get(2)?,
                project: None,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn preferences(conn: &Connection) -> Result<Vec<Entry>> {
    Ok(conn
        .prepare("SELECT id, concat_ws(' ', statement, quote), project FROM preferences")?
        .query_map([], |row| {
            Ok(Entry {
                id: row.get(0)?,
                text: row.get(1)?,
                revoked: false,
                project: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// The [`NEAREST`] owners, each as near as its nearest entry; `missing` is set when an entry has
/// no vector yet.
pub(super) fn nearest<'a>(
    entries: impl Iterator<Item = &'a Entry>,
    vectors: &Vectors,
    question: &[f32],
    missing: &mut bool,
) -> Vec<i64> {
    let mut best: HashMap<i64, f32> = HashMap::new();
    for entry in entries {
        let Some(vector) = vectors.get(&hash(&entry.text)) else {
            *missing = true;
            continue;
        };
        // Both are unit length, so this is the cosine.
        let score = question.iter().zip(vector).map(|(a, b)| a * b).sum::<f32>();
        let kept = best.entry(entry.id).or_insert(score);
        *kept = kept.max(score);
    }
    let mut ranked: Vec<(i64, f32)> = best.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    ranked.into_iter().take(NEAREST).map(|(id, _)| id).collect()
}

/// `nearest` without all but the first [`MEANING_ONLY`] that the words did not find.
pub(super) fn capped(mut nearest: Vec<i64>, by_words: &HashSet<i64>) -> Vec<i64> {
    let mut room = MEANING_ONLY;
    nearest.retain(|id| {
        by_words.contains(id) || {
            let fits = room > 0;
            room = room.saturating_sub(1);
            fits
        }
    });
    nearest
}

/// Run `work` on the vectors file of `dir`; a damaged one is deleted and `work` runs once more.
fn with_file<T>(
    dir: &Path,
    flags: OpenFlags,
    wait: Duration,
    work: impl Fn(&mut Connection) -> rusqlite::Result<T>,
) -> Result<T> {
    let path = dir.join(VECTOR_FILE);
    let run = || {
        let mut conn = Connection::open_with_flags(&path, flags)?;
        conn.busy_timeout(wait)?;
        work(&mut conn)
    };
    let damaged = |err: &rusqlite::Error| {
        matches!(
            err.sqlite_error_code(),
            Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
        )
    };
    match run() {
        Err(err) if damaged(&err) => {
            remove(dir)?;
            run()
        }
        done => done,
    }
    .with_context(|| format!("vectors file {}", path.display()))
}

fn remove(dir: &Path) -> Result<()> {
    for name in [VECTOR_FILE.to_owned(), format!("{VECTOR_FILE}-journal")] {
        let path = dir.join(name);
        match fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(err).with_context(|| format!("delete {}", path.display()));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Delete the vectors kept under `data_dir`, as when the plugin that made them is uninstalled.
pub fn delete_vectors(data_dir: &Path) -> Result<()> {
    remove(&data_dir.join("experience"))
}

fn made_by(conn: &Connection, model: &Model) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT count(*) = 1 FROM model WHERE digest = ?1 AND dimensions = ?2",
        params![model.digest, model.dimensions],
        |r| r.get(0),
    )
}

/// The vectors `model` made. A file another model filled is emptied first.
pub(super) fn load(dir: &Path, model: &Model, wait: Duration) -> Result<Vectors> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
    with_file(dir, flags, wait, |conn| {
        conn.execute_batch(SCHEMA)?;
        if !made_by(conn, model)? {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !made_by(&tx, model)? {
                tx.execute_batch("DELETE FROM vectors; DELETE FROM model;")?;
                tx.execute(
                    "INSERT INTO model (digest, dimensions) VALUES (?1, ?2)",
                    params![model.digest, model.dimensions],
                )?;
            }
            tx.commit()?;
        }
        // One transaction: another host cannot swap the model between the check and the read.
        let tx = conn.transaction()?;
        if !made_by(&tx, model)? {
            return Ok(Vectors::new());
        }
        let size = 4 * model.dimensions as usize;
        let mut statement = tx.prepare("SELECT hash, vector FROM vectors")?;
        let mut rows = statement.query([])?;
        let mut vectors = Vectors::new();
        while let Some(row) = rows.next()? {
            let bytes = row.get_ref(1)?.as_blob()?;
            // Cut short by damage SQLite does not see: computed again.
            if bytes.len() == size {
                let values = bytes.chunks_exact(4);
                let vector = values.map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                vectors.insert(row.get(0)?, vector.collect());
            }
        }
        Ok(vectors)
    })
}

/// Keep `vectors` of `texts`, unless the file has gone or belongs to another model by now.
pub(super) fn save(
    dir: &Path,
    model: &Model,
    texts: &[String],
    vectors: &[Vec<f32>],
) -> Result<()> {
    // Not created here: an uninstall may just have deleted it.
    with_file(dir, OpenFlags::SQLITE_OPEN_READ_WRITE, FILL_WAIT, |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if made_by(&tx, model)? {
            for (text, vector) in texts.iter().zip(vectors) {
                let bytes: Vec<u8> = vector.iter().flat_map(|v| v.to_le_bytes()).collect();
                tx.execute(
                    "INSERT OR REPLACE INTO vectors (hash, vector) VALUES (?1, ?2)",
                    params![hash(text), bytes],
                )?;
            }
        }
        tx.commit()
    })
}

pub(super) fn delete(dir: &Path, model: &Model, stale: &[TextHash]) -> Result<()> {
    with_file(dir, OpenFlags::SQLITE_OPEN_READ_WRITE, FILL_WAIT, |conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if made_by(&tx, model)? {
            for hash in stale {
                tx.execute("DELETE FROM vectors WHERE hash = ?1", params![hash])?;
            }
        }
        tx.commit()
    })
}

/// The texts of `entries` that have no vector, each once, and the vectors that stand for none.
pub(super) fn compare(entries: Vec<Entry>, mut vectors: Vectors) -> (Vec<String>, Vec<TextHash>) {
    let mut missing = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        let hash = hash(&entry.text);
        if seen.insert(hash) && vectors.remove(&hash).is_none() {
            missing.push(entry.text);
        }
    }
    (missing, vectors.into_keys().collect())
}
