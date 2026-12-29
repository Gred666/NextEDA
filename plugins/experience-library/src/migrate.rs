//! Safe one-time migration from the legacy host-embedded path
//! `<data_dir>/experience/experience.db` into the plugin's persistent data directory
//! `<data_dir>/plugin-data/<slug>/experience.db` (#595 / #600).
//!
//! - Only when the plugin has no library yet, and only a missing old library counts as "none": one
//!   that cannot be read, or that was there and is gone, is an error that names it.
//! - The old file is checked (`PRAGMA quick_check(1)`), copied, flushed to disk and the copy checked
//!   and counted before anything changes places.
//! - The old file is then renamed to `experience-pre-plugin-migration-<time>.db` and stays there. An
//!   older host that still runs finds its library gone and says so, instead of going on writing to a
//!   file nobody reads any more.

use crate::prompt::HeldLock;
use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::io::ErrorKind;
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
    if dest_db.try_exists()? || dest_marker.try_exists()? {
        return Ok(None);
    }
    let Some(legacy_db) = legacy_library(plugin_dir)? else {
        return Ok(None);
    };
    let legacy_dir = legacy_db
        .parent()
        .context("the old library has no folder")?;

    fs::create_dir_all(plugin_dir)
        .with_context(|| format!("create plugin data dir {}", plugin_dir.display()))?;
    // Acquire both locks in a deterministic order (legacy then plugin) to prevent concurrent
    // multi-host migration races.
    let legacy_lock = lock_file(&legacy_dir.join("experience.lock"))?;
    let plugin_lock = lock_file(&plugin_dir.join("experience.lock"))?;

    // Re-check after acquiring locks in case a sibling host just completed the migration.
    if dest_db.try_exists()? || dest_marker.try_exists()? {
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

    let tmp_db = plugin_dir.join(format!("experience.migrating-{}.db", std::process::id()));
    let _ = fs::remove_file(&tmp_db);
    if let Err(err) = copy_to_disk(&legacy_db, &tmp_db) {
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

    if let Err(err) = fs::rename(&legacy_db, &backup_path) {
        let _ = fs::remove_file(&tmp_db);
        return Err(err).with_context(|| format!("set aside {}", legacy_db.display()));
    }
    if let Err(err) = fs::rename(&tmp_db, &dest_db) {
        let _ = fs::rename(&backup_path, &legacy_db);
        let _ = fs::remove_file(&tmp_db);
        return Err(err).with_context(|| {
            format!(
                "commit migrated experience database to {}",
                dest_db.display()
            )
        });
    }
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

/// The library the host kept before it was a plugin. A folder moved elsewhere behind a link is
/// followed, as the host did.
fn legacy_library(plugin_dir: &Path) -> Result<Option<PathBuf>> {
    let Some(data_dir) = plugin_dir
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "plugin-data"))
        .and_then(Path::parent)
    else {
        return Ok(None);
    };
    let dir = data_dir.join("experience");
    let db = dir.join("experience.db");
    let cannot = || {
        format!(
            "the experience library from before the update, {}, cannot be read; nothing was changed",
            db.display()
        )
    };
    match fs::metadata(&db) {
        Ok(meta) if meta.is_file() => return Ok(Some(db)),
        Ok(_) => bail!("{}: it is not a file", cannot()),
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err).with_context(cannot),
    }
    // Not there: never was, or was and is gone. A link whose target is away counts as gone.
    for link in [&dir, &db] {
        if fs::symlink_metadata(link).is_ok_and(|m| m.is_symlink()) && fs::metadata(link).is_err() {
            bail!("{}: {} leads nowhere", cannot(), link.display());
        }
    }
    let marker = dir.join("experience.created");
    ensure!(
        !marker.try_exists().with_context(cannot)?,
        "the experience library from before the update, {}, is missing; an empty one is not started over lost data. Put a backup back there (see {} and its exports folder), or delete {} to start a new one",
        db.display(),
        dir.display(),
        marker.display()
    );
    Ok(None)
}

/// Copied and flushed, so a power cut after the rename cannot leave half a library.
fn copy_to_disk(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::copy(from, to)?;
    fs::OpenOptions::new().write(true).open(to)?.sync_all()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn library(path: &Path, parts: usize) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch("CREATE TABLE parts (id INTEGER PRIMARY KEY); PRAGMA user_version = 2;")
            .unwrap();
        for _ in 0..parts {
            conn.execute("INSERT INTO parts DEFAULT VALUES", [])
                .unwrap();
        }
    }

    /// The data folder, the plugin's folder in it and the old library's.
    fn data() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let data = tempfile::tempdir().unwrap();
        let plugin = data.path().join("plugin-data/nexteda_experience");
        let old = data.path().join("experience");
        (data, plugin, old)
    }

    #[test]
    fn the_old_library_moves_once_and_an_old_host_no_longer_finds_it() {
        let (_data, plugin, old) = data();
        assert_eq!(migrate_legacy_if_needed(&plugin).unwrap(), None);
        fs::create_dir_all(&old).unwrap();
        library(&old.join("experience.db"), 3);
        fs::write(old.join("experience.created"), b"").unwrap();
        let report = migrate_legacy_if_needed(&plugin).unwrap().unwrap();
        assert_eq!(report.counts[0], 3);
        // The marker without a library is what makes an old host refuse to start another.
        assert!(!old.join("experience.db").exists());
        assert!(old.join("experience.created").exists());
        assert_eq!(verify_and_count(&report.backup_path).unwrap()[0], 3);
        assert_eq!(
            verify_and_count(&plugin.join("experience.db")).unwrap()[0],
            3
        );
        assert_eq!(migrate_legacy_if_needed(&plugin).unwrap(), None);
    }

    #[test]
    fn an_old_library_that_cannot_be_used_is_named_and_not_taken_for_none() {
        let (_data, plugin, old) = data();
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("experience.created"), b"").unwrap();
        let gone = format!("{:#}", migrate_legacy_if_needed(&plugin).unwrap_err());
        assert!(gone.contains("is missing"), "{gone}");

        let db = old.join("experience.db");
        fs::write(&db, b"this is not a database, whatever its name says").unwrap();
        let damaged = format!("{:#}", migrate_legacy_if_needed(&plugin).unwrap_err());
        assert!(damaged.contains("left untouched"), "{damaged}");
        assert!(db.exists() && !plugin.join("experience.db").exists());

        fs::remove_file(&db).unwrap();
        fs::create_dir(&db).unwrap();
        let folder = format!("{:#}", migrate_legacy_if_needed(&plugin).unwrap_err());
        assert!(folder.contains("cannot be read"), "{folder}");
    }

    #[cfg(unix)]
    #[test]
    fn a_library_moved_behind_a_link_is_found() {
        let (data, plugin, old) = data();
        let away = data.path().join("other-drive");
        fs::create_dir_all(&away).unwrap();
        library(&away.join("experience.db"), 2);
        std::os::unix::fs::symlink(&away, &old).unwrap();
        let hidden = data.path().join("unplugged");
        fs::rename(&away, &hidden).unwrap();
        let err = format!("{:#}", migrate_legacy_if_needed(&plugin).unwrap_err());
        assert!(err.contains("leads nowhere"), "{err}");
        fs::rename(&hidden, &away).unwrap();
        let report = migrate_legacy_if_needed(&plugin).unwrap().unwrap();
        assert_eq!(report.counts[0], 2);
    }
}
