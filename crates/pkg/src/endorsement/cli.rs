//! `nexteda-pkg plugin keygen | sign-roots | sign-index | sign-endorsement | verify-endorsement`: what the
//! keepers of a key run, on the computer the key is on. None of it uses the network.

use super::{inspect_package, sign_endorsement, sign_trust_roots};
use super::{verify_plugin_endorsement, verify_trust_roots};
use anyhow::{Context, Result, anyhow, bail};
use nexteda_crypto_ed25519::{Ed25519Signer, read_seed_file, write_seed_file};
use nexteda_plugin_sdk::endorsement::EndorsementClaim;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const USAGE: &str = "plugin keygen <key-file> | plugin sign-roots <body.json> --key <key-file> --out <trust-roots.json> | plugin sign-index <marketplace.json> --key <key-file> --expires <rfc3339> | plugin sign-endorsement <dir> --role <role> --key <key-file> [--published <rfc3339>] [--out <file>] | plugin verify-endorsement <dir> --endorsement <file> --roots <trust-roots.json> --root-pubkey <hex>";

/// `None` when `args` is not one of these commands.
pub fn run(args: &[&str]) -> Option<Result<()>> {
    let [command, target, flags @ ..] = args else {
        return None;
    };
    Some(match *command {
        "keygen" if flags.is_empty() => keygen(Path::new(target)),
        "sign-roots" => sign_roots(target, flags),
        "sign-index" => sign_index(target, flags),
        "sign-endorsement" => sign(Path::new(target), flags),
        "verify-endorsement" => verify(Path::new(target), flags),
        _ => return None,
    })
}

/// Save a new private key, never over an old one, and print the public one.
fn keygen(out: &Path) -> Result<()> {
    let (signer, seed) = Ed25519Signer::generate()?;
    write_seed_file(out, &seed)?;
    println!("{}", signer.pubkey_hex());
    Ok(())
}

fn sign_roots(body: &str, flags: &[&str]) -> Result<()> {
    let flags = Flags::parse(flags, &["--key", "--out"])?;
    let (signer, out) = (flags.signer()?, flags.required("--out")?);
    let signed = sign_trust_roots(read_json(body)?, &signer)?;
    fs::write(out, pretty(&signed)?).with_context(|| format!("write {out}"))?;
    println!("signed trust-roots v{} -> {out}", signed.body.version);
    Ok(())
}

/// Signs the file in place: what is published next has to go on from this number.
fn sign_index(file: &str, flags: &[&str]) -> Result<()> {
    let flags = Flags::parse(flags, &["--key", "--expires"])?;
    let raw = fs::read(file).with_context(|| format!("read {file}"))?;
    let (sequence, text) =
        crate::market::sign_index(&raw, &flags.signer()?, flags.required("--expires")?)
            .map_err(|problem| anyhow!("{problem}"))?;
    fs::write(file, text).with_context(|| format!("write {file}"))?;
    println!("signed sequence {sequence} -> {file}");
    Ok(())
}

fn sign(dir: &Path, flags: &[&str]) -> Result<()> {
    let flags = Flags::parse(flags, &["--role", "--key", "--published", "--out"])?;
    let found = inspect_package(dir)?;
    let claim = EndorsementClaim {
        id: found.manifest.id,
        version: found.manifest.version,
        digest: found.digest,
        role: flags.required("--role")?.to_owned(),
        published: flags.get("--published").map(str::to_owned),
    };
    let text = pretty(&sign_endorsement(claim, &flags.signer()?)?)?;
    match flags.get("--out") {
        Some(out) => fs::write(out, text).with_context(|| format!("write {out}"))?,
        None => print!("{text}"),
    }
    Ok(())
}

fn verify(dir: &Path, flags: &[&str]) -> Result<()> {
    let flags = Flags::parse(flags, &["--endorsement", "--roots", "--root-pubkey"])?;
    let roots = read_json(flags.required("--roots")?)?;
    let root = flags.required("--root-pubkey")?;
    // Which version was seen before is only known where markets are kept, so no rollback check.
    let roots = verify_trust_roots(&roots, &[root], 1, crate::market::now_ms())?;
    let found = inspect_package(dir)?;
    let endorsement = read_json(flags.required("--endorsement")?)?;
    let verified = verify_plugin_endorsement(
        roots,
        &endorsement,
        &found.manifest.id,
        &found.manifest.version,
        &found.digest,
    )?;
    print!("{}", pretty(&verified)?);
    Ok(())
}

fn read_json<T: DeserializeOwned>(path: &str) -> Result<T> {
    let text = fs::read_to_string(path).with_context(|| format!("read {path}"))?;
    serde_json::from_str(&text).with_context(|| format!("parse {path}"))
}

fn pretty(value: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string_pretty(value)? + "\n")
}

/// `--name value` pairs; one that is unknown, repeated or without a value is refused.
struct Flags<'a>(BTreeMap<&'a str, &'a str>);

impl<'a> Flags<'a> {
    fn parse(args: &[&'a str], allowed: &[&str]) -> Result<Self> {
        let mut found = BTreeMap::new();
        for pair in args.chunks(2) {
            let flag = pair[0];
            if !allowed.contains(&flag) {
                bail!("unknown flag {flag:?}");
            }
            let value = pair.get(1).filter(|v| !v.starts_with("--"));
            let value = value.ok_or_else(|| anyhow!("flag {flag} requires a value"))?;
            if found.insert(flag, *value).is_some() {
                bail!("duplicate flag {flag}");
            }
        }
        Ok(Self(found))
    }

    fn get(&self, flag: &str) -> Option<&'a str> {
        self.0.get(flag).copied()
    }

    fn required(&self, flag: &str) -> Result<&'a str> {
        self.get(flag).ok_or_else(|| anyhow!("{flag} is missing"))
    }

    fn signer(&self) -> Result<Ed25519Signer> {
        Ed25519Signer::from_seed(&read_seed_file(Path::new(self.required("--key")?))?)
    }
}
