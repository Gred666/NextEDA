//! Per-call run directories for plugins that declare `permissions.output = "run-dir"` (#233).
//! The host creates an empty directory for each call under `runs/<plugin_slug>/<runId>/` (managed:
//! `.nexteda/runs/`, readonly: the app cache), hands its path to the plugin in the request
//! `_meta` ([`RUN_DIR_META_KEY`]), and returns what the plugin wrote there as
//! `nexteda://run/<plugin_slug>/<runId>/<path>` resource links that `resources/read` serves.
//! Results stay on disk because they are too large for a model context (a standard schematic
//! review writes about 4 MB) and the review engine chains its steps through files.

use crate::datasheets::{DATASHEET_URI_PREFIX, DatasheetCache};
use crate::plugins::plugin_tool_slug;
use crate::workspace::{display_path, hash_reader, is_link_or_reparse};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use nexteda_plugin_sdk::{OutputScope, PluginManifest, RUN_DIR_META_KEY};
use nexteda_sandbox::fs_util::{ensure_existing_real_dir, same_path};
pub(crate) use nexteda_sandbox::fs_util::{new_run_id, open_contained, plugin_runs_dir};
use rmcp::model::{
    CallToolResult, ContentBlock, JsonObject, MetaObject, Resource, ResourceContents,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

pub const RUN_URI_PREFIX: &str = "nexteda://run/";
/// RFC 6570 template advertised in `resources/templates/list`.
pub const RUN_URI_TEMPLATE: &str = "nexteda://run/{pluginSlug}/{runId}/{+path}";
/// Newest runs kept per plugin; links to older ones expire, unless evidence cites them
/// ([`crate::kept_runs`]).
pub const MAX_RUNS_KEPT_PER_PLUGIN: usize = 20;
/// Ends the id of a run that a plugin's page asked for. A page may call its tools as often as a
/// person moves the mouse; those runs are counted apart, and never push out the assistant's.
pub(crate) const PAGE_RUN: &str = "-page";
/// Files linked one by one in a tool result. The run index (always linked first) lists them all.
pub const MAX_RUN_LINKS: usize = 64;
/// Largest run file `resources/read` returns.
pub const MAX_RUN_RESOURCE_BYTES: u64 = 64 * 1024 * 1024;
const SHA256_META_KEY: &str = "io.nexteda/sha256";

/// The directory allocated for one plugin call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunDir {
    pub plugin_id: String,
    pub slug: String,
    pub run_id: String,
    pub path: PathBuf,
}

impl RunDir {
    /// URI of the run index; files are `<uri><path>`.
    pub fn uri(&self) -> String {
        run_index_uri(&self.slug, &self.run_id)
    }

    /// The `_meta` entry the host puts on the `tools/call` it forwards to the plugin.
    pub fn request_meta(&self) -> (&'static str, Value) {
        (RUN_DIR_META_KEY, json!(display_path(&self.path)))
    }

    pub fn index(&self) -> Result<RunIndex> {
        let runs_root = self
            .path
            .parent()
            .and_then(Path::parent)
            .context("run directory has no runs root")?;
        ensure_existing_real_dir(&self.path)?;
        let real = fs::canonicalize(runs_root)?
            .join(&self.slug)
            .join(&self.run_id);
        index_run_dir(&self.path, &real, &self.slug, &self.run_id)
    }
}

/// One regular file a plugin left in its run directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunArtifact {
    /// `/`-separated path inside the run directory.
    pub path: String,
    pub uri: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub mime_type: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunIndex {
    pub uri: String,
    pub files: Vec<RunArtifact>,
    pub total_bytes: u64,
    /// Links and reparse points the plugin created; never listed, read, or followed.
    pub rejected_links: Vec<String>,
}

impl RunIndex {
    pub(crate) fn empty(uri: &str) -> Self {
        Self {
            uri: uri.to_owned(),
            files: Vec::new(),
            total_bytes: 0,
            rejected_links: Vec::new(),
        }
    }
}

/// Create an empty run directory for one call of `manifest`'s plugin.
pub fn allocate_run_dir(runs_root: &Path, manifest: &PluginManifest) -> Result<RunDir> {
    allocate_run_dir_as(runs_root, manifest, new_run_id()?)
}

pub(crate) fn allocate_run_dir_as(
    runs_root: &Path,
    manifest: &PluginManifest,
    run_id: String,
) -> Result<RunDir> {
    ensure!(
        manifest.permissions.output == OutputScope::RunDir,
        "plugin {} does not declare permissions.output = \"run-dir\"",
        manifest.id
    );
    let slug = plugin_tool_slug(&manifest.id)?;
    let plugin_runs = plugin_runs_dir(runs_root, &slug)?;
    let path = plugin_runs.join(&run_id);
    fs::create_dir(&path).with_context(|| format!("create run directory {}", path.display()))?;
    Ok(RunDir {
        plugin_id: manifest.id.clone(),
        slug,
        run_id,
        path,
    })
}

/// Append the run index link, up to [`MAX_RUN_LINKS`] file links, and a warning about rejected
/// links to a plugin's tool result. The plugin's own content and `structuredContent` stay as is.
pub fn attach_run_artifacts(result: &mut CallToolResult, index: &RunIndex) {
    result.content.push(ContentBlock::resource_link(
        Resource::new(index.uri.clone(), "run-index.json")
            .with_description(format!(
                "Index of this run: all {} files ({} bytes) the plugin wrote, and the host's receipt of the call",
                index.files.len(),
                index.total_bytes
            ))
            .with_mime_type("application/json"),
    ));
    for file in index.files.iter().take(MAX_RUN_LINKS) {
        let mut meta = MetaObject::default();
        meta.0
            .insert(SHA256_META_KEY.to_owned(), json!(file.sha256.clone()));
        let mut link = Resource::new(file.uri.clone(), file.path.clone())
            .with_mime_type(file.mime_type)
            .with_size(file.size_bytes);
        link.meta = Some(meta);
        result.content.push(ContentBlock::resource_link(link));
    }
    if !index.rejected_links.is_empty() {
        result.content.push(ContentBlock::text(format!(
            "NextEDA host ignored {} link(s) or reparse point(s) the plugin created in its run directory: {}",
            index.rejected_links.len(),
            index.rejected_links.join(", ")
        )));
    }
}

/// Serve `resources/read` for a `nexteda://run/...` URI. `Ok(None)` means it does not exist
/// (never created or already pruned); malformed or unsafe URIs are errors.
pub fn read_run_resource(runs_root: &Path, uri: &str) -> Result<Option<ResourceContents>> {
    let parsed = parse_run_uri(uri)?;
    let Some((cursor, expected)) = locate(runs_root, &parsed, uri)? else {
        return Ok(None);
    };
    if parsed.segments.is_empty() {
        let index = index_run_dir(&cursor, &expected, &parsed.slug, &parsed.run_id)?;
        let text = serde_json::to_string_pretty(&index)?;
        return Ok(Some(
            ResourceContents::text(text, uri).with_mime_type("application/json"),
        ));
    }
    let meta = fs::symlink_metadata(&cursor)?;
    ensure!(meta.is_file(), "{uri} is not a regular file");
    // The checks above race with a plugin that swaps in a link; this one runs on the open handle.
    let file = open_contained(&cursor, &expected).with_context(|| format!("read {uri}"))?;
    let len = file.metadata()?.len();
    ensure!(
        len <= MAX_RUN_RESOURCE_BYTES,
        "{uri} is {len} bytes, over the {MAX_RUN_RESOURCE_BYTES}-byte resources/read limit; open {} instead",
        display_path(&cursor)
    );
    let mut bytes = Vec::new();
    file.take(MAX_RUN_RESOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {uri}"))?;
    ensure!(
        bytes.len() as u64 <= MAX_RUN_RESOURCE_BYTES,
        "{uri} grew past the {MAX_RUN_RESOURCE_BYTES}-byte resources/read limit while being read"
    );
    let (mime, textual) = run_mime(parsed.segments.last().map_or("", String::as_str));
    let contents = match String::from_utf8(bytes) {
        Ok(text) if textual => ResourceContents::text(text, uri),
        Ok(text) => ResourceContents::blob(
            base64::engine::general_purpose::STANDARD.encode(text.as_bytes()),
            uri,
        ),
        // A UTF-16 BOM CSV is text to a person but not to MCP text contents.
        Err(err) => ResourceContents::blob(
            base64::engine::general_purpose::STANDARD.encode(err.as_bytes()),
            uri,
        ),
    };
    Ok(Some(contents.with_mime_type(mime)))
}

/// Where a run URI points: the path as reached from the runs root, and the path under the canonical
/// runs root it must really be. `None` when nothing is there; a link on the way is refused.
pub(crate) fn locate(
    runs_root: &Path,
    parsed: &RunUri,
    uri: &str,
) -> Result<Option<(PathBuf, PathBuf)>> {
    if fs::symlink_metadata(runs_root).is_err() {
        return Ok(None);
    }
    ensure_existing_real_dir(runs_root)?;
    let mut expected = fs::canonicalize(runs_root)?;
    let mut cursor = runs_root.to_path_buf();
    for seg in [parsed.slug.as_str(), parsed.run_id.as_str()]
        .into_iter()
        .chain(parsed.segments.iter().map(String::as_str))
    {
        cursor.push(seg);
        expected.push(seg);
        let meta = match fs::symlink_metadata(&cursor) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err).with_context(|| format!("inspect {uri}")),
        };
        ensure!(
            !is_link_or_reparse(&meta),
            "refusing to follow a link or reparse point in {uri}"
        );
    }
    Ok(Some((cursor, expected)))
}

/// A link an argument held, and the path the plugin gets instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLink {
    pub link: String,
    pub path: String,
}

/// Replace every argument value that is a link of the host's with the path of what it names: a
/// `nexteda://run/...` file or directory, so that a plugin can read what another one wrote, or a
/// `nexteda://datasheet/...`. Values inside arrays and objects count; object keys and text that
/// only mentions a link stay as they are. One link that names nothing real fails the whole call.
pub fn resolve_links(
    runs_root: &Path,
    datasheets: &DatasheetCache,
    arguments: &mut JsonObject,
) -> Result<Vec<ResolvedLink>> {
    let find = |text: &str| -> Result<Option<PathBuf>> {
        if is_link(text, RUN_URI_PREFIX) {
            resolve_run_link(runs_root, text).map(Some)
        } else if is_link(text, DATASHEET_URI_PREFIX) {
            datasheets.at_link(text).map(Some)
        } else {
            Ok(None)
        }
    };
    let mut resolved = Vec::new();
    for value in arguments.values_mut() {
        resolve_in_value(&find, value, &mut resolved)?;
    }
    Ok(resolved)
}

fn resolve_in_value(
    find: &dyn Fn(&str) -> Result<Option<PathBuf>>,
    value: &mut Value,
    resolved: &mut Vec<ResolvedLink>,
) -> Result<()> {
    match value {
        Value::String(text) => {
            let Some(path) = find(text)? else {
                return Ok(());
            };
            let path = display_path(&path);
            let link = std::mem::replace(text, path.clone());
            let entry = ResolvedLink { link, path };
            if !resolved.contains(&entry) {
                resolved.push(entry);
            }
        }
        Value::Array(items) => {
            for item in items {
                resolve_in_value(find, item, resolved)?;
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                resolve_in_value(find, field, resolved)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// A URI holds no white space, so a string with any is text that starts with a link.
fn is_link(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        && !text.contains(|c: char| c.is_whitespace() || c.is_control())
}

fn resolve_run_link(runs_root: &Path, link: &str) -> Result<PathBuf> {
    // `shots/` names the same directory as `shots`; any other empty segment stays an error.
    let uri = link
        .strip_suffix('/')
        .filter(|uri| !uri.ends_with('/'))
        .unwrap_or(link);
    let (path, expected) = locate(runs_root, &parse_run_uri(uri)?, link)?.with_context(|| {
        format!(
            "{link} does not exist: check the path, or run the tool that wrote it again (the host keeps the newest {MAX_RUNS_KEPT_PER_PLUGIN} runs of a plugin and those evidence cites)"
        )
    })?;
    // Catches names the file system reads as another path, such as a trailing dot on Windows.
    let real = fs::canonicalize(&path).with_context(|| format!("resolve {link}"))?;
    ensure!(
        same_path(&real, &expected),
        "refusing {link}: it leads to {} instead of {}",
        display_path(&real),
        display_path(&expected)
    );
    let meta = fs::symlink_metadata(&path)?;
    if meta.is_dir() {
        // The plugin reads this directory itself and would follow a link in it.
        if let Some(planted) = find_link(&path)? {
            bail!(
                "refusing {link}: the directory holds a link or reparse point ({})",
                display_path(&planted)
            );
        }
    } else {
        ensure!(meta.is_file(), "{link} is not a file or directory");
    }
    Ok(path)
}

fn find_link(dir: &Path) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir).with_context(|| format!("list {}", dir.display()))? {
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        if is_link_or_reparse(&meta) {
            return Ok(Some(path));
        }
        if meta.is_dir()
            && let Some(found) = find_link(&path)?
        {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// `dir` is the run directory as reached from the runs root; `real` is where it must really be
/// (the canonical runs root joined with slug and run id), so a file opened through a link that a
/// plugin swapped in is caught on the handle.
fn index_run_dir(dir: &Path, real: &Path, slug: &str, run_id: &str) -> Result<RunIndex> {
    let mut index = RunIndex {
        uri: run_index_uri(slug, run_id),
        files: Vec::new(),
        total_bytes: 0,
        rejected_links: Vec::new(),
    };
    collect_run_files(dir, real, &mut Vec::new(), &mut index)?;
    index.files.sort_by(|a, b| a.path.cmp(&b.path));
    index.rejected_links.sort();
    Ok(index)
}

fn collect_run_files(
    dir: &Path,
    real: &Path,
    rel: &mut Vec<String>,
    index: &mut RunIndex,
) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .with_context(|| format!("list run directory {}", dir.display()))?
        .collect::<std::io::Result<_>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy().into_owned();
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        rel.push(name);
        if is_link_or_reparse(&meta) {
            index.rejected_links.push(rel.join("/"));
        } else if meta.is_dir() {
            collect_run_files(&path, &real.join(&name_os), rel, index)?;
        } else if meta.is_file() {
            let Ok(file) = open_contained(&path, &real.join(&name_os)) else {
                index.rejected_links.push(rel.join("/"));
                rel.pop();
                continue;
            };
            let rel_path = rel.join("/");
            index.total_bytes += meta.len();
            index.files.push(RunArtifact {
                uri: format!(
                    "{}{}",
                    index.uri,
                    rel.iter()
                        .map(|seg| percent_encode(seg))
                        .collect::<Vec<_>>()
                        .join("/")
                ),
                mime_type: run_mime(rel.last().map_or("", String::as_str)).0,
                size_bytes: meta.len(),
                sha256: hash_reader(file)?,
                path: rel_path,
            });
        }
        rel.pop();
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct RunUri {
    pub(crate) slug: String,
    pub(crate) run_id: String,
    /// Decoded path segments inside the run directory; empty for the index.
    pub(crate) segments: Vec<String>,
}

impl RunUri {
    pub(crate) fn index_uri(&self) -> String {
        run_index_uri(&self.slug, &self.run_id)
    }
}

pub(crate) fn parse_run_uri(uri: &str) -> Result<RunUri> {
    let rest = uri
        .strip_prefix(RUN_URI_PREFIX)
        .with_context(|| format!("not a run URI: {uri}"))?;
    let mut parts = rest.split('/');
    let slug = parts.next().unwrap_or_default();
    let run_id = parts.next().unwrap_or_default();
    ensure!(
        !slug.is_empty()
            && slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
        "invalid plugin slug in run URI {uri}"
    );
    ensure!(is_valid_run_id(run_id), "invalid runId in run URI {uri}");
    let raw: Vec<&str> = parts.collect();
    // `<runId>` and `<runId>/` both name the index.
    let raw = if raw == [""] { &[][..] } else { &raw[..] };
    let segments = raw
        .iter()
        .map(|seg| {
            let decoded = percent_decode(seg)
                .with_context(|| format!("invalid percent-encoding in run URI {uri}"))?;
            ensure!(
                is_safe_segment(&decoded),
                "unsafe path segment {decoded:?} in run URI {uri}"
            );
            Ok(decoded)
        })
        .collect::<Result<_>>()?;
    Ok(RunUri {
        slug: slug.to_owned(),
        run_id: run_id.to_owned(),
        segments,
    })
}

/// The file at `path` (`/`-separated, as receipts give it) of a run; `None` when that would lead out
/// of the run.
pub(crate) fn file_of_run(run: &RunUri, path: &str) -> Option<RunUri> {
    let segments: Vec<String> = path.split('/').map(str::to_owned).collect();
    segments.iter().all(|s| is_safe_segment(s)).then(|| RunUri {
        segments,
        ..run.clone()
    })
}

fn is_safe_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..") && !segment.contains(['/', '\\', ':', '\0'])
}

pub(crate) fn run_index_uri(slug: &str, run_id: &str) -> String {
    format!("{RUN_URI_PREFIX}{slug}/{run_id}/")
}

pub(crate) fn is_valid_run_id(run_id: &str) -> bool {
    let bytes = run_id.strip_suffix(PAGE_RUN).unwrap_or(run_id).as_bytes();
    bytes.len() == 22
        && bytes[13] == b'-'
        && bytes[..13].iter().all(u8::is_ascii_digit)
        && bytes[14..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

/// The files of a run as they are now; `None` when its directory is gone or never was.
pub(crate) fn index_run(runs_root: &Path, run: &RunUri) -> Result<Option<RunIndex>> {
    let run = RunUri {
        slug: run.slug.clone(),
        run_id: run.run_id.clone(),
        segments: Vec::new(),
    };
    locate(runs_root, &run, &run.index_uri())?
        .map(|(path, real)| index_run_dir(&path, &real, &run.slug, &run.run_id))
        .transpose()
}

/// `(mime type, served as text when it is valid UTF-8)`.
fn run_mime(name: &str) -> (&'static str, bool) {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "json" => ("application/json", true),
        "md" => ("text/markdown", true),
        "html" | "htm" => ("text/html", true),
        "css" => ("text/css", true),
        "js" | "mjs" => ("text/javascript", true),
        "csv" => ("text/csv", true),
        "svg" => ("image/svg+xml", true),
        "txt" | "log" | "enet" | "asc" => ("text/plain", true),
        "obj" => ("model/obj", true),
        "mtl" => ("model/mtl", true),
        "step" | "stp" => ("model/step", true),
        "stl" => ("model/stl", false),
        "gltf" => ("model/gltf+json", true),
        "glb" => ("model/gltf-binary", false),
        "png" => ("image/png", false),
        "jpg" | "jpeg" => ("image/jpeg", false),
        "pdf" => ("application/pdf", false),
        "zip" => ("application/zip", false),
        _ => ("application/octet-stream", false),
    }
}

/// RFC 3986: keep unreserved characters, percent-encode every other UTF-8 byte.
fn percent_encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(segment: &str) -> Result<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).context("truncated escape")?;
            // `from_str_radix` alone would also take a sign, as in `%+F`.
            ensure!(hex.iter().all(u8::is_ascii_hexdigit), "bad escape");
            out.push(u8::from_str_radix(std::str::from_utf8(hex)?, 16)?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    match String::from_utf8(out) {
        Ok(decoded) => Ok(decoded),
        Err(_) => bail!("escape decodes to invalid UTF-8"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexteda_plugin_sdk::{
        FilesystemScope, PluginKind, PluginPermissions, PluginSignature, hex_sha256,
    };
    use nexteda_sandbox::fs_util::test_hooks::set_before_open;
    use tempfile::tempdir;

    fn manifest(id: &str, output: OutputScope) -> PluginManifest {
        PluginManifest {
            schema_version: 1,
            id: id.into(),
            name: "Run dir test".into(),
            version: "0.1.0".into(),
            kind: PluginKind::Process,
            license: "Apache-2.0".into(),
            entry: Some("server.mjs".into()),
            files: vec![],
            content_sha256: "0".repeat(64),
            permissions: PluginPermissions {
                filesystem: FilesystemScope::ProjectReadonly,
                output,
                data: nexteda_plugin_sdk::DataScope::None,
                confirm: false,
                packs: vec![],
                network: "none".into(),
                credentials: vec![],
                submit: Vec::new(),
                site_auth: None,
                external_binary: vec![],
                programs: Default::default(),
                leaves_running: Vec::new(),
                devices: Vec::new(),
            },
            signature: PluginSignature {
                publisher: "official".into(),
                status: "unsigned-local".into(),
            },
            min_app_version: None,
            observation_tools: None,
            review_first_tools: Vec::new(),
            script_tools: Vec::new(),
            output_tools: Vec::new(),
            views: Vec::new(),
            project_files: Vec::new(),
            description: None,
        }
    }

    fn text_of(contents: ResourceContents) -> String {
        match contents {
            ResourceContents::TextResourceContents { text, .. } => text,
            other => panic!("expected text contents, got {other:?}"),
        }
    }

    #[test]
    fn run_dirs_need_the_declaration_and_are_fresh_per_call() -> Result<()> {
        let tmp = tempdir()?;
        let runs = tmp.path().join("runs");
        let err = allocate_run_dir(&runs, &manifest("acme.lint", OutputScope::None)).unwrap_err();
        assert!(format!("{err:#}").contains("permissions.output"), "{err:#}");
        assert!(!runs.exists(), "an undeclared plugin gets no directory");

        let m = manifest("acme.lint", OutputScope::RunDir);
        let a = allocate_run_dir(&runs, &m)?;
        let b = allocate_run_dir(&runs, &m)?;
        assert_ne!(a.run_id, b.run_id);
        assert_eq!(a.path, runs.join("acme_lint").join(&a.run_id));
        assert!(a.path.is_dir() && fs::read_dir(&a.path)?.next().is_none());
        assert!(is_valid_run_id(&a.run_id), "{}", a.run_id);
        assert_eq!(a.uri(), format!("nexteda://run/acme_lint/{}/", a.run_id));
        let (key, value) = a.request_meta();
        assert_eq!(key, RUN_DIR_META_KEY);
        assert_eq!(value, json!(display_path(&a.path)));
        Ok(())
    }

    #[test]
    fn run_files_become_links_and_resources() -> Result<()> {
        let tmp = tempdir()?;
        let runs = tmp.path().join("runs");
        let run = allocate_run_dir(&runs, &manifest("acme.lint", OutputScope::RunDir))?;
        fs::create_dir(run.path.join("shots"))?;
        fs::write(run.path.join("lint.json"), r#"{"findings":[]}"#)?;
        fs::write(
            run.path.join("shots").join("U1 引脚.png"),
            [0x89, b'P', b'N', b'G'],
        )?;
        // UTF-16LE BOM CSV, as lceda-pro exports BOMs: not UTF-8, so served as a blob.
        fs::write(run.path.join("bom.csv"), [0xFF, 0xFE, b'A', 0])?;

        let index = run.index()?;
        let paths: Vec<&str> = index.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["bom.csv", "lint.json", "shots/U1 引脚.png"]);
        assert_eq!(index.total_bytes, 4 + 15 + 4);
        let png = &index.files[2];
        assert_eq!(
            png.uri,
            format!("{}shots/U1%20%E5%BC%95%E8%84%9A.png", run.uri())
        );

        let mut result = CallToolResult::structured(json!({ "findings": 0 }));
        let plugin_blocks = result.content.len();
        attach_run_artifacts(&mut result, &index);
        let links: Vec<&Resource> = result.content[plugin_blocks..]
            .iter()
            .filter_map(ContentBlock::as_resource_link)
            .collect();
        assert_eq!(links.len(), 4);
        assert_eq!(links[0].uri, run.uri());
        assert_eq!(links[3].uri, png.uri);
        assert_eq!(links[3].size, Some(4));
        assert_eq!(
            links[3].meta.as_ref().unwrap().0[SHA256_META_KEY],
            json!(png.sha256)
        );
        assert_eq!(result.structured_content, Some(json!({ "findings": 0 })));

        let read = |uri: &str| read_run_resource(&runs, uri);
        assert_eq!(
            text_of(read(&index.files[1].uri)?.unwrap()),
            r#"{"findings":[]}"#
        );
        match read(&png.uri)?.unwrap() {
            ResourceContents::BlobResourceContents {
                blob, mime_type, ..
            } => {
                assert_eq!(blob, "iVBORw==");
                assert_eq!(mime_type.as_deref(), Some("image/png"));
            }
            other => panic!("expected blob, got {other:?}"),
        }
        assert!(matches!(
            read(&index.files[0].uri)?.unwrap(),
            ResourceContents::BlobResourceContents { .. }
        ));
        let listed: Value = serde_json::from_str(&text_of(read(&run.uri())?.unwrap()))?;
        assert_eq!(listed["files"].as_array().unwrap().len(), 3);
        let without_slash = run.uri().trim_end_matches('/').to_owned();
        assert!(read(&without_slash)?.is_some());
        assert!(read(&format!("{}missing.json", run.uri()))?.is_none());
        Ok(())
    }

    #[test]
    fn run_uris_cannot_escape_the_run_directory() -> Result<()> {
        let tmp = tempdir()?;
        let runs = tmp.path().join("runs");
        let run = allocate_run_dir(&runs, &manifest("acme.lint", OutputScope::RunDir))?;
        fs::write(tmp.path().join("secret.txt"), "secret")?;
        fs::write(runs.join("acme_lint").join("sibling.txt"), "sibling")?;
        let base = run.uri();
        for bad in [
            format!("{base}../sibling.txt"),
            format!("{base}%2E%2E/sibling.txt"),
            format!("{base}..%2Fsibling.txt"),
            format!("{base}..%5Csibling.txt"),
            format!("{base}a//b"),
            format!("{base}report.json:stream"),
            format!("{base}%ZZ"),
            format!("{base}%FF"),
            "nexteda://run/acme_lint/../../secret.txt".to_owned(),
            "nexteda://run/Acme/0000000001000-00000000/".to_owned(),
            "nexteda://run/acme_lint/latest/".to_owned(),
            "nexteda://run/".to_owned(),
        ] {
            assert!(
                read_run_resource(&runs, &bad).is_err(),
                "{bad} must be rejected"
            );
        }
        assert_eq!(percent_decode("%41%e5%bc%95")?, "A引");
        assert!(percent_decode("%+F").is_err(), "a sign is not a hex digit");
        Ok(())
    }

    #[test]
    fn links_a_plugin_plants_in_its_run_are_never_followed() -> Result<()> {
        let tmp = tempdir()?;
        let runs = tmp.path().join("runs");
        let run = allocate_run_dir(&runs, &manifest("acme.lint", OutputScope::RunDir))?;
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("secret.txt"), "secret")?;
        link_dir(&run.path.join("leak"), &outside)?;

        let index = run.index()?;
        assert!(index.files.is_empty());
        assert_eq!(index.rejected_links, ["leak"]);
        let mut result = CallToolResult::success(vec![]);
        attach_run_artifacts(&mut result, &index);
        assert!(
            result
                .content
                .iter()
                .any(|c| c.as_text().is_some_and(|t| t.text.contains("leak"))),
            "the caller is told about the planted link"
        );
        let err = read_run_resource(&runs, &format!("{}leak/secret.txt", run.uri())).unwrap_err();
        assert!(format!("{err:#}").contains("link"), "{err:#}");
        Ok(())
    }

    fn link_dir(link: &Path, target: &Path) -> Result<()> {
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()?
            .status
            .success();
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(target, link).is_ok();
        ensure!(linked, "could not create a directory link for the test");
        Ok(())
    }

    fn resolve(runs: &Path, value: Value) -> Result<(Value, Vec<ResolvedLink>)> {
        let Value::Object(mut arguments) = value else {
            bail!("arguments are an object");
        };
        let cache = DatasheetCache::new(&runs.with_file_name("data"));
        let links = resolve_links(runs, &cache, &mut arguments)?;
        Ok((Value::Object(arguments), links))
    }

    #[test]
    fn run_links_in_arguments_become_paths_wherever_they_are() -> Result<()> {
        let tmp = tempdir()?;
        let runs = tmp.path().join("runs");
        let run = allocate_run_dir(&runs, &manifest("acme.lint", OutputScope::RunDir))?;
        fs::create_dir(run.path.join("shots"))?;
        fs::write(run.path.join("board.enet"), "{}")?;
        fs::write(run.path.join("shots").join("U1 引脚.png"), "png")?;
        let base = run.uri();
        let at = |rel: &str| format!("{}{rel}", display_path(&run.path));
        let png = format!("{base}shots/U1%20%E5%BC%95%E8%84%9A.png");
        let text = format!("{base}board.enet has two faults");
        let (arguments, links) = resolve(
            &runs,
            json!({
                "netlist": format!("{base}board.enet"),
                "again": format!("{base}board.enet"),
                "nested": [{ "shot": png, "n": 3 }, [format!("{base}shots/")]],
                "run": base,
                "bare": base.trim_end_matches('/'),
                "note": text,
                "lines": format!("{base}board.enet\n{base}board.enet"),
                "quoted": format!("see {base}board.enet"),
                "other": "nexteda://workspace/state",
                "path": "D:/board.enet",
                base.clone(): true,
            }),
        )?;
        assert_eq!(
            arguments,
            json!({
                "netlist": at("/board.enet"),
                "again": at("/board.enet"),
                "nested": [{ "shot": at("/shots/U1 引脚.png"), "n": 3 }, [at("/shots")]],
                "run": at(""),
                "bare": at(""),
                "note": text,
                "lines": format!("{base}board.enet\n{base}board.enet"),
                "quoted": format!("see {base}board.enet"),
                "other": "nexteda://workspace/state",
                "path": "D:/board.enet",
                base.clone(): true,
            })
        );
        assert_eq!(links.len(), 5, "each link is recorded once: {links:?}");
        assert!(links.contains(&ResolvedLink {
            link: png,
            path: at("/shots/U1 引脚.png"),
        }));
        Ok(())
    }

    #[test]
    fn run_links_that_name_nothing_inside_a_run_fail_the_call() -> Result<()> {
        let tmp = tempdir()?;
        let runs = tmp.path().join("runs");
        let run = allocate_run_dir(&runs, &manifest("acme.lint", OutputScope::RunDir))?;
        fs::write(tmp.path().join("secret.txt"), "secret")?;
        fs::write(runs.join("acme_lint").join("sibling.txt"), "sibling")?;
        fs::write(run.path.join("report.json"), "{}")?;
        let base = run.uri();
        let refusal = |link: &str| -> String {
            let err = resolve(&runs, json!({ "ok": 1, "deep": [{ "file": link }] })).unwrap_err();
            let err = format!("{err:#}");
            assert!(err.contains(link.trim_end_matches('/')), "{link}: {err}");
            err
        };
        for bad in [
            format!("{base}../sibling.txt"),
            format!("{base}%2E%2E/sibling.txt"),
            format!("{base}%2e./sibling.txt"),
            format!("{base}..%2Fsibling.txt"),
            format!("{base}..%5Csibling.txt"),
            format!("{base}..\\sibling.txt"),
            format!("{base}report.json:stream"),
            format!("{base}/"),
            format!("{base}a//"),
            format!("{base}%ZZ"),
            "nexteda://run/acme_lint/../../secret.txt".to_owned(),
            "nexteda://run/acme_lint/latest/".to_owned(),
            "nexteda://run/acme_lint/".to_owned(),
            "nexteda://run/".to_owned(),
            base.replace("nexteda://run/", "NextEDA://run/"),
        ] {
            refusal(&bad);
        }
        // Windows drops trailing dots and spaces, so these reach another path than they name.
        for bad in ["report.json.", "report.json%20", "..%20/sibling.txt"] {
            refusal(&format!("{base}{bad}"));
        }
        for gone in [
            format!("{base}missing.json"),
            "nexteda://run/acme_lint/0000000001000-00000000/report.json".to_owned(),
            base.replace("acme_lint", "other"),
        ] {
            let err = refusal(&gone);
            assert!(err.contains("does not exist"), "{err}");
        }
        let err = resolve(&tmp.path().join("none"), json!({ "file": base })).unwrap_err();
        assert!(format!("{err:#}").contains("does not exist"), "{err:#}");
        Ok(())
    }

    #[test]
    fn run_links_through_or_onto_planted_links_fail_the_call() -> Result<()> {
        let tmp = tempdir()?;
        let runs = tmp.path().join("runs");
        let run = allocate_run_dir(&runs, &manifest("acme.lint", OutputScope::RunDir))?;
        let outside = tmp.path().join("outside");
        fs::create_dir_all(outside.join("0000000001000-00000000"))?;
        fs::write(outside.join("secret.txt"), "secret")?;
        fs::create_dir_all(run.path.join("export").join("deep"))?;
        fs::write(run.path.join("export").join("board.enet"), "{}")?;
        link_dir(&run.path.join("export").join("deep").join("leak"), &outside)?;
        link_dir(&runs.join("linked"), &outside)?;
        let base = run.uri();
        for bad in [
            format!("{base}export/deep/leak/secret.txt"),
            format!("{base}export/deep/leak"),
            // A plugin given the directory would follow the link in it.
            format!("{base}export/deep"),
            format!("{base}export/"),
            base.clone(),
            "nexteda://run/linked/0000000001000-00000000/".to_owned(),
        ] {
            let err = resolve(&runs, json!({ "path": bad })).unwrap_err();
            assert!(format!("{err:#}").contains("link or reparse"), "{err:#}");
        }
        // A file next to the planted link is still what it says it is.
        let (arguments, _) = resolve(&runs, json!({ "path": format!("{base}export/board.enet") }))?;
        assert_eq!(
            arguments["path"],
            json!(format!("{}/export/board.enet", display_path(&run.path)))
        );
        Ok(())
    }

    /// Another thread (the "plugin") swaps `swap/` from a real directory to a link to a secret
    /// right after the host checked the path and before it opens the file, for a read and for an
    /// index. The host must refuse the read and leave the file out of the index.
    #[test]
    fn a_link_swapped_in_between_check_and_open_is_caught_on_the_handle() -> Result<()> {
        let tmp = tempdir()?;
        let runs = tmp.path().join("runs");
        let run = allocate_run_dir(&runs, &manifest("acme.lint", OutputScope::RunDir))?;
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("f.txt"), "secret")?;
        let (swap, parked, link) = (
            run.path.join("swap"),
            run.path.join("parked"),
            run.path.join("link"),
        );
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()?
            .status
            .success();
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&outside, &link).is_ok();
        assert!(linked, "could not create a directory link for the test");

        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let plugin = {
            let (swap, parked, link) = (swap.clone(), parked.clone(), link.clone());
            std::thread::spawn(move || {
                for () in go_rx {
                    fs::rename(&swap, &parked).unwrap();
                    fs::rename(&link, &swap).unwrap();
                    done_tx.send(()).unwrap();
                }
            })
        };
        let reset = || -> Result<()> {
            if fs::symlink_metadata(&parked).is_ok() {
                fs::rename(&swap, &link)?;
                fs::rename(&parked, &swap)?;
            } else {
                fs::create_dir(&swap)?;
                fs::write(swap.join("f.txt"), "public")?;
            }
            Ok(())
        };
        set_before_open(Some(Box::new(move || {
            go_tx.send(()).unwrap();
            done_rx.recv().unwrap();
        })));
        let uri = format!("{}swap/f.txt", run.uri());

        reset()?;
        let Err(err) = read_run_resource(&runs, &uri) else {
            panic!("read through a swapped-in link");
        };
        assert!(format!("{err:#}").contains("link"), "{err:#}");

        reset()?;
        let index = run.index()?;
        assert!(
            index
                .files
                .iter()
                .all(|f| f.sha256 != hex_sha256(b"secret")),
            "hashed a file through a swapped-in link"
        );
        assert!(
            index.rejected_links.iter().any(|l| l == "swap/f.txt"),
            "{index:?}"
        );

        set_before_open(None);
        reset()?;
        assert_eq!(text_of(read_run_resource(&runs, &uri)?.unwrap()), "public");
        plugin.join().unwrap();
        Ok(())
    }
}
