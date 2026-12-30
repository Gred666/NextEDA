use super::*;
use crate::evidence_run::tests::Lab;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Value, json};
use std::path::PathBuf;
use tempfile::{TempDir, tempdir};

const PASS: &str = "\"verdict\": \"pass\"";

/// A delivery of a small project with one failure on record, and the folder it is unpacked into.
struct Delivered {
    out: TempDir,
    zip: PathBuf,
    report: BundleReport,
}

/// The project's folder has a name of its own, so that it can be looked for.
fn deliver(result: &CallToolResult) -> Result<Delivered> {
    let mut lab = Lab::new()?;
    fs::write(lab.root.join("project.md"), "- [R-1] 5 V.\n")?;
    fs::create_dir_all(lab.root.join("hardware"))?;
    fs::write(lab.root.join("hardware/板子.sch"), "R1 10k")?;
    let board = lab.root.join("hardware/板子.sch");
    let run = lab.answer(lab.start(true, json!({ "project": board }))?, result)?;
    lab.record("fail", Some(&run), &["hardware/板子.sch"], &["req:R-1"])?;
    let out = tempdir()?;
    let zip = out.path().join("delivery.zip");
    let mut session = WorkspaceSession::Managed(Box::new(lab.ws));
    let report = export_bundle(&mut session, &zip, &BundleExportOptions::default())?;
    let mut package = zip::ZipArchive::new(fs::File::open(&zip)?)?;
    package.extract(out.path().join("unpacked"))?;
    Ok(Delivered { out, zip, report })
}

impl Delivered {
    fn dir(&self) -> PathBuf {
        self.out.path().join("unpacked")
    }

    /// Checked by a script of the reader's own, as somebody without NextEDA does it.
    fn check(&self, package: &Path, more: &[&str]) -> Result<(bool, Value)> {
        let script = self.out.path().join("own.py");
        fs::write(&script, VERIFY)?;
        let python = std::env::var("NEXTEDA_TEST_PYTHON").unwrap_or_else(|_| {
            let name = if cfg!(windows) { "python" } else { "python3" };
            name.to_owned()
        });
        let output = Command::new(&python)
            .arg("-I")
            .args([&script, package])
            .arg("--json")
            .args(more)
            .output()
            .with_context(|| format!("these tests need {python}"))?;
        let said = String::from_utf8(output.stdout)?;
        let said = serde_json::from_str(&said)
            .with_context(|| String::from_utf8_lossy(&output.stderr).into_owned())?;
        Ok((output.status.success(), said))
    }

    #[track_caller]
    fn refused(&self, why: &str) {
        let (ok, said) = self.check(&self.dir(), &[]).expect("the script runs");
        let problems = said["problems"].to_string();
        assert!(!ok && problems.contains(why), "{said}");
    }
}

#[test]
fn a_delivery_is_checked_with_python_alone() -> Result<()> {
    let sent = deliver(&CallToolResult::default())?;
    let key = sent.report.key_id.as_str();
    for package in [sent.dir(), sent.zip.clone()] {
        let (ok, said) = sent.check(&package, &[])?;
        assert!(ok, "{said}");
        assert_eq!(
            (&said["keyId"], &said["signerConfirmed"]),
            (&json!(key), &json!(false))
        );
        // The package is sound; the board is not.
        assert_eq!(said["conclusions"]["fail"], 1, "{said}");
        let (ok, said) = sent.check(&package, &["--expect-key", key])?;
        assert!(ok && said["signerConfirmed"] == true, "{said}");
        let (ok, said) = sent.check(&package, &["--expect-key", "0123456789abcdef"])?;
        assert!(!ok && said["problems"].to_string().contains(key), "{said}");
    }
    Ok(())
}

/// Each of these passed the check that came with an earlier draft of the package.
#[test]
fn whatever_was_done_to_a_delivery_shows() -> Result<()> {
    let sent = deliver(&CallToolResult::default())?;
    let at = |name: &str| sent.dir().join(name);
    let (manifest, signed) = (fs::read_to_string(at(MANIFEST))?, fs::read(at(SIGNED))?);

    fs::write(at("hardware/板子.sch"), "R1 22k")?;
    sent.refused("改过：hardware/板子.sch");
    // The new hash put into the manifest as well, and then the signature left out.
    let hash = |text: &str| nexteda_plugin_sdk::hex_sha256(text.as_bytes());
    let followed = manifest.replace(&hash("R1 10k"), &hash("R1 22k"));
    assert_ne!(followed, manifest);
    fs::write(at(MANIFEST), followed)?;
    sent.refused("改过：MANIFEST.json");
    fs::remove_file(at(SIGNED))?;
    sent.refused("没有签名");
    fs::write(at("hardware/板子.sch"), "R1 10k")?;
    fs::write(at(SIGNED), &signed)?;

    fs::write(
        at(MANIFEST),
        manifest.replace("\"verdict\": \"fail\"", PASS),
    )?;
    sent.refused("改过：MANIFEST.json");
    fs::write(at(MANIFEST), &manifest)?;

    fs::write(at("hardware/extra.gbr"), "G04*")?;
    sent.refused("多出来的文件：hardware/extra.gbr");
    fs::remove_file(at("hardware/extra.gbr"))?;
    fs::rename(at("project.md"), sent.out.path().join("kept"))?;
    sent.refused("少了文件：project.md");
    fs::rename(sent.out.path().join("kept"), at("project.md"))?;

    // The list itself changed, under the old signature.
    let mut envelope: Value = serde_json::from_slice(&signed)?;
    let list = BASE64.decode(envelope["payload"].as_str().context("payload")?)?;
    let other = String::from_utf8(list)?.replace(&hash("R1 10k"), &hash("R1 22k"));
    envelope["payload"] = json!(BASE64.encode(other));
    fs::write(at(SIGNED), envelope.to_string())?;
    sent.refused("签名对不上");
    fs::write(at(SIGNED), "{}")?;
    sent.refused("签名不成立");
    // Signed by this computer, but not as a delivery.
    let receipts = at("evidence/receipts/acme_check");
    let receipt = fs::read_dir(receipts)?.map(|e| e.map(|e| e.path()));
    let receipt = receipt.collect::<std::io::Result<Vec<_>>>()?;
    let receipt = receipt
        .iter()
        .find(|p| !p.to_string_lossy().contains(".result."));
    fs::copy(receipt.context("a receipt")?, at(SIGNED))?;
    sent.refused("签的不是一份交付");

    fs::write(at(SIGNED), signed)?;
    fs::write(at("hardware/.DS_Store"), "looked at")?;
    let (ok, said) = sent.check(&sent.dir(), &[])?;
    assert!(ok, "{said}");
    Ok(())
}

/// Anyone can sign with a key of their own: only the key id tells.
#[test]
fn signed_anew_by_another_it_is_whole_but_not_from_the_one_expected() -> Result<()> {
    let sent = deliver(&CallToolResult::default())?;
    let mine = sent.report.key_id.as_str();
    let at = |name: &str| sent.dir().join(name);
    let envelope: Value = serde_json::from_slice(&fs::read(at(SIGNED))?)?;
    let list = BASE64.decode(envelope["payload"].as_str().context("payload")?)?;
    let list: Value = serde_json::from_slice(&list)?;
    fs::write(at("hardware/板子.sch"), "R1 22k")?;
    let subjects: Vec<Subject> = serde_json::from_value(list["subject"].clone())?;
    let changed = nexteda_plugin_sdk::hex_sha256(b"R1 22k");
    let subjects = subjects.into_iter().map(|s| match &*s.name {
        "hardware/板子.sch" => Subject::new(s.name, &changed),
        _ => s,
    });
    let other = nexteda_evidence::Identity::from_seed(&[7; 32])?;
    let other = nexteda_evidence::Notary::new(other, Default::default(), "p");
    let sealed = other.seal(Kind::Delivery, subjects.collect(), &Delivery {})?;
    fs::write(at(SIGNED), sealed.bytes)?;
    let (ok, said) = sent.check(&sent.dir(), &[])?;
    assert!(ok && said["signerConfirmed"] == false, "{said}");
    assert_ne!(said["keyId"], mine);
    let (ok, said) = sent.check(&sent.dir(), &["--expect-key", mine])?;
    assert!(!ok && said["signerConfirmed"] == false, "{said}");
    Ok(())
}

#[test]
fn no_folder_of_this_computer_goes_out_unsaid() -> Result<()> {
    let quiet = deliver(&CallToolResult::default())?;
    assert_eq!(quiet.report.names_local_folders, [] as [&str; 0]);
    let manifest: Value = serde_json::from_slice(&fs::read(quiet.dir().join(MANIFEST))?)?;
    assert_eq!(
        (&manifest["project"], manifest.get("projectRoot")),
        (&json!("proj"), None)
    );

    // What a plugin itself wrote stays as it wrote it.
    let home = std::env::home_dir().context("home")?;
    let said = format!("read {}", home.join("lib.sch").display());
    let loud = deliver(&CallToolResult::success(vec![ContentBlock::text(said)]))?;
    let [named] = loud.report.names_local_folders.as_slice() else {
        panic!("{:?}", loud.report);
    };
    assert!(named.starts_with("evidence/receipts/") && named.ends_with(".result.json"));
    Ok(())
}
