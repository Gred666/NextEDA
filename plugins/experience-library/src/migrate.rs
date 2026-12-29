//! Safe one-time migration from the legacy host-embedded path
//! `<data_dir>/experience/experience.db` into the plugin's persistent data directory
//! `<data_dir>/plugin-data/<slug>/experience.db` (#595 / #600).
//!
//! Guarantees:
//! - Never runs if the plugin directory already has `experience.db` or `experience.created`.
//! - Never touches symlinks/reparse points.
//! - Verifies source SQLite integrity (`PRAGMA quick_check(1)`) before copying.
//! - Writes a timestamped backup inside `<data_dir>/experience/` before moving data over.
//! - Uses atomic temp-file + rename in the destination directory and verifies exact table row
//!   counts (`parts`, `channels`, `records`, `preferences`, `misses`) after migration.
//! - Leaves the legacy directory intact as a fallback backup.

use crate::prompt::{HeldLock, is_symlink_or_reparse};
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TRACKED_TABLES: [&str; 5] = ["parts", "channels", "records", "preferences", "misses"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub backup_path: PathBuf,
    pub counts: [i64; 5],
}

/// Inspect `<plugin_dir>` and, when it is `<data_dir>/plugin-data/<slug>` with no library yet,
/// safely migrate `<data_dir>/experience/experience.db` if present.
pub fn migrate_legacy_if_needed(plugin_dir: &Path) -> Result<Option<MigrationReport>> {
    let dest_db = plugin_dir.join("experience.db");
    let dest_marker = plugin_dir.join("experience.created");
    if dest_db.exists() || dest_marker.exists() {
        return Ok(None);
    }
    let Some(legacy_dir) = legacy_experience_dir(plugin_dir) else {
        return Ok(None);
    };
    let legacy_db = legacy_dir.join("experience.db");
    let Ok(legacy_meta) = fs::symlink_metadata(&legacy_db) else {
        return Ok(None);
    };
    if is_symlink_or_reparse(&legacy_meta) || !legacy_meta.is_file() {
        return Ok(None);
    }

    fs::create_dir_all(plugin_dir)
        .with_context(|| format!("create plugin data dir {}", plugin_dir.display()))?;
    // Acquire both locks in a deterministic order (legacy then plugin) to prevent concurrent
    // multi-host migration races.
    let legacy_lock = lock_file(&legacy_dir.join("experience.lock"))?;
    let plugin_lock = lock_file(&plugin_dir.join("experience.lock"))?;

    // Re-check after acquiring locks in case a sibling host just completed the migration.
    if dest_db.exists() || dest_marker.exists() {
        drop(plugin_lock);
        drop(legacy_lock);
        return Ok(None);
    }

    let source_counts = verify_and_count(&legacy_db).with_context(|| {
        format!(
            "legacy experience library {} failed integrity check and was left untouched",
            legacy_db.display()
        )
    })?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let backup_path = legacy_dir.join(format!("experience-pre-plugin-migration-{stamp}.db"));
    fs::copy(&legacy_db, &backup_path).with_context(|| {
        format!(
            "back up legacy experience library {} to {}",
            legacy_db.display(),
            backup_path.display()
        )
    })?;

    let tmp_db = plugin_dir.join(format!("experience.migrating-{}.db", std::process::id()));
    let _ = fs::remove_file(&tmp_db);
    if let Err(err) = fs::copy(&legacy_db, &tmp_db) {
        let _ = fs::remove_file(&tmp_db);
        return Err(err).with_context(|| {
            format!(
                "copy legacy experience library {} to {}",
                legacy_db.display(),
                tmp_db.display()
            )
        });
    }

    let copied_counts = match verify_and_count(&tmp_db) {
        Ok(counts) => counts,
        Err(err) => {
            let _ = fs::remove_file(&tmp_db);
            return Err(err).context("verify migrated experience database");
        }
    };
    if copied_counts != source_counts {
        let _ = fs::remove_file(&tmp_db);
        anyhow::bail!(
            "migrated experience database row counts mismatch: source={source_counts:?} migrated={copied_counts:?}"
        );
    }

    fs::rename(&tmp_db, &dest_db).with_context(|| {
        format!(
            "commit migrated experience database to {}",
            dest_db.display()
        )
    })?;
    fs::write(&dest_marker, b"")
        .with_context(|| format!("write migration marker {}", dest_marker.display()))?;
    let receipt = json!({
        "migratedAtSecs": stamp,
        "from": legacy_db.to_string_lossy(),
        "backup": backup_path.to_string_lossy(),
        "counts": {
            "parts": copied_counts[0],
            "channels": copied_counts[1],
            "records": copied_counts[2],
            "preferences": copied_counts[3],
            "misses": copied_counts[4],
        }
    });
    let _ = fs::write(
        plugin_dir.join("migrated-from-legacy.json"),
        serde_json::to_vec_pretty(&receipt)?,
    );

    drop(plugin_lock);
    drop(legacy_lock);
    Ok(Some(MigrationReport {
        backup_path,
        counts: copied_counts,
    }))
}

fn legacy_experience_dir(plugin_dir: &Path) -> Option<PathBuf> {
    let parent = plugin_dir.parent()?;
    if parent.file_name().and_then(|n| n.to_str()) != Some("plugin-data") {
        return None;
    }
    let data_dir = parent.parent()?;
    let legacy = data_dir.join("experience");
    let meta = fs::symlink_metadata(&legacy).ok()?;
    (!is_symlink_or_reparse(&meta) && meta.is_dir()).then_some(legacy)
}

fn lock_file(path: &Path) -> Result<HeldLock> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .and_then(|f| f.lock().map(|()| f))
        .with_context(|| format!("lock {}", path.display()))?;
    Ok(HeldLock(file))
}

fn verify_and_count(db_path: &Path) -> Result<[i64; 5]> {
    let conn = Connection::open(db_path)
        .with_context(|| format!("open SQLite database {}", db_path.display()))?;
    conn.busy_timeout(Duration::from_secs(10))?;
    let health: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    ensure!(health == "ok", "PRAGMA quick_check returned {health:?}");
    let mut counts = [0i64; 5];
    for (i, table) in TRACKED_TABLES.iter().enumerate() {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [table],
            |r| r.get(0),
        )?;
        if exists {
            counts[i] =
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
        }
    }
    Ok(counts)
}
