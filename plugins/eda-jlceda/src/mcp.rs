//! Layer 2 standard MCP stdio server for JLCEDA / EasyEDA Pro official CLI.
//!
//! Hard boundaries:
//! - Operates strictly through official `lceda-pro` CLI (never hand-writes `.eprj3`; the official
//!   `--mcp` server is used only for static `doc.api` queries, see `doc_server`).
//! - Writes files only into the host's per-call run directory when one is assigned (`output`).
//! - Operates on Rust host-isolated `.nexteda/workcopy/<runId>/...` paths (`Adapter::open_workcopy`)
//!   without creating duplicate workspace locks, sibling forks, or second audit ledgers.
//! - Enforces mandatory post-write reopen readback (`OutcomeUnknown` preserved on any uncertainty),
//!   drift-verified minor-version compatibility, and dual semantic + visual diff output.
//! - Shares one headless session between a call's non-writing steps on a workcopy and closes
//!   it before any edit and at the end of the call, or, if asked, when idle and at shutdown
//!   (`warm`).

use crate::diff::compute_semantic_diff;
use crate::output::Output;
use crate::process::DriftCacheEntry;
use crate::project::PageChoice;
use crate::warm::{IDLE_ENV, Warm, parse_idle};
use crate::{
    Adapter, AdapterError, Capability, CapabilityState, Change, CompatibilityStatus, LayoutEdit,
    Observation, Project, SchematicEdit,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::{EvidenceSource, KEEP_RUNNING_CAPABILITY, RUN_DIR_META_KEY};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, JsonObject,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::{ErrorData as McpError, object};
use serde_json::{Value, json};
use std::io::Write as _;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Ratlines returned in one answer; the counts cover all of them.
const MAX_RATLINES: usize = 200;

/// What one server keeps between tool calls.
#[derive(Default)]
struct Shared {
    /// The API comparison of a newer CLI build, so each call does not rescan for a minute.
    drift: Option<DriftCacheEntry>,
    /// The session kept open between calls, if any.
    warm: Option<Warm>,
}

/// A connection for one tool call. It holds the server's kept session while the call runs and,
/// whatever the outcome, hands it back when dropped, or closes it if sessions are not kept
/// between calls; a failure to close is left in `closing`.
struct Lent<'a> {
    cli: Adapter,
    home: &'a mut Option<Warm>,
    keep: bool,
    closing: &'a mut Option<anyhow::Error>,
}

impl Deref for Lent<'_> {
    type Target = Adapter;
    fn deref(&self) -> &Adapter {
        &self.cli
    }
}

impl DerefMut for Lent<'_> {
    fn deref_mut(&mut self) -> &mut Adapter {
        &mut self.cli
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        if self.keep {
            *self.home = self.cli.take_warm();
        } else if let Err(error) = self.cli.release_warm() {
            *self.closing = Some(error);
        }
    }
}

fn lend<'a>(
    exe: Option<&Path>,
    drift: &mut Option<DriftCacheEntry>,
    home: &'a mut Option<Warm>,
    keep: bool,
    closing: &'a mut Option<anyhow::Error>,
) -> Result<Lent<'a>> {
    let mut cli = Adapter::connect_ephemeral_cached(exe, drift)?;
    cli.adopt_warm(home.take());
    Ok(Lent {
        cli,
        home,
        keep,
        closing,
    })
}

/// Before and after renders of one edit, when the caller asked for them.
struct EditVisuals {
    out: Option<Output>,
    before: Option<crate::RenderArtifacts>,
}

impl EditVisuals {
    fn resolve(args: &Value, run_dir: Option<&Value>) -> Result<Self> {
        let render = optional_bool(args, "render")?;
        let dir = optional_str(args, "renderDir")?;
        Ok(Self {
            out: Output::resolve_renders(run_dir, render, dir)?,
            before: None,
        })
    }

    fn require(&self, cli: &Adapter) -> Result<()> {
        match self.out {
            Some(_) => cli.require(&[Capability::RenderVisuals]),
            None => Ok(()),
        }
    }

    fn validate(&self, project: &Project) -> Result<()> {
        if let Some(out) = &self.out {
            project.validate_output_path(&out.dir)?;
            project.validate_output_path(&out.dir.join("before"))?;
            project.validate_output_path(&out.dir.join("after"))?;
        }
        Ok(())
    }

    fn render_before(&mut self, cli: &mut Adapter, project: &Project) -> Result<()> {
        if let Some(out) = &self.out {
            self.before = Some(cli.render_visuals(project, &out.dir.join("before"))?);
        }
        Ok(())
    }

    /// Render the edited copy and report both renders in `payload`. The edit is verified by now,
    /// so a failure here is a warning: an error could make the caller replay the edit.
    fn render_after(self, cli: &mut Adapter, project: &Project, payload: &mut Value) {
        let after = self.out.as_ref().and_then(|out| {
            match cli.render_visuals(project, &out.dir.join("after")) {
                Ok(artifacts) => Some(artifacts),
                Err(e) => {
                    payload["visualsWarning"] = json!(format!(
                        "post-apply visual render failed after verified edit: {e:#}"
                    ));
                    None
                }
            }
        });
        let shown = |visuals: Option<crate::RenderArtifacts>| match (&self.out, visuals) {
            (Some(out), Some(visuals)) => out
                .show_visuals(visuals)
                .map_or_else(|e| json!({ "error": format!("{e:#}") }), |v| json!(v)),
            (_, visuals) => json!(visuals),
        };
        payload["visuals"] = json!({"before": shown(self.before), "after": shown(after)});
        if self.out.as_ref().is_some_and(Output::in_run_dir) {
            payload["pathsRelativeToRunDir"] = json!(true);
        }
    }
}

#[derive(Clone)]
pub struct JlcedaMcpServer {
    cli_override: Option<Arc<PathBuf>>,
    tools: Arc<Vec<Tool>>,
    /// Serializes CLI-backed tool dispatches within this server process so concurrent
    /// MCP requests cannot collide on the same local JLCEDA daemon or workcopy.
    cli_lock: Arc<Mutex<Shared>>,
    /// How long a session is kept open after a call; `None` closes it at the end of the call.
    warm_idle: Option<Duration>,
}

impl JlcedaMcpServer {
    /// Reads the session reuse setting from `NEXTEDA_EDA_WARM_IDLE_SECS`.
    pub fn new(cli_override: Option<PathBuf>) -> Result<Self> {
        let idle = std::env::var(IDLE_ENV).ok();
        Ok(Self {
            cli_override: cli_override.map(Arc::new),
            tools: Arc::new(Self::tools_catalog()),
            cli_lock: Arc::new(Mutex::new(Shared::default())),
            warm_idle: parse_idle(idle.as_deref())?,
        })
    }

    /// Keep one editor session across the calls that do not write; `close` ends it.
    pub(crate) fn keeping_sessions(mut self) -> Self {
        self.warm_idle = self.warm_idle.or(Some(Duration::from_secs(600)));
        self
    }

    pub(crate) fn close(&self) {
        self.reap(true);
    }

    /// Close the kept session if it has been idle too long, or at shutdown. If it cannot be
    /// closed, its lease is left for the next server to close.
    fn reap(&self, shutting_down: bool) {
        // A panicked call still handed its session back; close it all the same.
        let mut shared = self.cli_lock.lock().unwrap_or_else(PoisonError::into_inner);
        let due = shared.warm.as_ref().is_some_and(|warm| {
            shutting_down || self.warm_idle.is_some_and(|idle| warm.idle_for() > idle)
        });
        if !due {
            return;
        }
        let warm = shared.warm.take();
        let exe = self.cli_override.as_deref().map(PathBuf::as_path);
        let closed = Adapter::for_cleanup(exe).and_then(|mut cli| {
            cli.adopt_warm(warm);
            cli.release_warm()
        });
        if let Err(error) = closed {
            eprintln!("nexteda-eda-jlceda: kept editor session not closed: {error:#}");
        }
    }

    fn tools_catalog() -> Vec<Tool> {
        vec![
            tool_def(
                "jlceda_probe",
                "Probe installed official JLCEDA Pro CLI build, API compatibility status, and half-offline endpoint.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
                false,
            ),
            tool_def(
                "jlceda_inspect_api_drift",
                "Compare static CLI `doc api` declarations against the reviewed v1 baseline without opening any project.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
                false,
            ),
            tool_def(
                "jlceda_read_board",
                "Read schematic and PCB inventories (parts, wires, nets, placements, vias, pcbNets) from a host-isolated .eprj3 workcopy via official CLI. Pass geometry:true before a manufacturing or impedance check: instead of the inline snapshot it then writes two files and returns their paths and a summary. `snapshot` (board-snapshot.json) goes to mfg_cross_check and mfg_draw_board as boardSnapshot: the inventories plus layerCount, layers with their colours, boardOutline, every drilled hole, and each part's footprint, box and pads. `pcbGeometry` (pcb-geometry.json) goes to imp_check_board as pcbGeometry: traces, copper as last poured with its voids, vias, pads and keepouts, in millimetres. A non-empty `incomplete` lists what the files lack, such as pours without copper, negative plane layers or an open outline; checks that rely on it are not evidence. Under a NextEDA host the files go into the host's run directory (omit outputDir; paths in the result are relative to it); run standalone, geometry:true needs outputDir.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "geometry": { "type": "boolean" },
                        "outputDir": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            tool_def(
                "jlceda_check_design",
                "Run the official JLCEDA ERC and DRC on a host-isolated .eprj3 workcopy; returns every finding and the layer stackup in `checks`. Findings do not fail the call: the board passes only when `checks.erc` is empty and `checks.drc.state` is \"passed\". Violation positions are in mil; `position: null` means the violation is about the whole board, for example rule \"Import Changes\": the PCB does not match the schematic yet. An empty ERC does not prove every pin is connected, because the default rules do not report unconnected pins.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            tool_def(
                "jlceda_apply_changes",
                "Apply validated schematic changes on a host-isolated .eprj3 workcopy via official CLI, enforce reopen readback, and return semantic diff + optional before/after visual renders. Under a NextEDA host pass render:true and the renders go into the host's run directory (paths in the result are relative to it); run standalone, pass renderDir instead.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest", "changes"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "changes": { "type": "array" },
                        "render": { "type": "boolean" },
                        "renderDir": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                false,
                true,
            ),
            tool_def(
                "jlceda_plan_schematic",
                "Work out a schematic drawing for jlceda_apply_schematic without writing anything: same arguments, checked against the page as it is now. Returns `drawable`, every problem at once (unknown or already connected pin, overlapping parts, a wire that would short two nets), for each new part its body box and the position of every pin, and with remove or disconnect what would be deleted and drawn again under `removes`. Use it to learn a symbol's size and pins and to adjust positions until `drawable` is true. Coordinates are in 10 mil units, Y up, multiples of 5; an A4 page spans about x 0-1170, y 0-825 with the title block at the lower right. Rotation is counter-clockwise, then mirror flips left and right.",
                schematic_schema(false),
                true,
                false,
            ),
            tool_def(
                "jlceda_apply_schematic",
                "Draw on one schematic page of a host-isolated .eprj3 workcopy in one edit: delete parts and disconnect pins (first), then place library parts by LCSC number at coordinates, put pins on nets, draw wires, mark unused pins no-connect, set part properties. Use it for any real schematic, after jlceda_search_parts for the LCSC numbers and jlceda_plan_schematic for the layout (coordinates are explained there). A pin is \"U1.3\" or \"U1.VDD\": a pin number wins over a name, and a name takes every pin with that name. `nets` gives each pin a short wire carrying the net name (as: label) or a power/ground symbol; pins with the same net name are connected wherever they are. `wires` draws visible wires through pins and [x, y] points, adding corners where needed. Net names have no spaces or lower-case letters. To change what is there: `disconnect` takes a pin off its wire up to the next pin, joint or symbol, and `remove` deletes parts with the wires only they used. Other pins stay on their named net (those that only hung on that wire get a net label). A wire without a net name cannot be cut between pins that stay: the edit is refused and says which pins to name. To move a pin to another net, name it in `disconnect` and in `nets`. status verified: the copy was closed, reopened and read back with exactly the requested result, and nothing else changed. status failed or unsupported: the copy is as it was, correct the request and call again. status unknown_outcome: the copy may hold part of the drawing and `detail` lists the differences; do not call again on that copy. Check `openEnds` for unconnected pins, nets with a single pin and dangling wires, because the official check does not report them. The PCB is not updated. Under a NextEDA host pass render:true for before/after renders in the run directory; run standalone, pass renderDir instead.",
                schematic_schema(true),
                false,
                true,
            ),
            tool_def(
                "jlceda_read_ratlines",
                "List the connections the netlist asks for and no copper makes yet on the PCB of a host-isolated .eprj3 workcopy. Use it while routing, to see what is left, and after routing: the board is fully connected only when `connections` is 0 and the PCB matches the schematic (jlceda_check_design reports \"Import Changes\" when it does not). `nets` counts them per net. `ratlines` gives the first 200 with both ends in mil and, when an end is a part's pad, its pin like \"U1.3\"; pass `net` for one net.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "net": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            tool_def(
                "jlceda_apply_pcb",
                "Lay out the PCB of a host-isolated .eprj3 workcopy in one edit, all or nothing. Fields, applied in this order: updateFromSchematic (bring in new parts and nets; they land outside the board, so place them in the same call), layerCount, remove, netClasses (track width and clearance rules), outline (replaces the present one), parts, keepouts, tracks, vias, pours. Everything is in mil, Y up, the same axes as `placements` of jlceda_read_board and the positions of jlceda_check_design; rotation is in degrees counter-clockwise. Layers are TOP, BOTTOM, IN1, IN2 and so on. Paths are [x, y] points joined by straight lines; areas close themselves. A net must already be in the netlist. Pours are refilled at the end. status verified: the copy was closed, reopened and read back with exactly this result and nothing else changed; that is not a passed board. Then look at `newViolations` (DRC violations this edit caused, with positions), `unrouted` (connections left) and `warnings`. With rollbackOnDrcRegression:true an edit that causes any new violation is taken back: status rolled_back, `newViolations` says what to fix, and the board is as it was. status failed or unsupported: nothing was changed, correct the request and call again. status unknown_outcome: the copy may hold part of the edit; do not call again on that copy. IDs for `remove.ids` are the `id` of each track, via, pour and keepout in pcb-geometry.json (jlceda_read_board with geometry:true) and `ids` in newViolations. Under a NextEDA host pass render:true for before/after renders in the run directory; run standalone, pass renderDir instead.",
                layout_schema(),
                false,
                true,
            ),
            tool_def(
                "jlceda_export_manufacturing",
                "Export and verify PADS netlist (design.asc), JLCEDA netlist (board.enet, the input of schreview_run), BOM CSV, pick-and-place CSV, and Gerber/drill ZIP from a host-isolated .eprj3 workcopy. The schematic and the PCB must hold the same parts and connections. `printed` names components without a single pad that only the PCB has, such as a QR code: nothing to assemble, though the pick-and-place CSV lists them. Under a NextEDA host the files go into the host's run directory (omit outputDir; paths in the result are relative to it); run standalone, outputDir is required.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "outputDir": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            ),
            tool_def(
                "jlceda_export_schematic",
                "Write everything the schematic review reads from a host-isolated .eprj3 workcopy into one folder: the netlist (board.enet), the BOM, the official schematic check (drc.json), pin types and no-connect marks (pins.json), what every wire, label, power symbol and port connects (wiring.json), and a drawing of each page with the place of every part (page-N.svg, geometry.json). Use it before schreview_run and pass the returned `outputDir` as its `exportDir`: without these files the review cannot see no-connect marks or names that lead nowhere, and shows no pictures. All pages are read; the PCB is not, so it need not match the schematic yet. `incomplete` lists parts that could not be matched between the pages and the netlist; the review misses their pins and place. Under a NextEDA host the files go into the host's run directory (omit outputDir; paths in the result are relative to it); run standalone, outputDir is required.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "outputDir": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            ),
            tool_def(
                "jlceda_export_3d",
                "Export a PCB 3D model (Wavefront OBJ + optional MTL) from a host-isolated .eprj3 workcopy via the official JLCEDA BETA API `PCB_ManufactureData.get3DFile` (with Component Model, Via, Silkscreen, and Wire In Signal Layer). Only `format: \"obj\"` is supported (STEP is rejected). Fails clearly when the project has no PCB, the board is empty, or the BETA API returns no usable geometry. Reports `elapsedMs`, `faceCount`, `materialCount`, and extracted `board.obj`/`board.mtl`. Under a NextEDA host the files go into the host's run directory (omit outputDir; paths in the result are relative to it); run standalone, outputDir is required.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "format": { "type": "string", "enum": ["obj"] },
                        "outputDir": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            ),
            tool_def(
                "jlceda_render_visuals",
                "Export rendered schematic SVG/PNG and optional PCB PDF from a host-isolated .eprj3 workcopy for Decision Card visual diff. Under a NextEDA host the files go into the host's run directory (omit outputDir; paths in the result are relative to it); run standalone, outputDir is required.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "outputDir": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            ),
            {
                // The editor asks the online part catalog; the plugin itself has no network.
                let mut tool = tool_def(
                    "jlceda_search_parts",
                    "Find parts in the JLCEDA system part library without opening any project. Ask in this order: an LCSC number (C6186) you were given or read back, a complete part number (AMS1117-3.3), and only then keywords, which find common parts poorly. Never ask for an LCSC number from memory: they are often wrong; ask for the part number and take the number from the result. One call takes about as long for one query as for ten, so ask for all the parts at once. A query may name the package the part must have, for example {query: \"SS34\", package: \"SMA\"}. `match` says how the parts fit: `lcsc` is the part with that number, `exact` are parts with exactly that part number (often from several makers), `similar` are other parts that only resemble the query and are no substitute for it, `none` means the library has nothing that fits. JLCPCB basic parts come first; `notListed` counts parts that fit but went over `limit`, `dropped` counts parts left out (community pseudo numbers, no LCSC number, another package), and `moreInLibrary` says the search was cut off. No stock or price. Read the chosen parts with jlceda_read_parts for pins, datasheet and package, and confirm them against the datasheet before placing them.",
                    object!({
                        "type": "object",
                        "required": ["queries"],
                        "properties": {
                            "queries": {
                                "type": "array",
                                "items": {
                                    "oneOf": [
                                        { "type": "string" },
                                        {
                                            "type": "object",
                                            "required": ["query"],
                                            "properties": {
                                                "query": { "type": "string" },
                                                "package": { "type": "string", "description": "Package name the part must have, for example SOT-23, SMA or 0402." }
                                            },
                                            "additionalProperties": false
                                        }
                                    ]
                                },
                                "minItems": 1,
                                "maxItems": crate::search::MAX_QUERIES
                            },
                            "limit": { "type": "integer", "minimum": 1, "maximum": crate::search::MAX_LIMIT, "description": "Parts listed per query, 5 by default." }
                        },
                        "additionalProperties": false
                    }),
                    true,
                    false,
                );
                if let Some(annotations) = tool.annotations.as_mut() {
                    annotations.open_world_hint = Some(true);
                }
                tool
            },
            {
                // As for the search: the editor asks the online catalog, the plugin has no network.
                let mut tool = tool_def(
                    "jlceda_read_parts",
                    "Read parts from the JLCEDA system library by LCSC number, without opening any project: manufacturer, part number, package, value (resistance, capacitance) when the library gives one, datasheet link and every symbol pin. Writes library.json, which datasheet_check_selection takes as libraryPath: pass that file (under a host, its nexteda://run/ link from the result), never retype these values. Under a NextEDA host the file goes into the host's run directory (omit outputDir); run standalone, outputDir is required. A part the library does not have is reported with `error` and is left out of the file.",
                    object!({
                        "type": "object",
                        "required": ["lcsc"],
                        "properties": {
                            "lcsc": {
                                "type": "array",
                                "items": { "type": "string" },
                                "minItems": 1,
                                "maxItems": crate::search::MAX_PARTS
                            },
                            "outputDir": { "type": "string" }
                        },
                        "additionalProperties": false
                    }),
                    true,
                    false,
                );
                if let Some(annotations) = tool.annotations.as_mut() {
                    annotations.open_world_hint = Some(true);
                }
                tool
            },
            tool_def(
                "jlceda_object_fingerprints",
                "For the NextEDA host only (objectFingerprints): fingerprint parts, placements, nets, vias, copper by net and the stackup on a copy of a board the host put in this call's run directory, so evidence expires only when the objects it rests on change. Never opens the project itself.",
                object!({
                    "type": "object",
                    "required": ["projectRoot", "files", "objects"],
                    "properties": {
                        "projectRoot": { "type": "string" },
                        "files": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 1 },
                        "objects": { "type": "array", "items": { "type": "string" }, "maxItems": 256 }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            tool_def(
                "jlceda_diff_snapshots",
                "Compute deterministic semantic structural diff (parts, placements, schematic/PCB nets, vias) between two native JLCEDA readback snapshots.",
                object!({
                    "type": "object",
                    "required": ["before", "after"],
                    "properties": {
                        "before": { "type": "object" },
                        "after": { "type": "object" }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
        ]
    }

    /// One tool call made in this process, as `self-test` does.
    pub(crate) fn call(&self, name: &str, args: Value) -> Result<Value> {
        self.dispatch_blocking(name, args, None)
    }

    /// `run_dir` is the host's `_meta["io.nexteda/runDir"]` for this call, if any.
    fn dispatch_blocking(&self, name: &str, args: Value, run_dir: Option<Value>) -> Result<Value> {
        if name == "jlceda_diff_snapshots" {
            reject_unknown_keys(&args, &["before", "after"])?;
            let before = snapshot_arg(&args, "before")?;
            let after = snapshot_arg(&args, "after")?;
            let diff = compute_semantic_diff(before, after);
            return Ok(json!({
                "source": EvidenceSource::Tool,
                "empty": diff.is_empty(),
                "diff": diff,
            }));
        }

        let mut shared = self
            .cli_lock
            .lock()
            .map_err(|_| anyhow!("JLCEDA CLI mutex poisoned after worker panic"))?;
        let Shared { drift, warm } = &mut *shared;
        let mut closing = None;
        let result = self.dispatch_cli(name, args, run_dir, drift, warm, &mut closing);
        match (result, closing) {
            (result, None) => result,
            (Ok(_), Some(cleanup)) => Err(cleanup.context("session cleanup failed")),
            (Err(error), Some(cleanup)) => {
                Err(error.context(format!("session cleanup also failed: {cleanup:#}")))
            }
        }
    }

    fn dispatch_cli(
        &self,
        name: &str,
        args: Value,
        run_dir: Option<Value>,
        drift: &mut Option<DriftCacheEntry>,
        warm: &mut Option<Warm>,
        closing: &mut Option<anyhow::Error>,
    ) -> Result<Value> {
        let exe = self.cli_override.as_deref().map(PathBuf::as_path);
        let keep = self.warm_idle.is_some();
        match name {
            "jlceda_inspect_api_drift" => {
                reject_unknown_keys(&args, &[])?;
                let report = Adapter::inspect_api_ephemeral(exe)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "breaking": report.is_breaking(),
                    "capabilities": report.capabilities(),
                    "report": report,
                }))
            }
            "jlceda_probe" => {
                reject_unknown_keys(&args, &[])?;
                let cli = lend(exe, drift, warm, keep, closing)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "endpoint": cli.endpoint(),
                    "compatibility": cli.compatibility(),
                    "capabilities": cli.capabilities(),
                }))
            }
            "jlceda_search_parts" => {
                reject_unknown_keys(&args, &["queries", "limit"])?;
                let queries: Vec<crate::search::PartQuery> = serde_json::from_value(
                    args.get("queries")
                        .cloned()
                        .context("missing array \"queries\"")?,
                )
                .context(
                    "\"queries\" must be an array of strings or {\"query\", \"package\"} objects",
                )?;
                let limit = match args.get("limit") {
                    None | Some(Value::Null) => 5,
                    Some(v) => v
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .context("\"limit\" must be an integer")?,
                };
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                let results = cli.search_parts(&queries, limit)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "results": results,
                }))
            }
            "jlceda_read_parts" => {
                reject_unknown_keys(&args, &["lcsc", "outputDir"])?;
                let lcsc: Vec<String> = serde_json::from_value(
                    args.get("lcsc")
                        .cloned()
                        .context("missing array \"lcsc\"")?,
                )
                .context("\"lcsc\" must be an array of strings")?;
                let lcsc = crate::search::part_numbers(&lcsc)?;
                let out = Output::resolve(
                    run_dir.as_ref(),
                    optional_str(&args, "outputDir")?,
                    "outputDir",
                )?;
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                let parts = cli.read_parts(&lcsc)?;
                let library = crate::project::cli_path(&out.dir.join(crate::search::LIBRARY_FILE))?;
                // Never over an earlier read: a standalone caller may name a used directory.
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&library)
                    .and_then(|mut file| {
                        file.write_all(&serde_json::to_vec_pretty(
                            &crate::search::library_entries(&parts),
                        )?)
                    })
                    .with_context(|| format!("cannot write {library}"))?;
                let mut payload = json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "parts": parts,
                    "library": out.show(&library)?,
                });
                if out.in_run_dir() {
                    payload["pathsRelativeToRunDir"] = json!(true);
                }
                Ok(payload)
            }
            "jlceda_read_board" => {
                reject_unknown_keys(
                    &args,
                    &["workcopyManifest", "board", "geometry", "outputDir"],
                )?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let output_dir = optional_str(&args, "outputDir")?;
                if optional_bool(&args, "geometry")? == Some(true) {
                    let out = Output::resolve(run_dir.as_ref(), output_dir, "outputDir")?;
                    let mut cli = lend(exe, drift, warm, keep, closing)?;
                    cli.require(&[Capability::BoardGeometry])?;
                    let project = cli.open_workcopy(Path::new(manifest), board)?;
                    let (obs, geometry) = cli.observe_geometry(&project)?;
                    let files = geometry.save(&project, &out.dir)?;
                    let show = |name| out.show(&crate::project::cli_path(&files.join(name))?);
                    let mut payload = json!({
                        "source": EvidenceSource::Tool,
                        "build": cli.build(),
                        "compatibility": compatibility_summary(cli.compatibility()),
                        "board": project.board(),
                        "digest": obs.digest(),
                        "revision": obs.revision(),
                        "snapshot": show(crate::geometry::SNAPSHOT_FILE)?,
                        "pcbGeometry": show(crate::geometry::GEOMETRY_FILE)?,
                        "summary": geometry.summary(),
                        "incomplete": geometry.pcb["incomplete"],
                    });
                    if out.in_run_dir() {
                        payload["pathsRelativeToRunDir"] = json!(true);
                    }
                    return Ok(payload);
                }
                ensure!(
                    output_dir.is_none(),
                    "\"outputDir\" needs \"geometry\": true"
                );
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                // Single checked read provides snapshot, revision, and provenance digest together.
                let obs = cli.observe(&project)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "digest": obs.digest(),
                    "revision": obs.revision(),
                    "snapshot": obs.raw(),
                }))
            }
            "jlceda_object_fingerprints" => {
                reject_unknown_keys(&args, &["projectRoot", "files", "objects"])?;
                let request: nexteda_plugin_sdk::ObjectFingerprintRequest =
                    serde_json::from_value(args).context("invalid fingerprint request")?;
                let [file] = request.files.as_slice() else {
                    bail!("\"files\" must name exactly one board");
                };
                ensure!(
                    request.objects.len() <= 256,
                    "at most 256 objects in one request"
                );
                let run = crate::output::host_run_dir_with_copy(run_dir.as_ref())?;
                // The tool is listed to every client, so projectRoot may come from a model. Refuse a
                // network share (or a relative root) before touching the file system: even looking
                // up a `\\server\share` path makes Windows connect to that server.
                ensure!(
                    local_absolute(Path::new(&request.project_root)),
                    "projectRoot must be an absolute path on a local drive: {:?}",
                    request.project_root
                );
                // Checked here, before the path exists: a Windows verbatim root (`\\?\C:\...`)
                // takes `/` literally, so `..` written with `/` would slip past a later check.
                let mut manifest = PathBuf::from(&request.project_root);
                for segment in file.split(['/', '\\']) {
                    ensure!(
                        !segment.is_empty()
                            && segment != "."
                            && segment != ".."
                            && !segment.contains(':'),
                        "\"files\" must be a plain relative path inside projectRoot: {file:?}"
                    );
                    manifest.push(segment);
                }
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                let project = cli.open_run_copy(&manifest, &run, None)?;
                use crate::fingerprint::{
                    Board, Reads, needs_geometry, needs_properties, needs_stackup,
                };
                let keys = &request.objects;
                let checks = if needs_stackup(keys) {
                    Some(cli.check_design(&project)?)
                } else {
                    None
                };
                let stack = checks.as_ref().map(|c| &c["stack"]);
                let response = if needs_geometry(keys) {
                    cli.require(&[Capability::BoardGeometry])?;
                    let details = if needs_properties(keys) {
                        Some(cli.inspect(&project)?["details"].take())
                    } else {
                        None
                    };
                    let (obs, geometry) = cli.observe_geometry(&project)?;
                    let board = Board {
                        snapshot: geometry.snapshot(),
                        pcb: &geometry.pcb,
                        details: details.as_ref(),
                    };
                    let reads = Reads {
                        snapshot: obs.raw(),
                        board: Some(board),
                        stack,
                    };
                    crate::fingerprint::fingerprint(reads, keys)
                } else {
                    let obs = cli.observe(&project)?;
                    let reads = Reads {
                        snapshot: obs.raw(),
                        board: None,
                        stack,
                    };
                    crate::fingerprint::fingerprint(reads, keys)
                };
                Ok(serde_json::to_value(response)?)
            }
            "jlceda_check_design" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                cli.require(&[Capability::CheckDesign])?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let checks = cli.check_design(&project)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "evidence": crate::evidence::of_design_check(&checks),
                    "checks": checks,
                }))
            }
            "jlceda_apply_changes" => {
                reject_unknown_keys(
                    &args,
                    &[
                        "workcopyManifest",
                        "board",
                        "changes",
                        "render",
                        "renderDir",
                    ],
                )?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let changes: Vec<Change> = serde_json::from_value(
                    args.get("changes")
                        .cloned()
                        .context("missing array \"changes\"")?,
                )
                .context("invalid JLCEDA changes array")?;
                let mut visuals = EditVisuals::resolve(&args, run_dir.as_ref())?;

                let mut cli = lend(exe, drift, warm, keep, closing)?;
                // Refuse up front: the before-read and before-render cost a session each.
                cli.require(&[Capability::SchematicWrite])?;
                visuals.require(&cli)?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                // Validate renderDir BEFORE touching disk or dispatching writes.
                visuals.validate(&project)?;
                let before_snapshot = cli.read(&project)?;
                visuals.render_before(&mut cli, &project)?;

                // Preserve AdapterError (including OutcomeUnknown) and attached Observation directly.
                let (updated, after_snapshot) = cli.apply_with_readback(project, &changes)?;
                let semantic_diff = compute_semantic_diff(&before_snapshot, &after_snapshot);
                let mut payload = json!({
                    "source": EvidenceSource::Tool,
                    "status": "verified",
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": updated.board(),
                    "semanticDiff": semantic_diff,
                });
                visuals.render_after(&mut cli, &updated, &mut payload);
                Ok(payload)
            }
            "jlceda_plan_schematic" => {
                let (options, edit) = split_args::<SchematicEdit>(
                    &args,
                    &["board", "page"],
                    "invalid drawing request",
                )?;
                let manifest = required_str(&options, "workcopyManifest")?;
                let board = optional_str(&options, "board")?;
                let page = optional_str(&options, "page")?;
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                cli.require(&[Capability::SchematicDraw])?;
                let project = cli.open_workcopy_page(Path::new(manifest), board, page.into())?;
                let (_, plan) = cli.plan_schematic(&project, &edit)?;
                let mut payload = plan.preview();
                payload["source"] = json!(EvidenceSource::Tool);
                payload["build"] = json!(cli.build());
                payload["compatibility"] = compatibility_summary(cli.compatibility());
                payload["board"] = json!(project.board());
                payload["page"] = json!(project.page());
                Ok(payload)
            }
            "jlceda_apply_schematic" => {
                let (options, edit) = split_args::<SchematicEdit>(
                    &args,
                    &["board", "page", "render", "renderDir"],
                    "invalid drawing request",
                )?;
                let manifest = required_str(&options, "workcopyManifest")?;
                let board = optional_str(&options, "board")?;
                let page = optional_str(&options, "page")?;
                let mut visuals = EditVisuals::resolve(&options, run_dir.as_ref())?;

                let mut cli = lend(exe, drift, warm, keep, closing)?;
                cli.require(&[Capability::SchematicDraw])?;
                visuals.require(&cli)?;
                let project = cli.open_workcopy_page(Path::new(manifest), board, page.into())?;
                visuals.validate(&project)?;
                let (before, plan) = cli.plan_schematic(&project, &edit)?;
                plan.ensure_drawable().map_err(crate::draw::refused)?;
                visuals.render_before(&mut cli, &project)?;
                let (updated, after) = cli.draw_schematic(project, &before, &plan)?;
                let semantic_diff = compute_semantic_diff(&before["snapshot"], &after["snapshot"]);
                let mut payload = json!({
                    "source": EvidenceSource::Tool,
                    "status": "verified",
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": updated.board(),
                    "page": updated.page(),
                    "semanticDiff": semantic_diff,
                    "warnings": plan.warnings(),
                    // The write is verified: failing to list what is still open must not undo that.
                    "openEnds": crate::schematic::open_ends(&after)
                        .unwrap_or_else(|e| json!({ "error": format!("{e:#}") })),
                });
                visuals.render_after(&mut cli, &updated, &mut payload);
                Ok(payload)
            }
            "jlceda_read_ratlines" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board", "net"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let net = optional_str(&args, "net")?;
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                cli.require(&[Capability::Ratlines])?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let mut ratlines = cli.read_ratlines(&project, net)?;
                let summary = crate::layout::unrouted(&ratlines);
                ratlines.truncate(MAX_RATLINES);
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "connections": summary["connections"],
                    "nets": summary["nets"],
                    "ratlines": ratlines,
                    "evidence": Vec::from_iter(crate::evidence::of_open_connections(&summary, name)),
                }))
            }
            "jlceda_apply_pcb" => {
                let (options, edit) = split_args::<LayoutEdit>(
                    &args,
                    &["board", "rollbackOnDrcRegression", "render", "renderDir"],
                    "invalid layout request",
                )?;
                let manifest = required_str(&options, "workcopyManifest")?;
                let board = optional_str(&options, "board")?;
                let rollback = optional_bool(&options, "rollbackOnDrcRegression")?;
                let mut visuals = EditVisuals::resolve(&options, run_dir.as_ref())?;
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                cli.require(&[Capability::PcbLayout])?;
                visuals.require(&cli)?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                visuals.validate(&project)?;
                let (before, plan) = cli.plan_layout(&project, &edit)?;
                visuals.render_before(&mut cli, &project)?;
                let mut payload = json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                });
                let done = cli.arrange(project, &before, &plan, rollback == Some(true))?;
                payload["newViolations"] = json!(done.new_violations);
                let Some(after) = done.after else {
                    payload["status"] = json!("rolled_back");
                    payload["doNotReplay"] = json!(false);
                    payload["message"] = json!(
                        "the edit caused new DRC violations; the copy was put back and read again as it was before this call"
                    );
                    return Err(ErrorPayload(payload).into());
                };
                payload["status"] = json!("verified");
                payload["semanticDiff"] =
                    json!(compute_semantic_diff(before.design(), after.design()));
                payload["counts"] = json!({"before":before.counts(), "after":after.counts()});
                payload["drcViolations"] =
                    json!({"before":before.violations(), "after":after.violations()});
                payload["unrouted"] = after.unrouted();
                payload["evidence"] = json!(crate::evidence::of_layout(
                    after.violations(),
                    &payload["unrouted"]
                ));
                payload["warnings"] = json!(after.warnings()?);
                visuals.render_after(&mut cli, &done.project, &mut payload);
                Ok(payload)
            }
            "jlceda_export_manufacturing" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board", "outputDir"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let out = Output::resolve(
                    run_dir.as_ref(),
                    optional_str(&args, "outputDir")?,
                    "outputDir",
                )?;
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                cli.require(&[Capability::ExportMfg])?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let exported = cli.export(&project, &out.dir)?;
                let mut payload = json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "outputDir": out.show(&crate::project::cli_path(&exported.dir)?)?,
                    "files": crate::export::EXPORT_FILES,
                });
                if !exported.printed.is_empty() {
                    payload["printed"] = json!(exported.printed);
                }
                if out.in_run_dir() {
                    payload["pathsRelativeToRunDir"] = json!(true);
                }
                Ok(payload)
            }
            "jlceda_export_schematic" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board", "outputDir"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let out = Output::resolve(
                    run_dir.as_ref(),
                    optional_str(&args, "outputDir")?,
                    "outputDir",
                )?;
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                cli.require(&[Capability::SchematicReview])?;
                let project =
                    cli.open_workcopy_page(Path::new(manifest), board, PageChoice::First)?;
                let written = cli.export_for_review(&project, &out.dir)?;
                let mut payload = json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "outputDir": out.show(&crate::project::cli_path(&written.dir)?)?,
                    "files": written.files,
                    "pages": written.pages,
                    "checkFindings": written.check_findings,
                    "incomplete": written.incomplete,
                });
                if out.in_run_dir() {
                    payload["pathsRelativeToRunDir"] = json!(true);
                }
                Ok(payload)
            }
            "jlceda_export_3d" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board", "format", "outputDir"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let format = optional_str(&args, "format")?.unwrap_or("obj");
                ensure!(
                    format == "obj",
                    "unsupported 3D export format {format:?}: only \"obj\" (OBJ+MTL) is supported (STEP is not supported)"
                );
                let out = Output::resolve(
                    run_dir.as_ref(),
                    optional_str(&args, "outputDir")?,
                    "outputDir",
                )?;
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                cli.require(&[Capability::Export3d])?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let exported = cli.export_3d(&project, &out.dir, format)?;
                let mut payload = json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "format": exported.format,
                    "betaApi": exported.beta_api,
                    "outputDir": out.show(&exported.output_dir)?,
                    "objFile": out.show(&exported.obj_file)?,
                    "mtlFile": exported.mtl_file.as_deref().map(|p| out.show(p)).transpose()?,
                    "objBytes": exported.obj_bytes,
                    "mtlBytes": exported.mtl_bytes,
                    "faceCount": exported.face_count,
                    "materialCount": exported.material_count,
                    "elapsedMs": exported.elapsed_ms,
                });
                if out.in_run_dir() {
                    payload["pathsRelativeToRunDir"] = json!(true);
                }
                Ok(payload)
            }
            "jlceda_render_visuals" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board", "outputDir"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let out = Output::resolve(
                    run_dir.as_ref(),
                    optional_str(&args, "outputDir")?,
                    "outputDir",
                )?;
                let mut cli = lend(exe, drift, warm, keep, closing)?;
                cli.require(&[Capability::RenderVisuals])?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let visuals = cli.render_visuals(&project, &out.dir)?;
                let mut payload = json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "visuals": out.show_visuals(visuals)?,
                });
                if out.in_run_dir() {
                    payload["pathsRelativeToRunDir"] = json!(true);
                }
                Ok(payload)
            }
            other => bail!("unknown JLCEDA tool {other:?}"),
        }
    }
}

impl ServerHandler for JlcedaMcpServer {
    fn get_info(&self) -> ServerConfig {
        // `Shared` lives in this process; comparing a newer CLI again takes about a minute.
        let keep = [(KEEP_RUNNING_CAPABILITY.to_owned(), object!({}))].into();
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_experimental_with(keep)
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                "nexteda-eda-jlceda",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "NextEDA Layer 2 JLCEDA Pro CLI Adapter (standard MCP): operates strictly via official lceda-pro CLI on host-isolated workcopies with reopen readback, drift checks, and semantic/visual diff.",
            )
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ListToolsResult, McpError>> + Send + '_
    {
        std::future::ready(Ok(ListToolsResult::with_all_items((*self.tools).clone())))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|t| t.name == name).cloned()
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<CallToolResponse, McpError>> + Send + '_
    {
        let this = self.clone();
        // rmcp moves the request's `_meta` into the context before calling the handler.
        let run_dir = context.meta.get(RUN_DIR_META_KEY).cloned();
        async move {
            let name = request.name.into_owned();
            if this.get_tool(&name).is_none() {
                return Err(McpError::invalid_params(
                    format!("unknown tool {name:?}"),
                    None,
                ));
            }
            let args = Value::Object(request.arguments.unwrap_or_default());
            let worker = this.clone();
            let outcome =
                tokio::task::spawn_blocking(move || worker.dispatch_blocking(&name, args, run_dir))
                    .await
                    .map_err(|e| {
                        McpError::internal_error(format!("jlceda worker panicked: {e}"), None)
                    })?;

            match outcome {
                Ok(val) => Ok(CallToolResult::structured(val).into()),
                Err(err) => Ok(tool_error_result(err).into()),
            }
        }
    }
}

/// A finished call that did not do what was asked, with its own account of why.
#[derive(Debug)]
struct ErrorPayload(Value);

impl std::fmt::Display for ErrorPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ErrorPayload {}

fn tool_error_result(err: anyhow::Error) -> CallToolResult {
    if let Some(ErrorPayload(payload)) = err.downcast_ref() {
        return CallToolResult::structured_error(payload.clone());
    }
    let observation = err.downcast_ref::<Observation>().map(|obs| {
        json!({
            "digest": obs.digest(),
            "revision": obs.revision(),
            "operation": obs.operation(),
        })
    });
    let mut payload = match err.downcast_ref::<AdapterError>() {
        Some(AdapterError::OutcomeUnknown(failure)) => json!({
            "source": EvidenceSource::Tool,
            "status": "unknown_outcome",
            "errorKind": "outcome_unknown",
            "doNotReplay": true,
            "operation": failure.operation,
            "message": failure.message,
            "detail": format!("{err:#}"),
        }),
        Some(AdapterError::Unsupported(failure)) => json!({
            "source": EvidenceSource::Tool,
            "status": "unsupported",
            "errorKind": "unsupported",
            "doNotReplay": false,
            "operation": failure.operation,
            "message": failure.message,
            "detail": format!("{err:#}"),
        }),
        Some(AdapterError::Failed(failure)) => json!({
            "source": EvidenceSource::Tool,
            "status": "failed",
            "errorKind": "failed",
            "doNotReplay": false,
            "operation": failure.operation,
            "message": failure.message,
            "detail": format!("{err:#}"),
        }),
        None => json!({
            "source": EvidenceSource::Tool,
            "status": "failed",
            "errorKind": "failed",
            "doNotReplay": false,
            "message": format!("{err:#}"),
        }),
    };
    if let Some(obs) = observation {
        payload["observation"] = obs;
    }
    CallToolResult::structured_error(payload)
}

fn compatibility_summary(compat: &CompatibilityStatus) -> Value {
    match compat {
        CompatibilityStatus::ExactMatch { build } => json!({
            "status": "exact_match",
            "build": build,
        }),
        CompatibilityStatus::CompatibleWithWarning {
            build,
            baseline,
            drift,
        } => json!({
            "status": "compatible_with_warning",
            "build": build,
            "baseline": baseline,
            "addedCount": drift.added.len(),
            "degraded": drift
                .capabilities()
                .into_iter()
                .filter(|(_, state)| *state != CapabilityState::Available)
                .map(|(cap, _)| cap)
                .collect::<Vec<_>>(),
        }),
    }
}

/// Serve the JLCEDA Layer 2 MCP plugin over stdio until stdin closes.
pub fn serve_stdio(cli_override: Option<PathBuf>) -> Result<()> {
    let server = JlcedaMcpServer::new(cli_override)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("create Tokio runtime for JLCEDA MCP stdio")?;
    rt.block_on(async move {
        let service = server
            .clone()
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| anyhow!("start JLCEDA MCP stdio server: {e}"))?;
        // Kept sessions are checked for idleness twice per idle period, at most every 10 s.
        let reaper = server.warm_idle.map(|idle| {
            let server = server.clone();
            tokio::spawn(async move {
                let period = (idle / 2).clamp(Duration::from_millis(200), Duration::from_secs(10));
                let mut tick = tokio::time::interval(period);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tick.tick().await;
                    let server = server.clone();
                    if let Err(error) =
                        tokio::task::spawn_blocking(move || server.reap(false)).await
                    {
                        eprintln!("nexteda-eda-jlceda: idle session check failed: {error}");
                    }
                }
            })
        });
        let ended = service.waiting().await;
        if let Some(reaper) = reaper {
            reaper.abort();
        }
        tokio::task::spawn_blocking(move || server.reap(true))
            .await
            .context("close the kept editor session at shutdown")?;
        ended.map_err(|e| anyhow!("JLCEDA MCP stdio server terminated with error: {e}"))?;
        Ok(())
    })
}

/// Arguments of `jlceda_plan_schematic`, or with the render options of `jlceda_apply_schematic`.
fn schematic_schema(renders: bool) -> JsonObject {
    let pins = json!({ "type": "array", "items": { "type": "string" } });
    let mut schema = object!({
        "type": "object",
        "required": ["workcopyManifest"],
        "properties": {
            "workcopyManifest": { "type": "string" },
            "board": { "type": "string" },
            "page": { "type": "string", "description": "Schematic page name; needed when the board has several pages" },
            "remove": {
                "type": "array",
                "maxItems": crate::schematic::MAX_PARTS,
                "description": "Designators of parts on this page to delete, like \"R2\"",
                "items": { "type": "string" }
            },
            "disconnect": {
                "type": "array",
                "description": "Pins to take off what they are connected to, like \"J1.B5\"",
                "items": { "type": "string" }
            },
            "parts": {
                "type": "array",
                "maxItems": crate::schematic::MAX_PARTS,
                "items": {
                    "type": "object",
                    "required": ["designator", "lcsc", "x", "y"],
                    "properties": {
                        "designator": { "type": "string", "pattern": "^[A-Z]+[1-9][0-9]*$" },
                        "lcsc": { "type": "string", "pattern": "^C[0-9]+$" },
                        "x": { "type": "number", "multipleOf": 5 },
                        "y": { "type": "number", "multipleOf": 5 },
                        "rotation": { "type": "integer", "enum": [0, 90, 180, 270] },
                        "mirror": { "type": "boolean" }
                    },
                    "additionalProperties": false
                }
            },
            "nets": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["net", "pins"],
                    "properties": {
                        "net": { "type": "string" },
                        "pins": pins,
                        "as": { "type": "string", "enum": ["label", "power", "ground", "analogGround", "protectGround"] }
                    },
                    "additionalProperties": false
                }
            },
            "wires": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["net", "points"],
                    "properties": {
                        "net": { "type": "string" },
                        "points": {
                            "type": "array",
                            "minItems": 2,
                            "description": "Pins like \"U1.3\" or [x, y]",
                            "items": { "anyOf": [
                                { "type": "string" },
                                { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }
                            ] }
                        }
                    },
                    "additionalProperties": false
                }
            },
            "noConnect": pins,
            "properties": {
                "type": "object",
                "description": "Property names and values by designator, like {\"R1\": {\"Tolerance\": \"1%\"}}",
                "additionalProperties": { "type": "object", "additionalProperties": { "type": "string" } }
            }
        },
        "additionalProperties": false
    });
    if renders && let Some(properties) = schema["properties"].as_object_mut() {
        properties.insert("render".into(), json!({ "type": "boolean" }));
        properties.insert("renderDir".into(), json!({ "type": "string" }));
    }
    schema
}

/// Split `workcopyManifest` and the call's other `options` from the edit it asks for.
fn split_args<T: serde::de::DeserializeOwned>(
    args: &Value,
    options: &[&str],
    invalid: &'static str,
) -> Result<(Value, T)> {
    let mut request = args
        .as_object()
        .cloned()
        .context("tool arguments must be an object")?;
    let options: JsonObject = ["workcopyManifest"]
        .iter()
        .chain(options)
        .filter_map(|key| request.remove_entry(*key))
        .collect();
    let edit = serde_json::from_value(Value::Object(request)).context(invalid)?;
    Ok((Value::Object(options), edit))
}

/// Arguments of `jlceda_apply_pcb`.
fn layout_schema() -> JsonObject {
    let text = json!({ "type": "string" });
    let number = json!({ "type": "number" });
    let size = json!({ "type": "number", "exclusiveMinimum": 0 });
    let names = json!({ "type": "array", "items": text });
    let path = |least: u32| {
        json!({ "type": "array", "minItems": least,
            "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 } })
    };
    let list = |required: Value, properties: Value| {
        json!({ "type": "array", "items": { "type": "object", "required": required,
            "properties": properties, "additionalProperties": false } })
    };
    let rules = crate::geometry::REGION_RULES
        .iter()
        .map(|(_, name)| *name)
        .filter(|name| *name != "ownRules")
        .collect::<Vec<_>>();
    object!({
        "type": "object",
        "required": ["workcopyManifest"],
        "properties": {
            "workcopyManifest": text,
            "board": text,
            "updateFromSchematic": { "type": "boolean" },
            "layerCount": { "type": "integer", "minimum": 2, "maximum": 32, "multipleOf": 2 },
            "remove": {
                "type": "object",
                "description": "nets: every track and via on these nets. ids: single tracks, vias, pours, fills or keepouts",
                "properties": { "nets": names, "ids": names },
                "additionalProperties": false
            },
            "netClasses": list(json!(["name", "nets"]), json!({
                "name": text, "nets": names,
                "minTrackWidth": size, "trackWidth": size, "clearance": size
            })),
            "outline": {
                "type": "object",
                "description": "rect [x, y, width, height] from the lower left corner with an optional corner radius, or corner points",
                "properties": {
                    "rect": { "type": "array", "items": number, "minItems": 4, "maxItems": 4 },
                    "radius": { "type": "number", "minimum": 0 },
                    "points": path(3)
                },
                "additionalProperties": false
            },
            "parts": list(json!(["designator", "x", "y"]), json!({
                "designator": text, "x": number, "y": number, "rotation": number,
                "side": { "type": "string", "enum": ["top", "bottom"] }
            })),
            "keepouts": list(json!(["layer", "path", "rules"]), json!({
                "layer": { "type": "string", "description": "A copper layer, or MULTI for all layers" },
                "path": path(3),
                "rules": { "type": "array", "minItems": 1, "items": { "type": "string", "enum": rules } },
                "name": text
            })),
            "tracks": list(json!(["net", "layer", "width", "path"]), json!({
                "net": text, "layer": text, "width": size, "path": path(2)
            })),
            "vias": list(json!(["net", "x", "y", "hole", "diameter"]), json!({
                "net": text, "x": number, "y": number, "hole": size, "diameter": size
            })),
            "pours": list(json!(["net", "layer", "path"]), json!({
                "net": text, "layer": text, "path": path(3), "name": text
            })),
            "rollbackOnDrcRegression": { "type": "boolean" },
            "render": { "type": "boolean" },
            "renderDir": text
        },
        "additionalProperties": false
    })
}

fn tool_def(
    name: &'static str,
    description: &'static str,
    schema: JsonObject,
    read_only: bool,
    destructive: bool,
) -> Tool {
    let mut tool = Tool::new(name, description, schema);
    tool.annotations = Some(
        ToolAnnotations::new()
            .read_only(read_only)
            .destructive(destructive)
            .open_world(false),
    );
    tool
}

/// A table missing from a snapshot would read as "nothing changed", e.g. when a caller passes
/// the whole `jlceda_read_board` result instead of its `snapshot` field.
fn snapshot_arg<'a>(args: &'a Value, key: &str) -> Result<&'a Value> {
    let snapshot = args
        .get(key)
        .filter(|v| v.is_object())
        .with_context(|| format!("missing object {key:?}"))?;
    for table in crate::actions::SNAPSHOT_TABLES {
        ensure!(
            snapshot[table].is_object(),
            "{key:?} is not a JLCEDA readback snapshot: missing object {table:?} (pass the `snapshot` field of jlceda_read_board)"
        );
    }
    Ok(snapshot)
}

fn reject_unknown_keys(args: &Value, allowed: &[&str]) -> Result<()> {
    let map = args
        .as_object()
        .context("tool arguments must be an object")?;
    for key in map.keys() {
        ensure!(
            allowed.contains(&key.as_str()),
            "unexpected parameter {key:?}; allowed parameters: {allowed:?}"
        );
    }
    Ok(())
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("missing non-empty string parameter {key:?}"))
}

fn optional_bool(args: &Value, key: &str) -> Result<Option<bool>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => bail!("optional parameter {key:?} must be a boolean"),
    }
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.as_str())),
        Some(_) => bail!("optional parameter {key:?} must be a non-empty string"),
    }
}

/// An absolute path on this machine's own drives: no network share or device namespace, and no
/// `.` or `..` components.
fn local_absolute(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    path.is_absolute()
        && path.components().all(|c| match c {
            Component::Prefix(prefix) => {
                matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            }
            Component::CurDir | Component::ParentDir => false,
            Component::RootDir | Component::Normal(_) => true,
        })
}
