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
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

type Point = (f64, f64);
/// An outside contour and the voids in it.
type Island = (Vec<Point>, Vec<Vec<Point>>);

const TOP: u32 = 1;
const BOTTOM: u32 = 2;
const EDGE: u32 = 11;
const MULTI: u32 = 12;
const INNER_1: u32 = 15;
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
struct Raw {
    copper: Vec<Copper>,
    components: BTreeMap<String, Component>,
    footprints: BTreeMap<String, Option<DrawnCuts>>,
    pads: Vec<Pad>,
    tracks: Vec<Track>,
    fills: Vec<Fill>,
    pours: Vec<Pour>,
    poured: Vec<Poured>,
    regions: Vec<Region>,
    vias: Vec<Via>,
}
#[derive(Deserialize)]
struct Copper {
    id: u32,
    plane: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Component {
    id: String,
    footprint: String,
    footprint_id: String,
}
#[derive(Deserialize)]
struct DrawnCuts {
    fills: Vec<Value>,
    pads: Vec<FootprintPad>,
}
#[derive(Deserialize)]
struct FootprintPad {
    id: String,
    x: f64,
    y: f64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pad {
    id: String,
    #[serde(rename = "ref")]
    component: Option<String>,
    number: String,
    net: Option<String>,
    layer: u32,
    x: f64,
    y: f64,
    rotation: f64,
    shape: Vec<Value>,
    hole: Option<Vec<Value>>,
    offset_x: f64,
    offset_y: f64,
    plated: bool,
}
#[derive(Deserialize)]
struct Track {
    net: Option<String>,
    layer: u32,
    width: f64,
    path: Value,
}
#[derive(Deserialize)]
struct Fill {
    net: Option<String>,
    layer: u32,
    paths: Vec<Value>,
}
#[derive(Deserialize)]
struct Pour {
    id: String,
    net: Option<String>,
    layer: u32,
    name: Option<String>,
    paths: Vec<Value>,
}
#[derive(Deserialize)]
struct Poured {
    pour: String,
    layer: u32,
    fills: Vec<PouredFill>,
}
#[derive(Deserialize)]
struct PouredFill {
    paths: Vec<Value>,
    solid: bool,
    width: f64,
}
#[derive(Deserialize)]
struct Region {
    layer: u32,
    rules: Vec<u32>,
    name: Option<String>,
    paths: Vec<Value>,
}
#[derive(Deserialize)]
struct Via {
    id: String,
    net: Option<String>,
    x: f64,
    y: f64,
    hole: f64,
    diameter: f64,
    blind: bool,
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
                traces.push(json!({"net":net(&track.net), "layer":layer,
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
                .push(json!({"padNumber":pad.number, "net":pad.net,
                "layer":layers.name(pad.layer)?, "xMm":mm(pad.x), "yMm":mm(pad.y)}));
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
                json!({"layer":layers.name(region.layer)?, "name":region.name,
                "rules":region.rules.iter().map(|r| rule(*r)).collect::<Result<Vec<_>>>()?,
                "polygons":polygons(&region.paths)?}),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let vias = raw
        .vias
        .iter()
        .map(|v| {
            json!({"net":net(&v.net), "xMm":mm(v.x), "yMm":mm(v.y), "holeMm":mm(v.hole),
                "outerDiameterMm":mm(v.diameter), "blind":v.blind})
        })
        .collect::<Vec<_>>();

    let mut snapshot = design.clone();
    for (name, part) in &raw.components {
        let row = object(&mut snapshot["placements"][name])
            .with_context(|| format!("{name} is not in the snapshot"))?;
        row.insert("footprint".into(), json!(part.footprint));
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
struct Layers(u32);
impl Layers {
    fn new(copper: &[Copper]) -> Result<Self> {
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
    fn name(&self, id: u32) -> Result<String> {
        Ok(match id {
            TOP => "TOP".into(),
            BOTTOM => "BOTTOM".into(),
            MULTI => "MULTI".into(),
            id if (INNER_1..INNER_1 + self.0).contains(&id) => format!("IN{}", id - INNER_1 + 1),
            id => bail!("copper shape on unexpected layer {id}"),
        })
    }
}

fn rule(id: u32) -> Result<&'static str> {
    Ok(match id {
        2 => "noComponents",
        5 => "noWires",
        6 => "noFills",
        7 => "noPours",
        8 => "noInnerPlanes",
        9 => "ownRules",
        _ => bail!("unknown region rule {id}"),
    })
}

/// Millimetres to 0.1 µm; `+ 0.0` turns -0 into 0.
fn mm(mil: f64) -> f64 {
    (mil * 0.0254 * 1e4).round() / 1e4 + 0.0
}
fn distance(a: Point, b: Point) -> f64 {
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
fn outline(source: &Value, unit: f64) -> Result<(Vec<Point>, bool)> {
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
            "C" => {
                let v = numbers(at, 6)?;
                const STEPS: u32 = 16;
                for i in 1..=STEPS {
                    let t = f64::from(i) / f64::from(STEPS);
                    let mix = |p0: f64, p1: f64, p2: f64, p3: f64| {
                        let u = 1.0 - t;
                        u * u * u * p0
                            + 3.0 * u * u * t * p1
                            + 3.0 * u * t * t * p2
                            + t * t * t * p3
                    };
                    points.push((mix(from.0, v[0], v[2], v[4]), mix(from.1, v[1], v[3], v[5])));
                }
                at += 6;
            }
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
    let mut add = |name: &Option<String>, layer: &str, paths: &[Value], unit: f64| -> Result<()> {
        for (edge, voids) in islands(paths, unit)? {
            planes.push(
                json!({"net":net(name), "layer":layer, "polygon":points_mm(&edge),
                "voids":voids.iter().map(|v| json!({"polygon":points_mm(v)})).collect::<Vec<_>>()}),
            );
        }
        Ok(())
    };
    for fill in raw.fills.iter().filter(|f| f.layer != MULTI) {
        add(&fill.net, &layers.name(fill.layer)?, &fill.paths, 1.0)?;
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
                            &pour.net,
                            &layer,
                            &[stroke(pair[0], pair[1], fill.width * POURED_UNIT_MIL)],
                            1.0,
                        )?;
                    }
                }
            }
            if fill.solid {
                add(&pour.net, &layer, &fill.paths, POURED_UNIT_MIL)?;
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
