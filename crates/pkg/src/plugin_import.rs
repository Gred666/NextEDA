//! `nexteda-host plugin import <dir> <new-dir>`: read an [Agent Plugins](https://agent-plugins.org)
//! plugin (1.0.0 or 1.1.0) and write it out as a NextEDA plugin. Only what NextEDA can confine is
//! converted: skills, or one Node/Python server over stdio. Anything else is refused with
//! the reason. Nothing is installed; the result goes through the same checks as any other plugin.

use anyhow::{Context, Result, bail, ensure};
use nexteda_host::user_plugins::{
    MANIFEST_FILE, MAX_DESCRIPTION_CHARS, MAX_ENTRIES, inspect_plugin,
};
use nexteda_host::workspace::is_link_or_reparse;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

const VERSIONS: [&str; 2] = ["1.0.0", "1.1.0"];
const NODE_SCRIPTS: [&str; 3] = [".mjs", ".cjs", ".js"];

struct ImportedServer {
    runtime: &'static str,
    script: String,
}

pub struct Imported {
    pub manifest: Value,
    /// What the source had that the result does not, or has in a changed form.
    pub notes: Vec<String>,
}

fn read_json(path: &Path) -> Result<Value> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let text = fs::read_to_string(path).with_context(|| format!("读不到 {name}"))?;
    serde_json::from_str(&text).with_context(|| format!("{name} 不是合法的 JSON"))
}

/// The spec version `value` declares for `file` (`plugin` or `mcp`).
fn version_of(value: &Value, file: &str) -> Result<&'static str> {
    let schema = value["$schema"].as_str().unwrap_or_default();
    VERSIONS
        .into_iter()
        .find(|v| schema == format!("https://agent-plugins.org/schemas/{v}/{file}.schema.json"))
        .with_context(|| {
            format!(
                "{file}.json 的 $schema 不是认得的版本（{}）：{schema:?}",
                VERSIONS.join("、")
            )
        })
}

/// The runtime and script of the one server, relative to the plugin root; `None` without a server.
fn server_script(root: &Path, version: &str) -> Result<Option<ImportedServer>> {
    let path = root.join("mcp.json");
    if !path.exists() {
        return Ok(None);
    }
    let mcp = read_json(&path)?;
    ensure!(
        version_of(&mcp, "mcp")? == version,
        "mcp.json 和 plugin.json 声明的规范版本不一致"
    );
    let servers = mcp["mcpServers"]
        .as_object()
        .context("mcp.json 没有 mcpServers")?;
    ensure!(
        servers.len() <= 1,
        "有 {} 个 MCP 服务，NextEDA 的一个插件只跑一个",
        servers.len()
    );
    let Some((name, server)) = servers.iter().next() else {
        return Ok(None);
    };
    let kind = server["type"].as_str().unwrap_or_default();
    ensure!(
        kind == "stdio",
        "服务 {name} 是 {kind:?}：只支持本机 stdio，联网的服务限不住访问哪里"
    );
    let runtime = match server["command"].as_str() {
        Some("node") => "node",
        Some("python" | "python3") => "python",
        _ => bail!(
            "服务 {name} 要运行 {}：只支持 node 或 python 脚本，别的程序关不住",
            server["command"]
        ),
    };
    ensure!(
        server["env"].as_object().is_none_or(|e| e.is_empty()),
        "服务 {name} 要设环境变量，NextEDA 的插件拿不到"
    );
    ensure!(
        server["cwd"].is_null() || server["cwd"] == "./" || server["cwd"] == "${PLUGIN_ROOT}",
        "服务 {name} 的 cwd 只能是插件目录"
    );
    let args = server["args"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let script = match args {
        [only] => only.as_str().and_then(|a| {
            a.strip_prefix("./")
                .or_else(|| a.strip_prefix("${PLUGIN_ROOT}/"))
        }),
        _ => None,
    };
    let valid_ext = |s: &str| match runtime {
        "node" => NODE_SCRIPTS.iter().any(|ext| s.ends_with(ext)),
        "python" => s.ends_with(".py"),
        _ => false,
    };
    let script = script.filter(|s| valid_ext(s)).with_context(|| {
        let example = if runtime == "python" {
            "[\"./server.py\"]"
        } else {
            "[\"./server.mjs\"]"
        };
        format!("服务 {name} 的 args 要正好是插件目录里的一个脚本，如 {example}")
    })?;
    Ok(Some(ImportedServer {
        runtime,
        script: script.to_owned(),
    }))
}

/// Regular files under `root/under`, relative to `root` with `/` separators. Links are refused.
fn files_under(root: &Path, under: &str) -> Result<Vec<String>> {
    let mut found = Vec::new();
    let mut pending = vec![under.to_owned()];
    let mut seen = 0;
    while let Some(dir) = pending.pop() {
        let at = root.join(&dir);
        if !at.exists() {
            continue;
        }
        // Entries are checked below as they are listed; the folder asked for is checked here.
        // An empty `under` is the folder the person named, which may be a link.
        if dir == under && !under.is_empty() {
            let meta = fs::symlink_metadata(&at)?;
            ensure!(!is_link_or_reparse(&meta), "{dir} 是链接，不复制");
        }
        for entry in fs::read_dir(&at)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            let meta = fs::symlink_metadata(entry.path())?;
            ensure!(!is_link_or_reparse(&meta), "{rel} 是链接，不复制");
            seen += 1;
            ensure!(seen <= MAX_ENTRIES, "文件超过 {MAX_ENTRIES} 个");
            if meta.is_dir() {
                if name != ".git" {
                    pending.push(rel);
                }
            } else {
                found.push(rel);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Convert the Agent Plugin in `source` into a new directory `out`.
pub fn import_agent_plugin(source: &Path, out: &Path) -> Result<Imported> {
    ensure!(!out.exists(), "{} 已经存在，换一个新目录", out.display());
    let plugin = read_json(&source.join("plugin.json"))?;
    let version = version_of(&plugin, "plugin")?;
    let name = plugin["name"].as_str().context("plugin.json 没有 name")?;
    ensure!(
        !source.join("hooks.json").exists(),
        "有 hooks.json：NextEDA 不执行插件的钩子命令"
    );
    let server = server_script(source, version)?;
    let skills = files_under(source, "skills")?;
    let mut notes = Vec::new();
    let files = match &server {
        Some(server) => {
            let mut files = files_under(source, "")?;
            files.retain(|f| f != "plugin.json" && f != "mcp.json" && f != MANIFEST_FILE);
            ensure!(
                files.contains(&server.script),
                "找不到脚本 {}",
                server.script
            );
            if !skills.is_empty() {
                notes.push("skills/ 里的说明会复制过去，但带服务的插件不向模型提供它们".to_owned());
            }
            files
        }
        None => {
            ensure!(
                !skills.is_empty(),
                "没有 skills/，也没有 MCP 服务，没有可转的东西"
            );
            skills
        }
    };

    let mut description = plugin["description"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        description = description
            .chars()
            .take(MAX_DESCRIPTION_CHARS - 1)
            .collect();
        description.push('…');
        notes.push(format!("说明超过 {MAX_DESCRIPTION_CHARS} 字，截短了"));
    }
    let id = if name.contains('.') {
        name.to_owned()
    } else {
        format!("local.{name}")
    };
    let mut manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "name": plugin["displayName"].as_str().unwrap_or(name),
        "description": description,
        "version": plugin["version"].as_str().unwrap_or("0.0.0"),
        "kind": if server.is_some() { "process" } else { "pack" },
        "license": plugin["license"].as_str().unwrap_or("NOASSERTION"),
        "files": files,
        "permissions": {
            "filesystem": "none",
            "network": "none",
            "externalBinary": match &server {
                Some(s) => json!([s.runtime]),
                None => json!([]),
            }
        },
        "signature": {
            "publisher": plugin["author"]["name"].as_str().unwrap_or("unknown"),
            "status": "unsigned"
        }
    });
    if let Some(server) = &server {
        manifest["entry"] = json!(server.script);
        notes.push(
            "默认不给读工程的权限；要读，把 permissions.filesystem 改成 project-readonly"
                .to_owned(),
        );
    }

    for rel in &files {
        let to = out.join(rel);
        fs::create_dir_all(to.parent().context("no parent")?)?;
        fs::copy(source.join(rel), &to).with_context(|| format!("复制 {rel}"))?;
    }
    fs::create_dir_all(out)?;
    fs::write(
        out.join(MANIFEST_FILE),
        serde_json::to_string_pretty(&manifest)?,
    )?;
    if let Err(problem) = inspect_plugin(out) {
        bail!("转好了，放在 {}，但还装不上：{problem}", out.display());
    }
    Ok(Imported { manifest, notes })
}
