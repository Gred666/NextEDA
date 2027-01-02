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

mod removal;
use removal::Removal;

/// Editor schematic units are 10 mil; library pins sit on a 5-unit grid.
const GRID: f64 = 5.0;
/// Points closer than this are one point to the editor (`doc api SCH_PrimitiveWire`).
const SAME_POINT: f64 = 0.25;
/// Wire between a pin and its power or ground symbol. A symbol right on a pin does not connect.
const SYMBOL_STUB: f64 = 20.0;
/// Drawn size of a power or ground symbol, away from the wire and across it.
const SYMBOL_SIZE: f64 = 20.0;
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

/// One drawing request for one schematic page: what to take away, then what to add.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct SchematicEdit {
    /// Designators of parts to delete, with the wires that only they used.
    pub remove: Vec<String>,
    /// Pins to take off whatever they are connected to, like `J1.B5`.
    pub disconnect: Vec<String>,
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
    /// One per unit drawn on the page.
    bodies: Vec<Bounds>,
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

impl Part {
    fn covers(&self, area: Bounds) -> bool {
        self.bodies.iter().any(|body| body.overlaps(area))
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

    fn same_as(&self, other: &Self) -> bool {
        self.ends_at(other.from) && self.ends_at(other.to)
    }

    fn length(&self) -> f64 {
        (self.to.0 - self.from.0).abs() + (self.to.1 - self.from.1).abs()
    }

    /// The pieces left when cut at those of `joints` that lie between the ends.
    fn cut_at(&self, joints: impl Iterator<Item = Point>) -> Vec<Self> {
        let far = |p: &Point| (p.0 - self.from.0).abs() + (p.1 - self.from.1).abs();
        let mut points: Vec<Point> = joints
            .filter(|p| self.contains(*p) && !self.ends_at(*p))
            .collect();
        points.sort_by(|a, b| far(a).total_cmp(&far(b)));
        points.dedup_by(|a, b| same(*a, *b));
        points.insert(0, self.from);
        points.push(self.to);
        points
            .windows(2)
            .map(|w| Self {
                from: w[0],
                to: w[1],
                net: self.net.clone(),
            })
            .collect()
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

/// Something that looks wrong on the page though it connects right.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Warning {
    pub(crate) text: String,
    /// The same in the words of the user's confirmation.
    pub(crate) for_user: String,
}

/// What `draw.js` runs, and what the saved page must then read back as.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    problems: Vec<String>,
    warnings: Vec<Warning>,
    layout: BTreeMap<String, Value>,
    script: Value,
    operations: usize,
    placed: BTreeMap<String, PartPlacement>,
    nets: BTreeMap<String, BTreeSet<String>>,
    no_connect: BTreeSet<(String, String)>,
    properties: BTreeMap<String, BTreeMap<String, String>>,
    removed: BTreeSet<String>,
    removal: Removal,
}

/// What an edit did to a page that a comparison of its parts and nets does not show.
#[derive(Debug, Default)]
pub(crate) struct BesideNets {
    /// Parts taken away and placed anew under the same designator.
    pub replaced: Vec<String>,
    pub properties: Vec<PropertyDelta>,
    /// Pins marked no-connect that were not before.
    pub no_connect: Vec<String>,
    pub wires: usize,
    /// Power and ground symbols.
    pub symbols: usize,
    pub erased_wires: usize,
    pub shortened_wires: usize,
    /// Power and ground symbols and ports.
    pub removed_symbols: usize,
}

#[derive(Debug)]
pub(crate) struct PropertyDelta {
    pub part: String,
    pub key: String,
    /// `None` for a part that this edit placed.
    pub before: Option<Value>,
    pub after: String,
    pub supplier_part: Value,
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
            !(self.remove.is_empty()
                && self.disconnect.is_empty()
                && self.parts.is_empty()
                && self.nets.is_empty()
                && self.wires.is_empty()
                && self.no_connect.is_empty()
                && self.properties.is_empty()),
            "nothing to draw: give remove, disconnect, parts, nets, wires, noConnect or properties"
        );
        ensure!(
            self.parts.len() <= MAX_PARTS
                && self.remove.len() <= MAX_PARTS
                && pins + self.wires.len() + self.disconnect.len() <= MAX_WIRES,
            "one call draws or removes at most {MAX_PARTS} parts and {MAX_WIRES} net pins and wires; split the drawing"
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
        let before_nets = net_table(&snapshot["nets"])?;
        let mut planner = Planner {
            parts: existing_parts(snapshot)?,
            nets: before_nets.clone(),
            before_nets,
            units: units(snapshot)?,
            ..Planner::default()
        };
        let mut wire_list = wires(snapshot)?;
        let removal = planner.remove(edit, state, &wire_list)?;
        wire_list.retain(|wire| !removal.wires.contains(&wire.id));
        for (n, (pieces, net)) in removal.redrawn.iter().enumerate() {
            wire_list.push(removal::Wire {
                id: format!("redrawn {n}"),
                net: net.clone().unwrap_or_default(),
                pieces: pieces.clone(),
            });
        }
        planner.segments = existing_segments(&wire_list, &planner);
        planner.existing = planner.segments.len();
        planner.place(edit, snapshot, found)?;
        planner.connect(edit, &removal.labels);
        planner.check_parted(&removal.parted);
        planner.leave_open(edit);
        planner.set_properties(edit);
        planner.check_wires(&removal.labels);
        planner.finish(edit, state, found, removal)
    }

    pub(crate) fn operations(&self) -> usize {
        self.operations
    }

    pub(crate) fn script(&self) -> &Value {
        &self.script
    }

    pub(crate) fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    pub(crate) fn warning_texts(&self) -> Vec<&str> {
        self.warnings.iter().map(|w| w.text.as_str()).collect()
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
        let mut preview = json!({
            "drawable": self.problems.is_empty(),
            "problems": self.problems,
            "warnings": self.warning_texts(),
            "parts": self.layout,
        });
        if !self.removed.is_empty() || !self.removal.is_empty() {
            preview["removes"] = json!({
                "parts": self.removed,
                "wires": self.removal.wires.len(),
                "symbols": self.removal.symbols.len(),
                "redrawnWires": self.removal.redrawn.len(),
            });
        }
        preview
    }

    /// Every way the reopened page differs from this plan; empty means it was drawn as asked.
    pub(crate) fn differences(&self, before: &Value, after: &Value) -> Result<Vec<String>> {
        let (old, new) = (&before["snapshot"], &after["snapshot"]);
        let mut found = Vec::new();
        let actual = net_table(&new["nets"])?;
        // The editor numbers unnamed nets as it likes, so those are matched by their pins.
        let list = |a: &BTreeSet<String>, b: &BTreeSet<String>| {
            a.difference(b).cloned().collect::<Vec<_>>().join(" ")
        };
        let unnamed = |net: &str| net.starts_with('$');
        let pins_of_unnamed = |nets: &BTreeMap<String, BTreeSet<String>>| -> BTreeSet<_> {
            nets.iter()
                .filter(|(net, _)| unnamed(net))
                .map(|(_, pins)| pins.clone())
                .collect()
        };
        let (planned, saved) = (pins_of_unnamed(&self.nets), pins_of_unnamed(&actual));
        let empty = BTreeSet::new();
        let mut differ = |net: &str, want: &BTreeSet<String>, got: &BTreeSet<String>| {
            if want != got {
                found.push(format!(
                    "net {net}: missing [{}], unexpected [{}]",
                    list(want, got),
                    list(got, want)
                ));
            }
        };
        let names: BTreeSet<&String> = self.nets.keys().chain(actual.keys()).collect();
        for net in names.into_iter().filter(|net| !unnamed(net)) {
            let want = self.nets.get(net).unwrap_or(&empty);
            differ(net, want, actual.get(net).unwrap_or(&empty));
        }
        for (net, pins) in actual.iter().filter(|(net, _)| unnamed(net)) {
            if !planned.contains(pins) {
                differ(net, &empty, pins);
            }
        }
        for (net, pins) in self.nets.iter().filter(|(net, _)| unnamed(net)) {
            if !saved.contains(pins) {
                differ(net, pins, &empty);
            }
        }
        let taking_away = !self.removed.is_empty() || !self.removal.is_empty();
        for (name, part) in object(&old["parts"])? {
            if self.removed.contains(name) {
                if !self.placed.contains_key(name) && new["parts"].get(name).is_some() {
                    found.push(format!("part {name} is still there"));
                }
                continue;
            }
            if new["parts"][name] != *part {
                found.push(format!("existing part {name} changed"));
            }
            let asked = self.properties.contains_key(name)
                || self.no_connect.iter().any(|(part, _)| part == name);
            if !asked && before["details"][name] != after["details"][name] {
                found.push(format!("existing part {name} was turned or relabelled"));
            } else if asked {
                let (old_d, new_d) = (&before["details"][name], &after["details"][name]);
                if old_d["rotation"] != new_d["rotation"] || old_d["mirror"] != new_d["mirror"] {
                    found.push(format!("existing part {name} was turned or mirrored"));
                }
            }
        }
        if taking_away {
            let drawn = wires(new)?;
            let was_drawn = wires(old)?;
            for (kind, table, gone) in [
                (
                    "wire",
                    "wires",
                    self.removal.wires.iter().collect::<BTreeSet<_>>(),
                ),
                ("symbol", "symbols", self.removal.symbols.keys().collect()),
            ] {
                let (old, new) = if table == "wires" {
                    (&old[table], &new[table])
                } else {
                    (&before[table], &after[table])
                };
                for (id, item) in object(old)? {
                    if gone.contains(id) {
                        if new.get(id).is_some() {
                            found.push(format!("{kind} {id} is still there"));
                        }
                    } else if item != &new[id]
                        && !was_drawn.iter().any(|w| w.id == *id && w.is_among(&drawn))
                    {
                        found.push(format!("{kind} {id} changed, which was not asked for"));
                    }
                }
            }
            let old_symbols = object(&before["symbols"])?;
            let extra_symbols: Vec<&String> = object(&after["symbols"])?
                .keys()
                .filter(|id| !old_symbols.contains_key(*id))
                .collect();
            let planned_symbols = self.script["symbols"].as_array().map_or(0, Vec::len);
            if extra_symbols.len() != planned_symbols {
                found.push(format!(
                    "expected {planned_symbols} new symbol(s), saved {}",
                    extra_symbols.len()
                ));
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
            let units = unit_properties(&after["details"][name]);
            for (key, value) in wanted {
                if let Some(unit) = units.iter().find(|unit| unit[key] != *value) {
                    found.push(format!("{name} property {key:?}: saved {}", unit[key]));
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

impl Plan {
    /// `before` and `after` are as for [`Plan::differences`], which found none.
    pub(crate) fn beside_nets(&self, before: &Value, after: &Value) -> BesideNets {
        let drawn = |what: &str| self.script[what].as_array().map_or(0, Vec::len);
        let placed = self.placed.keys();
        let mut done = BesideNets {
            replaced: placed
                .filter(|name| self.removed.contains(*name))
                .cloned()
                .collect(),
            wires: drawn("wires").saturating_sub(self.removal.redrawn.len()),
            symbols: drawn("symbols"),
            erased_wires: self.removal.erased,
            shortened_wires: self.removal.shortened,
            removed_symbols: self.removal.symbols.len(),
            ..BesideNets::default()
        };
        for (part, wanted) in &self.properties {
            let old = if self.placed.contains_key(part) {
                &Value::Null
            } else {
                &before["details"][part]
            };
            for (key, value) in wanted {
                let units = unit_properties(old);
                let changed = units.iter().find(|unit| unit[key] != *value);
                done.properties.extend(changed.map(|unit| PropertyDelta {
                    part: part.clone(),
                    key: key.clone(),
                    before: old.is_object().then(|| unit[key].clone()),
                    after: value.clone(),
                    supplier_part: after["snapshot"]["parts"][part]["supplier_part"].clone(),
                }));
            }
        }
        for (part, pin) in &self.no_connect {
            let marked = (!self.placed.contains_key(part))
                .then(|| before["details"][part]["noConnect"].as_array())
                .flatten();
            if !marked.is_some_and(|pins| pins.iter().any(|p| p == pin)) {
                done.no_connect.push(format!("{part}.{pin}"));
            }
        }
        done
    }
}

/// The properties of each unit of a part, from its `details`.
fn unit_properties(detail: &Value) -> Vec<&Value> {
    match detail["unitProperties"].as_array() {
        Some(units) => units.iter().collect(),
        None => vec![&detail["properties"]],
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
    let dangling = removal::dangling_wires(state)?;
    Ok(json!({"unconnectedPins": open, "singlePinNets": single, "danglingWires": dangling}))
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
        let mut bodies: Vec<Bounds> = raw.iter().filter_map(|p| p.body_b_box).collect();
        bodies.dedup();
        parts.insert(
            name.clone(),
            Part {
                bodies,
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

/// The symbol IDs of every part drawn as several units, as `common.js` joined them.
fn units(snapshot: &Value) -> Result<BTreeMap<String, Vec<String>>> {
    #[derive(Deserialize)]
    struct Unit {
        id: String,
    }
    let mut found = BTreeMap::new();
    for (name, part) in object(&snapshot["parts"])? {
        if let Some(units) = part.get("units") {
            let units: Vec<Unit> = serde_json::from_value(units.clone())
                .with_context(|| format!("units of {name}"))?;
            found.insert(name.clone(), units.into_iter().map(|u| u.id).collect());
        }
    }
    Ok(found)
}

/// The canvas lists a wire as `[x1,y1,x2,y2, ...]`, four numbers per straight piece.
fn wires(snapshot: &Value) -> Result<Vec<removal::Wire>> {
    let mut wires = Vec::new();
    for (id, wire) in object(&snapshot["wires"])? {
        let line: Vec<f64> = match serde_json::from_value::<Vec<f64>>(wire["line"].clone()) {
            Ok(flat) => flat,
            Err(_) => serde_json::from_value::<Vec<Vec<f64>>>(wire["line"].clone())
                .with_context(|| format!("shape of wire {id}"))?
                .concat(),
        };
        ensure!(line.len().is_multiple_of(4), "shape of wire {id}");
        wires.push(removal::Wire {
            id: id.clone(),
            net: wire["net"].as_str().unwrap_or_default().to_owned(),
            pieces: line
                .chunks_exact(4)
                .map(|c| ((c[0], c[1]), (c[2], c[3])))
                .collect(),
        });
    }
    Ok(wires)
}

fn existing_segments(wires: &[removal::Wire], planner: &Planner) -> Vec<Segment> {
    let mut segments = Vec::new();
    for wire in wires {
        let mut pieces: Vec<Segment> = wire
            .pieces
            .iter()
            .map(|&(from, to)| Segment {
                from,
                to,
                net: None,
            })
            .collect();
        // A wire named only by a power symbol has no name of its own; a pin on it tells.
        let net = Some(wire.net.clone())
            .filter(|n| !n.is_empty())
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
    segments
}

fn valid_designator(name: &str) -> bool {
    let digits = name.trim_start_matches(|c: char| c.is_ascii_uppercase());
    !digits.is_empty()
        && digits.len() < name.len()
        && !digits.starts_with('0')
        && digits.bytes().all(|b| b.is_ascii_digit())
}

const NET_RULE: &str =
    "a net name has 1-64 characters, no spaces or lower-case letters, and does not start with $";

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
    warnings: Vec<Warning>,
    parts: BTreeMap<String, Part>,
    nets: BTreeMap<String, BTreeSet<String>>,
    before_nets: BTreeMap<String, BTreeSet<String>>,
    /// The `existing` wires already on the page first, then the planned ones.
    segments: Vec<Segment>,
    existing: usize,
    /// Power and ground symbols to add, and where.
    symbols: Vec<(Value, Point)>,
    no_connect: BTreeSet<(String, String)>,
    /// The symbols of each part on the page that is drawn as several units.
    units: BTreeMap<String, Vec<String>>,
    removed: BTreeSet<String>,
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

    /// Take `edit.remove` and `edit.disconnect` off the page as planned so far.
    fn remove(
        &mut self,
        edit: &SchematicEdit,
        state: &Value,
        wires: &[removal::Wire],
    ) -> Result<Removal> {
        let mut cut = BTreeMap::new();
        for reference in &edit.disconnect {
            match self.resolve(reference) {
                Ok(pins) => {
                    for (id, pin) in pins {
                        let wired = self.net_of(&id).is_some()
                            || wires.iter().any(|w| {
                                w.pieces
                                    .iter()
                                    .any(|&(a, b)| same(a, pin.at) || same(b, pin.at))
                            });
                        if wired {
                            cut.insert(id, pin.at);
                        } else {
                            self.problems.push(format!("{id} is not connected"));
                        }
                    }
                }
                Err(e) => self.problems.push(e.to_string()),
            }
        }
        for name in &edit.remove {
            match self.parts.get(name) {
                Some(part) => cut.extend(
                    part.pins
                        .iter()
                        .map(|pin| (format!("{name}.{}", pin.number), pin.at)),
                ),
                None => self
                    .problems
                    .push(format!("remove: no part {name} on this page")),
            }
        }
        if edit.remove.is_empty() && edit.disconnect.is_empty() {
            return Ok(Removal::default());
        }
        let kept: Vec<(String, Point)> = self
            .pins()
            .filter(|(id, _)| !cut.contains_key(id))
            .map(|(id, pin)| (id, pin.at))
            .collect();
        let mut removal = Removal::plan(
            &cut,
            &edit.remove,
            &kept,
            wires,
            &state["symbols"],
            &mut self.nets,
            &mut self.problems,
        )?;
        for name in &edit.remove {
            if self.parts.remove(name).is_some() {
                self.removed.insert(name.clone());
                let units = self.units.remove(name);
                let single = || {
                    state["snapshot"]["parts"][name]["id"]
                        .as_str()
                        .map(|id| vec![id.to_owned()])
                };
                removal.parts.extend(
                    units
                        .or_else(single)
                        .with_context(|| format!("no ID of {name}"))?,
                );
                let pins = self.nets.values().flatten();
                let elsewhere: Vec<&str> = pins
                    .filter(|pin| removal::is_pin_of(pin, name))
                    .map(String::as_str)
                    .collect();
                if !elsewhere.is_empty() {
                    self.warnings.push(Warning {
                        text: format!(
                            "{name} goes from this page only: its pins {} are on another page",
                            elsewhere.join(" ")
                        ),
                        for_user: format!(
                            "{name} 只删了这一页上的部分，别的图页上还有：{}",
                            elsewhere.join("、")
                        ),
                    });
                }
            }
        }
        Ok(removal)
    }

    fn place(&mut self, edit: &SchematicEdit, snapshot: &Value, found: &Value) -> Result<()> {
        // The editor refuses a repeated designator only on the same page.
        let mut taken: BTreeSet<String> = self.parts.keys().cloned().collect();
        taken.extend(
            object(&snapshot["placements"])?
                .keys()
                .filter(|name| !self.removed.contains(*name))
                .cloned(),
        );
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
            if self.removed.contains(name) {
                self.warnings.push(Warning {
                    text: format!(
                        "{name} is removed and placed anew: the PCB sees a different part"
                    ),
                    for_user: format!("删掉并重新放了 {name}：PCB 上会当作新器件"),
                });
            }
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
                    bodies: vec![body],
                    pins,
                    new: true,
                },
            ));
        }
        for (name, part) in added {
            for (other, placed) in &self.parts {
                if part.bodies.iter().any(|body| placed.covers(*body)) {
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

    /// Pins nobody named must not lose each other: refuse unless the edit joins them again.
    fn check_parted(&mut self, parted: &[(String, Vec<BTreeSet<String>>)]) {
        for (_, groups) in parted {
            let nets: BTreeSet<Option<&str>> = groups
                .iter()
                .flatten()
                .map(|pin| self.net_of(pin))
                .collect();
            if nets.len() == 1 && !nets.contains(&None) {
                continue;
            }
            let groups: Vec<String> = groups
                .iter()
                .map(|pins| {
                    pins.iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect();
            self.problems.push(format!(
                "this would also part [{}]: only this wire, which has no net name, joins them. Name all of them in disconnect too and put them on one new net name in nets",
                groups.join("] from [")
            ));
        }
    }

    fn connect(&mut self, edit: &SchematicEdit, labels: &[NetPins]) {
        let mut stubs = Vec::new();
        for entry in edit.nets.iter().chain(labels) {
            if !valid_net(&entry.net) {
                self.problems
                    .push(format!("net {:?}: {NET_RULE}", entry.net));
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
        let mut boxes = Vec::new();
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
            self.segments.push(Segment {
                from: pin.at,
                to: end,
                net: Some(net.to_owned()),
            });
            if let Some(kind) = mark.kind() {
                let rotation = mark.rotation(pin.out);
                self.symbols.push((
                    json!({"type":kind, "net":net, "x":end.0, "y":end.1, "rotation":rotation}),
                    end,
                ));
                boxes.push((id, symbol_box(end, pin.out)));
            }
        }
        self.warn_of_covered(&boxes);
        self.draw_wires(edit);
        self.split_at_joints();
    }

    /// Symbols drawn over a part or over each other connect correctly but cannot be read.
    fn warn_of_covered(&mut self, boxes: &[(String, Bounds)]) {
        for (i, (pin, area)) in boxes.iter().enumerate() {
            let parts = self
                .parts
                .iter()
                .filter(|(_, part)| part.covers(*area))
                .map(|(name, _)| (name.clone(), format!("器件 {name}")));
            let symbols = boxes[..i]
                .iter()
                .filter(|(_, other)| other.overlaps(*area))
                .map(|(other, _)| {
                    (
                        format!(
                            "that of {other}; join such pins with a wire and give one the symbol"
                        ),
                        format!("{other} 的符号"),
                    )
                });
            let covered = parts.chain(symbols).map(|(what, for_user)| Warning {
                text: format!("the symbol at {pin} covers {what}"),
                for_user: format!("{pin} 的符号压住了{for_user}"),
            });
            let covered: Vec<_> = covered.collect();
            self.warnings.extend(covered);
        }
    }

    fn draw_wires(&mut self, edit: &SchematicEdit) {
        for wire in &edit.wires {
            let points = if valid_net(&wire.net) {
                self.path(wire)
            } else {
                Err(anyhow::anyhow!("{NET_RULE}"))
            };
            match points {
                Ok(points) => {
                    self.segments.extend(points.windows(2).map(|w| Segment {
                        from: w[0],
                        to: w[1],
                        net: Some(wire.net.clone()),
                    }));
                }
                Err(e) => self
                    .problems
                    .push(format!("wire of net {:?}: {e:#}", wire.net)),
            }
        }
    }

    /// Cut the planned wires wherever a pin or another planned wire of the same net joins them:
    /// the editor connects a point in the middle of a wire only where the wire is in two pieces.
    fn split_at_joints(&mut self) {
        let planned = self.segments.split_off(self.existing);
        let pins: Vec<(String, Point)> = self
            .nets
            .iter()
            .flat_map(|(net, pins)| pins.iter().map(move |pin| (pin, net)))
            .filter_map(|(pin, net)| Some((net.clone(), self.pin_at(pin)?)))
            .collect();
        let mut cut: Vec<Segment> = Vec::new();
        for wire in &planned {
            let ends = planned
                .iter()
                .filter(|other| other.net == wire.net)
                .flat_map(|other| [other.from, other.to]);
            let pins = pins
                .iter()
                .filter(|(net, _)| wire.net.as_ref() == Some(net))
                .map(|(_, at)| *at);
            for piece in wire.cut_at(ends.chain(pins)) {
                if !cut.iter().any(|c| c.net == piece.net && c.same_as(&piece)) {
                    cut.push(piece);
                }
            }
        }
        self.segments.extend(cut);
    }

    /// One editor wire per connected drawing. The editor does not join two wire objects that
    /// merely share an end point (measured on 4.1.128), only the pieces of one object; separate
    /// objects of a net connect by its name, so each carries the name or has a net symbol.
    fn wire_objects(&self) -> Vec<Value> {
        let mut groups: Vec<Vec<&Segment>> = Vec::new();
        for wire in &self.segments[self.existing..] {
            let (joined, mut rest): (Vec<_>, Vec<_>) = groups.into_iter().partition(|group| {
                group
                    .iter()
                    .any(|s| s.net == wire.net && (s.ends_at(wire.from) || s.ends_at(wire.to)))
            });
            let mut group = joined.concat();
            group.push(wire);
            rest.push(group);
            groups = rest;
        }
        groups
            .into_iter()
            .map(|mut group| {
                // The editor puts the net name on the first piece; keep it readable.
                group.sort_by(|a, b| {
                    a.vertical()
                        .cmp(&b.vertical())
                        .then(b.length().total_cmp(&a.length()))
                });
                let symbol = self
                    .symbols
                    .iter()
                    .any(|(_, end)| group.iter().any(|s| s.ends_at(*end)));
                let line: Vec<_> = group
                    .iter()
                    .map(|s| [s.from.0, s.from.1, s.to.0, s.to.1])
                    .collect();
                json!({"line": line, "net": group[0].net.as_ref().filter(|_| !symbol)})
            })
            .collect()
    }

    fn pin_at(&self, id: &str) -> Option<Point> {
        let (part, number) = id.split_once('.')?;
        let pins = &self.parts.get(part)?.pins;
        Some(pins.iter().find(|p| p.number == number)?.at)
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

    /// Look for planned wires the editor would join to something else. `labels` were not asked
    /// for: their pins lose the wire that held them.
    fn check_wires(&mut self, labels: &[NetPins]) {
        let mut problems = BTreeSet::new();
        for (i, wire) in self.segments.iter().enumerate().skip(self.existing) {
            let net = wire.net.as_deref().unwrap_or_default();
            let place = format!(
                "({}, {})-({}, {})",
                wire.from.0, wire.from.1, wire.to.0, wire.to.1
            );
            let mut labelled = labels.iter().filter(|l| l.net == net).flat_map(|l| &l.pins);
            let labelled = labelled.find(|pin| self.pin_at(pin).is_some_and(|p| wire.ends_at(p)));
            let why = labelled.map_or_else(String::new, |pin| {
                format!(
                    " (a label for {pin}, whose wire is cut: name {pin} in disconnect and wire it yourself)"
                )
            });
            for other in &self.segments[..i] {
                if other.net != wire.net && wire.joins(other) {
                    let with = other.net.as_deref().unwrap_or("an unnamed wire");
                    problems.insert(format!("wire {place} of {net} would short to {with}{why}"));
                }
            }
            for (id, pin) in self.pins() {
                if wire.contains(pin.at) && self.net_of(&id) != Some(net) {
                    problems.insert(format!("wire {place} of {net} runs over {id}{why}"));
                }
            }
            for (name, part) in &self.parts {
                if part.covers(padded(wire)) {
                    problems.insert(format!("wire {place} of {net} runs through {name}{why}"));
                }
            }
        }
        self.problems.extend(problems);
    }

    fn finish(
        mut self,
        edit: &SchematicEdit,
        state: &Value,
        found: &Value,
        removal: Removal,
    ) -> Result<Plan> {
        // Report side-effects after all removals, replacements and new connections settle.
        if !self.removed.is_empty() || !removal.is_empty() {
            for (net, old_pins) in &self.before_nets {
                if net.starts_with('$') {
                    continue;
                }
                if let Some(now) = self.nets.get(net)
                    && now.len() == 1
                    && now.len() < old_pins.len()
                    && let Some(pin) = now.iter().next()
                {
                    self.warnings.push(Warning {
                        text: format!("{pin} is left alone on net {net}"),
                        for_user: format!("网络 {net} 上现在只剩 {pin} 一个引脚"),
                    });
                }
            }
            let connected = |nets: &BTreeMap<String, BTreeSet<String>>, id: &String| {
                let on = nets.iter().find(|(_, pins)| pins.contains(id));
                on.is_some_and(|(net, pins)| !net.starts_with('$') || pins.len() > 1)
            };
            for (name, part) in self.parts.iter().filter(|(_, p)| !p.new) {
                for pin in &part.pins {
                    let id = format!("{name}.{}", pin.number);
                    let open = (name.clone(), pin.number.clone());
                    if connected(&self.before_nets, &id)
                        && !connected(&self.nets, &id)
                        && !self.no_connect.contains(&open)
                    {
                        self.warnings.push(Warning {
                            text: format!("{id} is left unconnected"),
                            for_user: format!("{id} 现在没有连线"),
                        });
                    }
                }
            }
            let pin_points: Vec<Point> = self.pins().map(|(_, p)| p.at).collect();
            let mut symbol_points = removal.surviving_symbol_pins(&state["symbols"])?;
            symbol_points.extend(self.symbols.iter().map(|(_, at)| *at));
            let mut warned_tips: Vec<Point> = Vec::new();
            for (pieces, net) in &removal.redrawn {
                if net.as_deref().is_some_and(|n| !n.is_empty()) {
                    continue;
                }
                for &(a, b) in pieces {
                    for end in [a, b] {
                        let degree = self.segments.iter().filter(|s| s.ends_at(end)).count();
                        let dangling = degree == 1
                            && !pin_points.iter().any(|&p| same(p, end))
                            && !symbol_points.iter().any(|&p| same(p, end));
                        if dangling && !warned_tips.iter().any(|&p| same(p, end)) {
                            warned_tips.push(end);
                            self.warnings.push(Warning {
                                text: format!("dangling wire left at ({}, {})", end.0, end.1),
                                for_user: format!("坐标 ({}, {}) 处留有悬空导线", end.0, end.1),
                            });
                        }
                    }
                }
            }
        }
        // The page frame, when the page has one.
        if let Ok(sheet) = serde_json::from_value::<Bounds>(found["sheet"].clone()) {
            for (name, part) in self.parts.iter().filter(|(_, p)| p.new) {
                if part.bodies.iter().any(|b| {
                    b.min_x < sheet.min_x
                        || b.min_y < sheet.min_y
                        || b.max_x > sheet.max_x
                        || b.max_y > sheet.max_y
                }) {
                    self.warnings.push(Warning {
                        text: format!("{name} is outside the page frame {}", sheet.json()),
                        for_user: format!("{name} 超出了图框"),
                    });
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
                    json!({"body": part.bodies.first().map(|b| b.json()), "pins": pins}),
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
        let mut wires: Vec<Value> = removal.wire_objects().collect();
        wires.extend(self.wire_objects());
        let symbols: Vec<&Value> = self.symbols.iter().map(|(symbol, _)| symbol).collect();
        let script = json!({
            "parts": parts, "wires": wires, "symbols": symbols,
            "noConnect": self.no_connect, "properties": edit.properties, "reserved": RESERVED,
            "units": self.units,
            "remove": {
                "parts": removal.parts, "wires": removal.wires, "symbols": removal.symbols,
            },
        });
        Ok(Plan {
            operations: parts.len()
                + wires.len()
                + symbols.len()
                + self.no_connect.len()
                + edit.properties.len()
                + removal.parts.len()
                + removal.wires.len()
                + removal.symbols.len(),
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
            removed: self.removed,
            removal,
        })
    }
}

fn symbol_box(end: Point, out: Point) -> Bounds {
    let half = SYMBOL_SIZE / 2.0;
    let far = (
        out.0.mul_add(SYMBOL_SIZE, end.0),
        out.1.mul_add(SYMBOL_SIZE, end.1),
    );
    let (across_x, across_y) = (half * out.1.abs(), half * out.0.abs());
    Bounds {
        min_x: end.0.min(far.0) - across_x,
        min_y: end.1.min(far.1) - across_y,
        max_x: end.0.max(far.0) + across_x,
        max_y: end.1.max(far.1) + across_y,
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

#[cfg(test)]
mod tests;
