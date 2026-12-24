//! Publishing chosen records as an experience pack (#373): the facts and their evidence go in,
//! what identifies the user's projects stays behind, and the person reads every entry first.

use super::{ExperienceStore, MAX_ENTRIES, level_label, now_ms};
use crate::confirm::{ConfirmationPrompt, RECHECK_NOTE, escape_for_prompt};
use crate::plugins::compute_plugin_content_sha256;
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::canonical_sha256;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

pub const PACK_ID: &str = "local.pack-verified-parts";
const KNOWLEDGE: &str = "pitfalls/verified-parts.json";

/// Published columns. Projects, sample lists and measurement file names are not among them.
const SELECT: &str = "SELECT p.manufacturer, p.mpn, p.package, r.level, r.conditions,
        r.datasheet_document, r.datasheet_pages, r.board_version, r.voltage, r.load, r.temperature,
        r.symptom, r.cause,
        date(r.created_at_ms / 1000, 'unixepoch'),
        date(r.created_at_ms / 1000, 'unixepoch', '+3 months'),
        r.project
    FROM records r JOIN parts p ON p.id = r.part_id
    WHERE r.id = ?1 AND r.revoked_at_ms IS NULL";

/// What would leak where the user works: an absolute path, or the project folder's name.
fn identifying(text: &str, project: &str) -> bool {
    let lower = text.to_lowercase().replace('\\', "/");
    // One letter before `:/`; the `s` of `https://` is not one.
    let bytes = lower.as_bytes();
    let drive = (0..bytes.len()).any(|i| {
        bytes[i..].starts_with(b":/")
            && i >= 1
            && bytes[i - 1].is_ascii_alphabetic()
            && (i == 1 || !bytes[i - 2].is_ascii_alphabetic())
    });
    let folder = Path::new(project)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_lowercase)
        .filter(|n| n.chars().count() >= 4);
    drive
        || ["/users/", "/home/", "file://", "nexteda://"]
            .iter()
            .any(|p| lower.contains(p))
        || folder.is_some_and(|name| lower.contains(&name))
}

fn entry(conn: &Connection, index: usize, id: i64) -> Result<Value> {
    let (columns, project) = conn
        .query_row(SELECT, [id], |row| {
            let columns = (0..15)
                .map(|i| row.get::<_, Option<String>>(i))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((columns, row.get::<_, String>(15)?))
        })
        .optional()?
        .with_context(|| format!("no live record {id}"))?;
    let text = |i: usize| columns[i].clone().unwrap_or_default();
    if let Some(leak) = columns.iter().flatten().find(|t| identifying(t, &project)) {
        bail!(
            "record {id} names a path or the project (\"{leak}\"); revoke it and record it again without that before publishing"
        );
    }
    let (manufacturer, mpn, package, level) = (text(0), text(1), text(2), text(3));
    let mut evidence = Map::new();
    for (key, i) in [
        ("datasheet", 5),
        ("pages", 6),
        ("boardVersion", 7),
        ("voltage", 8),
        ("load", 9),
        ("temperature", 10),
        ("symptom", 11),
        ("cause", 12),
    ] {
        if let Some(value) = &columns[i] {
            evidence.insert(key.to_owned(), json!(value));
        }
    }
    let advice = if level == "problem" {
        "这颗料出过问题：先确认原因是否适用本设计，不适用也要写明为什么。"
    } else {
        "只在下面的适用条件内采信；超出条件按未验证，关键器件仍要和另一个候选比较。"
    };
    Ok(json!({
        "id": format!("EX-{:03}", index + 1),
        "category": mpn,
        "when": format!("考虑用 {manufacturer} {mpn}（封装 {package}）时。"),
        "actual": format!("{}。适用条件：{}", level_label(&level), text(4)),
        "do": advice,
        "evidence": evidence,
        "appliesTo": text(4),
        "checkedDate": text(13),
        "reviewBy": text(14),
    }))
}

fn knowledge(conn: &Connection, record_ids: &[i64]) -> Result<Value> {
    ensure!(!record_ids.is_empty(), "give the recordIds to publish");
    ensure!(
        record_ids.len() <= MAX_ENTRIES,
        "at most {MAX_ENTRIES} records per pack"
    );
    let mut unique = record_ids.to_vec();
    unique.sort_unstable();
    unique.dedup();
    ensure!(unique.len() == record_ids.len(), "an id is listed twice");
    let entries = unique
        .iter()
        .enumerate()
        .map(|(i, &id)| entry(conn, i, id))
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({
        "schemaVersion": 1,
        "packId": PACK_ID,
        "status": "trial",
        "description": "本机经验库里挑出来的器件记录（试用）：只在各条的适用条件内采信，过了复查日期按未验证对待。",
        "antipatterns": entries,
    }))
}

fn prompt(knowledge: &Value, exports: &str) -> Result<ConfirmationPrompt> {
    let mut message = format!(
        "NextEDA 宿主请求确认：把下面的记录做成经验包，写到 {}。这个包可能会分享给别人，请逐条看有没有项目名、客户名或别的不能公开的内容。\n",
        escape_for_prompt(exports)
    );
    for entry in knowledge["antipatterns"].as_array().into_iter().flatten() {
        let text = |k: &str| escape_for_prompt(entry[k].as_str().unwrap_or_default());
        let _ = writeln!(
            message,
            "{} {} {}\n  证据：{}\n  记录日期 {}，复查日期 {}",
            text("id"),
            text("when"),
            text("actual"),
            escape_for_prompt(&entry["evidence"].to_string()),
            text("checkedDate"),
            text("reviewBy"),
        );
    }
    message.push_str(RECHECK_NOTE);
    let digest =
        canonical_sha256(&json!({ "operation": "experience_pack", "knowledge": knowledge }))?;
    Ok(ConfirmationPrompt {
        digest,
        message,
        card: None,
    })
}

fn write(root: &Path, knowledge: &Value) -> Result<()> {
    fs::create_dir_all(root.join("pitfalls"))?;
    fs::write(root.join(KNOWLEDGE), serde_json::to_vec_pretty(knowledge)?)?;
    let files = vec![KNOWLEDGE.to_owned()];
    let manifest = json!({
        "schemaVersion": 1,
        "id": PACK_ID,
        "name": "本机验证过的器件（试用）",
        "version": "0.1.0",
        "kind": "pack",
        "license": "LicenseRef-Proprietary",
        "files": files,
        "contentSha256": compute_plugin_content_sha256(root, &files)?,
        "permissions": { "filesystem": "none", "network": "none", "credentials": [], "externalBinary": [] },
        "signature": { "publisher": "local", "status": "unsigned-local" },
    });
    fs::write(
        root.join("nexteda-plugin.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(())
}

impl ExperienceStore {
    pub fn plan_pack(&self, record_ids: &[i64]) -> Result<ConfirmationPrompt> {
        let conn = self.open()?;
        let exports = crate::workspace::display_path(&self.exports_dir());
        prompt(&knowledge(&conn, record_ids)?, &exports)
    }

    /// Write the pack the person approved into a new folder of the library's `exports/`.
    pub fn commit_pack(
        &self,
        record_ids: &[i64],
        approved: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let conn = self.open()?;
        let knowledge = knowledge(&conn, record_ids)?;
        let exports = crate::workspace::display_path(&self.exports_dir());
        ensure!(
            prompt(&knowledge, &exports)?.digest == approved,
            "not written: the library changed since the confirmation; call again"
        );
        ensure!(!cancelled(), "not written: the request was cancelled");
        // The loader reads each folder of a plugins root, so the pack gets one of its own.
        let parent = self
            .exports_dir()
            .join(format!("pack-{}-{}", now_ms(), std::process::id()));
        let root = parent.join("pack-verified-parts");
        if let Err(err) = write(&root, &knowledge) {
            let _ = fs::remove_dir_all(&parent);
            return Err(err.context(format!("write the pack under {exports}")));
        }
        Ok(json!({
            "packDir": crate::workspace::display_path(&root),
            "packId": PACK_ID,
            "entries": record_ids.len(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::identifying;

    #[test]
    fn paths_and_the_project_folder_are_recognised() {
        let project = "D:/work/sensor-board";
        for leak in [
            r"C:\Users\a\x.csv",
            "见 /home/a/notes",
            "file://x",
            "nexteda://run/a/b",
            "Sensor-Board V1",
        ] {
            assert!(identifying(leak, project), "{leak}");
        }
        for fine in ["3V3=3.29 V，比例 1:1", "板 V1.0", "https://lcsc.com/x"] {
            assert!(!identifying(fine, project), "{fine}");
        }
        // A short folder name would match ordinary words.
        assert!(!identifying("LED 测试通过", "D:/led"));
    }
}
