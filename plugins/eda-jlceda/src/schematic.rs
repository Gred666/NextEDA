//! Plan a schematic drawing before the editor writes anything, and check what the editor saved
//! against that plan.
//!
//! The editor connects by geometry and shorts silently: a wire of one net laid over a wire of
//! another joins both and still answers `ok:true`. So every wire is checked here first, and all
//! problems are reported together while the workcopy is still untouched.
use crate::types::is_lcsc_number;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Editor schematic units are 10 mil; library pins sit on a 5-unit grid.
const GRID: f64 = 5.0;
/// Points closer than this are one point to the editor (`doc api SCH_PrimitiveWire`).
const SAME_POINT: f64 = 0.25;
/// Wire between a pin and its power or ground symbol. A symbol right on a pin does not connect.
const SYMBOL_STUB: f64 = 20.0;
/// Net name text: about 5 units per character, starting 10 units from the pin.
const LABEL_CHAR: f64 = 5.0;
const LABEL_MARGIN: f64 = 15.0;
/// Net names, wires and symbols one call may write; the part limit is `MAX_PARTS`.
const MAX_WIRES: usize = 1000;
pub(crate) const MAX_PARTS: usize = 100;
/// Properties the editor maintains itself; `update` refuses the whole call if one is present.
const RESERVED: [&str; 9] = [
    "Symbol",
    "SymbolName",
    "Device",
    "DeviceName",
    "Devices",
    "Footprint",
    "FootprintName",
    "Footprints",
    "Unique ID",
];
/// Properties that say which part this is: changing the text alone would not change the part.
const IDENTITY: [&str; 3] = ["Designator", "Supplier", "Supplier Part"];

/// One drawing request: everything in it is added to one schematic page.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct SchematicEdit {
    pub parts: Vec<PartPlacement>,
    pub nets: Vec<NetPins>,
    pub wires: Vec<WirePath>,
    pub no_connect: Vec<String>,
    pub properties: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartPlacement {
    pub designator: String,
    pub lcsc: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub rotation: u16,
    #[serde(default)]
    pub mirror: bool,
}

/// Pins to put on a net, each drawn as a short wire carrying the net name or a symbol.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetPins {
    pub net: String,
    pub pins: Vec<String>,
    #[serde(default, rename = "as")]
    pub mark: NetMark,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NetMark {
    #[default]
    Label,
    Power,
    Ground,
    AnalogGround,
    ProtectGround,
}

/// An explicit wire. Consecutive points that are not in line get a corner, horizontal first.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WirePath {
    pub net: String,
    pub points: Vec<WirePoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WirePoint {
    At([f64; 2]),
    Pin(String),
}

type Point = (f64, f64);

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bounds {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

/// A pin as `SCH_SourcePin.getGeometry` and `LIB_Symbol.getGeometry` report it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPin {
    pin_number: String,
    pin_name: String,
    x: f64,
    y: f64,
    side: String,
    body_b_box: Option<Bounds>,
}

/// What `resolve.js` found for one LCSC number.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Device {
    library_uuid: String,
    name: String,
    body: Bounds,
    pins: Vec<RawPin>,
}

#[derive(Debug, Clone)]
struct Pin {
    number: String,
    name: String,
    at: Point,
    /// Unit vector pointing away from the body.
    out: Point,
}

#[derive(Debug, Clone)]
struct Part {
    body: Option<Bounds>,
    pins: Vec<Pin>,
    new: bool,
}

/// A straight wire piece; `net` is `None` for an existing wire no pin or name identifies.
#[derive(Debug, Clone)]
struct Segment {
    from: Point,
    to: Point,
    net: Option<String>,
}

/// Rotation is counter-clockwise, then the mirror flips X (measured on 4.1.128, all 8 poses).
fn pose((x, y): Point, rotation: u16, mirror: bool) -> Point {
    let (x, y) = match rotation {
        90 => (-y, x),
        180 => (-x, -y),
        270 => (y, -x),
        _ => (x, y),
    };
    (if mirror { -x } else { x }, y)
}

fn outward(side: &str) -> Point {
    match side {
        "left" => (-1.0, 0.0),
        "right" => (1.0, 0.0),
        "top" => (0.0, 1.0),
        "bottom" => (0.0, -1.0),
        _ => (0.0, 0.0),
    }
}

fn same(a: Point, b: Point) -> bool {
    (a.0 - b.0).abs() <= SAME_POINT && (a.1 - b.1).abs() <= SAME_POINT
}

fn on_grid(value: f64) -> bool {
    value.is_finite() && value.abs() <= 100_000.0 && value % GRID == 0.0
}

impl Bounds {
    fn placed(self, at: Point, rotation: u16, mirror: bool) -> Self {
        let a = pose((self.min_x, self.min_y), rotation, mirror);
        let b = pose((self.max_x, self.max_y), rotation, mirror);
        Self {
            min_x: at.0 + a.0.min(b.0),
            min_y: at.1 + a.1.min(b.1),
            max_x: at.0 + a.0.max(b.0),
            max_y: at.1 + a.1.max(b.1),
        }
    }

    /// Whether the areas share more than an edge.
    fn overlaps(self, other: Self) -> bool {
        self.min_x + SAME_POINT < other.max_x
            && other.min_x + SAME_POINT < self.max_x
            && self.min_y + SAME_POINT < other.max_y
            && other.min_y + SAME_POINT < self.max_y
    }

    fn json(self) -> Value {
        json!([self.min_x, self.min_y, self.max_x, self.max_y])
    }
}

impl Segment {
    fn bounds(&self) -> Bounds {
        Bounds {
            min_x: self.from.0.min(self.to.0),
            min_y: self.from.1.min(self.to.1),
            max_x: self.from.0.max(self.to.0),
            max_y: self.from.1.max(self.to.1),
        }
    }

    fn contains(&self, (x, y): Point) -> bool {
        let b = self.bounds();
        x >= b.min_x - SAME_POINT
            && x <= b.max_x + SAME_POINT
            && y >= b.min_y - SAME_POINT
            && y <= b.max_y + SAME_POINT
    }

    fn ends_at(&self, p: Point) -> bool {
        same(self.from, p) || same(self.to, p)
    }

    fn vertical(&self) -> bool {
        (self.from.0 - self.to.0).abs() <= SAME_POINT
    }

    /// Whether the editor may join the two: an end on the other wire, or a shared stretch.
    /// Two wires that only cross in mid-air stay apart.
    fn joins(&self, other: &Self) -> bool {
        let (a, b) = (self.bounds(), other.bounds());
        let apart = a.min_x > b.max_x + SAME_POINT
            || b.min_x > a.max_x + SAME_POINT
            || a.min_y > b.max_y + SAME_POINT
            || b.min_y > a.max_y + SAME_POINT;
        !apart
            && (self.vertical() == other.vertical()
                || [self.from, self.to].into_iter().any(|p| other.contains(p))
                || [other.from, other.to].into_iter().any(|p| self.contains(p)))
    }
}

/// What `draw.js` runs, and what the saved page must then read back as.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    problems: Vec<String>,
    warnings: Vec<String>,
    layout: BTreeMap<String, Value>,
    script: Value,
    operations: usize,
    placed: BTreeMap<String, PartPlacement>,
    nets: BTreeMap<String, BTreeSet<String>>,
    no_connect: BTreeSet<(String, String)>,
    properties: BTreeMap<String, BTreeMap<String, String>>,
}

impl SchematicEdit {
    /// LCSC numbers to look up, each once.
    pub(crate) fn lcsc(&self) -> BTreeSet<&str> {
        self.parts.iter().map(|p| p.lcsc.as_str()).collect()
    }

    /// Refuse what needs no lookup to refuse.
    pub(crate) fn check(&self) -> Result<()> {
        let pins: usize = self.nets.iter().map(|n| n.pins.len()).sum();
        ensure!(
            !(self.parts.is_empty()
                && self.nets.is_empty()
                && self.wires.is_empty()
                && self.no_connect.is_empty()
                && self.properties.is_empty()),
            "nothing to draw: give parts, nets, wires, noConnect or properties"
        );
        ensure!(
            self.parts.len() <= MAX_PARTS && pins + self.wires.len() <= MAX_WIRES,
            "one call draws at most {MAX_PARTS} parts and {MAX_WIRES} net pins and wires; split the drawing"
        );
        for part in &self.parts {
            ensure!(
                is_lcsc_number(&part.lcsc),
                "{}: {:?} is not an LCSC number like C25804",
                part.designator,
                part.lcsc
            );
        }
        Ok(())
    }
}

impl Plan {
    /// `state` is what `inspect.js` read before the edit, `found` what `resolve.js` answered.
    pub(crate) fn new(edit: &SchematicEdit, state: &Value, found: &Value) -> Result<Self> {
        let snapshot = &state["snapshot"];
        let mut planner = Planner {
            parts: existing_parts(snapshot)?,
            nets: net_table(&snapshot["nets"])?,
            ..Planner::default()
        };
        planner.segments = existing_segments(snapshot, &planner)?;
        planner.existing = planner.segments.len();
        planner.place(edit, snapshot, found)?;
        planner.connect(edit);
        planner.leave_open(edit);
        planner.set_properties(edit);
        planner.check_wires();
        planner.finish(edit, found)
    }

    pub(crate) fn operations(&self) -> usize {
        self.operations
    }

    pub(crate) fn script(&self) -> &Value {
        &self.script
    }

    pub(crate) fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Refuse a drawing with problems, naming all of them.
    pub(crate) fn ensure_drawable(&self) -> Result<()> {
        ensure!(
            self.problems.is_empty(),
            "nothing was written; {} problem(s): {}",
            self.problems.len(),
            self.problems.join("; ")
        );
        Ok(())
    }

    /// Where every new part and its pins would land, for a caller still laying out the page.
    pub(crate) fn preview(&self) -> Value {
        json!({
            "drawable": self.problems.is_empty(),
            "problems": self.problems,
            "warnings": self.warnings,
            "parts": self.layout,
        })
    }

    /// Every way the reopened page differs from this plan; empty means it was drawn as asked.
    pub(crate) fn differences(&self, before: &Value, after: &Value) -> Result<Vec<String>> {
        let (old, new) = (&before["snapshot"], &after["snapshot"]);
        let mut found = Vec::new();
        let actual = net_table(&new["nets"])?;
        let names: BTreeSet<&String> = self.nets.keys().chain(actual.keys()).collect();
        for net in names {
            let empty = BTreeSet::new();
            let want = self.nets.get(net).unwrap_or(&empty);
            let got = actual.get(net).unwrap_or(&empty);
            if want != got {
                let list = |a: &BTreeSet<String>, b: &BTreeSet<String>| {
                    a.difference(b).cloned().collect::<Vec<_>>().join(" ")
                };
                found.push(format!(
                    "net {net}: missing [{}], unexpected [{}]",
                    list(want, got),
                    list(got, want)
                ));
            }
        }
        for (name, part) in object(&old["parts"])? {
            if new["parts"][name] != *part {
                found.push(format!("existing part {name} changed"));
            }
        }
        for name in object(&new["parts"])?.keys() {
            if !self.placed.contains_key(name) && old["parts"].get(name).is_none() {
                found.push(format!("unrequested part {name}"));
            }
        }
        for (name, want) in &self.placed {
            let (part, detail) = (&new["parts"][name], &after["details"][name]);
            let got = json!([
                part["supplier_part"],
                part["x"].as_f64(),
                part["y"].as_f64(),
                detail["rotation"].as_f64(),
                detail["mirror"]
            ]);
            let want = json!([
                want.lcsc,
                want.x,
                want.y,
                f64::from(want.rotation),
                want.mirror
            ]);
            if got != want {
                found.push(format!("part {name}: asked {want}, saved {got}"));
            }
        }
        for (name, pin) in &self.no_connect {
            let marked = after["details"][name]["noConnect"]
                .as_array()
                .is_some_and(|pins| pins.iter().any(|p| p == pin));
            if !marked {
                found.push(format!("{name}.{pin} is not marked no-connect"));
            }
        }
        for (name, wanted) in &self.properties {
            for (key, value) in wanted {
                let got = &after["details"][name]["properties"][key];
                if got != value {
                    found.push(format!("{name} property {key:?}: saved {got}"));
                }
            }
        }
        for table in ["placements", "vias", "pcbNets"] {
            if old[table] != new[table] {
                found.push(format!("the PCB changed ({table})"));
            }
        }
        Ok(found)
    }
}

/// Pins of the page's parts that are on no net and not marked no-connect, and nets with one
/// pin. The official check reports neither with a new project's default rules (measured on
/// 4.1.128), so a caller must see them here.
pub(crate) fn open_ends(state: &Value) -> Result<Value> {
    let nets = net_table(&state["snapshot"]["nets"])?;
    let connected: BTreeSet<&String> = nets.values().flatten().collect();
    let mut open = Vec::new();
    for (name, part) in object(&state["snapshot"]["parts"])? {
        let marked = state["details"][name]["noConnect"]
            .as_array()
            .context("missing no-connect marks")?;
        for pin in raw_pins(part, name)? {
            let id = format!("{name}.{}", pin.pin_number);
            if !connected.contains(&id) && !marked.iter().any(|m| *m == pin.pin_number) {
                open.push(format!("{id} ({})", pin.pin_name));
            }
        }
    }
    let single: BTreeMap<&String, &BTreeSet<String>> =
        nets.iter().filter(|(_, pins)| pins.len() == 1).collect();
    Ok(json!({"unconnectedPins": open, "singlePinNets": single}))
}

fn object(value: &Value) -> Result<&serde_json::Map<String, Value>> {
    value.as_object().context("incomplete schematic readback")
}

fn net_table(value: &Value) -> Result<BTreeMap<String, BTreeSet<String>>> {
    Ok(serde_json::from_value(value.clone())?)
}

fn raw_pins(part: &Value, name: &str) -> Result<Vec<RawPin>> {
    serde_json::from_value(part["pins"].clone()).with_context(|| format!("pins of {name}"))
}

fn existing_parts(snapshot: &Value) -> Result<BTreeMap<String, Part>> {
    let mut parts = BTreeMap::new();
    for (name, part) in object(&snapshot["parts"])? {
        let raw = raw_pins(part, name)?;
        parts.insert(
            name.clone(),
            Part {
                body: raw.first().and_then(|p| p.body_b_box),
                pins: raw
                    .into_iter()
                    .map(|p| Pin {
                        at: (p.x, p.y),
                        out: outward(&p.side),
                        number: p.pin_number,
                        name: p.pin_name,
                    })
                    .collect(),
                new: false,
            },
        );
    }
    Ok(parts)
}

/// The canvas lists a wire as `[x1,y1,x2,y2, ...]`, four numbers per straight piece.
fn existing_segments(snapshot: &Value, planner: &Planner) -> Result<Vec<Segment>> {
    let mut segments = Vec::new();
    for (id, wire) in object(&snapshot["wires"])? {
        let line: Vec<f64> = match serde_json::from_value::<Vec<f64>>(wire["line"].clone()) {
            Ok(flat) => flat,
            Err(_) => serde_json::from_value::<Vec<Vec<f64>>>(wire["line"].clone())
                .with_context(|| format!("shape of wire {id}"))?
                .concat(),
        };
        ensure!(line.len().is_multiple_of(4), "shape of wire {id}");
        let mut pieces: Vec<Segment> = line
            .chunks_exact(4)
            .map(|c| Segment {
                from: (c[0], c[1]),
                to: (c[2], c[3]),
                net: None,
            })
            .collect();
        // A wire named only by a power symbol has no name of its own; a pin on it tells.
        let net = wire["net"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                planner.pins().find_map(|(id, pin)| {
                    pieces
                        .iter()
                        .any(|s| s.ends_at(pin.at))
                        .then(|| planner.net_of(&id).map(str::to_owned))
                        .flatten()
                })
            });
        for piece in &mut pieces {
            piece.net.clone_from(&net);
        }
        segments.extend(pieces);
    }
    Ok(segments)
}

fn valid_designator(name: &str) -> bool {
    let digits = name.trim_start_matches(|c: char| c.is_ascii_uppercase());
    !digits.is_empty()
        && digits.len() < name.len()
        && !digits.starts_with('0')
        && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The editor upper-cases a wire's net name but not a symbol's, so a lower-case name would give
/// two nets. `$` starts the names it makes up itself.
fn valid_net(name: &str) -> bool {
    (1..=64).contains(&name.chars().count())
        && !name.starts_with('$')
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c.is_ascii_lowercase())
}

#[derive(Default)]
struct Planner {
    problems: Vec<String>,
    warnings: Vec<String>,
    parts: BTreeMap<String, Part>,
    nets: BTreeMap<String, BTreeSet<String>>,
    /// The `existing` wires already on the page first, then the planned ones.
    segments: Vec<Segment>,
    existing: usize,
    wires: Vec<Value>,
    symbols: Vec<Value>,
    no_connect: BTreeSet<(String, String)>,
}

impl Planner {
    fn pins(&self) -> impl Iterator<Item = (String, &Pin)> {
        self.parts.iter().flat_map(|(name, part)| {
            part.pins
                .iter()
                .map(move |pin| (format!("{name}.{}", pin.number), pin))
        })
    }

    fn net_of(&self, pin: &str) -> Option<&str> {
        self.nets
            .iter()
            .find(|(_, pins)| pins.contains(pin))
            .map(|(net, _)| net.as_str())
    }

    fn place(&mut self, edit: &SchematicEdit, snapshot: &Value, found: &Value) -> Result<()> {
        // The editor refuses a repeated designator only on the same page.
        let mut taken: BTreeSet<String> = self.parts.keys().cloned().collect();
        taken.extend(object(&snapshot["placements"])?.keys().cloned());
        taken.extend(
            self.nets
                .values()
                .flatten()
                .filter_map(|pin| Some(pin.split_once('.')?.0.to_owned())),
        );
        let mut added = Vec::new();
        for part in &edit.parts {
            let name = &part.designator;
            if !valid_designator(name) {
                self.problems.push(format!(
                    "designator {name:?}: expected upper-case letters and a number, like R12"
                ));
                continue;
            }
            if !taken.insert(name.clone()) {
                self.problems.push(format!("{name} already exists"));
                continue;
            }
            if !on_grid(part.x) || !on_grid(part.y) || !matches!(part.rotation, 0 | 90 | 180 | 270)
            {
                self.problems.push(format!(
                    "{name}: x and y must be multiples of {GRID} and rotation 0, 90, 180 or 270"
                ));
                continue;
            }
            let answer = &found["library"][&part.lcsc];
            if let Some(error) = answer["error"].as_str() {
                self.problems.push(format!("{name}: {} {error}", part.lcsc));
                continue;
            }
            let device: Device = serde_json::from_value(answer.clone())
                .with_context(|| format!("library data of {}", part.lcsc))?;
            let at = (part.x, part.y);
            let turned = |p| pose(p, part.rotation, part.mirror);
            let pins = device
                .pins
                .iter()
                .map(|p| {
                    let (dx, dy) = turned((p.x, p.y));
                    Pin {
                        number: p.pin_number.clone(),
                        name: p.pin_name.clone(),
                        at: (at.0 + dx, at.1 + dy),
                        out: turned(outward(&p.side)),
                    }
                })
                .collect();
            let body = device.body.placed(at, part.rotation, part.mirror);
            added.push((
                name.clone(),
                Part {
                    body: Some(body),
                    pins,
                    new: true,
                },
            ));
        }
        for (name, part) in added {
            for (other, placed) in &self.parts {
                if let (Some(a), Some(b)) = (part.body, placed.body)
                    && a.overlaps(b)
                {
                    self.problems.push(format!("{name} overlaps {other}"));
                }
                for pin in &part.pins {
                    if let Some(hit) = placed.pins.iter().find(|p| same(p.at, pin.at)) {
                        self.problems.push(format!(
                            "{name}.{} sits on {other}.{}",
                            pin.number, hit.number
                        ));
                    }
                }
            }
            self.parts.insert(name, part);
        }
        Ok(())
    }

    /// Pins named by `reference`: the pin of that number, else every pin of that name.
    fn resolve(&self, reference: &str) -> Result<Vec<(String, Pin)>> {
        let (name, wanted) = reference
            .split_once('.')
            .with_context(|| format!("pin {reference:?}: expected DESIGNATOR.PIN, like U1.3"))?;
        let part = self
            .parts
            .get(name)
            .with_context(|| format!("pin {reference:?}: no part {name} on this page"))?;
        let mut hits: Vec<&Pin> = part.pins.iter().filter(|p| p.number == wanted).collect();
        if hits.is_empty() {
            hits = part.pins.iter().filter(|p| p.name == wanted).collect();
        }
        if hits.is_empty() {
            let known: Vec<String> = part
                .pins
                .iter()
                .map(|p| format!("{} ({})", p.number, p.name))
                .collect();
            bail!(
                "pin {reference:?}: {name} has no such pin; it has {}",
                known.join(", ")
            );
        }
        Ok(hits
            .into_iter()
            .map(|p| (format!("{name}.{}", p.number), p.clone()))
            .collect())
    }

    /// Put a pin on a net. `false` when it was there already or cannot be.
    fn join(&mut self, net: &str, pin: &str) -> bool {
        match self.net_of(pin) {
            Some(on) if on == net => false,
            Some(on) => {
                let problem = format!("{pin} is on net {on}, not {net}");
                self.problems.push(problem);
                false
            }
            None => {
                self.nets
                    .entry(net.to_owned())
                    .or_default()
                    .insert(pin.to_owned());
                true
            }
        }
    }

    fn connect(&mut self, edit: &SchematicEdit) {
        let mut stubs = Vec::new();
        for entry in &edit.nets {
            if !valid_net(&entry.net) {
                self.problems.push(format!(
                    "net {:?}: use 1-64 characters without spaces or lower-case letters, not starting with $",
                    entry.net
                ));
                continue;
            }
            for reference in &entry.pins {
                match self.resolve(reference) {
                    Ok(pins) => {
                        for (id, pin) in pins {
                            if self.join(&entry.net, &id) {
                                stubs.push((id, pin, entry.net.as_str(), entry.mark));
                            }
                        }
                    }
                    Err(e) => self.problems.push(e.to_string()),
                }
            }
        }
        // Label lengths first: a symbol next to a label goes beyond its text.
        let label = |net: &str| {
            ((net.chars().count() as f64).mul_add(LABEL_CHAR, LABEL_MARGIN) / 10.0).ceil() * 10.0
        };
        let labels: Vec<(Point, Point, f64)> = stubs
            .iter()
            .filter(|(_, _, _, mark)| *mark == NetMark::Label)
            .map(|(_, pin, net, _)| (pin.at, pin.out, label(net)))
            .collect();
        for (id, pin, net, mark) in stubs {
            if pin.out == (0.0, 0.0) {
                self.problems.push(format!(
                    "{id}: the symbol does not say which way this pin points; connect it with wires"
                ));
                continue;
            }
            let length = if mark == NetMark::Label {
                label(net)
            } else {
                labels
                    .iter()
                    .filter(|(at, out, _)| {
                        let along = (at.0 - pin.at.0) * pin.out.1 + (at.1 - pin.at.1) * pin.out.0;
                        let across = (at.0 - pin.at.0) * pin.out.0 + (at.1 - pin.at.1) * pin.out.1;
                        *out == pin.out && along.abs() <= 10.0 && across.abs() <= SAME_POINT
                    })
                    .map(|(_, _, length)| length + 10.0)
                    .fold(SYMBOL_STUB, f64::max)
            };
            let end = (
                pin.out.0.mul_add(length, pin.at.0),
                pin.out.1.mul_add(length, pin.at.1),
            );
            let name = (mark == NetMark::Label).then_some(net);
            self.wires
                .push(json!({"line":[pin.at.0, pin.at.1, end.0, end.1], "net":name}));
            self.segments.push(Segment {
                from: pin.at,
                to: end,
                net: Some(net.to_owned()),
            });
            if let Some(kind) = mark.kind() {
                self.symbols.push(json!({
                    "type": kind, "net": net, "x": end.0, "y": end.1, "rotation": mark.rotation(pin.out),
                }));
            }
        }
        self.draw_wires(edit);
    }

    fn draw_wires(&mut self, edit: &SchematicEdit) {
        let mut paths = Vec::new();
        for wire in &edit.wires {
            let points = if valid_net(&wire.net) {
                self.path(wire)
            } else {
                Err(anyhow::anyhow!("invalid net name"))
            };
            match points {
                Ok(points) => paths.push((wire.net.as_str(), points)),
                Err(e) => self
                    .problems
                    .push(format!("wire of net {:?}: {e:#}", wire.net)),
            }
        }
        // A join in the middle of a wire shows its dot only if the wire is written in two pieces.
        let ends: Vec<(&str, Point)> = paths
            .iter()
            .flat_map(|(net, points)| {
                [points.first(), points.last()]
                    .into_iter()
                    .flatten()
                    .map(|p| (*net, *p))
            })
            .chain(self.pins().filter_map(|(id, pin)| {
                let net = self.net_of(&id)?;
                edit.wires
                    .iter()
                    .find(|w| w.net == net)
                    .map(|w| (w.net.as_str(), pin.at))
            }))
            .collect();
        for (net, points) in &paths {
            for piece in split(
                points,
                ends.iter().filter(|(n, _)| n == net).map(|(_, p)| *p),
            ) {
                let segments: Vec<Segment> = piece
                    .windows(2)
                    .map(|w| Segment {
                        from: w[0],
                        to: w[1],
                        net: Some((*net).to_owned()),
                    })
                    .collect();
                // One name per connected drawing; a wire that touches a named one repeats nothing.
                let named = segments.iter().any(|s| {
                    self.segments
                        .iter()
                        .any(|other| other.net == s.net && s.joins(other))
                });
                let line: Vec<f64> = piece.iter().flat_map(|p| [p.0, p.1]).collect();
                self.wires
                    .push(json!({"line":line, "net":(!named).then_some(*net)}));
                self.segments.extend(segments);
            }
        }
    }

    /// Corner points of an explicit wire, putting the pins it names on its net.
    fn path(&mut self, wire: &WirePath) -> Result<Vec<Point>> {
        ensure!(wire.points.len() >= 2, "needs at least two points");
        let mut points: Vec<Point> = Vec::new();
        for point in &wire.points {
            let next = match point {
                WirePoint::At([x, y]) => {
                    ensure!(
                        on_grid(*x) && on_grid(*y),
                        "[{x}, {y}] must be multiples of {GRID}"
                    );
                    (*x, *y)
                }
                WirePoint::Pin(reference) => {
                    let pins = self.resolve(reference)?;
                    ensure!(
                        pins.len() == 1,
                        "{reference} names {} pins; use a pin number",
                        pins.len()
                    );
                    let (id, pin) = &pins[0];
                    self.join(&wire.net, id);
                    pin.at
                }
            };
            if let Some(&last) = points.last() {
                ensure!(!same(last, next), "repeats a point");
                if last.0 != next.0 && last.1 != next.1 {
                    points.push((next.0, last.1));
                }
            }
            points.push(next);
        }
        Ok(points)
    }

    fn leave_open(&mut self, edit: &SchematicEdit) {
        for reference in &edit.no_connect {
            match self.resolve(reference) {
                Ok(pins) => {
                    for (id, pin) in pins {
                        if let Some(net) = self.net_of(&id) {
                            let problem = format!("{id} is on net {net}, not no-connect");
                            self.problems.push(problem);
                        } else if let Some((part, _)) = id.split_once('.') {
                            self.no_connect.insert((part.to_owned(), pin.number));
                        }
                    }
                }
                Err(e) => self.problems.push(e.to_string()),
            }
        }
    }

    fn set_properties(&mut self, edit: &SchematicEdit) {
        for (name, properties) in &edit.properties {
            if !self.parts.contains_key(name) {
                self.problems
                    .push(format!("properties: no part {name} on this page"));
            }
            for key in properties.keys() {
                if key.trim().is_empty()
                    || RESERVED.contains(&key.as_str())
                    || IDENTITY.contains(&key.as_str())
                {
                    self.problems.push(format!(
                        "{name}: property {key:?} belongs to the part itself and cannot be set"
                    ));
                }
            }
        }
    }

    /// Look for planned wires the editor would join to something else.
    fn check_wires(&mut self) {
        let mut problems = BTreeSet::new();
        for (i, wire) in self.segments.iter().enumerate().skip(self.existing) {
            let net = wire.net.as_deref().unwrap_or_default();
            let place = format!(
                "({}, {})-({}, {})",
                wire.from.0, wire.from.1, wire.to.0, wire.to.1
            );
            for other in &self.segments[..i] {
                if other.net != wire.net && wire.joins(other) {
                    let with = other.net.as_deref().unwrap_or("an unnamed wire");
                    problems.insert(format!("wire {place} of {net} would short to {with}"));
                }
            }
            for (id, pin) in self.pins() {
                if wire.contains(pin.at) && self.net_of(&id) != Some(net) {
                    problems.insert(format!("wire {place} of {net} runs over {id}"));
                }
            }
            for (name, part) in &self.parts {
                if part.body.is_some_and(|body| body.overlaps(padded(wire))) {
                    problems.insert(format!("wire {place} of {net} runs through {name}"));
                }
            }
        }
        self.problems.extend(problems);
    }

    fn finish(mut self, edit: &SchematicEdit, found: &Value) -> Result<Plan> {
        // The page frame, when the page has one.
        if let Ok(sheet) = serde_json::from_value::<Bounds>(found["sheet"].clone()) {
            for (name, part) in self.parts.iter().filter(|(_, p)| p.new) {
                if part.body.is_some_and(|b| {
                    b.min_x < sheet.min_x
                        || b.min_y < sheet.min_y
                        || b.max_x > sheet.max_x
                        || b.max_y > sheet.max_y
                }) {
                    self.warnings
                        .push(format!("{name} is outside the page frame {}", sheet.json()));
                }
            }
        }
        let new = |name: &String| self.parts.get(name).filter(|p| p.new);
        let layout = edit
            .parts
            .iter()
            .filter_map(|p| {
                let part = new(&p.designator)?;
                let pins: Vec<Value> = part
                    .pins
                    .iter()
                    .map(|p| json!({"number":p.number, "name":p.name, "x":p.at.0, "y":p.at.1}))
                    .collect();
                Some((
                    p.designator.clone(),
                    json!({"body": part.body.map(Bounds::json), "pins": pins}),
                ))
            })
            .collect();
        let parts: Vec<Value> = edit
            .parts
            .iter()
            .filter_map(|p| {
                let device: Device =
                    serde_json::from_value(found["library"][&p.lcsc].clone()).ok()?;
                let pins: Vec<Value> = new(&p.designator)?
                    .pins
                    .iter()
                    .map(|p| json!([p.number, p.at.0, p.at.1]))
                    .collect();
                Some(json!({
                    "designator": p.designator, "libraryUuid": device.library_uuid,
                    "name": device.name, "x": p.x, "y": p.y, "rotation": p.rotation,
                    "mirror": p.mirror, "pins": pins,
                }))
            })
            .collect();
        let script = json!({
            "parts": parts, "wires": self.wires, "symbols": self.symbols,
            "noConnect": self.no_connect, "properties": edit.properties, "reserved": RESERVED,
        });
        Ok(Plan {
            operations: parts.len()
                + self.wires.len()
                + self.symbols.len()
                + self.no_connect.len()
                + edit.properties.len(),
            problems: self.problems,
            warnings: self.warnings,
            layout,
            script,
            placed: edit
                .parts
                .iter()
                .map(|p| (p.designator.clone(), p.clone()))
                .collect(),
            nets: self.nets,
            no_connect: self.no_connect,
            properties: edit.properties.clone(),
        })
    }
}

/// The area of a wire, with just enough width for `Bounds::overlaps` to notice it inside a body.
fn padded(wire: &Segment) -> Bounds {
    let b = wire.bounds();
    let pad = 2.0 * SAME_POINT;
    Bounds {
        min_x: b.min_x - if wire.vertical() { pad } else { 0.0 },
        max_x: b.max_x + if wire.vertical() { pad } else { 0.0 },
        min_y: b.min_y - if wire.vertical() { 0.0 } else { pad },
        max_y: b.max_y + if wire.vertical() { 0.0 } else { pad },
    }
}

/// Cut a wire where one of `joints` lies between its ends.
fn split(points: &[Point], joints: impl Iterator<Item = Point>) -> Vec<Vec<Point>> {
    let joints: Vec<Point> = joints.collect();
    let mut pieces = Vec::new();
    let mut piece = vec![points[0]];
    for pair in points.windows(2) {
        let segment = Segment {
            from: pair[0],
            to: pair[1],
            net: None,
        };
        let mut cuts: Vec<Point> = joints
            .iter()
            .copied()
            .filter(|p| segment.contains(*p) && !segment.ends_at(*p))
            .collect();
        let far = |p: &Point| (p.0 - pair[0].0).abs() + (p.1 - pair[0].1).abs();
        cuts.sort_by(|a, b| far(a).total_cmp(&far(b)));
        cuts.dedup_by(|a, b| same(*a, *b));
        for cut in cuts {
            piece.push(cut);
            pieces.push(std::mem::replace(&mut piece, vec![cut]));
        }
        piece.push(pair[1]);
    }
    pieces.push(piece);
    pieces
}

impl NetMark {
    /// `ESCH_SourcePrimitiveComponentNetFlagType` value; a label is no symbol.
    fn kind(self) -> Option<&'static str> {
        match self {
            Self::Label => None,
            Self::Power => Some("Power"),
            Self::Ground => Some("Ground"),
            Self::AnalogGround => Some("AnalogGround"),
            Self::ProtectGround => Some("ProtectGround"),
        }
    }

    /// Turn the symbol to continue away from the part. Unrotated, power points up, ground down.
    fn rotation(self, out: Point) -> u16 {
        let up = match (out.0 as i8, out.1 as i8) {
            (-1, _) => 90,
            (1, _) => 270,
            (_, -1) => 180,
            _ => 0,
        };
        if self == Self::Power {
            up
        } else {
            (up + 180) % 360
        }
    }
}
