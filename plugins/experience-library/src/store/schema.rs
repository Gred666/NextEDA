//! Schema, forward migrations, backup and dump. Rules that must hold whoever writes live here.

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::Path;

use super::now_ms;

/// One migration step per schema version, in order; `user_version` counts how many have run.
/// A released step is never edited: a change is a new entry.
pub(super) enum Step {
    Sql(&'static str),
    RebuildSearch(&'static str),
}

pub(super) const MIGRATIONS: &[Step] = &[Step::Sql(SCHEMA_V1), Step::RebuildSearch(SCHEMA_V2)];

const SCHEMA_V2: &str = "
CREATE INDEX IF NOT EXISTS records_part_id ON records (part_id);
";

const SCHEMA_V1: &str = "
CREATE TABLE parts (
  id INTEGER PRIMARY KEY,
  manufacturer TEXT NOT NULL CHECK (trim(manufacturer) <> ''),
  mpn TEXT NOT NULL CHECK (trim(mpn) <> ''),
  package TEXT NOT NULL CHECK (trim(package) <> ''),
  manufacturer_key TEXT NOT NULL,
  mpn_key TEXT NOT NULL,
  package_key TEXT NOT NULL,
  UNIQUE (manufacturer_key, mpn_key, package_key)
);
CREATE TABLE channels (
  part_id INTEGER NOT NULL REFERENCES parts (id),
  code TEXT NOT NULL CHECK (trim(code) <> ''),
  PRIMARY KEY (part_id, code)
);
CREATE TABLE records (
  id INTEGER PRIMARY KEY,
  part_id INTEGER NOT NULL REFERENCES parts (id),
  level TEXT NOT NULL CHECK (level IN ('datasheet_checked', 'board_built', 'measured_ok', 'problem')),
  conditions TEXT NOT NULL CHECK (trim(conditions) <> ''),
  datasheet_document TEXT,
  datasheet_pages TEXT,
  pinout_checked INTEGER,
  footprint_checked INTEGER,
  board_version TEXT,
  samples TEXT,
  measurement TEXT,
  voltage TEXT,
  load TEXT,
  temperature TEXT,
  symptom TEXT,
  cause TEXT,
  project TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  evidence_digest TEXT NOT NULL,
  revoked_at_ms INTEGER,
  revoked_reason TEXT,
  CHECK (level <> 'datasheet_checked' OR (coalesce(trim(datasheet_document), '') <> ''
    AND coalesce(trim(datasheet_pages), '') <> '' AND pinout_checked IS 1 AND footprint_checked IS 1)),
  CHECK (level <> 'board_built' OR (coalesce(trim(board_version), '') <> ''
    AND coalesce(trim(samples), '') <> '')),
  CHECK (level <> 'measured_ok' OR (coalesce(trim(measurement), '') <> ''
    AND coalesce(trim(voltage), '') <> '' AND coalesce(trim(load), '') <> ''
    AND coalesce(trim(temperature), '') <> '')),
  CHECK (level <> 'problem' OR (coalesce(trim(symptom), '') <> '' AND coalesce(trim(cause), '') <> '')),
  CHECK ((revoked_at_ms IS NULL) = (revoked_reason IS NULL))
);
CREATE UNIQUE INDEX records_live ON records (part_id, evidence_digest) WHERE revoked_at_ms IS NULL;
CREATE TRIGGER parts_no_delete BEFORE DELETE ON parts BEGIN
  SELECT RAISE (ABORT, 'parts are never deleted');
END;
CREATE TRIGGER records_no_delete BEFORE DELETE ON records BEGIN
  SELECT RAISE (ABORT, 'records are revoked, never deleted');
END;
CREATE TRIGGER records_only_revocable BEFORE UPDATE ON records
WHEN OLD.revoked_at_ms IS NOT NULL OR NEW.revoked_at_ms IS NULL
  OR NEW.id IS NOT OLD.id OR NEW.part_id IS NOT OLD.part_id OR NEW.level IS NOT OLD.level
  OR NEW.conditions IS NOT OLD.conditions OR NEW.datasheet_document IS NOT OLD.datasheet_document
  OR NEW.datasheet_pages IS NOT OLD.datasheet_pages OR NEW.pinout_checked IS NOT OLD.pinout_checked
  OR NEW.footprint_checked IS NOT OLD.footprint_checked OR NEW.board_version IS NOT OLD.board_version
  OR NEW.samples IS NOT OLD.samples OR NEW.measurement IS NOT OLD.measurement
  OR NEW.voltage IS NOT OLD.voltage OR NEW.load IS NOT OLD.load
  OR NEW.temperature IS NOT OLD.temperature OR NEW.symptom IS NOT OLD.symptom
  OR NEW.cause IS NOT OLD.cause OR NEW.project IS NOT OLD.project
  OR NEW.created_at_ms IS NOT OLD.created_at_ms OR NEW.evidence_digest IS NOT OLD.evidence_digest
BEGIN
  SELECT RAISE (ABORT, 'a record can only be revoked, once');
END;
CREATE TABLE preferences (
  -- AUTOINCREMENT: a deleted id must never name a different preference later.
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  statement TEXT NOT NULL CHECK (trim(statement) <> ''),
  quote TEXT NOT NULL CHECK (trim(quote) <> ''),
  said_on TEXT NOT NULL CHECK (said_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
  scope TEXT NOT NULL CHECK (scope IN ('all', 'project')),
  project TEXT,
  created_at_ms INTEGER NOT NULL,
  CHECK ((scope = 'project') = (project IS NOT NULL))
);
CREATE TABLE misses (id INTEGER PRIMARY KEY, query TEXT NOT NULL, at_ms INTEGER NOT NULL);
CREATE VIRTUAL TABLE search USING fts5 (body, kind UNINDEXED, ref UNINDEXED);
";

pub(super) fn user_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Forward only, all steps in one transaction. An existing library is copied aside first; one
/// written by a newer host is refused.
pub(super) fn migrate(conn: &mut Connection, migrations: &[Step], dir: &Path) -> Result<()> {
    let known = migrations.len() as i64;
    if user_version(conn)? == known {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Read again under the write lock: another host may have just migrated.
    let from = user_version(&tx)?;
    if from == known {
        return Ok(());
    }
    ensure!(
        (0..known).contains(&from),
        "schema version {from}, this NextEDA knows {known}; update NextEDA"
    );
    if from == 0 {
        let tables: i64 = tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
        ensure!(
            tables == 0,
            "not an experience library: it has other tables"
        );
    } else {
        // A second connection can still read while this one holds the write lock.
        let path = tx.path().context("library path")?.to_owned();
        let copy = dir.join(format!("experience-v{from}-{}.db", now_ms()));
        backup(&Connection::open(path)?, &copy)
            .with_context(|| format!("back up to {} before upgrading", copy.display()))?;
    }
    for step in &migrations[from as usize..] {
        match step {
            Step::Sql(script) => tx.execute_batch(script)?,
            Step::RebuildSearch(script) => {
                if !script.trim().is_empty() {
                    tx.execute_batch(script)?;
                }
                super::rebuild_search_index(&tx)?;
            }
        }
    }
    tx.pragma_update(None, "user_version", known)?;
    tx.commit()?;
    Ok(())
}

/// `VACUUM INTO` does not sync its output, so this does.
pub(super) fn backup(conn: &Connection, to: &Path) -> Result<()> {
    conn.execute(
        "VACUUM INTO ?1",
        [to.to_str().context("non-UTF-8 data path")?],
    )?;
    fs::OpenOptions::new().write(true).open(to)?.sync_all()?;
    Ok(())
}

/// Every table as arrays of column → value objects, enough to rebuild the library.
pub(super) fn dump(conn: &Connection) -> Result<Value> {
    let mut tables = Map::new();
    tables.insert("schemaVersion".into(), json!(user_version(conn)?));
    for table in ["parts", "channels", "records", "preferences", "misses"] {
        let mut statement = conn.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
        let names: Vec<String> = statement.column_names().map(str::to_owned).collect();
        let rows: Vec<Value> = statement
            .query_map([], |row| {
                let mut object = Map::new();
                for (i, name) in names.iter().enumerate() {
                    use rusqlite::types::ValueRef;
                    let value = match row.get_ref(i)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(n) => json!(n),
                        ValueRef::Real(n) => json!(n),
                        ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                        ValueRef::Blob(b) => json!(b),
                    };
                    object.insert(name.clone(), value);
                }
                Ok(Value::Object(object))
            })?
            .collect::<rusqlite::Result<_>>()?;
        tables.insert(table.into(), Value::Array(rows));
    }
    Ok(Value::Object(tables))
}
