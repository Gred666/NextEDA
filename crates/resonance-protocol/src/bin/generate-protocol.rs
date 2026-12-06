use resonance_protocol::{FromCore, FromDesktop, SidecarMessage};
use std::{env, error::Error, fs, path::PathBuf};
use ts_rs::{Config, TS};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let root = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    if args.next().is_some() {
        return Err("usage: generate-protocol [output-root]".into());
    }

    let cfg = Config::new()
        .with_out_dir(root.join("apps/desktop/src/protocol/generated"))
        .with_import_extension(Some("js"));
    FromCore::export_all(&cfg)?;
    FromDesktop::export_all(&cfg)?;

    let dir = root.join("sidecar/schema");
    fs::create_dir_all(&dir)?;
    let schema = schemars::schema_for!(SidecarMessage);
    fs::write(
        dir.join("protocol.json"),
        serde_json::to_string_pretty(&schema)? + "\n",
    )?;
    Ok(())
}
