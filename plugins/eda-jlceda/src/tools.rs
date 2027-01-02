//! The tools of `nexteda.eda-jlceda` and the server that offers them.
//!
//! A call works on a copy of the user's work copy that the host made for it. An edit counts only
//! after the project was closed, reopened and read back as asked for; the host is then told to keep
//! it. After any error it keeps nothing, so nothing is undone here.

use crate::compute_semantic_diff;
use crate::evidence;
use crate::project::{PageChoice, design_files};
use crate::search::{LIBRARY_FILE, PartQuery, library_entries, part_numbers};
use crate::{
    Adapter, AdapterError, Capability, CapabilityState, Change, CompatibilityStatus, LayoutEdit,
    Project, RenderArtifacts, SchematicEdit,
};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::changes::Changes;
use nexteda_plugin_sdk::parts::{Part, Parts};
use nexteda_plugin_sdk::programs::ProgramWant;
use nexteda_plugin_sdk::server::{Call, serve};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Ratlines returned in one answer; the counts cover all of them.
const MAX_RATLINES: usize = 200;

/// What a tool does to the design, and whether the editor asks the online part catalog for it.
#[derive(Clone, Copy, PartialEq)]
enum Does {
    Read,
    Ask,
    Edit,
    Export,
}

fn tool(name: &str, title: &str, description: &str, schema: Value, does: Does) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
        "annotations": {
            "title": title,
            "readOnlyHint": matches!(does, Does::Read | Does::Ask),
            "destructiveHint": does == Does::Edit,
            "openWorldHint": does == Does::Ask,
        },
    })
}

pub fn tools() -> Value {
    json!([
        tool(
            "jlceda_probe",
            "检查嘉立创EDA 装好没有",
            "Probe installed official JLCEDA Pro CLI build, API compatibility status, and half-offline endpoint.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            Does::Read,
        ),
        tool(
            "jlceda_inspect_api_drift",
            "核对嘉立创的接口有没有变",
            "Compare static CLI `doc api` declarations against the reviewed v1 baseline without opening any project.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            Does::Read,
        ),
        tool(
            "jlceda_read_board",
            "读嘉立创里的原理图和 PCB",
            "Read schematic and PCB inventories (parts, wires, nets, placements, vias, pcbNets) from a host-isolated .eprj3 workcopy via official CLI. Pass geometry:true before a manufacturing or impedance check: instead of the inline snapshot it then writes two files and returns their paths and a summary. `snapshot` (board-snapshot.json) goes to mfg_cross_check and mfg_draw_board as boardSnapshot: the inventories plus layerCount, layers with their colours, boardOutline, every drilled hole, and each part's footprint, box and pads. `pcbGeometry` (pcb-geometry.json) goes to imp_check_board as pcbGeometry: traces, copper as last poured with its voids, vias, pads and keepouts, in millimetres. A non-empty `incomplete` lists what the files lack, such as pours without copper, negative plane layers or an open outline; checks that rely on it are not evidence.",
            json!({
                "type": "object",
                "required": ["workcopyManifest"],
                "properties": {
                    "workcopyManifest": { "type": "string" },
                    "board": { "type": "string" },
                    "geometry": { "type": "boolean" }
                },
                "additionalProperties": false
            }),
            Does::Read,
        ),
        tool(
            "jlceda_check_design",
            "跑嘉立创的规则检查",
            "Run the official JLCEDA ERC and DRC on a host-isolated .eprj3 workcopy; returns every finding and the layer stackup in `checks`. Findings do not fail the call: the board passes only when `checks.erc` is empty and `checks.drc.state` is \"passed\". Violation positions are in mil; `position: null` means the violation is about the whole board, for example rule \"Import Changes\": the PCB does not match the schematic yet. An empty ERC does not prove every pin is connected, because the default rules do not report unconnected pins.",
            json!({
                "type": "object",
                "required": ["workcopyManifest"],
                "properties": {
                    "workcopyManifest": { "type": "string" },
                    "board": { "type": "string" }
                },
                "additionalProperties": false
            }),
            Does::Read,
        ),
        tool(
            "jlceda_apply_changes",
            "在嘉立创里改原理图",
            "Apply validated schematic changes on a host-isolated .eprj3 workcopy via official CLI, enforce reopen readback, and return semantic diff + optional before/after visual renders. Pass render:true for before/after renders in the run directory.",
            json!({
                "type": "object",
                "required": ["workcopyManifest", "changes"],
                "properties": {
                    "workcopyManifest": { "type": "string" },
                    "board": { "type": "string" },
                    "changes": { "type": "array" },
                    "render": { "type": "boolean" }
                },
                "additionalProperties": false
            }),
            Does::Edit,
        ),
        tool(
            "jlceda_plan_schematic",
            "排原理图怎么画（也能删除、断开）",
            "Work out a schematic drawing or removal for jlceda_apply_schematic without writing anything: same arguments, checked against the page as it is now. Returns `drawable`, every problem at once (unknown or already connected pin, overlapping parts, a wire that would short two nets), for each new part its body box and the position of every pin, and with `remove` or `disconnect` what would be deleted and drawn again under `removes`. Use it to learn a symbol's size and pins and to adjust positions until `drawable` is true. Coordinates are in 10 mil units, Y up, multiples of 5; an A4 page spans about x 0-1170, y 0-825 with the title block at the lower right. Rotation is counter-clockwise, then mirror flips left and right.",
            schematic_schema(false),
            Does::Read,
        ),
        tool(
            "jlceda_apply_schematic",
            "在嘉立创里画原理图（也能删除、断开）",
            "Draw on one schematic page of a host-isolated .eprj3 workcopy in one edit: delete parts and disconnect pins (first), then place library parts by LCSC number at coordinates, put pins on nets, draw wires, mark unused pins no-connect, set part properties. Use it for any real schematic, after jlceda_search_parts for the LCSC numbers and jlceda_plan_schematic for the layout (coordinates are explained there). A pin is \"U1.3\" or \"U1.VDD\": a pin number wins over a name, and a name takes every pin with that name. `nets` gives each pin a short wire carrying the net name (as: label) or a power/ground symbol; pins with the same net name are connected wherever they are. `wires` draws visible wires through pins and [x, y] points, adding corners where needed. Net names have no spaces or lower-case letters. To change what is there: `disconnect` takes a pin off its wire up to the next pin, joint or symbol, and `remove` deletes parts with the wires only they used. Other pins stay on their named net (those that only hung on that wire get a net label). A wire without a net name cannot be cut between pins that stay: the edit is refused and says which pins to name. To move a pin to another net, name it in `disconnect` and in `nets`. status verified: the copy was closed, reopened and read back with exactly the requested result, and nothing else changed. Any error, of whatever status: the copy is as it was; correct the request and call again. Check `openEnds` for unconnected pins, nets with a single pin and the places of dangling wires, because the official check does not report them. The PCB is not updated. Pass render:true for before/after renders in the run directory.",
            schematic_schema(true),
            Does::Edit,
        ),
        tool(
            "jlceda_read_ratlines",
            "看哪些线还没布",
            "List the connections the netlist asks for and no copper makes yet on the PCB of a host-isolated .eprj3 workcopy. Use it while routing, to see what is left, and after routing: the board is fully connected only when `connections` is 0 and the PCB matches the schematic (jlceda_check_design reports \"Import Changes\" when it does not). `nets` counts them per net. `ratlines` gives the first 200 with both ends in mil and, when an end is a part's pad, its pin like \"U1.3\"; pass `net` for one net.",
            json!({
                "type": "object",
                "required": ["workcopyManifest"],
                "properties": {
                    "workcopyManifest": { "type": "string" },
                    "board": { "type": "string" },
                    "net": { "type": "string" }
                },
                "additionalProperties": false
            }),
            Does::Read,
        ),
        tool(
            "jlceda_apply_pcb",
            "在嘉立创里摆放和布线",
            "Lay out the PCB of a host-isolated .eprj3 workcopy in one edit, all or nothing. Fields, applied in this order: updateFromSchematic (bring in new parts and nets; they land outside the board, so place them in the same call), layerCount, remove, netClasses (track width and clearance rules), outline (replaces the present one), parts, keepouts, tracks, vias, pours. Everything is in mil, Y up, the same axes as `placements` of jlceda_read_board and the positions of jlceda_check_design; rotation is in degrees counter-clockwise. Layers are TOP, BOTTOM, IN1, IN2 and so on. Paths are [x, y] points joined by straight lines; areas close themselves. A net must already be in the netlist. Pours are refilled at the end. status verified: the copy was closed, reopened and read back with exactly this result and nothing else changed; that is not a passed board. Then look at `newViolations` (DRC violations this edit caused, with positions), `unrouted` (connections left) and `warnings`. With rollbackOnDrcRegression:true an edit that causes any new violation is not kept: status rolled_back, and `newViolations` says what to fix. Any error, of whatever status: the copy is as it was; correct the request and call again. IDs for `remove.ids` are the `id` of each track, via, pour and keepout in pcb-geometry.json (jlceda_read_board with geometry:true) and `ids` in newViolations. Pass render:true for before/after renders in the run directory.",
            layout_schema(),
            Does::Edit,
        ),
        tool(
            "jlceda_export_manufacturing",
            "导出生产文件",
            "Export and verify PADS netlist (design.asc), JLCEDA netlist (board.enet, the input of schreview_run), BOM CSV, pick-and-place CSV, and Gerber/drill ZIP from a host-isolated .eprj3 workcopy. The schematic and the PCB must hold the same parts and connections. `printed` names components without a single pad that only the PCB has, such as a QR code: nothing to assemble, though the pick-and-place CSV lists them.",
            json!({
                "type": "object",
                "required": ["workcopyManifest"],
                "properties": {
                    "workcopyManifest": { "type": "string" },
                    "board": { "type": "string" }
                },
                "additionalProperties": false
            }),
            Does::Export,
        ),
        tool(
            "jlceda_export_schematic",
            "导出原理图准备审查",
            "Write everything the schematic review reads from a host-isolated .eprj3 workcopy into one folder: the netlist (board.enet), the BOM, the official schematic check (drc.json), pin types and no-connect marks (pins.json), what every wire, label, power symbol and port connects (wiring.json), and a drawing of each page with the place of every part (page-N.svg, geometry.json). Use it before schreview_run and pass the returned `outputDir` as its `exportDir`: without these files the review cannot see no-connect marks or names that lead nowhere, and shows no pictures. All pages are read; the PCB is not, so it need not match the schematic yet. `incomplete` lists parts that could not be matched between the pages and the netlist; the review misses their pins and place.",
            json!({
                "type": "object",
                "required": ["workcopyManifest"],
                "properties": {
                    "workcopyManifest": { "type": "string" },
                    "board": { "type": "string" }
                },
                "additionalProperties": false
            }),
            Does::Export,
        ),
        tool(
            "jlceda_export_3d",
            "导出 3D 模型",
            "Export a PCB 3D model (Wavefront OBJ + optional MTL) from a host-isolated .eprj3 workcopy via the official JLCEDA BETA API `PCB_ManufactureData.get3DFile` (with Component Model, Via, Silkscreen, and Wire In Signal Layer). Only `format: \"obj\"` is supported (STEP is rejected). Fails clearly when the project has no PCB, the board is empty, or the BETA API returns no usable geometry. Reports `elapsedMs`, `faceCount`, `materialCount`, and extracted `board.obj`/`board.mtl`.",
            json!({
                "type": "object",
                "required": ["workcopyManifest"],
                "properties": {
                    "workcopyManifest": { "type": "string" },
                    "board": { "type": "string" },
                    "format": { "type": "string", "enum": ["obj"] }
                },
                "additionalProperties": false
            }),
            Does::Export,
        ),
        tool(
            "jlceda_render_visuals",
            "出图",
            "Export rendered schematic SVG/PNG and optional PCB PDF from a host-isolated .eprj3 workcopy for Decision Card visual diff.",
            json!({
                "type": "object",
                "required": ["workcopyManifest"],
                "properties": {
                    "workcopyManifest": { "type": "string" },
                    "board": { "type": "string" }
                },
                "additionalProperties": false
            }),
            Does::Export,
        ),
        tool(
            "jlceda_search_parts",
            "在嘉立创查料",
            "Find parts in the JLCEDA system part library without opening any project. Ask in this order: an LCSC number (C6186) you were given or read back, a complete part number (AMS1117-3.3), and only then keywords, which find common parts poorly. Never ask for an LCSC number from memory: they are often wrong; ask for the part number and take the number from the result. One call takes about as long for one query as for ten, so ask for all the parts at once. A query may name the package the part must have, for example {query: \"SS34\", package: \"SMA\"}. `match` says how the parts fit: `lcsc` is the part with that number, `exact` are parts with exactly that part number (often from several makers), `similar` are other parts that only resemble the query and are no substitute for it, `none` means the library has nothing that fits. JLCPCB basic parts come first; `notListed` counts parts that fit but went over `limit`, `dropped` counts parts left out (community pseudo numbers, no LCSC number, another package), and `moreInLibrary` says the search was cut off. No stock or price. Read the chosen parts with jlceda_read_parts for pins, datasheet and package, and confirm them against the datasheet before placing them.",
            json!({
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
            Does::Ask,
        ),
        tool(
            "jlceda_read_parts",
            "按编号读嘉立创元件库",
            "Read parts from the JLCEDA system library by LCSC number, without opening any project: manufacturer, part number, package, value (resistance, capacitance) when the library gives one, datasheet link and every symbol pin. Writes library.json, which datasheet_check_selection takes as libraryPath: pass that file (its nexteda://run/ link from the result), never retype these values. A part the library does not have is reported with `error` and is left out of the file.",
            json!({
                "type": "object",
                "required": ["lcsc"],
                "properties": {
                    "lcsc": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": crate::search::MAX_PARTS
                    }
                },
                "additionalProperties": false
            }),
            Does::Ask,
        ),
        tool(
            "jlceda_diff_snapshots",
            "对比改前和改后",
            "Compute deterministic semantic structural diff (parts, placements, schematic/PCB nets, vias) between two native JLCEDA readback snapshots.",
            json!({
                "type": "object",
                "required": ["before", "after"],
                "properties": {
                    "before": { "type": "object" },
                    "after": { "type": "object" }
                },
                "additionalProperties": false
            }),
            Does::Read,
        ),
        tool(
            "jlceda_self_test",
            "试一遍嘉立创的各项功能",
            "After an upgrade of the JLCEDA client: say which capabilities still work, by using them. Without a project it checks the client's API and the part library; with workcopyManifest also reading, DRC, export and an edit read back after a reopen. Nothing it does is kept in the work copy. Takes a minute or two. The first time with a new build it only compares the API: call it again for the rest.",
            json!({
                "type": "object",
                "properties": { "workcopyManifest": { "type": "string" } },
                "additionalProperties": false
            }),
            Does::Read,
        ),
    ])
}

/// Offers the tools on standard input and output.
pub fn serve_stdio() -> Result<()> {
    serve(
        ("nexteda-eda-jlceda", env!("CARGO_PKG_VERSION")),
        &tools(),
        call,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )
}

/// One call. An error is the tool's own account of why it did not do what was asked.
pub fn call(name: &str, args: Value, call: &mut Call) -> Result<Value, Value> {
    if let Some(manifest) = args["workcopyManifest"].as_str() {
        let boards = name != "jlceda_export_schematic";
        call.files_read = design_files(Path::new(manifest), boards);
    }
    answer(name, &args, call).map_err(|error| match error.downcast::<Refused>() {
        Ok(Refused(payload)) => payload,
        Err(error) => refusal(&error),
    })
}

pub(crate) fn answer(name: &str, args: &Value, call: &mut Call) -> Result<Value> {
    if name == "jlceda_diff_snapshots" {
        reject_unknown_keys(args, &["before", "after"])?;
        let diff =
            compute_semantic_diff(snapshot_arg(args, "before")?, snapshot_arg(args, "after")?);
        return Ok(json!({
            "source": EvidenceSource::Tool,
            "empty": diff.is_empty(),
            "diff": diff,
        }));
    }
    if name == "jlceda_self_test" {
        reject_unknown_keys(args, &["workcopyManifest"])?;
        return crate::selftest::run(optional_str(args, "workcopyManifest")?, call);
    }
    let mut host = Host::of(call)?;
    match name {
        "jlceda_inspect_api_drift" => {
            reject_unknown_keys(args, &[])?;
            host.inspect_api_drift()
        }
        "jlceda_probe" => {
            reject_unknown_keys(args, &[])?;
            host.with(|cli| {
                let mut answer = about(cli);
                answer["endpoint"] = json!(cli.endpoint());
                answer["compatibility"] = json!(cli.compatibility());
                answer["capabilities"] = json!(cli.capabilities());
                answer["comparedNow"] = json!(cli.compared_now);
                Ok(answer)
            })
        }
        "jlceda_search_parts" => search_parts(args, &mut host),
        "jlceda_read_parts" => read_parts(args, &mut host),
        "jlceda_read_board" => read_board(args, &mut host),
        "jlceda_check_design" => {
            reject_unknown_keys(args, &["workcopyManifest", "board"])?;
            let place = Place::of(args)?;
            host.with(|cli| {
                cli.require(&[Capability::CheckDesign])?;
                let project = place.open(cli)?;
                let checks = cli.check_design(&project)?;
                let mut answer = about_board(cli, &project);
                answer["evidence"] = json!(evidence::of_design_check(&checks));
                answer["checks"] = checks;
                Ok(answer)
            })
        }
        "jlceda_read_ratlines" => {
            reject_unknown_keys(args, &["workcopyManifest", "board", "net"])?;
            let place = Place::of(args)?;
            let net = optional_str(args, "net")?;
            host.with(|cli| {
                cli.require(&[Capability::Ratlines])?;
                let project = place.open(cli)?;
                let mut ratlines = cli.read_ratlines(&project, net)?;
                let summary = crate::layout::unrouted(&ratlines);
                ratlines.truncate(MAX_RATLINES);
                let mut answer = about_board(cli, &project);
                answer["connections"] = summary["connections"].clone();
                answer["nets"] = summary["nets"].clone();
                answer["ratlines"] = json!(ratlines);
                let open = evidence::of_open_connections(&summary, name);
                answer["evidence"] = json!(Vec::from_iter(open));
                Ok(answer)
            })
        }
        "jlceda_apply_changes" => apply_changes(args, &mut host),
        "jlceda_plan_schematic" => plan_schematic(args, &mut host),
        "jlceda_apply_schematic" => apply_schematic(args, &mut host),
        "jlceda_apply_pcb" => apply_pcb(args, &mut host),
        "jlceda_export_manufacturing" => {
            reject_unknown_keys(args, &["workcopyManifest", "board"])?;
            let place = Place::of(args)?;
            host.with(|cli| {
                cli.require(&[Capability::ExportMfg])?;
                let project = place.open(cli)?;
                let printed = cli.export(&project)?;
                let mut answer = with_files(about_board(cli, &project));
                answer["outputDir"] = json!("export");
                answer["files"] = json!(crate::export::EXPORT_FILES);
                if !printed.is_empty() {
                    answer["printed"] = json!(printed);
                }
                Ok(answer)
            })
        }
        "jlceda_export_schematic" => {
            reject_unknown_keys(args, &["workcopyManifest", "board"])?;
            let place = Place::of(args)?;
            host.with(|cli| {
                cli.require(&[Capability::SchematicReview])?;
                let project = place.open_page(cli, PageChoice::First)?;
                let written = cli.export_for_review(&project)?;
                let mut answer = with_files(about_board(cli, &project));
                answer["outputDir"] = json!("review");
                answer["files"] = json!(written.files);
                answer["pages"] = written.pages;
                answer["checkFindings"] = json!(written.check_findings);
                answer["incomplete"] = json!(written.incomplete);
                Ok(answer)
            })
        }
        "jlceda_export_3d" => {
            reject_unknown_keys(args, &["workcopyManifest", "board", "format"])?;
            let place = Place::of(args)?;
            let format = optional_str(args, "format")?.unwrap_or("obj");
            ensure!(
                format == "obj",
                "unsupported 3D export format {format:?}: only \"obj\" (OBJ+MTL) is supported (STEP is not supported)"
            );
            host.with(|cli| {
                cli.require(&[Capability::Export3d])?;
                let project = place.open(cli)?;
                let model = cli.export_3d(&project)?;
                let mut answer = with_files(about_board(cli, &project));
                answer["format"] = json!(format);
                answer["betaApi"] = json!(true);
                merge(&mut answer, json!(model));
                Ok(answer)
            })
        }
        "jlceda_render_visuals" => {
            reject_unknown_keys(args, &["workcopyManifest", "board"])?;
            let place = Place::of(args)?;
            host.with(|cli| {
                cli.require(&[Capability::RenderVisuals])?;
                let project = place.open(cli)?;
                let visuals = cli.render_visuals(&project, "render")?;
                let mut answer = with_files(about_board(cli, &project));
                answer["visuals"] = json!(visuals);
                Ok(answer)
            })
        }
        other => bail!("unknown JLCEDA tool {other:?}"),
    }
}

/// What the host gave the call to work with.
struct Host<'c, 'a> {
    call: &'c mut Call<'a>,
    run_dir: PathBuf,
    data_dir: PathBuf,
}

impl<'c, 'a> Host<'c, 'a> {
    fn of(call: &'c mut Call<'a>) -> Result<Self> {
        let given = |dir: Option<&Path>, what| {
            dir.map(Path::to_owned)
                .with_context(|| format!("the host gave this call no {what}"))
        };
        Ok(Self {
            run_dir: given(call.run_dir(), "run directory")?,
            data_dir: given(call.data_dir(), "folder for the plugin's own data")?,
            call,
        })
    }

    /// Connect to the editor, `work`, and close the session that used.
    fn with<T>(&mut self, work: impl FnOnce(&mut Adapter<'_>) -> Result<T>) -> Result<T> {
        let mut programs = |want: &[ProgramWant]| self.call.run_all(want);
        let mut cli = Adapter::connect(&mut programs, &self.run_dir, &self.data_dir)?;
        let result = work(&mut cli);
        cli.finish(result)
    }

    /// The same for an edit, which gives what it did, for the model and for the user, and the
    /// folder to keep.
    fn edit(
        &mut self,
        work: impl FnOnce(&mut Adapter<'_>) -> Result<(Value, Changes, String)>,
    ) -> Result<Value> {
        let (answer, told, changed) = self.with(work)?;
        self.call.changes = Some(told);
        self.call.files_changed = vec![changed];
        Ok(answer)
    }

    fn inspect_api_drift(&mut self) -> Result<Value> {
        let mut programs = |want: &[ProgramWant]| self.call.run_all(want);
        let report = Adapter::inspect_api(&mut programs, &self.run_dir, &self.data_dir)?;
        Ok(json!({
            "source": EvidenceSource::Tool,
            "breaking": report.is_breaking(),
            "capabilities": report.capabilities(),
            "report": report,
        }))
    }
}

/// The board a call names.
struct Place<'v> {
    manifest: &'v Path,
    board: Option<&'v str>,
}

impl<'v> Place<'v> {
    fn of(args: &'v Value) -> Result<Self> {
        Ok(Self {
            manifest: Path::new(required_str(args, "workcopyManifest")?),
            board: optional_str(args, "board")?,
        })
    }

    fn open(&self, cli: &mut Adapter<'_>) -> Result<Project> {
        cli.open_workcopy(self.manifest, self.board)
    }

    fn open_page(&self, cli: &mut Adapter<'_>, page: PageChoice<'_>) -> Result<Project> {
        cli.open_workcopy_page(self.manifest, self.board, page)
    }
}

fn about(cli: &Adapter<'_>) -> Value {
    json!({
        "source": EvidenceSource::Tool,
        "build": cli.build(),
        "compatibility": compatibility_summary(cli.compatibility()),
    })
}

fn about_board(cli: &Adapter<'_>, project: &Project) -> Value {
    let mut answer = about(cli);
    answer["board"] = json!(project.board());
    answer
}

/// The files `answer` names are in the call's run directory.
fn with_files(mut answer: Value) -> Value {
    answer["pathsRelativeToRunDir"] = json!(true);
    answer
}

fn merge(answer: &mut Value, more: Value) {
    if let (Some(answer), Value::Object(more)) = (answer.as_object_mut(), more) {
        answer.extend(more);
    }
}

fn search_parts(args: &Value, host: &mut Host<'_, '_>) -> Result<Value> {
    reject_unknown_keys(args, &["queries", "limit"])?;
    let queries: Vec<PartQuery> = list_arg(args, "queries")
        .context("\"queries\" must be an array of strings or {\"query\", \"package\"} objects")?;
    let limit = match args.get("limit") {
        None | Some(Value::Null) => 5,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .context("\"limit\" must be an integer")?,
    };
    host.with(|cli| {
        let results = cli.search_parts(&queries, limit)?;
        let mut answer = about(cli);
        answer["results"] = results;
        Ok(answer)
    })
}

fn read_parts(args: &Value, host: &mut Host<'_, '_>) -> Result<Value> {
    reject_unknown_keys(args, &["lcsc"])?;
    let lcsc: Vec<String> =
        list_arg(args, "lcsc").context("\"lcsc\" must be an array of strings")?;
    let lcsc = part_numbers(&lcsc)?;
    host.with(|cli| {
        let parts = cli.read_parts(&lcsc)?;
        let library = serde_json::to_vec_pretty(&library_entries(&parts))?;
        std::fs::write(cli.run_dir.join(LIBRARY_FILE), library).context("write the library")?;
        let mut answer = with_files(about(cli));
        answer["parts"] = json!(parts);
        answer["library"] = json!(LIBRARY_FILE);
        Ok(answer)
    })
}

fn read_board(args: &Value, host: &mut Host<'_, '_>) -> Result<Value> {
    reject_unknown_keys(args, &["workcopyManifest", "board", "geometry"])?;
    let place = Place::of(args)?;
    let geometry = optional_bool(args, "geometry")? == Some(true);
    let (answer, parts) = host.with(|cli| {
        if !geometry {
            let project = place.open(cli)?;
            // One checked read gives the snapshot, its revision and its digest together.
            let seen = cli.observe(&project)?;
            let mut answer = about_board(cli, &project);
            answer["digest"] = json!(seen.digest());
            answer["revision"] = json!(seen.revision());
            answer["snapshot"] = seen.raw().clone();
            return Ok((answer, parts_of(seen.raw())));
        }
        cli.require(&[Capability::BoardGeometry])?;
        let project = place.open(cli)?;
        let (seen, geometry) = cli.observe_geometry(&project)?;
        geometry.save(&cli.run_dir)?;
        let mut answer = with_files(about_board(cli, &project));
        answer["digest"] = json!(seen.digest());
        answer["revision"] = json!(seen.revision());
        answer["snapshot"] = json!(crate::geometry::SNAPSHOT_FILE);
        answer["pcbGeometry"] = json!(crate::geometry::GEOMETRY_FILE);
        answer["summary"] = geometry.summary();
        answer["incomplete"] = geometry.pcb["incomplete"].clone();
        Ok((answer, parts_of(seen.raw())))
    })?;
    host.call.parts = parts;
    Ok(answer)
}

/// What the schematic says each part is. A part made of several units is named `LM358.1`.
fn parts_of(snapshot: &Value) -> Parts {
    let word = |value: &Value| {
        let word = value.as_str().map(str::trim).unwrap_or_default();
        (!word.is_empty()).then(|| word.to_owned())
    };
    let part = |found: &Value| Part {
        value: None,
        model: word(&found["subPart"]).map(|name| match name.rsplit_once('.') {
            Some((model, unit)) if unit.bytes().all(|b| b.is_ascii_digit()) => model.to_owned(),
            _ => name,
        }),
        supplier_part: word(&found["supplier_part"]),
        supplier: word(&found["supplier"]),
    };
    let parts = snapshot["parts"].as_object().into_iter().flatten();
    parts
        .map(|(designator, found)| (designator.clone(), part(found)))
        .collect()
}

/// Pictures of the board before and after an edit, when they were asked for.
struct Visuals {
    wanted: bool,
    before: Option<RenderArtifacts>,
}

impl Visuals {
    fn of(args: &Value) -> Result<Self> {
        Ok(Self {
            wanted: optional_bool(args, "render")? == Some(true),
            before: None,
        })
    }

    /// Refused up front: what comes before the edit takes a session of its own.
    fn require(&self, cli: &Adapter<'_>, edit: Capability) -> Result<()> {
        cli.require(&[edit])?;
        match self.wanted {
            true => cli.require(&[Capability::RenderVisuals]),
            false => Ok(()),
        }
    }

    fn render_before(&mut self, cli: &mut Adapter<'_>, project: &Project) -> Result<()> {
        if self.wanted {
            self.before = Some(cli.render_visuals(project, "before")?);
        }
        Ok(())
    }

    /// The edit is verified by now, so pictures that fail are a warning and do not undo it.
    fn render_after(
        self,
        cli: &mut Adapter<'_>,
        project: &Project,
        answer: &mut Value,
        told: &mut Changes,
    ) {
        let after = match self.wanted.then(|| cli.render_visuals(project, "after")) {
            Some(Err(error)) => {
                answer["visualsWarning"] = json!(format!(
                    "the edit is verified, but its picture could not be made: {error:#}"
                ));
                told.notes.push(format!("没有改后的图：{error:#}"));
                None
            }
            after => after.and_then(Result::ok),
        };
        crate::words::pictures(told, self.before.as_ref(), after.as_ref());
        answer["visuals"] = json!({ "before": self.before, "after": after });
        if self.wanted {
            answer["pathsRelativeToRunDir"] = json!(true);
        }
    }
}

fn apply_changes(args: &Value, host: &mut Host<'_, '_>) -> Result<Value> {
    reject_unknown_keys(args, &["workcopyManifest", "board", "changes", "render"])?;
    let place = Place::of(args)?;
    let changes: Vec<Change> = list_arg(args, "changes")?;
    let mut visuals = Visuals::of(args)?;
    host.edit(|cli| {
        visuals.require(cli, Capability::SchematicWrite)?;
        let mut project = place.open(cli)?;
        let before = cli.read(&project)?;
        visuals.render_before(cli, &project)?;
        let after = cli.apply(&mut project, &changes)?;
        let mut answer = about_board(cli, &project);
        answer["status"] = json!("verified");
        let diff = compute_semantic_diff(&before, &after);
        let mut told = crate::words::of_drawing(&diff, &Default::default(), Vec::new(), None);
        answer["semanticDiff"] = json!(diff);
        visuals.render_after(cli, &project, &mut answer, &mut told);
        Ok((answer, told, project.changed()?))
    })
}

fn plan_schematic(args: &Value, host: &mut Host<'_, '_>) -> Result<Value> {
    let (options, edit) =
        split_args::<SchematicEdit>(args, &["board", "page"], "invalid drawing request")?;
    let place = Place::of(&options)?;
    let page = optional_str(&options, "page")?;
    host.with(|cli| {
        cli.require(&[Capability::SchematicDraw])?;
        let project = place.open_page(cli, page.into())?;
        let (_, plan) = cli.plan_schematic(&project, &edit)?;
        let mut answer = about_board(cli, &project);
        answer["page"] = json!(project.page());
        merge(&mut answer, plan.preview());
        Ok(answer)
    })
}

fn apply_schematic(args: &Value, host: &mut Host<'_, '_>) -> Result<Value> {
    let (options, edit) = split_args::<SchematicEdit>(
        args,
        &["board", "page", "render"],
        "invalid drawing request",
    )?;
    let place = Place::of(&options)?;
    let page = optional_str(&options, "page")?;
    let mut visuals = Visuals::of(&options)?;
    host.edit(|cli| {
        visuals.require(cli, Capability::SchematicDraw)?;
        let mut project = place.open_page(cli, page.into())?;
        let (before, plan) = cli.plan_schematic(&project, &edit)?;
        plan.ensure_drawable().map_err(crate::draw::refused)?;
        visuals.render_before(cli, &project)?;
        let after = cli.draw_schematic(&mut project, &before, &plan)?;
        let mut answer = about_board(cli, &project);
        answer["status"] = json!("verified");
        answer["page"] = json!(project.page());
        let diff = compute_semantic_diff(&before["snapshot"], &after["snapshot"]);
        // The edit is verified: failing to list what is still open must not undo it.
        let open = crate::schematic::open_ends(&after)
            .unwrap_or_else(|e| json!({ "error": format!("{e:#}") }));
        let warned = plan.warnings().iter().map(|w| w.for_user.clone()).collect();
        let beside = plan.beside_nets(&before, &after);
        let mut told = crate::words::of_drawing(&diff, &beside, warned, Some(&open));
        answer["semanticDiff"] = json!(diff);
        answer["warnings"] = json!(plan.warning_texts());
        answer["openEnds"] = open;
        visuals.render_after(cli, &project, &mut answer, &mut told);
        Ok((answer, told, project.changed()?))
    })
}

fn apply_pcb(args: &Value, host: &mut Host<'_, '_>) -> Result<Value> {
    let (options, edit) = split_args::<LayoutEdit>(
        args,
        &["board", "rollbackOnDrcRegression", "render"],
        "invalid layout request",
    )?;
    let place = Place::of(&options)?;
    let strict = optional_bool(&options, "rollbackOnDrcRegression")? == Some(true);
    let mut visuals = Visuals::of(&options)?;
    host.edit(|cli| {
        visuals.require(cli, Capability::PcbLayout)?;
        let mut project = place.open(cli)?;
        let (before, plan) = cli.plan_layout(&project, &edit)?;
        visuals.render_before(cli, &project)?;
        let (after, new_violations) = cli.arrange(&mut project, &before, &plan)?;
        let mut answer = about_board(cli, &project);
        if strict && !new_violations.is_empty() {
            answer["status"] = json!("rolled_back");
            answer["newViolations"] = json!(new_violations);
            answer["message"] =
                json!("the edit would cause new DRC violations, so the work copy was not changed");
            return Err(Refused(answer).into());
        }
        answer["status"] = json!("verified");
        answer["newViolations"] = json!(new_violations);
        let diff = compute_semantic_diff(before.design(), after.design());
        let mut told =
            crate::words::of_layout(&edit, &diff, &before, &after, new_violations.len())?;
        answer["semanticDiff"] = json!(diff);
        answer["counts"] = json!({ "before": before.counts(), "after": after.counts() });
        answer["drcViolations"] =
            json!({ "before": before.violations(), "after": after.violations() });
        let unrouted = after.unrouted();
        answer["evidence"] = json!(evidence::of_layout(after.violations(), &unrouted));
        answer["unrouted"] = unrouted;
        answer["warnings"] = json!(after.warnings()?);
        visuals.render_after(cli, &project, &mut answer, &mut told);
        Ok((answer, told, project.changed()?))
    })
}

/// A finished call that did not do what was asked, with its own account of why.
#[derive(Debug)]
struct Refused(Value);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for Refused {}

fn refusal(error: &anyhow::Error) -> Value {
    let (status, failure) = match error.downcast_ref::<AdapterError>() {
        Some(AdapterError::Unsupported(failure)) => ("unsupported", Some(failure)),
        Some(AdapterError::Failed(failure)) => ("failed", Some(failure)),
        None => ("failed", None),
    };
    let mut answer = json!({
        "source": EvidenceSource::Tool,
        "status": status,
        "message": failure.map_or_else(|| format!("{error:#}"), |f| f.message.clone()),
    });
    if let Some(failure) = failure {
        answer["operation"] = json!(failure.operation);
        answer["detail"] = json!(format!("{error:#}"));
    }
    answer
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

/// Arguments of `jlceda_plan_schematic`, or with the render options of `jlceda_apply_schematic`.
fn schematic_schema(renders: bool) -> Value {
    let pins = json!({ "type": "array", "items": { "type": "string" } });
    let mut schema = json!({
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
    if renders {
        schema["properties"]["render"] = json!({ "type": "boolean" });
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
    let options: serde_json::Map<String, Value> = ["workcopyManifest"]
        .iter()
        .chain(options)
        .filter_map(|key| request.remove_entry(*key))
        .collect();
    let edit = serde_json::from_value(Value::Object(request)).context(invalid)?;
    Ok((Value::Object(options), edit))
}

/// Arguments of `jlceda_apply_pcb`.
fn layout_schema() -> Value {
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
    json!({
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
            "render": { "type": "boolean" }
        },
        "additionalProperties": false
    })
}

fn list_arg<T: serde::de::DeserializeOwned>(args: &Value, key: &str) -> Result<Vec<T>> {
    let list = args.get(key).cloned();
    let list = list.with_context(|| format!("missing array {key:?}"))?;
    serde_json::from_value(list).with_context(|| format!("invalid {key:?}"))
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
