//! Board geometry for the board checks (`mfg-check`, `impedance-check`): the editor's shapes, in
//! mil and its own outline notation, become plain points in millimetres.
//!
//! Measured on 4.1.128 against the Gerber files the editor exports:
//! - outlines use the canvas axes (Y up), although the API page says SVG axes;
//! - `R x y w h rot round` hangs down from its top-left corner and turns about that corner;
//! - a positive `ARC` angle runs counter-clockwise;
//! - poured copper alone is in units of 10 mil;
//! - a bottom-side part is mirrored in Y, then turned by its angle.
use crate::capability::GEOMETRY_JS;
use crate::process::{NORMAL, read_failure};
use crate::types::AdapterOperation;
use crate::{Adapter, Capability, Observation, Project};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) type Point = (f64, f64);
/// An outside contour and the voids in it.
type Island = (Vec<Point>, Vec<Vec<Point>>);

pub(crate) const TOP: u32 = 1;
pub(crate) const BOTTOM: u32 = 2;
pub(crate) const EDGE: u32 = 11;
pub(crate) const MULTI: u32 = 12;
pub(crate) const INNER_1: u32 = 15;
const POURED_UNIT_MIL: f64 = 10.0;
/// Largest distance between a sampled arc and the real one.
const ARC_ERROR_MIL: f64 = 0.4;
/// Ends of outline segments closer than this meet. The canvas keeps far finer values.
const JOIN_MIL: f64 = 0.1;
/// The PCB API rounds pad positions to 0.1 mil.
const PAD_ROUNDING_MIL: f64 = 0.11;
/// Named so that a check cannot take copper without a net for a ground plane.
const NO_NET: &str = "N/C";

/// What the board checks take: `snapshot` for `mfg-check`, `pcb` for `impedance-check`.
pub(crate) struct Geometry {
    snapshot: Value,
    pub(crate) pcb: Value,
}

pub(crate) const SNAPSHOT_FILE: &str = "board-snapshot.json";
pub(crate) const GEOMETRY_FILE: &str = "pcb-geometry.json";

impl Geometry {
    /// Both files in a new folder under `parent`, which must lie outside the project.
    pub(crate) fn save(&self, project: &Project, parent: &Path) -> Result<PathBuf> {
        let dir = tempfile::Builder::new()
            .prefix("nexteda-geometry-")
            .tempdir_in(project.prepare_output_dir(parent)?)?;
        for (name, value) in [(SNAPSHOT_FILE, &self.snapshot), (GEOMETRY_FILE, &self.pcb)] {
            fs::write(dir.path().join(name), serde_json::to_vec(value)?)?;
        }
        Ok(dir.keep())
    }

    /// The design snapshot with each placement's footprint and pads and each via's net filled in.
    pub(crate) fn snapshot(&self) -> &Value {
        &self.snapshot
    }

    pub(crate) fn summary(&self) -> Value {
        let count = |key: &str| self.pcb[key].as_array().map_or(0, Vec::len);
        let outline = &self.pcb["boardOutline"];
        json!({"layerCount":self.pcb["layerCount"],
            "boardOutline":outline.is_object().then(|| json!({"widthMm":outline["widthMm"],
                "heightMm":outline["heightMm"], "closed":outline["closed"]})),
            "holes":self.snapshot["holes"].as_array().map_or(0, Vec::len),
            "traces":count("traces"), "planes":count("planes"), "vias":count("vias"),
            "pads":count("pads"), "keepouts":count("keepouts"), "cutouts":count("cutouts")})
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Raw {
    pub(crate) copper: Vec<Copper>,
    layers: Vec<Layer>,
    pub(crate) components: BTreeMap<String, Component>,
    pub(crate) footprints: BTreeMap<String, Option<DrawnCuts>>,
    pub(crate) pads: Vec<Pad>,
    pub(crate) tracks: Vec<Track>,
    pub(crate) fills: Vec<Fill>,
    pub(crate) pours: Vec<Pour>,
    pub(crate) poured: Vec<Poured>,
    pub(crate) regions: Vec<Region>,
    pub(crate) vias: Vec<Via>,
}
#[derive(Deserialize)]
pub(crate) struct Copper {
    pub(crate) id: u32,
    pub(crate) plane: bool,
}
/// A layer the project uses, with the colour the editor draws it in.
#[derive(Serialize, Deserialize)]
struct Layer {
    id: u32,
    name: String,
    color: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Component {
    id: String,
    footprint: String,
    footprint_id: String,
    /// What the editor marks when the part is selected.
    #[serde(rename = "box")]
    bounds: Option<Bounds>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bounds {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}
#[derive(Deserialize)]
pub(crate) struct DrawnCuts {
    fills: Vec<Value>,
    pads: Vec<FootprintPad>,
}
#[derive(Deserialize)]
pub(crate) struct FootprintPad {
    id: String,
    x: f64,
    y: f64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Pad {
    pub(crate) id: String,
    #[serde(rename = "ref")]
    pub(crate) component: Option<String>,
    pub(crate) number: String,
    pub(crate) net: Option<String>,
    pub(crate) layer: u32,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) rotation: f64,
    pub(crate) shape: Vec<Value>,
    pub(crate) hole: Option<Vec<Value>>,
    pub(crate) offset_x: f64,
    pub(crate) offset_y: f64,
    pub(crate) plated: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TrackKind {
    Line,
    Arc,
    Polyline,
}
#[derive(Deserialize)]
pub(crate) struct Track {
    pub(crate) kind: TrackKind,
    pub(crate) id: String,
    pub(crate) net: Option<String>,
    pub(crate) layer: u32,
    pub(crate) width: f64,
    pub(crate) path: Value,
}
#[derive(Deserialize)]
pub(crate) struct Fill {
    pub(crate) id: String,
    pub(crate) net: Option<String>,
    pub(crate) layer: u32,
    pub(crate) paths: Vec<Value>,
}
#[derive(Deserialize)]
pub(crate) struct Pour {
    pub(crate) id: String,
    pub(crate) net: Option<String>,
    pub(crate) layer: u32,
    pub(crate) name: Option<String>,
    pub(crate) paths: Vec<Value>,
}
#[derive(Deserialize)]
pub(crate) struct Poured {
    pub(crate) pour: String,
    pub(crate) layer: u32,
    pub(crate) fills: Vec<PouredFill>,
}
#[derive(Deserialize)]
pub(crate) struct PouredFill {
    paths: Vec<Value>,
    solid: bool,
    width: f64,
}
#[derive(Deserialize)]
pub(crate) struct Region {
    pub(crate) id: String,
    pub(crate) layer: u32,
    pub(crate) rules: Vec<u32>,
    pub(crate) name: Option<String>,
    pub(crate) paths: Vec<Value>,
}
#[derive(Deserialize)]
pub(crate) struct Via {
    pub(crate) id: String,
    pub(crate) net: Option<String>,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) hole: f64,
    pub(crate) diameter: f64,
    pub(crate) blind: bool,
}

impl Adapter {
    /// One read for both the checked snapshot (with its digest and revision) and the geometry.
    pub(crate) fn observe_geometry(
        &mut self,
        project: &Project,
    ) -> Result<(Observation, Geometry)> {
        self.require(&[Capability::BoardGeometry])?;
        self.read_geometry(project)
            .map_err(|e| read_failure(AdapterOperation::Read, e))
    }

    fn read_geometry(&mut self, project: &Project) -> Result<(Observation, Geometry)> {
        let mut value = self.action(
            project,
            "geometry",
            GEOMETRY_JS,
            crate::actions::action_args(&project.target, &[])?,
            NORMAL,
        )?;
        let design = value["design"].take();
        crate::actions::check_tables(&design)?;
        let geometry = convert(&design, value["geometry"].take())?;
        project.check(self, true)?;
        Ok((self.observed(project, design)?, geometry))
    }
}

fn convert(design: &Value, raw: Value) -> Result<Geometry> {
    let raw: Raw = serde_json::from_value(raw).context("unexpected board geometry")?;
    let layers = Layers::new(&raw.copper)?;
    let mut incomplete = vec![];
    for layer in raw.copper.iter().filter(|l| l.plane) {
        incomplete.push(json!({"kind":"planeLayer", "layer":layers.name(layer.id)?,
            "detail":"the editor does not report the copper of a negative plane layer"}));
    }

    let mut traces = vec![];
    let mut edges = vec![];
    for track in &raw.tracks {
        let (points, closed) = outline(&track.path, 1.0)?;
        if track.layer == EDGE {
            edges.push((points, closed));
            continue;
        }
        let layer = layers.name(track.layer)?;
        let ends = points.iter().zip(points.iter().skip(1));
        let last = closed.then(|| (&points[points.len() - 1], &points[0]));
        for (a, b) in ends.chain(last) {
            if distance(*a, *b) > 0.0 {
                traces.push(json!({"id":track.id, "net":net(&track.net), "layer":layer,
                    "x1Mm":mm(a.0), "y1Mm":mm(a.1), "x2Mm":mm(b.0), "y2Mm":mm(b.1),
                    "widthMm":mm(track.width)}));
            }
        }
    }

    let planes = planes(&raw, &layers, &mut incomplete)?;
    let mut holes = vec![];
    let mut cutouts = vec![];
    for via in &raw.vias {
        holes.push(
            json!({"kind":"via", "net":via.net, "plated":true, "xMm":mm(via.x),
            "yMm":mm(via.y), "holeMm":mm(via.hole)}),
        );
    }
    let mut pads = vec![];
    let mut placed: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for pad in &raw.pads {
        pads.push(pad_shape(pad, &layers)?);
        if let Some(name) = &pad.component {
            placed
                .entry(name)
                .or_default()
                .push(placed_pad(pad, &layers)?);
        }
        holes.extend(pad_hole(pad)?);
    }
    let mut cut = |paths: &Value, place: &dyn Fn(Point) -> Point, name: Option<&str>| {
        drawn_cut(paths, place, name, &mut holes, &mut cutouts)
    };
    for fill in raw.fills.iter().filter(|f| f.layer == MULTI) {
        cut(&json!(fill.paths), &|p| p, None)?;
    }
    for (name, part) in &raw.components {
        let source = raw
            .footprints
            .get(&part.footprint_id)
            .with_context(|| format!("no footprint for {name}"))?;
        let Some(source) = source else { continue };
        let place = placement(design, name, part, source, &raw.pads)?;
        for paths in &source.fills {
            cut(paths, &place, Some(name))?;
        }
    }

    let board = board_outline(edges, &mut cutouts, &mut incomplete);
    let keepouts = raw
        .regions
        .iter()
        .map(|region| {
            Ok(
                json!({"id":region.id, "layer":layers.name(region.layer)?, "name":region.name,
                "rules":region.rules.iter().map(|r| rule(*r)).collect::<Result<Vec<_>>>()?,
                "polygons":polygons(&region.paths)?}),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let vias = raw
        .vias
        .iter()
        .map(|v| {
            json!({"id":v.id, "net":net(&v.net), "xMm":mm(v.x), "yMm":mm(v.y), "holeMm":mm(v.hole),
                "outerDiameterMm":mm(v.diameter), "blind":v.blind})
        })
        .collect::<Vec<_>>();

    let mut snapshot = design.clone();
    for (name, part) in &raw.components {
        let row = object(&mut snapshot["placements"][name])
            .with_context(|| format!("{name} is not in the snapshot"))?;
        row.insert("footprint".into(), json!(part.footprint));
        row.insert(
            "box".into(),
            json!(
                part.bounds
                    .as_ref()
                    .map(|b| json!({"minXMm":mm(b.min_x), "minYMm":mm(b.min_y),
                "maxXMm":mm(b.max_x), "maxYMm":mm(b.max_y)}))
            ),
        );
        row.insert(
            "pads".into(),
            json!(placed.remove(name.as_str()).unwrap_or_default()),
        );
    }
    for via in &raw.vias {
        let row = object(&mut snapshot["vias"][&via.id]).context("via is not in the snapshot")?;
        row.insert("net".into(), json!(via.net));
        row.insert("diameter".into(), json!(via.diameter));
    }
    for (key, value) in [
        ("coordUnit", json!("mil")),
        ("layerCount", json!(raw.copper.len())),
        ("layers", json!(raw.layers)),
        ("boardOutline", board.clone()),
        ("holes", json!(holes)),
        ("cutouts", json!(cutouts)),
        ("incomplete", json!(incomplete)),
    ] {
        snapshot[key] = value;
    }
    let pcb = json!({"layerCount":raw.copper.len(), "boardOutline":board, "traces":traces,
        "planes":planes, "vias":vias, "pads":pads, "keepouts":keepouts, "cutouts":cutouts,
        "incomplete":incomplete});
    Ok(Geometry { snapshot, pcb })
}

fn object(value: &mut Value) -> Option<&mut Map<String, Value>> {
    value.as_object_mut()
}

fn net(name: &Option<String>) -> &str {
    name.as_deref().unwrap_or(NO_NET)
}

/// Copper layers by the names `impedance-check` reads; a bare editor number would mean `L<n>` there.
pub(crate) struct Layers(u32);
impl Layers {
    pub(crate) fn new(copper: &[Copper]) -> Result<Self> {
        let mut inner = vec![];
        let (mut top, mut bottom) = (0, 0);
        for layer in copper {
            match layer.id {
                TOP => top += 1,
                BOTTOM => bottom += 1,
                id => inner.push(id),
            }
        }
        inner.sort_unstable();
        ensure!(
            (top, bottom) == (1, 1) && inner.iter().copied().eq((INNER_1..).take(inner.len())),
            "unexpected copper layers {:?}",
            copper.iter().map(|l| l.id).collect::<Vec<_>>()
        );
        Ok(Self(u32::try_from(inner.len())?))
    }
    pub(crate) fn name(&self, id: u32) -> Result<String> {
        Ok(match id {
            TOP => "TOP".into(),
            BOTTOM => "BOTTOM".into(),
            MULTI => "MULTI".into(),
            id if (INNER_1..INNER_1 + self.0).contains(&id) => format!("IN{}", id - INNER_1 + 1),
            id => bail!("copper shape on unexpected layer {id}"),
        })
    }
}

/// What a region forbids: the editor's numbers and the names tools use.
pub(crate) const REGION_RULES: [(u32, &str); 6] = [
    (2, "noComponents"),
    (5, "noWires"),
    (6, "noFills"),
    (7, "noPours"),
    (8, "noInnerPlanes"),
    (9, "ownRules"),
];
fn rule(id: u32) -> Result<&'static str> {
    REGION_RULES
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, name)| *name)
        .with_context(|| format!("unknown region rule {id}"))
}

/// Millimetres to 0.1 µm; `+ 0.0` turns -0 into 0.
fn mm(mil: f64) -> f64 {
    (mil * 0.0254 * 1e4).round() / 1e4 + 0.0
}
pub(crate) fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}
fn turn((x, y): Point, degrees: f64) -> Point {
    let (sin, cos) = degrees.to_radians().sin_cos();
    (x * cos - y * sin, x * sin + y * cos)
}
fn number(value: &Value) -> Result<f64> {
    value
        .as_f64()
        .with_context(|| format!("expected a number in a PCB outline, got {value}"))
}
fn points_mm(points: &[Point]) -> Value {
    points
        .iter()
        .map(|p| json!({"xMm":mm(p.0), "yMm":mm(p.1)}))
        .collect()
}

/// Points of one contour in mil, and whether it closes. A closed one does not repeat its start.
pub(crate) fn outline(source: &Value, unit: f64) -> Result<(Vec<Point>, bool)> {
    let tokens = source.as_array().context("unreadable PCB outline")?;
    let numbers = |from: usize, count: usize| -> Result<Vec<f64>> {
        let part = tokens.get(from..from + count).context("cut-off outline")?;
        part.iter().map(|v| Ok(number(v)? * unit)).collect()
    };
    match tokens.first().and_then(Value::as_str) {
        Some("CIRCLE") => {
            let v = numbers(1, 3)?;
            return Ok((circle((v[0], v[1]), v[2]), true));
        }
        Some("R") => {
            let v = numbers(1, 4)?;
            let turned = number(tokens.get(5).unwrap_or(&json!(0)))?;
            let round = number(tokens.get(6).unwrap_or(&json!(0)))? * unit;
            return Ok((rectangle((v[0], v[1]), v[2], v[3], turned, round), true));
        }
        _ => {}
    }
    let start = numbers(0, 2)?;
    let mut points = vec![(start[0], start[1])];
    let (mut at, mut mode) = (2, "");
    while at < tokens.len() {
        if let Some(name) = tokens[at].as_str() {
            mode = name;
            at += 1;
            continue;
        }
        let from = points[points.len() - 1];
        match mode {
            "L" => {
                let v = numbers(at, 2)?;
                points.push((v[0], v[1]));
                at += 2;
            }
            "ARC" | "CARC" => {
                let v = numbers(at + 1, 2)?;
                arc(&mut points, from, (v[0], v[1]), number(&tokens[at])?)?;
                at += 3;
            }
            // 4.1.128 hangs on creating any shape with one, so its notation was never checked
            // against an export; guessing would put copper or a hole in the wrong place.
            "C" => bail!(
                "a shape near ({:.1}, {:.1}) mil has a Bezier curve, which this tool cannot read; redraw it with lines and arcs",
                from.0,
                from.1
            ),
            other => bail!("unknown outline command {other:?}"),
        }
    }
    let closed = points.len() > 3 && distance(points[0], points[points.len() - 1]) <= JOIN_MIL;
    if closed {
        points.pop();
    }
    Ok((points, closed))
}

fn steps(radius: f64, radians: f64) -> u32 {
    let step = 2.0 * (1.0 - (ARC_ERROR_MIL / radius).min(1.0)).acos();
    ((radians.abs() / step).ceil() as u32).max(1)
}
fn arc(points: &mut Vec<Point>, from: Point, to: Point, degrees: f64) -> Result<()> {
    let chord = distance(from, to);
    let half = degrees.to_radians() / 2.0;
    ensure!(degrees.abs() < 360.0, "unreadable arc of {degrees} degrees");
    if chord > 0.0 && degrees != 0.0 {
        let radius = chord / 2.0 / half.sin().abs();
        let reach = 0.5 / half.tan();
        let center = (
            (from.0 + to.0) / 2.0 - (to.1 - from.1) * reach,
            (from.1 + to.1) / 2.0 + (to.0 - from.0) * reach,
        );
        let arm = (from.0 - center.0, from.1 - center.1);
        let count = steps(radius, 2.0 * half);
        for i in 1..count {
            let p = turn(arm, degrees * f64::from(i) / f64::from(count));
            points.push((center.0 + p.0, center.1 + p.1));
        }
    }
    points.push(to);
    Ok(())
}
fn circle(center: Point, radius: f64) -> Vec<Point> {
    let count = steps(radius, std::f64::consts::TAU).max(8);
    (0..count)
        .map(|i| {
            let p = turn((radius, 0.0), 360.0 * f64::from(i) / f64::from(count));
            (center.0 + p.0, center.1 + p.1)
        })
        .collect()
}
fn rectangle(corner: Point, w: f64, h: f64, turned: f64, round: f64) -> Vec<Point> {
    let r = round.clamp(0.0, w.min(h) / 2.0);
    let mut points = vec![];
    // Counter-clockwise from the right end of the top edge: each corner's arc centre.
    for (center, start) in [
        ((w - r, -r), 0.0),
        ((r, -r), 90.0),
        ((r, r - h), 180.0),
        ((w - r, r - h), 270.0),
    ] {
        let count = if r > 0.0 {
            steps(r, std::f64::consts::FRAC_PI_2)
        } else {
            0
        };
        for i in 0..=count {
            let p = turn(
                (r, 0.0),
                start + 90.0 * f64::from(i) / f64::from(count.max(1)),
            );
            let p = turn((center.0 + p.0, center.1 + p.1), turned);
            points.push((corner.0 + p.0, corner.1 + p.1));
        }
    }
    points
}

fn inside(p: Point, polygon: &[Point]) -> bool {
    let mut inside = false;
    let mut previous = polygon[polygon.len() - 1];
    for &q in polygon {
        if (q.1 > p.1) != (previous.1 > p.1)
            && p.0 < (previous.0 - q.0) * (p.1 - q.1) / (previous.1 - q.1) + q.0
        {
            inside = !inside;
        }
        previous = q;
    }
    inside
}
fn bounds<'a>(points: impl IntoIterator<Item = &'a Point>) -> (Point, Point) {
    points.into_iter().fold(
        (
            (f64::INFINITY, f64::INFINITY),
            (f64::NEG_INFINITY, f64::NEG_INFINITY),
        ),
        |(lo, hi), p| {
            (
                (lo.0.min(p.0), lo.1.min(p.1)),
                (hi.0.max(p.0), hi.1.max(p.1)),
            )
        },
    )
}
fn polygons(paths: &[Value]) -> Result<Vec<Value>> {
    paths
        .iter()
        .map(|p| Ok(points_mm(&outline(p, 1.0)?.0)))
        .collect()
}

/// Solid copper as `{polygon, voids}`. The first contour is the outside; a later one outside it is
/// a further island, not a void.
fn islands(paths: &[Value], unit: f64) -> Result<Vec<Island>> {
    let mut found: Vec<Island> = vec![];
    for path in paths {
        let (points, _) = outline(path, unit)?;
        ensure!(points.len() >= 3, "copper outline without an area");
        match found.iter_mut().find(|(edge, _)| inside(points[0], edge)) {
            Some((_, voids)) => voids.push(points),
            None => found.push((points, vec![])),
        }
    }
    Ok(found)
}

fn planes(raw: &Raw, layers: &Layers, incomplete: &mut Vec<Value>) -> Result<Vec<Value>> {
    let mut planes = vec![];
    let mut add =
        |id: &str, name: &Option<String>, layer: &str, paths: &[Value], unit: f64| -> Result<()> {
            for (edge, voids) in islands(paths, unit)? {
                planes.push(
                    json!({"id":id, "net":net(name), "layer":layer, "polygon":points_mm(&edge),
                "voids":voids.iter().map(|v| json!({"polygon":points_mm(v)})).collect::<Vec<_>>()}),
                );
            }
            Ok(())
        };
    for fill in raw.fills.iter().filter(|f| f.layer != MULTI) {
        add(
            &fill.id,
            &fill.net,
            &layers.name(fill.layer)?,
            &fill.paths,
            1.0,
        )?;
    }
    for pour in &raw.pours {
        let layer = layers.name(pour.layer)?;
        let filled = raw
            .poured
            .iter()
            .filter(|p| p.pour == pour.id)
            .flat_map(|p| &p.fills)
            .collect::<Vec<_>>();
        if filled.is_empty() {
            incomplete.push(json!({"kind":"unpouredCopper", "layer":layer, "net":net(&pour.net),
                "name":pour.name, "detail":"this pour has an outline but no copper; rebuild the pours"}));
            continue;
        }
        let border = pour
            .paths
            .iter()
            .map(|p| Ok(outline(p, 1.0)?.0))
            .collect::<Result<Vec<_>>>()?;
        let (lo, hi) = bounds(border.iter().flatten());
        for fill in filled {
            for path in &fill.paths {
                // A release that reports pours in mil like everything else must not pass for 10x.
                let (points, _) = outline(path, POURED_UNIT_MIL)?;
                let (a, b) = bounds(&points);
                ensure!(
                    a.0 >= lo.0 - 1.0
                        && a.1 >= lo.1 - 1.0
                        && b.0 <= hi.0 + 1.0
                        && b.1 <= hi.1 + 1.0,
                    "poured copper on {layer} lies outside its pour outline"
                );
                if !fill.solid {
                    // Thermal spokes and hatching: strokes rather than areas.
                    for pair in points.windows(2) {
                        add(
                            &pour.id,
                            &pour.net,
                            &layer,
                            &[stroke(pair[0], pair[1], fill.width * POURED_UNIT_MIL)],
                            1.0,
                        )?;
                    }
                }
            }
            if fill.solid {
                add(&pour.id, &pour.net, &layer, &fill.paths, POURED_UNIT_MIL)?;
            }
        }
    }
    ensure!(
        raw.poured.iter().all(|p| raw
            .pours
            .iter()
            .any(|q| q.id == p.pour && q.layer == p.layer)),
        "poured copper without its pour"
    );
    Ok(planes)
}
fn stroke(a: Point, b: Point, width: f64) -> Value {
    let length = distance(a, b).max(f64::MIN_POSITIVE);
    let side = (
        (a.1 - b.1) / length * width / 2.0,
        (b.0 - a.0) / length * width / 2.0,
    );
    json!([
        a.0 + side.0,
        a.1 + side.1,
        "L",
        a.0 - side.0,
        a.1 - side.1,
        b.0 - side.0,
        b.1 - side.1,
        b.0 + side.0,
        b.1 + side.1
    ])
}

/// `radiusMm` reaches the farthest edge along X or Y: a keepout test with it can report a pad
/// that is only close, never miss one that is inside.
fn pad_shape(pad: &Pad, layers: &Layers) -> Result<Value> {
    let size = |i: usize| number(pad.shape.get(i).context("cut-off pad shape")?);
    let kind = pad
        .shape
        .first()
        .and_then(Value::as_str)
        .context("missing pad shape")?;
    let reach = match kind {
        "POLYGON" => {
            let paths = pad.shape.get(1).context("cut-off pad shape")?;
            let paths = match paths.as_array().and_then(|p| p.first()) {
                Some(Value::Array(_)) => paths.as_array().cloned().unwrap_or_default(),
                _ => vec![paths.clone()],
            };
            let mut reach = 0.0_f64;
            for path in &paths {
                for p in outline(path, 1.0)?.0 {
                    reach = reach.max((p.0 - pad.x).abs()).max((p.1 - pad.y).abs());
                }
            }
            reach
        }
        _ => {
            let (w, h) = (size(1)? / 2.0, size(2)? / 2.0);
            let (sin, cos) = pad.rotation.to_radians().sin_cos();
            ((w * cos).abs() + (h * sin).abs()).max((w * sin).abs() + (h * cos).abs())
        }
    };
    Ok(
        json!({"ref":pad.component, "padNumber":pad.number, "net":net(&pad.net),
        "layer":layers.name(pad.layer)?, "xMm":mm(pad.x), "yMm":mm(pad.y), "shape":kind,
        "radiusMm":mm(reach)}),
    )
}
/// A pad under `placements`. Its size goes with it so a distance can be taken edge to edge (MFG-029);
/// a polygon pad has no single width and height and comes without them.
fn placed_pad(pad: &Pad, layers: &Layers) -> Result<Value> {
    let mut row = json!({"padNumber":pad.number, "net":pad.net,
        "layer":layers.name(pad.layer)?, "xMm":mm(pad.x), "yMm":mm(pad.y)});
    if matches!(
        pad.shape.first().and_then(Value::as_str),
        Some("RECT" | "OVAL" | "ELLIPSE")
    ) {
        let size = |i: usize| number(pad.shape.get(i).context("cut-off pad shape")?);
        row["widthMm"] = json!(mm(size(1)?));
        row["heightMm"] = json!(mm(size(2)?));
        row["rotation"] = json!(pad.rotation);
    }
    Ok(row)
}

/// Surface pads can carry a hole size too (the USB-C pads of testcase 1 do); only a pad on every
/// layer is drilled.
fn pad_hole(pad: &Pad) -> Result<Option<Value>> {
    let Some(hole) = pad.hole.as_ref().filter(|_| pad.layer == MULTI) else {
        return Ok(None);
    };
    let width = number(hole.get(1).context("cut-off pad hole")?)?;
    let offset = turn((pad.offset_x, pad.offset_y), pad.rotation);
    let mut row = json!({"kind":"pad", "ref":pad.component, "padNumber":pad.number, "net":pad.net,
        "plated":pad.plated, "xMm":mm(pad.x + offset.0), "yMm":mm(pad.y + offset.1),
        "holeMm":mm(width)});
    match hole.first().and_then(Value::as_str) {
        Some("ROUND") => {}
        Some("SLOT") => {
            row["lengthMm"] = json!(mm(number(hole.get(2).context("cut-off slot")?)?));
        }
        other => bail!("pad {} has an unsupported hole {other:?}", pad.number),
    }
    Ok(Some(row))
}

/// A fill on every layer removes board: a circle is drilled, anything else is milled.
fn drawn_cut(
    paths: &Value,
    place: &dyn Fn(Point) -> Point,
    name: Option<&str>,
    holes: &mut Vec<Value>,
    cutouts: &mut Vec<Value>,
) -> Result<()> {
    for path in paths.as_array().context("unreadable cutout")? {
        if path[0] == "CIRCLE" {
            let at = place((number(&path[1])?, number(&path[2])?));
            holes.push(
                json!({"kind":"drawn", "ref":name, "net":null, "plated":false,
                "xMm":mm(at.0), "yMm":mm(at.1), "holeMm":mm(2.0 * number(&path[3])?)}),
            );
        } else {
            let points = outline(path, 1.0)?
                .0
                .into_iter()
                .map(place)
                .collect::<Vec<_>>();
            cutouts.push(json!({"ref":name, "polygon":points_mm(&points)}));
        }
    }
    Ok(())
}

/// Where a part puts its footprint's points, proven on the part's own pads.
fn placement(
    design: &Value,
    name: &str,
    part: &Component,
    source: &DrawnCuts,
    pads: &[Pad],
) -> Result<impl Fn(Point) -> Point> {
    let row = &design["placements"][name];
    let value = |key: &str| {
        row[key]
            .as_f64()
            .with_context(|| format!("no {key} for {name}"))
    };
    let (x, y, rotation) = (value("x")?, value("y")?, value("rotation")?);
    let mirror = if row["layer"] == json!(BOTTOM) {
        -1.0
    } else {
        1.0
    };
    let place = move |p: Point| {
        let p = turn((p.0, p.1 * mirror), rotation);
        (x + p.0, y + p.1)
    };
    for pad in pads.iter().filter(|p| p.component.as_deref() == Some(name)) {
        let own = pad
            .id
            .strip_prefix(&part.id)
            .and_then(|id| source.pads.iter().find(|p| p.id == id))
            .with_context(|| format!("pad {name}.{} is not in its footprint", pad.number))?;
        let at = place((own.x, own.y));
        ensure!(
            distance(at, (pad.x, pad.y)) <= PAD_ROUNDING_MIL,
            "cannot place the drawn holes of {name}: its pads do not follow its position"
        );
    }
    Ok(place)
}

/// Joins the shapes on the outline layer. The largest contour is the board edge, the others are
/// cutouts; the size spans them all, as in the exported outline layer.
fn board_outline(
    edges: Vec<(Vec<Point>, bool)>,
    cutouts: &mut Vec<Value>,
    incomplete: &mut Vec<Value>,
) -> Value {
    if edges.is_empty() {
        incomplete.push(json!({"kind":"boardOutline", "detail":"the board has no outline"}));
        return Value::Null;
    }
    let (lo, hi) = bounds(edges.iter().flat_map(|(points, _)| points));
    let (mut contours, mut open): (Vec<_>, Vec<_>) =
        edges.into_iter().partition(|(_, closed)| *closed);
    while let Some((mut chain, _)) = open.pop() {
        loop {
            let end = chain[chain.len() - 1];
            if chain.len() > 3 && distance(chain[0], end) <= JOIN_MIL {
                chain.pop();
                contours.push((chain, true));
                break;
            }
            let next = open.iter().position(|(p, _)| {
                distance(p[0], end) <= JOIN_MIL || distance(p[p.len() - 1], end) <= JOIN_MIL
            });
            let Some(next) = next else {
                contours.push((chain, false));
                break;
            };
            let (mut points, _) = open.swap_remove(next);
            if distance(points[0], end) > JOIN_MIL {
                points.reverse();
            }
            chain.extend(points.into_iter().skip(1));
        }
    }
    let area = |points: &[Point]| {
        let next = points.iter().cycle().skip(1);
        let twice: f64 = points
            .iter()
            .zip(next)
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum();
        twice.abs()
    };
    contours.sort_by(|a, b| area(&b.0).total_cmp(&area(&a.0)));
    let closed = contours.iter().all(|(_, closed)| *closed);
    if !closed {
        incomplete
            .push(json!({"kind":"boardOutline", "detail":"the board outline does not close"}));
    }
    let mut contours = contours.into_iter().map(|(points, _)| points_mm(&points));
    let points = contours.next();
    cutouts.extend(contours.map(|polygon| json!({"ref":null, "polygon":polygon})));
    json!({"widthMm":mm(hi.0 - lo.0), "heightMm":mm(hi.1 - lo.1), "minXMm":mm(lo.0),
        "minYMm":mm(lo.1), "closed":closed, "points":points})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shapes drawn on 4.1.128 and read back; the expected values below come from the Gerber and
    /// drill files the editor exported from the same board (2026-12-22).
    fn board() -> (Value, Value) {
        let design = json!({
            "placements": {"J1": {"id":"j", "x":300, "y":600, "rotation":30, "layer":2}},
            "vias": {"v1": {"x":620, "y":900, "hole":12}}
        });
        let raw = json!({
            "copper": [{"id":1,"plane":false},{"id":2,"plane":false},{"id":15,"plane":false},{"id":16,"plane":false}],
            "layers": [{"id":1,"name":"Top Layer","color":"#ff0000"},{"id":56,"name":"Shell","color":null}],
            "components": {"J1": {"id":"j", "footprint":"USB-C", "footprintId":"f",
                "box":{"minX":200,"minY":400,"maxX":400,"maxY":700.5}}},
            "footprints": {"f": {"fills":[[["CIRCLE",-114.17,47.465,11.811]]],
                "pads":[{"id":"e27","x":-68.9,"y":97.405},{"id":"e28","x":-49.21,"y":97.405}]}},
            "pads": [
                pad("je27", "B8", 2, 289.0, 481.2, json!({"ref":"J1","rotation":30,"hole":["ROUND",14.17]})),
                pad("je28", "A5", 2, 306.1, 491.0, json!({"ref":"J1","rotation":30,"net":null})),
                pad("n", "1", 12, 60.0, 700.0, json!({"hole":["ROUND",50],"plated":false,"net":null})),
                pad("s", "2", 12, 60.0, 850.0, json!({"rotation":30,"hole":["SLOT",30,60]})),
                pad("o", "3", 12, 60.0, 1000.0, json!({"rotation":90,"hole":["ROUND",20],"offsetX":15}))
            ],
            "tracks": [
                {"kind":"line","id":"e","net":null,"layer":11,"width":10,"path":[0,0,"L",0,1200,2000,1200,2000,0,0,0]},
                {"kind":"arc","id":"t1","net":"LED_A","layer":1,"width":8,"path":[1500,1000,"ARC",90,1600,1100]},
                {"kind":"line","id":"t2","net":"LED_A","layer":16,"width":8,"path":[1500,900,"L",1600,900]}
            ],
            "fills": [
                {"id":"f","net":null,"layer":12,"paths":[["R",1300,1150,200,60,0,0]]},
                {"id":"f","net":null,"layer":12,"paths":[["CIRCLE",1700,1100,30]]},
                {"id":"f","net":"GND","layer":1,"paths":[["R",1300,1000,200,60,30,10]]}
            ],
            "pours": [{"id":"p","net":"GND","layer":2,"name":"GND2","paths":[[20,20,"L",20,1180,1980,1180,1980,20,20,20]]}],
            "poured": [{"pour":"p","layer":2,"fills":[
                {"solid":true,"width":0,"paths":[
                    [2.4,117.6,"L",197.6,117.6,197.6,2.4,2.4,2.4,2.4,117.6],
                    [172,100.41,"ARC",90,171.59,100,"L",171.59,20,180,20,180,100.41,172,100.41]]},
                {"solid":false,"width":1,"paths":[[12.966,12,"L",15.566,12]]}]}],
            "regions": [{"id":"r","layer":12,"rules":[6,5,7],"name":"ANT","paths":[[1720,200,"L",1720,1000,2000,1000,2000,200,1720,200]]}],
            "vias": [{"id":"v1","net":"GND","x":620,"y":900,"hole":12,"diameter":24,"blind":false}]
        });
        (design, raw)
    }
    fn pad(id: &str, number: &str, layer: u32, x: f64, y: f64, more: Value) -> Value {
        let mut pad = json!({"id":id, "ref":null, "number":number, "net":"GND", "layer":layer,
            "x":x, "y":y, "rotation":0, "shape":["RECT",20,60,0], "hole":null, "offsetX":0,
            "offsetY":0, "plated":true});
        for (key, value) in more.as_object().unwrap() {
            pad[key] = value.clone();
        }
        pad
    }
    fn at(row: &Value) -> Point {
        (row["xMm"].as_f64().unwrap(), row["yMm"].as_f64().unwrap())
    }
    fn near(a: Point, b: Point) -> bool {
        distance(a, b) < 0.003
    }
    fn failure(design: &Value, raw: Value) -> String {
        match convert(design, raw) {
            Ok(_) => String::new(),
            Err(e) => format!("{e:#}"),
        }
    }

    #[test]
    fn holes_and_cutouts_match_the_exported_drill_and_outline_files() {
        let (design, raw) = board();
        let made = convert(&design, raw).unwrap();
        let holes = made.snapshot["holes"].as_array().unwrap();
        for (x, y, size, length) in [
            (15.748, 22.86, 0.3048, None),
            (1.524, 17.78, 1.27, None),
            (1.524, 21.59, 0.762, Some(1.524)),
            (1.524, 25.781, 0.508, None),
            (43.18, 27.94, 1.524, None),
            (5.7114, 12.74595, 0.6, None),
        ] {
            let hole = holes.iter().find(|h| near(at(h), (x, y)));
            let hole = hole.unwrap_or_else(|| panic!("no hole at {x}, {y}: {holes:?}"));
            assert!(
                (hole["holeMm"].as_f64().unwrap() - size).abs() < 0.0005,
                "{hole}"
            );
            assert_eq!(
                hole.get("lengthMm").and_then(Value::as_f64),
                length,
                "{hole}"
            );
        }
        // The surface pad B8 has a hole size of its own and is not drilled.
        assert_eq!(holes.len(), 6, "{holes:?}");
        let plated = holes.iter().filter(|h| h["plated"] == true).count();
        assert_eq!(plated, 3, "{holes:?}");
        let cut = &made.snapshot["cutouts"];
        assert_eq!(cut.as_array().unwrap().len(), 1);
        let corners = cut[0]["polygon"].as_array().unwrap();
        for corner in [
            (33.02, 27.686),
            (33.02, 29.21),
            (38.1, 29.21),
            (38.1, 27.686),
        ] {
            assert!(corners.iter().any(|p| near(at(p), corner)), "{corners:?}");
        }
    }

    #[test]
    fn copper_matches_the_exported_layers() {
        let (design, raw) = board();
        let pcb = convert(&design, raw).unwrap().pcb;
        let planes = pcb["planes"].as_array().unwrap();
        // A rounded rectangle turned by 30 degrees about its top-left corner, in mil.
        let fill = planes.iter().find(|p| p["layer"] == "TOP").unwrap()["polygon"]
            .as_array()
            .unwrap();
        for (x, y) in [
            (1325.0, 956.7),
            (1305.0, 991.3),
            (1308.7, 1005.0),
            (1464.5, 1095.0),
            (1478.2, 1091.3),
            (1498.2, 1056.7),
            (1494.5, 1043.0),
            (1338.7, 953.0),
        ] {
            assert!(
                fill.iter().any(|p| near(at(p), (x * 0.0254, y * 0.0254))),
                "{x} {y} {fill:?}"
            );
        }
        // The arc bends about (1500, 1100), counter-clockwise: right of and below that centre.
        let bend = pcb["traces"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["layer"] == "TOP")
            .map(|t| (t["x2Mm"].as_f64().unwrap(), t["y2Mm"].as_f64().unwrap()))
            .collect::<Vec<_>>();
        assert!(bend.len() >= 6, "{bend:?}");
        for p in &bend {
            assert!((distance(*p, (38.1, 27.94)) - 2.54).abs() < 0.001, "{p:?}");
            assert!(p.0 > 38.1 && p.1 <= 27.94, "{p:?}");
        }
        // Poured copper comes in tens of mils; its second contour is a void, its stroke a spoke.
        let poured = planes
            .iter()
            .filter(|p| p["layer"] == "BOTTOM")
            .collect::<Vec<_>>();
        assert_eq!(poured.len(), 2, "{poured:?}");
        assert_eq!(
            poured[0]["polygon"][0],
            json!({"xMm":0.6096, "yMm":29.8704})
        );
        assert_eq!(poured[0]["voids"].as_array().unwrap().len(), 1);
        let spoke = poured[1]["polygon"].as_array().unwrap();
        assert!(near(at(&spoke[0]), (3.2934, 3.175)), "{spoke:?}");
        assert_eq!(
            pcb["keepouts"][0]["rules"],
            json!(["noFills", "noWires", "noPours"])
        );
        assert_eq!(pcb["keepouts"][0]["layer"], "MULTI");
        assert_eq!(pcb["incomplete"], json!([]));
        // What `jlceda_apply_pcb` can remove one by one.
        let ids = |list: &str| -> std::collections::BTreeSet<_> {
            let rows = pcb[list].as_array().unwrap().iter();
            rows.map(|row| row["id"].as_str().unwrap()).collect()
        };
        assert_eq!(ids("traces"), ["t1", "t2"].into());
        assert_eq!(ids("planes"), ["f", "p"].into());
        assert_eq!(
            (ids("vias"), ids("keepouts")),
            (["v1"].into(), ["r"].into())
        );
    }

    #[test]
    fn the_snapshot_keeps_the_plain_read_and_adds_to_it() {
        let (design, raw) = board();
        let made = convert(&design, raw).unwrap();
        let row = &made.snapshot["placements"]["J1"];
        for key in ["id", "x", "y", "rotation", "layer"] {
            assert_eq!(row[key], design["placements"]["J1"][key]);
        }
        assert_eq!(row["footprint"], "USB-C");
        assert_eq!(
            row["box"],
            json!({"minXMm":5.08,"minYMm":10.16,"maxXMm":10.16,"maxYMm":17.7927})
        );
        assert_eq!(
            made.snapshot["layers"],
            json!([{"id":1,"name":"Top Layer","color":"#ff0000"},{"id":56,"name":"Shell","color":null}])
        );
        assert_eq!(row["pads"][0]["padNumber"], "B8");
        for placed in row["pads"].as_array().unwrap() {
            let flat = made.pcb["pads"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["ref"] == "J1" && p["padNumber"] == placed["padNumber"])
                .unwrap();
            assert_eq!(
                placed["widthMm"].is_number(),
                flat["shape"] != "POLYGON",
                "{placed}"
            );
            assert_eq!(
                placed["heightMm"].is_number(),
                placed["rotation"].is_number()
            );
        }
        assert_eq!(row["pads"][1]["net"], Value::Null);
        assert_eq!(
            made.snapshot["vias"]["v1"],
            json!({"x":620,"y":900,"hole":12,"net":"GND","diameter":24.0})
        );
        assert_eq!(made.snapshot["layerCount"], 4);
        assert_eq!(made.snapshot["coordUnit"], "mil");
        let outline = &made.snapshot["boardOutline"];
        assert_eq!(
            (&outline["widthMm"], &outline["heightMm"]),
            (&json!(50.8), &json!(30.48))
        );
        assert_eq!(outline["closed"], true);
        // Copper without a net must not read as a ground reference.
        assert_eq!(made.pcb["pads"][2]["net"], "N/C");
        assert_eq!(made.snapshot["holes"][1]["net"], Value::Null);
        assert_eq!(
            made.pcb["traces"].as_array().unwrap().last().unwrap()["layer"],
            "IN2"
        );
    }

    #[test]
    fn what_the_files_lack_is_listed() {
        let (design, mut raw) = board();
        raw["copper"][2]["plane"] = json!(true);
        raw["poured"] = json!([]);
        raw["tracks"].as_array_mut().unwrap().remove(0);
        let made = convert(&design, raw).unwrap();
        let kinds = made.pcb["incomplete"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["kind"].as_str().unwrap());
        assert_eq!(
            kinds.collect::<Vec<_>>(),
            ["planeLayer", "unpouredCopper", "boardOutline"]
        );
        assert_eq!(made.snapshot["incomplete"], made.pcb["incomplete"]);
        assert_eq!(made.snapshot["boardOutline"], Value::Null);
    }

    #[test]
    fn an_outline_of_loose_lines_is_joined_or_called_open() {
        let line = |a: [f64; 2], b: [f64; 2]| json!({"kind":"line","id":"e","net":null,"layer":11,"width":10,"path":[a[0],a[1],"L",b[0],b[1]]});
        let edges = [
            line([0.0, 0.0], [100.0, 0.0]),
            line([100.0, 50.0], [0.0, 50.0]),
            line([100.0, 50.0], [100.0, 0.0]),
            line([0.0, 50.0], [0.0, 0.0]),
        ];
        let hole = json!({"kind":"line","id":"e","net":null,"layer":11,"width":10,"path":["CIRCLE",50,25,10]});
        let (design, mut raw) = board();
        raw["fills"] = json!([]);
        raw["tracks"] = json!([hole, edges[0], edges[1], edges[2], edges[3]]);
        let made = convert(&design, raw.clone()).unwrap().snapshot;
        assert_eq!(made["boardOutline"]["closed"], true);
        assert_eq!(made["boardOutline"]["points"].as_array().unwrap().len(), 4);
        assert_eq!(made["cutouts"].as_array().unwrap().len(), 1);
        raw["tracks"].as_array_mut().unwrap().pop();
        let made = convert(&design, raw).unwrap().snapshot;
        assert_eq!(made["boardOutline"]["closed"], false);
        assert_eq!(made["incomplete"][0]["kind"], "boardOutline");
        assert_eq!(made["boardOutline"]["widthMm"], 2.54);
    }

    #[test]
    fn unexpected_geometry_is_refused_not_guessed() {
        let (design, raw) = board();
        for (path, value, message) in [
            ("/pads/0/x", json!(290.0), "pads do not follow its position"),
            ("/pads/0/id", json!("je99"), "not in its footprint"),
            ("/poured/0/fills/0/paths/0/2", json!("L"), ""),
            (
                "/poured/0/fills/0/paths/0/3",
                json!(1976.0),
                "lies outside its pour outline",
            ),
            (
                "/poured/0/fills/0/paths/0/0",
                json!(-2.0),
                "lies outside its pour outline",
            ),
            (
                "/poured/0/fills/0/paths/0/6",
                json!(-2.0),
                "lies outside its pour outline",
            ),
            (
                "/poured/0/fills/0/paths/0/1",
                json!(119.0),
                "lies outside its pour outline",
            ),
            ("/poured/0/pour", json!("q"), "without its pour"),
            ("/copper/3/id", json!(17), "unexpected copper layers"),
            ("/tracks/1/layer", json!(17), "unexpected layer 17"),
            (
                "/tracks/1/path/2",
                json!("SPLINE"),
                "unknown outline command",
            ),
            (
                "/tracks/1/path/2",
                json!("C"),
                "near (1500.0, 1000.0) mil has a Bezier curve",
            ),
            ("/tracks/1/path/3", json!(360), "unreadable arc"),
            ("/pads/2/hole/0", json!("ROUND_RECT"), "unsupported hole"),
            ("/regions/0/rules/0", json!(4), "unknown region rule 4"),
            ("/pads/2/x", json!(null), "unexpected board geometry"),
        ] {
            let mut raw = raw.clone();
            *raw.pointer_mut(path).unwrap() = value;
            let found = failure(&design, raw);
            assert_eq!(found.is_empty(), message.is_empty(), "{path}: {found}");
            assert!(found.contains(message), "{path}: {found}");
        }
    }
}
