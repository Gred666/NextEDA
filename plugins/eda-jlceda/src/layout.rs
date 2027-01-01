//! A PCB layout edit: checked against the board as it is, turned into editor calls, and compared
//! with the board read back after a reopen. `arrange` runs it.
//!
//! Measured on 4.1.128, and the reason the checks are what they are:
//! - the editor takes any net name for a track or via, so an unknown one is refused here;
//! - it splits tracks where they meet, lets a wider track swallow a narrower one on the same net,
//!   and drops a piece that is very short or lies inside the round end of another, so copper is
//!   compared by what it covers, not track by track;
//! - deleting an ID that does not exist answers `true`, so only IDs read from the board are sent;
//! - creating any shape with a Bezier curve hangs it, so a path is straight lines only.
use crate::geometry::{
    BOTTOM, EDGE, INNER_1, Layers, MULTI, Point, REGION_RULES, Raw, TOP, Track, TrackKind,
    distance, outline,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Parts, track pieces, vias, areas and deletions one edit may hold.
pub(crate) const MAX_ITEMS: usize = 3000;
/// The canvas works in mil; 100 000 mil is 2.54 m.
const FAR_MIL: f64 = 100_000.0;
/// A saved coordinate keeps four decimals.
const SAME_MIL: f64 = 0.01;
/// Saving drops a track piece up to this long; one of 0.15 mil stays (see PITFALLS/eda.md).
const SLIVER_MIL: f64 = 0.1;
/// Rule tables pass through mil on the way to the file.
const SAME_MM: f64 = 0.0005;
/// Two violations between the same things this close together are one violation.
const SAME_SPOT_MIL: f64 = 20.0;

const UNCONNECTED: &str = "No Connection";

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct LayoutEdit {
    pub update_from_schematic: bool,
    pub layer_count: Option<u32>,
    pub outline: Option<BoardShape>,
    pub remove: Removal,
    pub net_classes: Vec<NetClass>,
    pub parts: Vec<PartPose>,
    pub keepouts: Vec<Keepout>,
    pub tracks: Vec<TrackPath>,
    pub vias: Vec<ViaSpot>,
    pub pours: Vec<PourArea>,
}

/// Either a rectangle `[x, y, width, height]` from its lower left corner, or corner points.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct BoardShape {
    pub rect: Option<[f64; 4]>,
    pub radius: f64,
    pub points: Option<Vec<PathPoint>>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Removal {
    /// Every track and via on these nets.
    pub nets: Vec<String>,
    /// Single tracks, vias, pours, fills and keepouts.
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetClass {
    pub name: String,
    pub nets: Vec<String>,
    pub min_track_width: Option<f64>,
    pub track_width: Option<f64>,
    pub clearance: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartPose {
    pub designator: String,
    pub x: f64,
    pub y: f64,
    pub rotation: Option<f64>,
    pub side: Option<Side>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Keepout {
    pub layer: String,
    pub path: Vec<PathPoint>,
    pub rules: Vec<String>,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrackPath {
    pub net: String,
    pub layer: String,
    pub width: f64,
    pub path: Vec<PathPoint>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViaSpot {
    pub net: String,
    pub x: f64,
    pub y: f64,
    pub hole: f64,
    pub diameter: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PourArea {
    pub net: String,
    pub layer: String,
    pub path: Vec<PathPoint>,
    #[serde(default)]
    pub name: String,
}

/// Anything but `[x, y]` is kept so that the refusal can say what is wrong with it.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum PathPoint {
    At([f64; 2]),
    Other(Value),
}

/// The board as `layout.js` read it.
pub(crate) struct Board {
    /// The whole readback, to prove that a board put back is the one it was.
    state: Value,
    shapes: Raw,
    layout: Layout,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Layout {
    classes: BTreeMap<String, ClassRow>,
    track_rules: BTreeMap<String, Value>,
    spacing_rules: BTreeMap<String, Value>,
    /// Parts of the schematic page, and whether they belong on the PCB.
    page_parts: BTreeMap<String, bool>,
    ratlines: Vec<Value>,
    drc: Vec<Violation>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct ClassRow {
    nets: Vec<String>,
    track: Option<String>,
    spacing: Option<String>,
    /// Every net of the class uses the rules of the class.
    uniform: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct Violation {
    rule: Option<String>,
    error: String,
    #[serde(default)]
    layers: Vec<u32>,
    position: Option<Spot>,
    ids: [Option<String>; 2],
    types: [Option<String>; 2],
    distance: Option<f64>,
    required: Option<f64>,
}
#[derive(Debug, Clone, Copy, Deserialize)]
struct Spot {
    x: f64,
    y: f64,
}

/// A straight piece of a track; an arc is a row of short ones.
#[derive(Debug, Clone, PartialEq)]
struct Segment {
    net: String,
    layer: u32,
    width: f64,
    from: Point,
    to: Point,
}

/// A closed area, with whatever else must match in `tag`.
#[derive(Debug, Clone)]
struct Shape {
    tag: String,
    rings: Vec<Vec<Point>>,
}

#[derive(Debug, Clone, PartialEq)]
struct Hole {
    net: String,
    at: Point,
    hole: f64,
    diameter: f64,
}

/// What a part must look like afterwards; `None` leaves it to the editor.
#[derive(Debug, Clone, Copy, Default)]
struct Pose {
    /// Updating from the schematic may take a part away that is only on the PCB.
    optional: bool,
    at: Option<Point>,
    rotation: Option<f64>,
    layer: Option<u32>,
}

/// The copper and areas of one board, or what they must become.
#[derive(Default)]
struct Drawn {
    segments: Vec<Segment>,
    /// Fills, pours, regions and the board outline.
    shapes: Vec<Shape>,
    vias: Vec<Hole>,
}

pub(crate) struct Plan {
    script: Value,
    items: usize,
    layers: usize,
    parts: BTreeMap<String, Pose>,
    /// Nets of the netlist the board must have.
    nets: Value,
    drawn: Drawn,
    classes: BTreeMap<String, ClassRow>,
    rules: Vec<NetClass>,
}

impl Board {
    pub(crate) fn parse(state: Value) -> Result<Self> {
        crate::actions::check_tables(&state["design"])?;
        let shapes = Raw::deserialize(&state["geometry"]).context("unexpected board geometry")?;
        let layout = Layout::deserialize(&state["layout"]).context("unexpected layout state")?;
        Layers::new(&shapes.copper)?;
        Ok(Self {
            state,
            shapes,
            layout,
        })
    }

    /// The snapshot `jlceda_read_board` returns.
    pub(crate) fn design(&self) -> &Value {
        &self.state["design"]
    }

    fn drawn(&self, keep: impl Fn(&str) -> bool) -> Result<Drawn> {
        let mut drawn = Drawn::default();
        for track in self.shapes.tracks.iter().filter(|t| keep(&t.id)) {
            drawn.add_track(track)?;
        }
        let areas = |paths: &[Value]| {
            paths
                .iter()
                .map(|p| Ok(outline(p, 1.0)?.0))
                .collect::<Result<Vec<_>>>()
        };
        let name = |net: &Option<String>| net.clone().unwrap_or_default();
        for fill in self.shapes.fills.iter().filter(|f| keep(&f.id)) {
            drawn.shapes.push(Shape {
                tag: format!("fill {} on layer {}", name(&fill.net), fill.layer),
                rings: areas(&fill.paths)?,
            });
        }
        for pour in self.shapes.pours.iter().filter(|p| keep(&p.id)) {
            drawn.shapes.push(Shape {
                tag: pour_tag(&name(&pour.net), pour.layer),
                rings: areas(&pour.paths)?,
            });
        }
        for region in self.shapes.regions.iter().filter(|r| keep(&r.id)) {
            drawn.shapes.push(Shape {
                tag: region_tag(region.layer, &region.rules),
                rings: areas(&region.paths)?,
            });
        }
        for via in self.shapes.vias.iter().filter(|v| keep(&v.id)) {
            drawn.vias.push(Hole {
                net: name(&via.net),
                at: (via.x, via.y),
                hole: via.hole,
                diameter: via.diameter,
            });
        }
        Ok(drawn)
    }

    /// Names a DRC object can be recognised by after its primitive was split or made again.
    fn labels(&self) -> BTreeMap<&str, String> {
        let mut labels = BTreeMap::new();
        let net = |net: &Option<String>| net.clone().unwrap_or_else(|| "no net".into());
        for pad in &self.shapes.pads {
            let name = match &pad.component {
                Some(part) => format!("{part}.{}", pad.number),
                None => format!("free pad {}", pad.number),
            };
            labels.insert(pad.id.as_str(), format!("{name} ({})", net(&pad.net)));
        }
        for track in &self.shapes.tracks {
            labels.insert(&track.id, format!("track {}", net(&track.net)));
        }
        for via in &self.shapes.vias {
            labels.insert(&via.id, format!("via {}", net(&via.net)));
        }
        for fill in &self.shapes.fills {
            labels.insert(&fill.id, format!("fill {}", net(&fill.net)));
        }
        for (name, part) in &self.shapes.components {
            labels.insert(&part.id, format!("part {name}"));
        }
        labels
    }

    /// DRC violations other than missing connections, which `unrouted` counts.
    pub(crate) fn violations(&self) -> usize {
        let found = self.layout.drc.iter();
        found.filter(|v| v.error != UNCONNECTED).count()
    }

    /// Rule violations `self` has and `before` did not. Missing connections are not among them:
    /// a board being laid out always has some.
    pub(crate) fn new_violations(&self, before: &Self) -> Result<Vec<Value>> {
        let layers = Layers::new(&self.shapes.copper)?;
        let (labels, old_labels) = (self.labels(), before.labels());
        let mut known = before
            .layout
            .drc
            .iter()
            .map(|v| Some((v, v.objects(&old_labels))))
            .collect::<Vec<_>>();
        let mut new = vec![];
        let found = self.layout.drc.iter();
        for violation in found.filter(|v| v.error != UNCONNECTED) {
            let objects = violation.objects(&labels);
            let same = known.iter_mut().find(|old| {
                old.as_ref()
                    .is_some_and(|(v, names)| violation.repeats(&objects, v, names))
            });
            if let Some(old) = same {
                *old = None;
                continue;
            }
            // The editor gives the two distances in units of 10 mil, positions in mil.
            let round = |v: f64| (v * 1e3).round() / 1e3;
            let mil = |v: Option<f64>| v.map(|v| round(v * 10.0));
            new.push(json!({
                "rule": violation.rule,
                "error": violation.error,
                "layers": violation.layers.iter()
                    .map(|id| layers.name(*id).unwrap_or_else(|_| id.to_string()))
                    .collect::<Vec<_>>(),
                "position": violation.position.map(|p| [round(p.x), round(p.y)]),
                "objects": objects,
                "ids": violation.ids,
                "distanceMil": mil(violation.distance),
                "requiredMil": mil(violation.required),
            }));
        }
        Ok(new)
    }

    pub(crate) fn unrouted(&self) -> Value {
        unrouted(&self.layout.ratlines)
    }

    pub(crate) fn counts(&self) -> Value {
        let tracks = self.shapes.tracks.iter().filter(|t| t.layer != EDGE);
        json!({"layers": self.shapes.copper.len(), "tracks": tracks.count(),
            "vias": self.shapes.vias.len(), "pours": self.shapes.pours.len(),
            "keepouts": self.shapes.regions.len()})
    }

    pub(crate) fn warnings(&self) -> Result<Vec<String>> {
        let empty = self.empty_pours()?.into_iter();
        let warn = |(net, on)| format!("the {net} pour on {on} has no copper");
        Ok(empty.map(warn).collect())
    }

    /// Net and layer of each pour that came out empty, for example because nothing of its net lies
    /// inside it.
    pub(crate) fn empty_pours(&self) -> Result<Vec<(String, String)>> {
        let layers = Layers::new(&self.shapes.copper)?;
        let copper = |id: &str| {
            let mut poured = self.shapes.poured.iter();
            poured.any(|p| p.pour == id && !p.fills.is_empty())
        };
        self.shapes
            .pours
            .iter()
            .filter(|p| !copper(&p.id))
            .map(|p| {
                let net = p.net.as_deref().unwrap_or("netless");
                Ok((net.to_owned(), layers.name(p.layer)?.to_string()))
            })
            .collect()
    }

    /// Parts an update from the schematic puts on the PCB. `parts` is one schematic page; the
    /// netlist covers all of them and leaves out parts that stay off the PCB.
    fn schematic_parts(&self) -> BTreeSet<String> {
        let nets = self.design()["nets"].as_object();
        let pins = nets.into_iter().flat_map(|n| n.values());
        let wired = pins
            .flat_map(|pins| pins.as_array().into_iter().flatten())
            .filter_map(|pin| Some(pin.as_str()?.split_once('.')?.0.to_owned()));
        let page = self.layout.page_parts.iter();
        wired
            .chain(page.filter(|(_, on)| **on).map(|(name, _)| name.clone()))
            .collect()
    }

    fn names(&self, table: &str) -> BTreeSet<&str> {
        let table = self.design()[table].as_object();
        table
            .into_iter()
            .flatten()
            .map(|(k, _)| k.as_str())
            .collect()
    }
}

/// How many connections are left, and on which nets.
pub(crate) fn unrouted(ratlines: &[Value]) -> Value {
    let mut nets = BTreeMap::<&str, usize>::new();
    for line in ratlines {
        *nets.entry(line["net"].as_str().unwrap_or("")).or_default() += 1;
    }
    json!({"connections": ratlines.len(), "nets": nets})
}

impl Violation {
    fn objects(&self, labels: &BTreeMap<&str, String>) -> Vec<String> {
        let name = |(id, kind): (&Option<String>, &Option<String>)| {
            let label = id.as_deref().and_then(|id| labels.get(id)).cloned();
            label.or_else(|| kind.clone())
        };
        let mut objects = self
            .ids
            .iter()
            .zip(&self.types)
            .filter_map(name)
            .collect::<Vec<_>>();
        objects.sort();
        objects
    }

    /// Whether this is the violation `old` was. Two parts or their pads are the same pair wherever
    /// the part went; anything else must also be at the same spot.
    fn repeats(&self, objects: &[String], old: &Self, old_objects: &[String]) -> bool {
        let of_part = |name: &String| {
            let first = name.split(' ').next().unwrap_or_default();
            first == "part" || first.contains('.')
        };
        let pair = objects.len() == 2 && objects.iter().all(of_part);
        let near = match (self.position, old.position) {
            (Some(a), Some(b)) => distance((a.x, a.y), (b.x, b.y)) <= SAME_SPOT_MIL,
            (None, None) => true,
            _ => false,
        };
        self.rule == old.rule
            && self.error == old.error
            && self.layers == old.layers
            && objects == old_objects
            && (near || pair)
    }
}

fn pour_tag(net: &str, layer: u32) -> String {
    format!("pour {net} on layer {layer}")
}
fn region_tag(layer: u32, rules: &[u32]) -> String {
    let rules: BTreeSet<_> = rules.iter().collect();
    format!("keepout {rules:?} on layer {layer}")
}

impl Drawn {
    fn add_track(&mut self, track: &Track) -> Result<()> {
        let net = track.net.clone().unwrap_or_default();
        let (points, closed) = outline(&track.path, 1.0)?;
        if track.layer == EDGE {
            self.shapes.push(Shape {
                tag: "board outline".into(),
                rings: vec![points],
            });
            return Ok(());
        }
        let last = closed.then(|| (points[points.len() - 1], points[0]));
        let pieces = points.windows(2).map(|p| (p[0], p[1])).chain(last);
        self.segments.extend(pieces.map(|(from, to)| Segment {
            net: net.clone(),
            layer: track.layer,
            width: track.width,
            from,
            to,
        }));
        Ok(())
    }

    /// What of `self` is missing in `found` and what `found` has beyond it.
    fn differences(&self, found: &Self) -> Vec<String> {
        let mut differences = vec![];
        let mut segments = |of: Vec<&Segment>, what: &str| {
            for piece in of {
                differences.push(format!(
                    "{what} track {} {} mil wide on layer {} from {:?} to {:?}",
                    piece.net, piece.width, piece.layer, piece.from, piece.to
                ));
            }
        };
        let asked = self.segments.iter();
        segments(
            asked.filter(|s| !s.held(&found.segments)).collect(),
            "missing",
        );
        let there = found.segments.iter();
        segments(
            there.filter(|s| !s.drawn_by(&self.segments)).collect(),
            "unexpected",
        );
        let mut left = |what: &str, items: Vec<String>| {
            differences.extend(items.into_iter().map(|item| format!("{what} {item}")));
        };
        let (missing, extra) = unmatched(&self.shapes, &found.shapes, Shape::same);
        let describe = |shape: &Shape| {
            let start = shape.rings.first().and_then(|r| r.first());
            format!("{} near {:?}", shape.tag, start.unwrap_or(&(0.0, 0.0)))
        };
        left("missing", missing.into_iter().map(describe).collect());
        left("unexpected", extra.into_iter().map(describe).collect());
        let (missing, extra) = unmatched(&self.vias, &found.vias, Hole::same);
        let describe = |via: &Hole| {
            format!(
                "via {} {}/{} mil at {:?}",
                via.net, via.hole, via.diameter, via.at
            )
        };
        left("missing", missing.into_iter().map(describe).collect());
        left("unexpected", extra.into_iter().map(describe).collect());
        differences
    }
}

/// Pairs equal items off; returns what is left on either side.
fn unmatched<'a, T>(
    wanted: &'a [T],
    found: &'a [T],
    same: impl Fn(&T, &T) -> bool,
) -> (Vec<&'a T>, Vec<&'a T>) {
    let mut extra = found.iter().collect::<Vec<_>>();
    let missing = wanted
        .iter()
        .filter(|want| {
            let at = extra.iter().position(|got| same(want, got));
            if let Some(at) = at {
                extra.swap_remove(at);
            }
            at.is_none()
        })
        .collect();
    (missing, extra)
}

impl Hole {
    fn same(&self, other: &Self) -> bool {
        self.net == other.net
            && distance(self.at, other.at) <= SAME_MIL
            && (self.hole - other.hole).abs() <= SAME_MIL
            && (self.diameter - other.diameter).abs() <= SAME_MIL
    }
}

impl Segment {
    fn length(&self) -> f64 {
        distance(self.from, self.to)
    }

    /// Where `p` is as seen from this segment: how far along it, and how far to its side.
    fn offset(&self, p: Point) -> (f64, f64) {
        let length = self.length();
        let along = (
            (self.to.0 - self.from.0) / length,
            (self.to.1 - self.from.1) / length,
        );
        let arm = (p.0 - self.from.0, p.1 - self.from.1);
        (
            arm.0 * along.0 + arm.1 * along.1,
            arm.0 * along.1 - arm.1 * along.0,
        )
    }

    /// The part of this segment, as distances along it, whose copper lies within `piece`'s copper.
    fn within(&self, piece: &Segment) -> Option<(f64, f64)> {
        let room = (piece.width - self.width) / 2.0 + SAME_MIL;
        if piece.net != self.net || piece.layer != self.layer || room < 0.0 {
            return None;
        }
        let length = self.length();
        // This segment meets the round ends of `piece` and the straight part between them; copper is
        // convex, so the outermost of those meetings bound one unbroken part.
        let round = |end: Point| {
            let (along, aside) = self.offset(end);
            let half = (room * room - aside * aside).max(0.0).sqrt();
            (aside.abs() <= room).then_some((along - half, along + half))
        };
        let straight = || {
            let span = piece.length();
            if span <= SAME_MIL {
                return None;
            }
            let (from, to) = (piece.offset(self.from), piece.offset(self.to));
            let clip = |a: f64, b: f64, low: f64, high: f64| {
                let slope = (b - a) / length;
                if slope.abs() < 1e-12 {
                    return (low <= a && a <= high).then_some((f64::MIN, f64::MAX));
                }
                let (p, q) = ((low - a) / slope, (high - a) / slope);
                Some((p.min(q), p.max(q)))
            };
            let along = clip(from.0, to.0, 0.0, span)?;
            let aside = clip(from.1, to.1, -room, room)?;
            let (a, b) = (along.0.max(aside.0), along.1.min(aside.1));
            (a <= b).then_some((a, b))
        };
        let spans = [round(piece.from), round(piece.to), straight()];
        let span = (spans.into_iter().flatten()).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))?;
        (span.1 >= 0.0 && span.0 <= length).then_some(span)
    }

    /// Whether the copper in `by` has all of this track, in one piece or several.
    fn held(&self, by: &[Segment]) -> bool {
        self.spanned(by.iter(), SLIVER_MIL)
    }

    /// Whether the tracks in `by` that are as wide as this one lie along it end to end.
    fn drawn_by(&self, by: &[Segment]) -> bool {
        let same = |piece: &&Segment| (piece.width - self.width).abs() <= SAME_MIL;
        self.spanned(by.iter().filter(same), SAME_MIL)
    }

    /// Whether the copper of `by` holds this track with no gap longer than `slack`.
    fn spanned<'a>(&self, by: impl Iterator<Item = &'a Segment>, slack: f64) -> bool {
        if self.length() <= SAME_MIL {
            return true;
        }
        let mut spans: Vec<_> = by.filter_map(|piece| self.within(piece)).collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut reached = 0.0;
        for (start, end) in spans {
            if start > reached + slack {
                break;
            }
            reached = end.max(reached);
        }
        reached >= self.length() - slack
    }
}

impl Shape {
    fn same(&self, other: &Self) -> bool {
        self.tag == other.tag
            && self.rings.len() == other.rings.len()
            && self
                .rings
                .iter()
                .zip(&other.rings)
                .all(|(a, b)| same_ring(a, b))
    }
}

/// The editor may start a contour elsewhere, turn it round, or drop a point on a straight edge.
fn same_ring(a: &[Point], b: &[Point]) -> bool {
    let (a, b) = (corners(a), corners(b));
    let count = a.len();
    let meets = |offset: usize, step: usize| {
        (0..count).all(|i| distance(a[i], b[(offset + step * i) % count]) <= SAME_MIL)
    };
    count == b.len() && (0..count).any(|at| meets(at, 1) || meets(at, count - 1))
}
fn corners(ring: &[Point]) -> Vec<Point> {
    let count = ring.len();
    let bends = |i: usize| {
        let (before, at, after) = (
            ring[(i + count - 1) % count],
            ring[i],
            ring[(i + 1) % count],
        );
        let base = distance(before, after);
        let area =
            (at.0 - before.0) * (after.1 - before.1) - (at.1 - before.1) * (after.0 - before.0);
        base <= SAME_MIL || (area / base).abs() > SAME_MIL / 2.0
    };
    let kept = (0..count)
        .filter(|i| bends(*i))
        .map(|i| ring[i])
        .collect::<Vec<_>>();
    if kept.is_empty() { ring.to_vec() } else { kept }
}

/// Collects everything wrong with a request, so that one answer lists it all.
struct Checker {
    problems: Vec<String>,
}

impl Checker {
    fn need(&mut self, good: bool, problem: impl FnOnce() -> String) -> bool {
        if !good {
            self.problems.push(problem());
        }
        good
    }

    fn at(&mut self, what: &str, x: f64, y: f64) -> bool {
        self.need(x.abs() <= FAR_MIL && y.abs() <= FAR_MIL, || {
            format!("{what}: ({x}, {y}) is not a position in mil")
        })
    }

    fn size(&mut self, what: &str, name: &str, value: f64) -> bool {
        self.need(value > 0.0 && value <= FAR_MIL, || {
            format!("{what}: {name} must be more than 0 mil")
        })
    }

    fn net(&mut self, what: &str, nets: &BTreeSet<&str>, net: &str) {
        self.need(nets.contains(net), || {
            format!("{what}: the board has no net {net:?}")
        });
    }

    fn layer(&mut self, what: &str, name: &str, inner: u32) -> u32 {
        let id = match name {
            "TOP" => Some(TOP),
            "BOTTOM" => Some(BOTTOM),
            _ => name
                .strip_prefix("IN")
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=inner).contains(n))
                .map(|n| INNER_1 + n - 1),
        };
        self.need(id.is_some(), || {
            format!("{what}: this board has no copper layer {name:?}")
        });
        id.unwrap_or(TOP)
    }

    fn path(&mut self, what: &str, path: &[PathPoint], least: usize) -> Vec<Point> {
        let mut points: Vec<Point> = vec![];
        for point in path {
            match point {
                PathPoint::At([x, y]) => {
                    self.at(what, *x, *y);
                    points.push((*x, *y));
                }
                PathPoint::Other(value) => {
                    let curve = path
                        .iter()
                        .any(|p| matches!(p, PathPoint::Other(Value::String(word)) if word == "C"));
                    self.problems.push(if curve {
                        format!("{what}: \"C\" is a Bezier curve, and creating any shape with one hangs the editor (measured on 4.1.128); nothing was sent to it. Approximate the curve with [x, y] points")
                    } else {
                        format!("{what}: a path takes [x, y] points joined by straight lines, not {value}")
                    });
                    return points;
                }
            }
        }
        let apart = points.windows(2).all(|p| distance(p[0], p[1]) > SAME_MIL);
        self.need(apart, || {
            format!("{what}: two points in a row are the same")
        });
        self.need(points.len() >= least, || {
            format!("{what}: a path needs at least {least} points")
        });
        points
    }

    /// A closed area; its last point may repeat the first.
    fn area(&mut self, what: &str, path: &[PathPoint]) -> Vec<Point> {
        let mut points = self.path(what, path, 3);
        if points.len() > 3 && distance(points[0], points[points.len() - 1]) <= SAME_MIL {
            points.pop();
        }
        let next = points.iter().cycle().skip(1);
        let twice: f64 = points
            .iter()
            .zip(next)
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum();
        self.need(points.len() < 3 || twice.abs() > 1.0, || {
            format!("{what}: the path encloses no area")
        });
        points
    }
}

/// The editor's own notation for a closed path.
fn source(points: &[Point]) -> Value {
    let mut source = vec![];
    for (i, p) in points.iter().chain(points.first()).enumerate() {
        source.extend([json!(p.0), json!(p.1)]);
        if i == 0 {
            source.push(json!("L"));
        }
    }
    json!(source)
}

fn mm(mil: f64) -> f64 {
    mil * 0.0254
}

impl Plan {
    /// Everything `edit` asks for, or every reason it cannot be done.
    pub(crate) fn new(edit: &LayoutEdit, board: &Board) -> Result<Self> {
        let mut check = Checker { problems: vec![] };
        let from_schematic = edit.update_from_schematic;
        let layers = edit
            .layer_count
            .map_or(board.shapes.copper.len(), |n| n as usize);
        check.need(
            (2..=32).contains(&layers) && layers.is_multiple_of(2),
            || format!("layerCount: {layers} is not an even number from 2 to 32"),
        );
        let inner = u32::try_from(layers.saturating_sub(2)).unwrap_or(0);
        let mut nets = board.names("pcbNets");
        let mut parts: BTreeMap<String, Pose> = BTreeMap::new();
        for name in board.names("placements") {
            let row = &board.design()["placements"][name];
            let pose = Pose {
                optional: from_schematic,
                at: row["x"].as_f64().zip(row["y"].as_f64()),
                rotation: row["rotation"].as_f64(),
                layer: row["layer"].as_u64().and_then(|v| u32::try_from(v).ok()),
            };
            parts.insert(name.to_owned(), pose);
        }
        if from_schematic {
            nets = board.names("nets");
            for name in board.schematic_parts() {
                parts.entry(name).or_default().optional = false;
            }
        }

        let removed = removals(&mut check, &edit.remove, board, edit.outline.is_some());
        let gone: BTreeSet<&str> = removed.values().flatten().copied().collect();
        let mut drawn = board.drawn(|id| !gone.contains(id))?;

        let outline_source = edit.outline.as_ref().and_then(|shape| {
            let source = board_shape(&mut check, shape)?;
            drawn.shapes.push(Shape {
                tag: "board outline".into(),
                rings: vec![outline(&source, 1.0).ok()?.0],
            });
            Some(source)
        });

        let mut poses = vec![];
        let mut seen = BTreeSet::new();
        for part in &edit.parts {
            let what = format!("parts {}", part.designator);
            check.need(seen.insert(&part.designator), || {
                format!("{what}: listed twice")
            });
            check.at(&what, part.x, part.y);
            let mut pose = json!({"designator":part.designator, "x":part.x, "y":part.y});
            let Some(wanted) = parts.get_mut(&part.designator) else {
                check.problems.push(format!("{what}: not on this board"));
                continue;
            };
            wanted.at = Some((part.x, part.y));
            if let Some(rotation) = part.rotation {
                check.need(rotation.abs() <= 360.0, || {
                    format!("{what}: rotation is not an angle")
                });
                let turned = rotation.rem_euclid(360.0);
                wanted.rotation = Some(turned);
                pose["rotation"] = json!(turned);
            }
            if let Some(side) = part.side {
                let layer = if side == Side::Top { TOP } else { BOTTOM };
                wanted.layer = Some(layer);
                pose["layer"] = json!(layer);
            }
            poses.push(pose);
        }

        let mut tracks = vec![];
        for (i, track) in edit.tracks.iter().enumerate() {
            let what = format!("tracks[{i}] {}", track.net);
            check.net(&what, &nets, &track.net);
            check.size(&what, "width", track.width);
            let layer = check.layer(&what, &track.layer, inner);
            for piece in check.path(&what, &track.path, 2).windows(2) {
                tracks.push(json!({"net":track.net, "layer":layer, "width":track.width,
                    "from":[piece[0].0, piece[0].1], "to":[piece[1].0, piece[1].1]}));
                drawn.segments.push(Segment {
                    net: track.net.clone(),
                    layer,
                    width: track.width,
                    from: piece[0],
                    to: piece[1],
                });
            }
        }
        let mut vias = vec![];
        for (i, via) in edit.vias.iter().enumerate() {
            let what = format!("vias[{i}] {}", via.net);
            check.net(&what, &nets, &via.net);
            check.at(&what, via.x, via.y);
            check.size(&what, "hole", via.hole);
            check.need(via.diameter > via.hole && via.diameter <= FAR_MIL, || {
                format!("{what}: diameter must be larger than the hole")
            });
            let hole = Hole {
                net: via.net.clone(),
                at: (via.x, via.y),
                hole: via.hole,
                diameter: via.diameter,
            };
            // The editor would stack a second one on top without a word.
            let taken = drawn
                .vias
                .iter()
                .any(|v| distance(v.at, hole.at) <= SAME_MIL);
            check.need(!taken, || {
                format!("{what}: there is a via at this position")
            });
            drawn.vias.push(hole);
            vias.push(json!({"net":via.net, "x":via.x, "y":via.y, "hole":via.hole,
                "diameter":via.diameter}));
        }
        let mut pours = vec![];
        for (i, pour) in edit.pours.iter().enumerate() {
            let what = format!("pours[{i}] {}", pour.net);
            check.net(&what, &nets, &pour.net);
            let layer = check.layer(&what, &pour.layer, inner);
            let points = check.area(&what, &pour.path);
            pours.push(json!({"net":pour.net, "layer":layer, "name":pour.name,
                "path":source(&points)}));
            drawn.shapes.push(Shape {
                tag: pour_tag(&pour.net, layer),
                rings: vec![points],
            });
        }
        let mut keepouts = vec![];
        for (i, keepout) in edit.keepouts.iter().enumerate() {
            let what = format!("keepouts[{i}]");
            let layer = match keepout.layer.as_str() {
                "MULTI" => MULTI,
                name => check.layer(&what, name, inner),
            };
            let rules = keepout
                .rules
                .iter()
                .filter_map(|name| {
                    let rule = REGION_RULES
                        .iter()
                        .find(|(id, rule)| rule == name && *id != 9);
                    check.need(rule.is_some(), || format!("{what}: unknown rule {name:?}"));
                    rule.map(|(id, _)| *id)
                })
                .collect::<Vec<_>>();
            check.need(!keepout.rules.is_empty(), || {
                format!("{what}: rules is empty")
            });
            let points = check.area(&what, &keepout.path);
            keepouts.push(json!({"layer":layer, "rules":rules, "name":keepout.name,
                "path":source(&points)}));
            drawn.shapes.push(Shape {
                tag: region_tag(layer, &rules),
                rings: vec![points],
            });
        }
        let classes = net_classes(&mut check, &edit.net_classes, board, &nets);

        let items =
            poses.len() + tracks.len() + vias.len() + pours.len() + keepouts.len() + gone.len();
        let something = items > 0
            || from_schematic
            || edit.layer_count.is_some()
            || edit.outline.is_some()
            || !edit.net_classes.is_empty()
            || !check.problems.is_empty();
        check.need(something, || "the request changes nothing".into());
        check.need(items <= MAX_ITEMS, || {
            format!("{items} items in one edit, more than {MAX_ITEMS}; split it")
        });
        let problems = check.problems;
        ensure!(
            problems.is_empty(),
            "nothing was written: {}",
            shorten(&problems)
        );
        Ok(Self {
            script: json!({
                "importSchematic": from_schematic,
                "layerCount": edit.layer_count,
                "outline": outline_source,
                "remove": removed,
                "netClasses": edit.net_classes.iter().map(class_rules).collect::<Vec<_>>(),
                "parts": poses,
                "keepouts": keepouts,
                "tracks": tracks,
                "vias": vias,
                "pours": pours,
            }),
            items,
            layers,
            parts,
            nets: board.design()[if from_schematic { "nets" } else { "pcbNets" }].clone(),
            drawn,
            classes,
            rules: edit.net_classes.clone(),
        })
    }

    pub(crate) fn script(&self) -> &Value {
        &self.script
    }
    pub(crate) fn items(&self) -> usize {
        self.items
    }

    /// How `after` differs from the board this plan makes. Empty means it is exactly that.
    pub(crate) fn differences(&self, before: &Board, after: &Board) -> Result<Vec<String>> {
        let mut differences = vec![];
        let mut same = |good: bool, difference: String| {
            if !good {
                differences.push(difference);
            }
        };
        let layers = after.shapes.copper.len();
        same(
            layers == self.layers,
            format!("{layers} copper layers instead of {}", self.layers),
        );
        for table in ["parts", "nets"] {
            let kept = after.names(table) == before.names(table);
            same(kept, format!("the schematic {table} changed"));
        }
        let nets = after.design()["nets"] == before.design()["nets"];
        same(nets, "the schematic netlist changed".into());
        let nets = without_parts(&after.design()["pcbNets"], &self.parts) == self.nets;
        same(nets, "the PCB netlist is not the expected one".into());
        let found = after.names("placements");
        for name in found.iter().filter(|n| !self.parts.contains_key(**n)) {
            same(false, format!("unexpected part {name}"));
        }
        for (name, pose) in &self.parts {
            if !found.contains(name.as_str()) {
                same(pose.optional, format!("missing part {name}"));
                continue;
            }
            let row = &after.design()["placements"][name];
            let got = |key: &str| row[key].as_f64().unwrap_or(f64::NAN);
            let at = (got("x"), got("y"));
            let turned = |want: f64| {
                let off = (got("rotation") - want).rem_euclid(360.0);
                off.min(360.0 - off) <= 0.001
            };
            let good = pose.at.is_none_or(|p| distance(p, at) <= SAME_MIL)
                && pose.rotation.is_none_or(turned)
                && pose.layer.is_none_or(|l| row["layer"] == json!(l));
            same(good, format!("{name} is at {row}, not {pose:?}"));
        }
        let classes = &after.layout.classes;
        for name in self
            .classes
            .keys()
            .chain(classes.keys())
            .collect::<BTreeSet<_>>()
        {
            // An import may take a net out of a class when the schematic no longer has it.
            let imported = self.script["importSchematic"] == true
                && !self.rules.iter().any(|c| c.name == *name);
            let good = imported || self.classes.get(name) == classes.get(name);
            same(good, format!("net class {name} is {:?}", classes.get(name)));
        }
        for class in &self.rules {
            same(
                after.has_rules(class),
                format!(
                    "the rules of net class {} are not the requested ones",
                    class.name
                ),
            );
        }
        // Setting one class rewrites the whole rule set; the other rules must survive that.
        let (old, new) = (&before.layout, &after.layout);
        for (what, old, new) in [
            ("track", &old.track_rules, &new.track_rules),
            ("clearance", &old.spacing_rules, &new.spacing_rules),
        ] {
            let names = old.keys().chain(new.keys()).collect::<BTreeSet<_>>();
            for name in names {
                let requested = self.rules.iter().any(|c| c.name == *name);
                let kept = old.get(name).zip(new.get(name));
                let kept = kept.is_some_and(|(a, b)| same_numbers(a, b));
                same(requested || kept, format!("the {what} rule {name} changed"));
            }
        }
        differences.extend(self.drawn.differences(&after.drawn(|_| true)?));
        Ok(differences)
    }
}

/// Equal but for the rounding of a rule table that was written back.
fn same_numbers(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(_), Value::Number(_)) => a
            .as_f64()
            .zip(b.as_f64())
            .is_some_and(|(a, b)| (a - b).abs() <= SAME_MM),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_numbers(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| same_numbers(a, b)))
        }
        _ => a == b,
    }
}

/// `nets` without the pins of parts that are only on the PCB.
fn without_parts(nets: &Value, parts: &BTreeMap<String, Pose>) -> Value {
    let mut nets = nets.clone();
    for pins in nets
        .as_object_mut()
        .into_iter()
        .flat_map(|n| n.values_mut())
    {
        if let Some(pins) = pins.as_array_mut() {
            pins.retain(|pin| {
                let part = pin.as_str().and_then(|p| p.split_once('.'));
                part.is_none_or(|(part, _)| parts.get(part).is_none_or(|p| !p.optional))
            });
        }
    }
    nets
}

/// The first few, and how many there are.
pub(crate) fn shorten(list: &[String]) -> String {
    const SHOWN: usize = 20;
    let mut text = list
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    if list.len() > SHOWN {
        text += &format!("; and {} more", list.len() - SHOWN);
    }
    text
}

fn removals<'a>(
    check: &mut Checker,
    remove: &Removal,
    board: &'a Board,
    outline: bool,
) -> BTreeMap<&'static str, Vec<&'a str>> {
    let shapes = &board.shapes;
    let mut removed = BTreeMap::<&'static str, Vec<&'a str>>::new();
    let on = |net: &Option<String>| net.as_ref().is_some_and(|n| remove.nets.contains(n));
    let mut found = BTreeSet::new();
    let mut take = |kind: &'static str, id: &'a str, go: bool| {
        if remove.ids.iter().any(|wanted| wanted == id) {
            found.insert(id);
        } else if !go {
            return;
        }
        removed.entry(kind).or_default().push(id);
    };
    for track in &shapes.tracks {
        let kind = match track.kind {
            TrackKind::Line => "line",
            TrackKind::Arc => "arc",
            TrackKind::Polyline => "polyline",
        };
        let go = if track.layer == EDGE {
            outline
        } else {
            on(&track.net)
        };
        take(kind, &track.id, go);
    }
    for via in &shapes.vias {
        take("via", &via.id, on(&via.net));
    }
    for pour in &shapes.pours {
        take("pour", &pour.id, false);
    }
    for fill in &shapes.fills {
        take("fill", &fill.id, false);
    }
    for region in &shapes.regions {
        take("region", &region.id, false);
    }
    for id in &remove.ids {
        check.need(found.contains(id.as_str()), || {
            format!("remove: no track, via, pour, fill or keepout has the id {id:?}")
        });
    }
    // Copper can be left on a net the schematic no longer has.
    let mut nets = board.names("pcbNets");
    let tracks = shapes.tracks.iter().map(|t| &t.net);
    nets.extend(
        tracks
            .chain(shapes.vias.iter().map(|v| &v.net))
            .filter_map(|net| net.as_deref()),
    );
    for net in &remove.nets {
        check.net("remove", &nets, net);
    }
    // One polyline can come back as several tracks.
    for ids in removed.values_mut() {
        ids.sort_unstable();
        ids.dedup();
    }
    removed
}

fn board_shape(check: &mut Checker, shape: &BoardShape) -> Option<Value> {
    match (&shape.rect, &shape.points) {
        (Some([x, y, width, height]), None) => {
            let mut good = check.at("outline", *x, *y);
            good &= check.size("outline", "width", *width);
            good &= check.size("outline", "height", *height);
            good &= check.need(
                (0.0..=width.min(*height) / 2.0).contains(&shape.radius),
                || "outline: radius does not fit the rectangle".into(),
            );
            // The editor hangs a rectangle down from its top left corner.
            good.then(|| json!(["R", x, y + height, width, height, 0, shape.radius]))
        }
        (None, Some(points)) => {
            check.need(shape.radius == 0.0, || {
                "outline: radius goes with rect".into()
            });
            let points = check.area("outline", points);
            (points.len() >= 3).then(|| source(&points))
        }
        _ => {
            check
                .problems
                .push("outline: give either rect or points".into());
            None
        }
    }
}

fn net_classes(
    check: &mut Checker,
    asked: &[NetClass],
    board: &Board,
    nets: &BTreeSet<&str>,
) -> BTreeMap<String, ClassRow> {
    let mut classes = board.layout.classes.clone();
    let mut taken = BTreeMap::<&str, &str>::new();
    for class in asked {
        let what = format!("netClasses {}", class.name);
        let plain = !class.name.is_empty()
            && class.name.len() <= 40
            && class
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        check.need(plain, || {
            format!("{what}: use letters, digits, _ and - in a class name")
        });
        // Rule names are shared with the editor's own defaults, which must stay as they are.
        let rules = &board.layout;
        let own = classes.contains_key(&class.name);
        let free = !rules.track_rules.contains_key(&class.name)
            && !rules.spacing_rules.contains_key(&class.name);
        let default = [&rules.track_rules, &rules.spacing_rules].iter().any(|r| {
            r.get(&class.name)
                .is_some_and(|r| r["isSetDefault"] == true)
        });
        check.need((own || free) && !default, || {
            format!("{what}: this name belongs to an existing rule")
        });
        check.need(!class.nets.is_empty(), || format!("{what}: nets is empty"));
        for net in &class.nets {
            check.net(&what, nets, net);
            let other = taken.insert(net, &class.name);
            check.need(other.is_none(), || format!("{what}: {net} is listed twice"));
        }
        let sizes = [
            ("minTrackWidth", class.min_track_width),
            ("trackWidth", class.track_width),
            ("clearance", class.clearance),
        ];
        for (name, size) in sizes {
            if let Some(size) = size {
                check.size(&what, name, size);
            }
        }
        if let (Some(least), Some(width)) = (class.min_track_width, class.track_width) {
            check.need(least <= width, || {
                format!("{what}: trackWidth is less than minTrackWidth")
            });
        }
    }
    for (name, row) in &board.layout.classes {
        let replaced = asked.iter().any(|c| c.name == *name);
        for net in row.nets.iter().filter(|_| !replaced) {
            if let Some(class) = taken.get(net.as_str()) {
                check.problems.push(format!(
                    "netClasses {class}: {net} is in the net class {name}; list that class too"
                ));
            }
        }
    }
    for class in asked {
        let mut nets = class.nets.clone();
        nets.sort();
        let rule = |used: bool| {
            Some(if used {
                class.name.clone()
            } else {
                "default".into()
            })
        };
        let row = ClassRow {
            nets,
            track: rule(class.widths().is_some()),
            spacing: rule(class.clearance.is_some()),
            uniform: true,
        };
        classes.insert(class.name.clone(), row);
    }
    classes
}

impl NetClass {
    /// Smallest and preferred track width in mil.
    fn widths(&self) -> Option<(f64, f64)> {
        let preferred = self.track_width.or(self.min_track_width)?;
        Some((self.min_track_width.unwrap_or(preferred), preferred))
    }
}

fn class_rules(class: &NetClass) -> Value {
    json!({
        "name": class.name,
        "nets": class.nets,
        "track": class.widths().map(|(min, preferred)| json!({"min":mm(min), "preferred":mm(preferred)})),
        "clearance": class.clearance.map(mm),
    })
}

impl Board {
    fn has_rules(&self, class: &NetClass) -> bool {
        let near = |value: &Value, mil: f64| {
            value
                .as_f64()
                .is_some_and(|v| (v - mm(mil)).abs() <= SAME_MM)
        };
        let widths = class.widths().is_none_or(|(least, preferred)| {
            let rule = self.layout.track_rules.get(&class.name);
            let rows = rule.and_then(|r| r["form"]["data"].as_object());
            rows.is_some_and(|rows| {
                !rows.is_empty()
                    && rows
                        .values()
                        .all(|r| near(&r["minValue"], least) && near(&r["defaultValue"], preferred))
            })
        });
        let clearance = class.clearance.is_none_or(|clearance| {
            let rule = self.layout.spacing_rules.get(&class.name);
            let tables = rule.and_then(|r| r["tables"].as_object());
            let cells = tables
                .into_iter()
                .flatten()
                .flat_map(|(_, t)| t["content"].as_array().into_iter().flatten())
                .flat_map(|row| row.as_array().into_iter().flatten())
                .map(|cell| cell.as_f64().unwrap_or(0.0))
                .collect::<Vec<_>>();
            !cells.is_empty() && cells.iter().all(|cell| *cell >= mm(clearance) - SAME_MM)
        });
        widths && clearance
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R1 and C1 joined by one track, with a via, a pour, a keepout and a net class.
    fn state() -> Value {
        let row = |x: i32, rotation: i32| json!({"id":"i", "x":x, "y":100, "rotation":rotation, "layer":1});
        let nets = json!({"GND":["C1.2","R1.2"], "SIG":["C1.1","R1.1"]});
        let pad = |id: &str, part: &str, number: &str, net: &str| {
            json!({"id":id, "ref":part, "number":number, "net":net, "layer":1, "x":0, "y":0,
                "rotation":0, "shape":["RECT",20,20,0], "hole":null, "offsetX":0, "offsetY":0, "plated":true})
        };
        let track = |width: f64| {
            json!({"unit":"mm", "isSetDefault":width == 0.25,
                "form":{"data":{"1":{"minValue":width, "defaultValue":width, "maxValue":2.54}}}})
        };
        let spacing = |gap: f64| {
            json!({"unit":"mm", "isSetDefault":gap == 0.152,
                "tables":{"1":{"content":[[gap], [gap, 0.3]]}}})
        };
        json!({
            "design": {"parts":{"R1":{}, "C1":{}}, "wires":{}, "nets":nets, "vias":{}, "pcbNets":nets,
                "placements":{"R1":row(100, 0), "C1":row(300, 90)}},
            "geometry": {
                "copper":[{"id":1,"plane":false}, {"id":2,"plane":false}], "layers":[], "components":{}, "footprints":{},
                "pads":[pad("r1","R1","1","SIG"), pad("r2","R1","2","GND"), pad("c1","C1","1","SIG"), pad("c2","C1","2","GND")],
                "tracks":[
                    {"kind":"polyline","id":"edge","net":null,"layer":11,"width":10,"path":["R",0,500,1000,500,0,0]},
                    {"kind":"line","id":"t1","net":"SIG","layer":1,"width":10,"path":[100,100,"L",300,100]}],
                "fills":[], "poured":[{"pour":"p1","layer":2,"fills":[{"paths":[[0,0,"L",9,0,9,9,0,0]],"solid":true,"width":0}]}],
                "pours":[{"id":"p1","net":"GND","layer":2,"name":"G","paths":[[0,0,"L",900,0,900,400,0,400,0,0]]}],
                "regions":[{"id":"k1","layer":12,"rules":[7,5],"name":null,"paths":[[800,0,"L",900,0,900,100,800,0]]}],
                "vias":[{"id":"v1","net":"GND","x":500,"y":200,"hole":12,"diameter":24,"blind":false}]},
            "layout": {
                "classes":{"HV":{"nets":["SIG"], "track":"HV", "spacing":"default", "uniform":true}},
                "trackRules":{"base":track(0.25), "HV":track(0.5)}, "spacingRules":{"base":spacing(0.152)},
                "pageParts":{"R1":true, "C1":true}, "ratlines":[{"net":"GND"}], "drc":[]}
        })
    }
    fn board(state: &Value) -> Board {
        Board::parse(state.clone()).unwrap()
    }
    fn plan(request: Value, state: &Value) -> Result<Plan> {
        Plan::new(&serde_json::from_value(request)?, &board(state))
    }
    fn refusal(request: Value) -> String {
        plan(request, &state()).err().unwrap().to_string()
    }
    fn differences(plan: &Plan, after: &Value) -> Vec<String> {
        plan.differences(&board(&state()), &board(after)).unwrap()
    }

    /// Every kind of edit at once, and the board the editor should save for it.
    fn full_edit() -> (Value, Value) {
        let request = json!({
            "layerCount": 4,
            "outline": {"rect":[0, 0, 1200, 600]},
            "remove": {"nets":["SIG"], "ids":["k1"]},
            "netClasses": [{"name":"PWR", "nets":["GND"], "minTrackWidth":10, "trackWidth":20, "clearance":8}],
            "parts": [{"designator":"C1", "x":400, "y":120, "rotation":-90, "side":"bottom"}],
            "tracks": [{"net":"SIG", "layer":"TOP", "width":8, "path":[[100,100],[400,100],[400,120]]}],
            "vias": [{"net":"SIG", "x":400, "y":100, "hole":12, "diameter":24}],
            "pours": [{"net":"GND", "layer":"IN1", "path":[[0,0],[1200,0],[1200,600],[0,600]]}],
            "keepouts": [{"layer":"MULTI", "path":[[1000,0],[1200,0],[1200,200]], "rules":["noWires","noPours"]}]
        });
        let mut after = state();
        after["design"]["placements"]["C1"] =
            json!({"id":"i", "x":400, "y":120.0001, "rotation":-90, "layer":2});
        let shapes = &mut after["geometry"];
        for id in [15, 16] {
            shapes["copper"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":id, "plane":false}));
        }
        // The editor starts contours where it likes and splits a track where a via sits on it.
        shapes["tracks"] = json!([
            {"kind":"polyline","id":"e2","net":null,"layer":11,"width":10,"path":[1200,600,"L",1200,0,0,0,0,600,1200,600]},
            {"kind":"line","id":"n1","net":"SIG","layer":1,"width":8,"path":[250,100,"L",100,100]},
            {"kind":"line","id":"n2","net":"SIG","layer":1,"width":8,"path":[250,100,"L",400,100]},
            {"kind":"line","id":"n3","net":"SIG","layer":1,"width":8,"path":[400,100,"L",400,120]}]);
        let via =
            json!({"id":"v2","net":"SIG","x":400,"y":100,"hole":12,"diameter":24,"blind":false});
        shapes["vias"].as_array_mut().unwrap().push(via);
        let pour = json!({"id":"p2","net":"GND","layer":15,"name":null,"paths":[[0,600,"L",1200,600,1200,0,0,0,0,600]]});
        shapes["pours"].as_array_mut().unwrap().push(pour);
        shapes["regions"] = json!([{"id":"k2","layer":12,"rules":[5,7],"name":null,"paths":[[1000,0,"L",1200,0,1200,200,1000,0]]}]);
        let layout = &mut after["layout"];
        layout["classes"]["PWR"] =
            json!({"nets":["GND"], "track":"PWR", "spacing":"PWR", "uniform":true});
        layout["trackRules"]["HV"]["form"]["data"]["1"]["minValue"] = json!(0.4999999);
        layout["trackRules"]["PWR"] = json!({"form":{"data":{"1":{"minValue":0.25399999999999995, "defaultValue":0.508, "maxValue":2.54}}}});
        layout["spacingRules"]["PWR"] =
            json!({"tables":{"1":{"content":[[0.2032], [0.2032, 0.3]]}}});
        (request, after)
    }

    /// What the user reads of an edit, all of it.
    fn told(
        request: Value,
        after: &Value,
        new_violations: usize,
    ) -> nexteda_plugin_sdk::changes::Changes {
        let edit = serde_json::from_value(request).unwrap();
        let (before, after) = (board(&state()), board(after));
        let diff = crate::compute_semantic_diff(before.design(), after.design());
        crate::words::of_layout(&edit, &diff, &before, &after, new_violations).unwrap()
    }

    #[test]
    fn the_user_is_told_of_everything_a_layout_did() {
        let (mut request, mut after) = full_edit();
        request["updateFromSchematic"] = json!(true);
        request["tracks"] = json!(vec![request["tracks"][0].clone(); 2]);
        after["design"]["pcbNets"]["NEW"] = json!(["C1.1"]);
        let all = told(request, &after, 2);
        assert_eq!(
            all.lines,
            [
                "把原理图里的新器件和网络更新到 PCB",
                "铜层改为 4 层",
                "板框改为 30.5 × 15.2 mm",
                "移动了器件：C1",
                "删掉这些网络的走线和过孔：SIG",
                "删掉 1 处走线、过孔、铺铜或禁布区",
                "网络 GND 的规则：线宽 20 mil，最细 10 mil，间距 8 mil",
                "画了 2 条走线：SIG",
                "打了 1 个过孔：SIG",
                "铺铜：GND（内层 1）",
                "加了 1 个禁布区",
                "新增 PCB 网络：NEW",
            ]
        );
        assert_eq!(
            all.notes,
            [
                "改完读回：铜层 2 → 4 层，走线 1 → 3 段，过孔 1 → 2 个，铺铜 1 → 2 块",
                "规则检查新出现 2 处问题"
            ]
        );
        assert_eq!(
            all.now,
            [
                "规则检查的问题：0 处",
                "还有 1 处连线没接上",
                "铺铜是空的：GND（内层 1）"
            ]
        );

        let class = |i| json!({ "name": format!("N{i}"), "nets": ["GND"] });
        let classes: Vec<_> = (0..13).map(class).collect();
        let mut done = state();
        done["layout"]["ratlines"] = json!([]);
        let all = told(json!({ "netClasses": classes }), &done, 0);
        assert_eq!(all.lines.len(), 13);
        assert_eq!(all.lines[0], "网络 GND 的规则：归为一类");
        let same = told(json!({}), &state(), 0);
        assert_eq!(same.lines, ["图上没有变化：要改的原来就是这样"]);
        assert_eq!(all.lines[12], "另外还设了 1 类网络规则：N12");
        assert!(all.notes.is_empty());
        assert_eq!(all.now, ["规则检查的问题：0 处", "连线都接上了"]);
    }

    #[test]
    fn a_plan_matches_the_board_it_makes_and_no_other() {
        let (request, after) = full_edit();
        let plan = plan(request, &state()).unwrap();
        assert_eq!(differences(&plan, &after), Vec::<String>::new());
        let script = plan.script();
        assert_eq!(
            script["outline"],
            json!(["R", 0.0, 600.0, 1200.0, 600.0, 0, 0.0])
        );
        assert_eq!(
            script["remove"],
            json!({"line":["t1"], "polyline":["edge"], "region":["k1"]})
        );
        assert_eq!(
            script["parts"],
            json!([{"designator":"C1", "x":400.0, "y":120.0, "rotation":270.0, "layer":2}])
        );
        assert_eq!(
            script["tracks"][1],
            json!({"net":"SIG", "layer":1, "width":8.0, "from":[400.0,100.0], "to":[400.0,120.0]})
        );
        assert_eq!(
            script["pours"][0]["path"],
            json!([
                0.0, 0.0, "L", 1200.0, 0.0, 1200.0, 600.0, 0.0, 600.0, 0.0, 0.0
            ])
        );
        assert_eq!(script["keepouts"][0]["rules"], json!([5, 7]));
        assert_eq!(script["netClasses"][0]["clearance"], json!(8.0 * 0.0254));
        assert_eq!(plan.items(), 9);

        type Spoil = fn(&mut Value);
        let cases: [(&str, Spoil); 27] = [
            ("3 copper layers instead of 4", |s| {
                s["geometry"]["copper"].as_array_mut().unwrap().pop();
            }),
            ("schematic parts changed", |s| {
                s["design"]["parts"]["R9"] = json!({})
            }),
            ("schematic netlist changed", |s| {
                s["design"]["nets"]["SIG"] = json!(["R1.1"])
            }),
            ("PCB netlist is not", |s| {
                s["design"]["pcbNets"]["SIG"] = json!(["R1.1"])
            }),
            ("missing part R1", |s| {
                s["design"]["placements"]
                    .as_object_mut()
                    .unwrap()
                    .remove("R1");
            }),
            ("unexpected part H1", |s| {
                s["design"]["placements"]["H1"] = json!({})
            }),
            ("R1 is at", |s| {
                s["design"]["placements"]["R1"]["x"] = json!(100.1)
            }),
            ("C1 is at", |s| {
                s["design"]["placements"]["C1"]["rotation"] = json!(90)
            }),
            ("C1 is at", |s| {
                s["design"]["placements"]["C1"]["layer"] = json!(1)
            }),
            ("net class HV is", |s| {
                s["layout"]["classes"]["HV"]["nets"] = json!([])
            }),
            ("net class PWR is", |s| {
                s["layout"]["classes"]["PWR"]["uniform"] = json!(false)
            }),
            ("rules of net class PWR", |s| {
                s["layout"]["trackRules"]["PWR"]["form"]["data"]["1"]["minValue"] = json!(0.2)
            }),
            ("rules of net class PWR", |s| {
                s["layout"]["spacingRules"]["PWR"]["tables"]["1"]["content"][1][0] = json!(0.152)
            }),
            ("the track rule HV changed", |s| {
                s["layout"]["trackRules"]["HV"]["form"]["data"]["1"]["defaultValue"] = json!(0.501)
            }),
            ("the clearance rule base changed", |s| {
                s["layout"]["spacingRules"]["base"]["tables"]["1"]["content"][1] = json!([0.152])
            }),
            ("the clearance rule base changed", |s| {
                s["layout"]["spacingRules"]
                    .as_object_mut()
                    .unwrap()
                    .remove("base");
            }),
            (
                "missing track SIG 8 mil wide on layer 1 from (100.0, 100.0)",
                |s| {
                    s["geometry"]["tracks"].as_array_mut().unwrap().remove(1);
                },
            ),
            ("missing track SIG", |s| {
                s["geometry"]["tracks"][2]["width"] = json!(7)
            }),
            (
                "unexpected track SIG 8 mil wide on layer 1 from (250.0, 100.0)",
                |s| s["geometry"]["tracks"][2]["path"][3] = json!(420),
            ),
            ("missing track SIG", |s| {
                s["geometry"]["tracks"][2]["net"] = json!("GND")
            }),
            ("missing board outline", |s| {
                s["geometry"]["tracks"][0]["path"][0] = json!(1201)
            }),
            ("missing via SIG", |s| {
                s["geometry"]["vias"][1]["net"] = json!("GND")
            }),
            ("unexpected via GND", |s| {
                s["geometry"]["vias"][0]["hole"] = json!(13)
            }),
            ("unexpected via GND", |s| {
                s["geometry"]["vias"][0]["diameter"] = json!(25)
            }),
            ("missing pour GND on layer 15", |s| {
                s["geometry"]["pours"][1]["layer"] = json!(16)
            }),
            ("missing pour GND on layer 2", |s| {
                s["geometry"]["pours"].as_array_mut().unwrap().remove(0);
            }),
            ("missing keepout {5, 7}", |s| {
                s["geometry"]["regions"][0]["rules"] = json!([5])
            }),
        ];
        for (expected, spoil) in cases {
            let mut other = after.clone();
            spoil(&mut other);
            let found = differences(&plan, &other);
            assert!(
                found.iter().any(|d| d.contains(expected)),
                "{expected}: {found:?}"
            );
        }
    }

    #[test]
    fn a_wider_track_may_swallow_a_narrower_one_but_not_the_other_way_round() {
        let edit = json!({"tracks":[
            {"net":"SIG", "layer":"BOTTOM", "width":10, "path":[[0,0],[100,0]]},
            {"net":"SIG", "layer":"BOTTOM", "width":20, "path":[[50,0],[200,0]]}]});
        let plan = plan(edit, &state()).unwrap();
        let line = |id: &str, width: i32, from: i32, to: i32| json!({"kind":"line", "id":id, "net":"SIG", "layer":2, "width":width, "path":[from,0,"L",to,0]});
        for (pieces, good) in [
            (vec![line("a", 10, 0, 50), line("b", 20, 50, 200)], true),
            (vec![line("a", 10, 0, 100), line("b", 20, 100, 200)], false),
            (vec![line("a", 20, 0, 200)], false),
            (vec![line("a", 10, 0, 40), line("b", 20, 50, 200)], false),
        ] {
            let mut after = state();
            after["geometry"]["tracks"]
                .as_array_mut()
                .unwrap()
                .extend(pieces.clone());
            assert_eq!(differences(&plan, &after).is_empty(), good, "{pieces:?}");
        }
        // The same lengths, but beside where they belong.
        let mut after = state();
        let mut beside = [line("a", 10, 0, 50), line("b", 20, 50, 200)];
        beside[1]["path"] = json!([50, 1, "L", 200, 1]);
        let tracks = after["geometry"]["tracks"].as_array_mut().unwrap();
        tracks.extend(beside);
        // The wide one still covers the narrow one's share from there, but is not where it was asked.
        let found = differences(&plan, &after);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("missing track SIG 20 mil"), "{found:?}");
        assert!(
            found[1].contains("unexpected track SIG 20 mil"),
            "{found:?}"
        );
    }

    #[test]
    fn a_track_piece_that_other_copper_holds_may_be_gone() {
        let line = |width: f64, from: [f64; 2], to: [f64; 2]| json!({"net":"SIG", "layer":"BOTTOM", "width":width, "path":[from, to]});
        let read = |t: &Value| json!({"kind":"line", "id":"n", "net":t["net"], "layer":2, "width":t["width"], "path":[t["path"][0][0], t["path"][0][1], "L", t["path"][1][0], t["path"][1][1]]});
        let row = |width: f64, from: f64, to: f64| line(width, [from, 0.0], [to, 0.0]);
        let cases = [
            // Real: a crossing at x = 876.928 cut a track that went on to 877; the rest was dropped.
            (
                vec![row(90.0, 643.0, 877.0)],
                vec![row(90.0, 643.0, 876.928)],
                true,
            ),
            (
                vec![row(90.0, 643.0, 877.0)],
                vec![row(90.0, 643.0, 876.8)],
                false,
            ),
            (
                vec![row(10.0, 0.0, 100.0)],
                vec![row(10.0, 0.0, 50.0), row(10.0, 50.07, 100.0)],
                true,
            ),
            (
                vec![row(10.0, 0.0, 100.0)],
                vec![row(10.0, 0.0, 50.0), row(10.0, 50.5, 100.0)],
                false,
            ),
            // Only the length may fall short: not the width, and not to the side.
            (
                vec![row(10.0, 0.0, 100.0)],
                vec![row(9.9, 0.0, 100.0)],
                false,
            ),
            (
                vec![row(10.0, 0.0, 100.0)],
                vec![line(10.0, [0.0, 0.07], [100.0, 0.07])],
                false,
            ),
            (
                vec![
                    row(10.0, 0.0, 100.0),
                    line(6.0, [0.0, -0.05], [100.0, 0.05]),
                ],
                vec![line(6.0, [0.0, -0.05], [100.0, 0.05])],
                false,
            ),
            // Real: 15 mil of a 30 mil track lay inside the round end of a 60 mil one.
            (
                vec![row(60.0, 0.0, 59.0), row(30.0, 59.0, 74.0)],
                vec![row(60.0, 0.0, 59.0)],
                true,
            ),
            (
                vec![row(60.0, 0.0, 59.0), row(30.0, 59.0, 75.0)],
                vec![row(60.0, 0.0, 59.0)],
                false,
            ),
            (
                vec![row(60.0, 0.0, 59.0), row(60.0, 59.0, 74.0)],
                vec![row(60.0, 0.0, 59.0)],
                false,
            ),
            // Across a wide track, and just past its edge.
            (
                vec![row(60.0, 0.0, 100.0), line(20.0, [50.0, 0.0], [50.0, 20.0])],
                vec![row(60.0, 0.0, 100.0)],
                true,
            ),
            (
                vec![row(60.0, 0.0, 100.0), line(20.0, [50.0, 0.0], [50.0, 21.0])],
                vec![row(60.0, 0.0, 100.0)],
                false,
            ),
            // A track nobody asked for, even under one that was.
            (
                vec![row(20.0, 0.0, 100.0)],
                vec![row(20.0, 0.0, 100.0), row(10.0, 10.0, 50.0)],
                false,
            ),
            (vec![row(30.0, 10.0, 20.0)], vec![], false),
        ];
        for (asked, there, good) in cases {
            let plan = plan(json!({"tracks": asked}), &state()).unwrap();
            let mut after = state();
            let tracks = after["geometry"]["tracks"].as_array_mut().unwrap();
            tracks.extend(there.iter().map(read));
            let found = differences(&plan, &after);
            assert_eq!(found.is_empty(), good, "{asked:?} {there:?}: {found:?}");
        }
        // Copper on another layer or net holds nothing.
        let plan = plan(json!({"tracks": [row(30.0, 10.0, 20.0)]}), &state()).unwrap();
        for (key, value) in [("layer", json!(1)), ("net", json!("GND"))] {
            let mut after = state();
            let mut wide = read(&row(60.0, 0.0, 100.0));
            wide[key] = value;
            after["geometry"]["tracks"]
                .as_array_mut()
                .unwrap()
                .push(wide);
            let found = differences(&plan, &after).join("; ");
            assert!(found.contains("missing track SIG 30 mil"), "{found}");
        }
    }

    #[test]
    fn a_curved_track_that_was_there_must_stay_curved() {
        let mut before = state();
        let curve = json!({"kind":"arc", "id":"a1", "net":"SIG", "layer":1, "width":10, "path":[0,0,"ARC",90,50,50]});
        let tracks = before["geometry"]["tracks"].as_array_mut().unwrap();
        tracks.push(curve);
        let plan = plan(json!({"remove":{"ids":["v1"]}}), &before).unwrap();
        let mut after = before.clone();
        after["geometry"]["vias"] = json!([]);
        let check = |after: &Value| plan.differences(&board(&before), &board(after)).unwrap();
        assert_eq!(check(&after), Vec::<String>::new());
        after["geometry"]["tracks"][2]["path"] = json!([0, 0, "L", 50, 50]);
        let found = check(&after).join("; ");
        assert!(found.contains("missing track SIG 10 mil wide"), "{found}");
    }

    #[test]
    fn one_refusal_lists_everything_wrong_with_a_request() {
        let area = json!([[0, 0], [10, 0], [10, 10]]);
        let text = refusal(json!({
            "layerCount": 3,
            "outline": {"rect":[0,0,100,50], "radius":30},
            "remove": {"nets":["NOPE"], "ids":["zz"]},
            "netClasses": [
                {"name":"base", "nets":["GND"], "clearance":8},
                {"name":"A B", "nets":["GND","SIG"], "minTrackWidth":9, "trackWidth":8}],
            "parts": [{"designator":"R9", "x":0, "y":0}, {"designator":"R1", "x":1e9, "y":0}, {"designator":"R1", "x":0, "y":0}],
        }));
        for part in [
            "nothing was written",
            "layerCount: 3",
            "radius does not fit",
            "no net \"NOPE\"",
            "has the id \"zz\"",
            "netClasses base: this name",
            "letters, digits",
            "GND is listed twice",
            "trackWidth is less",
            "SIG is in the net class HV",
            "parts R9: not on this board",
            "R1: (1000000000, 0)",
            "R1: listed twice",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        let text = refusal(json!({
            "tracks": [
                {"net":"X", "layer":"TOP", "width":0, "path":[[0,0],[0,0]]},
                {"net":"GND", "layer":"IN1", "width":5, "path":[[0,0]]}],
            "vias": [{"net":"GND", "x":500, "y":200, "hole":12, "diameter":12}],
            "pours": [{"net":"GND", "layer":"TOP", "path":[[0,0],[10,0],[20,0]]}],
            "keepouts": [{"layer":"MULTI", "path":area, "rules":["ownRules"]}, {"layer":"SILK", "path":area, "rules":[]}],
        }));
        for part in [
            "tracks[0] X: the board has no net",
            "width must be more than 0",
            "the same",
            "no copper layer \"IN1\"",
            "at least 2 points",
            "larger than the hole",
            "a via at this position",
            "encloses no area",
            "unknown rule \"ownRules\"",
            "no copper layer \"SILK\"",
            "keepouts[1]: rules is empty",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        for (request, says) in [
            (json!({}), "changes nothing"),
            (json!({"parts":[]}), "changes nothing"),
            (json!({"outline":{}}), "either rect or points"),
            (
                json!({"outline":{"points":area, "radius":5}}),
                "radius goes with rect",
            ),
            (
                json!({"outline":{"rect":[0,0,1,1], "points":area}}),
                "either rect or points",
            ),
        ] {
            assert!(refusal(request.clone()).contains(says), "{request}");
        }
        // A class that shares its name with a default rule would change it for the whole board.
        let mut named = state();
        named["layout"]["classes"]["base"] = named["layout"]["classes"]["HV"].clone();
        named["layout"]["classes"]["HV"]["nets"] = json!([]);
        let edit = json!({"netClasses":[{"name":"base", "nets":["SIG"], "clearance":8}]});
        let refused = plan(edit, &named).err().unwrap().to_string();
        assert!(refused.contains("belongs to an existing rule"), "{refused}");
        let typo = plan(
            json!({"tracks":[{"net":"GND","layer":"TOP","width":5,"path":[[0,0],[1,1]],"wdith":1}]}),
            &state(),
        );
        assert!(typo.is_err());
    }

    /// Creating a shape with a Bezier curve hangs the editor, so none may ever reach it.
    #[test]
    fn a_path_is_straight_lines_only_and_a_curve_is_refused_with_the_reason() {
        let curve = json!([[0, 0], "C", [1, 1], [2, 2], [3, 0]]);
        for request in [
            json!({"tracks":[{"net":"GND","layer":"TOP","width":5,"path":curve}]}),
            json!({"pours":[{"net":"GND","layer":"TOP","path":curve}]}),
            json!({"keepouts":[{"layer":"TOP","path":curve,"rules":["noWires"]}]}),
            json!({"outline":{"points":curve}}),
        ] {
            let text = refusal(request);
            assert!(
                text.contains("Bezier")
                    && text.contains("hangs the editor")
                    && !text.contains("changes nothing"),
                "{text}"
            );
        }
        let text = refusal(
            json!({"tracks":[{"net":"GND","layer":"TOP","width":5,"path":[[0,0],"ARC",[90,1,1]]}]}),
        );
        assert!(
            text.contains("joined by straight lines, not \"ARC\""),
            "{text}"
        );
        assert_eq!(text.matches("tracks[0]").count(), 1, "{text}");
    }

    #[test]
    fn an_edit_is_limited_to_what_one_call_can_finish() {
        let path: Vec<_> = (0..=MAX_ITEMS).map(|i| json!([i, 0])).collect();
        let edit = |path: &[Value]| json!({"tracks":[{"net":"GND", "layer":"TOP", "width":5, "path":path}]});
        assert_eq!(plan(edit(&path), &state()).unwrap().items(), MAX_ITEMS);
        let mut longer = path;
        longer.push(json!([-1, 0]));
        assert!(refusal(edit(&longer)).contains("more than 3000; split it"));
    }

    #[test]
    fn an_update_from_the_schematic_brings_its_parts_and_nets() {
        let mut before = state();
        // R1 was taken out of the schematic, R2 and U1 are new; U1 is on another page and X1
        // stays off the PCB. H1 is only on the PCB.
        before["design"]["parts"] = json!({"C1":{}, "R2":{}, "X1":{}});
        before["design"]["nets"] = json!({"NEW":["C1.1","U1.1"], "GND":["C1.2","R2.1"]});
        before["layout"]["pageParts"] = json!({"C1":true, "R2":true, "X1":false});
        before["design"]["placements"]["H1"] =
            json!({"id":"h", "x":0, "y":0, "rotation":0, "layer":1});
        let edit = json!({
            "updateFromSchematic": true,
            "parts": [{"designator":"R2", "x":50, "y":60}],
            "tracks": [{"net":"NEW", "layer":"BOTTOM", "width":10, "path":[[0,0],[9,9]]}]
        });
        let plan = plan(edit, &before).unwrap();
        let check = |after: &Value| plan.differences(&board(&before), &board(after)).unwrap();

        let mut after = before.clone();
        after["design"]["placements"] = json!({
            "C1": before["design"]["placements"]["C1"], "H1": before["design"]["placements"]["H1"],
            "R2": {"id":"r", "x":50, "y":60, "rotation":180, "layer":1},
            "U1": {"id":"u", "x":2222, "y":-900, "rotation":0, "layer":1}});
        after["design"]["pcbNets"] = json!({"NEW":["C1.1","U1.1"], "GND":["C1.2","H1.1","R2.1"]});
        after["layout"]["classes"]["HV"]["nets"] = json!([]);
        let track =
            json!({"kind":"line","id":"n","net":"NEW","layer":2,"width":10,"path":[0,0,"L",9,9]});
        after["geometry"]["tracks"]
            .as_array_mut()
            .unwrap()
            .push(track);
        assert_eq!(check(&after), Vec::<String>::new());

        for (part, says) in [
            ("U1", "missing part U1"),
            ("R2", "missing part R2"),
            ("H1", ""),
        ] {
            let mut other = after.clone();
            other["design"]["placements"]
                .as_object_mut()
                .unwrap()
                .remove(part);
            let found = check(&other).join("; ");
            assert_eq!(found, says, "{part}");
        }
        // The import answered `true` but did nothing.
        assert!(!check(&before).is_empty());
        let mut stray = after.clone();
        stray["design"]["placements"]["X1"] = json!({});
        assert_eq!(check(&stray), ["unexpected part X1"]);
    }

    #[test]
    fn copper_on_a_net_the_schematic_dropped_can_still_be_removed_by_net() {
        let mut old = state();
        old["geometry"]["vias"][0]["net"] = json!("OLD");
        let plan = plan(json!({"remove":{"nets":["OLD"]}}), &old).unwrap();
        assert_eq!(plan.script()["remove"], json!({"via":["v1"]}));
    }

    #[test]
    fn only_violations_the_edit_caused_are_new() {
        let violation = |error: &str, ids: [&str; 2], kinds: [&str; 2], at: [f64; 2]| {
            let id = |i: &str| if i.is_empty() { Value::Null } else { json!(i) };
            json!({"rule":"r", "error":error, "layers":[1], "position":{"x":at[0],"y":at[1]},
                "ids":[id(ids[0]), id(ids[1])], "types":kinds, "distance":0.0, "required":0.5984})
        };
        let pads = |at: [f64; 2]| violation("Safe Spacing", ["r1", "c2"], ["Pad", "Pad"], at);
        let pour = |id: &str, at: [f64; 2]| {
            violation("Safe Spacing", [id, "t1"], ["Copper Region", "Track"], at)
        };
        let board_wide = json!({"rule":"Import Changes", "error":"Netlist Error", "layers":[], "position":null,
            "ids":[null,null], "types":[null,null], "distance":null, "required":null});
        let with = |drc: Value| {
            let mut state = state();
            state["layout"]["drc"] = drc;
            board(&state)
        };
        let before = with(json!([
            pads([10.0, 10.0]),
            pour("x1", [50.0, 50.0]),
            board_wide
        ]));
        let new = |drc: Value| with(drc).new_violations(&before).unwrap();

        // The part moved with its violation; the pour was made again under another ID.
        let same = json!([pour("x2", [55.0, 50.0]), board_wide, pads([400.0, 10.0])]);
        assert_eq!(new(same), Vec::<Value>::new());
        assert_eq!(
            new(json!([violation(
                "No Connection",
                ["r1", "c1"],
                ["Pad", "Pad"],
                [0.0, 0.0]
            )])),
            Vec::<Value>::new()
        );

        let found = new(json!([pour("x2", [90.0, 50.0]), pour("x3", [50.0, 50.0])]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["position"], json!([90.0, 50.0]));
        let found = new(json!([pads([10.0, 10.0]), pads([10.0, 10.0])]));
        assert_eq!(
            found,
            [
                json!({"rule":"r", "error":"Safe Spacing", "layers":["TOP"], "position":[10.0, 10.0],
            "objects":["C1.2 (GND)", "R1.1 (SIG)"], "ids":["r1", "c2"], "distanceMil":0.0, "requiredMil":5.984})
            ]
        );
        let via = violation(
            "Safe Spacing",
            ["v1", "t1"],
            ["Via", "Track"],
            [500.0, 200.0],
        );
        assert_eq!(
            new(json!([via]))[0]["objects"],
            json!(["track SIG", "via GND"])
        );
        assert_eq!(before.violations(), 3);
    }

    #[test]
    fn parts_too_close_are_named_and_told_apart() {
        let close = |ids: [&str; 2], at: [f64; 2]| {
            json!({"rule":"otherClearance", "error":"Other Spacing", "layers":[1],
                "position":{"x":at[0],"y":at[1]}, "ids":ids, "types":["Device", "Device"],
                "distance":0.0, "required":0.3937})
        };
        let with = |drc: Value| {
            let mut state = state();
            let part = |id: &str| json!({"id":id, "footprint":"F", "footprintId":"f", "box":null});
            state["geometry"]["components"] =
                json!({"U1":part("u1"), "R4":part("r4"), "C5":part("c5")});
            state["layout"]["drc"] = drc;
            board(&state)
        };
        // The editor puts every violation of U1 at the same corner of it.
        let corner = [1254.4, 1004.7];
        let before = with(json!([close(["u1", "r4"], corner)]));
        let new = |drc: Value| with(drc).new_violations(&before).unwrap();
        let found = new(json!([close(["u1", "c5"], corner)]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["objects"], json!(["part C5", "part U1"]));
        let moved = json!([close(["r4", "u1"], [300.0, 80.0])]);
        assert_eq!(new(moved), Vec::<Value>::new());
    }

    #[test]
    fn a_pour_without_copper_is_a_warning() {
        let mut state = state();
        assert_eq!(board(&state).warnings().unwrap(), Vec::<String>::new());
        for poured in [json!([]), json!([{"pour":"p1", "layer":2, "fills":[]}])] {
            state["geometry"]["poured"] = poured;
            assert_eq!(
                board(&state).warnings().unwrap(),
                ["the GND pour on BOTTOM has no copper"]
            );
        }
    }
}
