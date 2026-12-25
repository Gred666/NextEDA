use super::*;

fn key(byte: u8) -> SealKey {
    SealKey::new(&[byte; 32]).unwrap()
}

#[test]
fn only_what_was_marked_with_this_key_passes() -> Result<()> {
    let ours = key(1);
    let sealed = ours.seal("evidence", br#"{"id":1}"#.to_vec())?;
    assert!(serde_json::from_slice::<serde_json::Value>(&sealed).is_ok());
    assert_eq!(ours.check("evidence", &sealed), Mark::Ours);
    assert_eq!(ours.check("audit", &sealed), Mark::Wrong);
    assert_eq!(key(2).check("evidence", &sealed), Mark::OtherKey);
    assert_eq!(ours.check("evidence", br#"{"id":1}"#), Mark::Missing);
    for at in 0..sealed.len() {
        let mut changed = sealed.clone();
        changed[at] ^= 1;
        assert_ne!(ours.check("evidence", &changed), Mark::Ours, "byte {at}");
    }
    for cut in 0..sealed.len() {
        assert_ne!(
            ours.check("evidence", &sealed[..cut]),
            Mark::Ours,
            "{cut} bytes"
        );
    }
    Ok(())
}

/// RFC 4231, test case 2 (and `openssl dgst -sha256 -hmac Jefe`).
#[test]
fn the_mark_is_plain_hmac_sha_256() {
    let mut mac = Hmac::<Sha256>::new_from_slice(b"Jefe").unwrap();
    mac.update(b"what do ya want for nothing?");
    assert_eq!(
        hex(&mac.finalize().into_bytes()),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
}

#[test]
fn the_key_is_made_once_and_kept() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("not/there/yet");
    let ids: Vec<String> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| SealKey::load_or_create(&data).map(|k| k.id)))
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Result<_>>()
    })?;
    assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
    let another = tempfile::tempdir()?;
    assert_ne!(SealKey::load_or_create(another.path())?.id, ids[0]);
    Ok(())
}

#[test]
fn a_damaged_key_is_put_aside_and_replaced() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(KEY_FILE);
    let first = SealKey::load_or_create(dir.path())?.id;
    fs::write(&path, "half a k")?;
    let second = SealKey::load_or_create(dir.path())?.id;
    assert_ne!(first, second);
    assert_eq!(SealKey::load_or_create(dir.path())?.id, second);
    let aside: Vec<_> = fs::read_dir(dir.path())?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<_>>()?;
    let aside = aside
        .iter()
        .find(|n| n.starts_with("evidence.key.damaged-"))
        .unwrap();
    assert_eq!(fs::read_to_string(dir.path().join(aside))?, "half a k");
    Ok(())
}

#[cfg(unix)]
#[test]
fn others_on_this_computer_cannot_read_the_key() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    SealKey::load_or_create(dir.path())?;
    let mode = fs::metadata(dir.path().join(KEY_FILE))?
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    Ok(())
}
