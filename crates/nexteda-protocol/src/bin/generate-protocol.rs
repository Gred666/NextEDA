use nexteda_protocol::{
    CoreMessage, FromDesktop, PROTOCOL_VERSION, SidecarMessage, desktop_result_types, error_code,
};
use std::{env, error::Error, fs, io::Write, path::PathBuf};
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

    let desktop = root.join("apps/desktop/src/protocol/generated");
    let cfg = Config::new()
        .with_out_dir(&desktop)
        .with_import_extension(Some("js"));
    CoreMessage::export_all(&cfg)?;
    FromDesktop::export_all(&cfg)?;
    let mut module = fs::OpenOptions::new()
        .append(true)
        .open(desktop.join("index.ts"))?;
    writeln!(module, "\nexport type DesktopResultByMethod = {{")?;
    for (method, result) in desktop_result_types(&cfg) {
        writeln!(module, "  {method}: {result};")?;
    }
    writeln!(module, "}};")?;
    writeln!(
        module,
        "\nexport const PROTOCOL_VERSION = {PROTOCOL_VERSION};\n"
    )?;
    writeln!(module, "export const RpcErrorCode = {{")?;
    for (name, code) in error_code::ALL {
        writeln!(module, "  {name}: {code},")?;
    }
    writeln!(module, "}} as const;")?;

    let dir = root.join("sidecar/schema");
    fs::create_dir_all(&dir)?;
    let schema = schemars::schema_for!(SidecarMessage);
    fs::write(
        dir.join("protocol.json"),
        serde_json::to_string_pretty(&schema)? + "\n",
    )?;
    Ok(())
}
