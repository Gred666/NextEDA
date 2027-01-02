//! Take parts and pins off a page without touching what was not named.
//!
//! The editor's own delete calls take too much or too little (measured on 4.1.128):
//! `removePinWires` and `withWires` delete whole wire objects, which can hold other pins'
//! connections, and leave power symbols hanging. So the pieces to take away are worked out here:
//! from each pin along the wire up to the next pin, joint or symbol. A wire object that loses
//! pieces is deleted and what is left of it drawn again.
use super::{NET_RULE, NetMark, NetPins, Point, Segment, same, valid_net};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// A wire object on the page: its net name, empty when a symbol names it, and its pieces.
pub(super) type Pieces = Vec<(Point, Point)>;

pub(super) struct Wire {
    pub(super) id: String,
    pub(super) net: String,
    pub(super) pieces: Pieces,
}

impl Wire {
    /// Whether all of it is still among `drawn`. The editor joins it to a new wire that ends on
    /// it, which may cut it there and give it another ID and, if it had none, a name.
    pub(super) fn is_among(&self, drawn: &[Self]) -> bool {
        let same_net = drawn
            .iter()
            .filter(|wire| self.net.is_empty() || wire.net == self.net);
        let drawn: Vec<Segment> = same_net.flat_map(Self::segments).collect();
        self.segments().all(|piece| {
            let joints = drawn.iter().flat_map(|s| [s.from, s.to]);
            let mut cut = piece.cut_at(joints).into_iter();
            cut.all(|cut| drawn.iter().any(|s| s.same_as(&cut)))
        })
    }

    fn segments(&self) -> impl Iterator<Item = Segment> {
        self.pieces.iter().map(|&(from, to)| Segment {
            from,
            to,
            net: None,
        })
    }
}

/// A component that is not a part, such as a power or ground symbol.
struct Symbol {
    id: String,
    kind: String,
    net: String,
    pins: Vec<Point>,
}

impl Symbol {
    /// Whether it ties its pins to something other than a name: what, the page does not tell.
    fn joins(&self) -> bool {
        matches!(self.kind.as_str(), "short_symbol" | "block_symbol")
    }

    fn pin_at(&self, p: Point) -> bool {
        self.pins.iter().any(|&at| same(at, p))
    }
}

/// What to delete from the page, and what to draw back so that nothing else changes.
#[derive(Debug, Default)]
pub(super) struct Removal {
    /// Primitive IDs of the parts' symbols to delete; the planner fills these in.
    pub(super) parts: Vec<String>,
    /// Primitive IDs of the wire objects and symbols (with their type) to delete.
    pub(super) wires: BTreeSet<String>,
    pub(super) symbols: BTreeMap<String, String>,
    /// How many of `wires` keep nothing, and how many lose only some of their pieces.
    pub(super) erased: usize,
    pub(super) shortened: usize,
    /// What stays of the deleted wire objects: pieces and net name.
    pub(super) redrawn: Vec<(Pieces, Option<String>)>,
    /// Pins that stay on a net but lose the wire that put them there: label them again.
    pub(super) labels: Vec<NetPins>,
    /// Pins that shared a net without a name and no longer hang together: the net and its pieces.
    pub(super) parted: Vec<(String, Vec<BTreeSet<String>>)>,
}

struct Piece {
    wire: usize,
    ends: [Point; 2],
    gone: bool,
}

impl Piece {
    fn ends_at(&self, p: Point) -> bool {
        self.ends.iter().any(|&end| same(end, p))
    }
}

fn pieces_of(wires: &[Wire]) -> Vec<Piece> {
    let all = wires.iter().enumerate();
    all.flat_map(|(wire, w)| {
        w.pieces.iter().map(move |&(from, to)| Piece {
            wire,
            ends: [from, to],
            gone: false,
        })
    })
    .collect()
}

fn alive_at(pieces: &[Piece], p: Point) -> Vec<usize> {
    let alive = pieces.iter().enumerate();
    alive
        .filter(|(_, piece)| !piece.gone && piece.ends_at(p))
        .map(|(i, _)| i)
        .collect()
}

pub(super) fn is_pin_of(pin: &str, part: &str) -> bool {
    pin.split_once('.').is_some_and(|(name, _)| name == part)
}

/// The pieces still there, grouped by shared end points.
fn connected(pieces: &[Piece], of: impl Iterator<Item = usize>) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in of {
        let (joined, mut rest): (Vec<_>, Vec<_>) = groups.into_iter().partition(|group| {
            group
                .iter()
                .any(|&j| pieces[i].ends.iter().any(|&end| pieces[j].ends_at(end)))
        });
        let mut group = joined.concat();
        group.push(i);
        rest.push(group);
        groups = rest;
    }
    groups
}

fn symbols(value: &Value) -> Result<Vec<Symbol>> {
    let mut found = Vec::new();
    for (id, symbol) in super::object(value)? {
        let pins: Vec<(f64, f64)> = serde_json::from_value(symbol["pins"].clone())?;
        found.push(Symbol {
            id: id.clone(),
            kind: symbol["type"].as_str().unwrap_or_default().to_owned(),
            net: symbol["net"].as_str().unwrap_or_default().to_owned(),
            pins,
        });
    }
    Ok(found)
}

impl Removal {
    pub(super) fn is_empty(&self) -> bool {
        self.wires.is_empty() && self.symbols.is_empty()
    }

    /// Cut the `cut` pins off the page, some of them with their parts, `going`. `kept` are all
    /// other pins; `nets` is updated to what the page holds afterwards, less the pins in `labels`,
    /// which are to be put back on theirs.
    pub(super) fn plan(
        cut: &BTreeMap<String, Point>,
        going: &[String],
        kept: &[(String, Point)],
        wires: &[Wire],
        symbol_table: &Value,
        nets: &mut BTreeMap<String, BTreeSet<String>>,
        problems: &mut Vec<String>,
    ) -> Result<Self> {
        let mut found = Self::default();
        if cut.is_empty() {
            return Ok(found);
        }
        let mut starts = Vec::new();
        for (pin, &at) in cut {
            let Some((other, _)) = kept.iter().find(|(_, p)| same(*p, at)) else {
                starts.push(at);
                continue;
            };
            // A part that goes leaves what is at this point to the pin that stays.
            if !going.iter().any(|part| is_pin_of(pin, part)) {
                problems.push(format!(
                    "{pin} touches {other} without a wire between them, so they cannot be parted"
                ));
            }
        }
        let symbols = symbols(symbol_table)?;
        let pin_on = |p: Point| {
            cut.values().any(|&at| same(at, p)) || kept.iter().any(|&(_, at)| same(at, p))
        };
        let symbol_on = |p: Point| symbols.iter().any(|s| s.pin_at(p));
        let mut pieces = pieces_of(wires);
        for &pin in &starts {
            for first in alive_at(&pieces, pin) {
                let (mut piece, mut from) = (first, pin);
                loop {
                    pieces[piece].gone = true;
                    let [a, b] = pieces[piece].ends;
                    let to = if same(a, from) { b } else { a };
                    let onward = alive_at(&pieces, to);
                    if onward.len() != 1 || pin_on(to) || symbol_on(to) {
                        break;
                    }
                    (piece, from) = (onward[0], to);
                }
            }
        }
        // The editor puts a wire without length under a symbol that is right on a pin. Whether it
        // can be drawn again is not known, so the pin gets a label instead.
        for i in 0..pieces.len() {
            let (wire, [a, b]) = (pieces[i].wire, pieces[i].ends);
            if same(a, b) && pieces.iter().any(|p| p.wire == wire && p.gone) {
                pieces[i].gone = true;
            }
        }
        // What is left of a cut drawing is of no use without a pin on it.
        let holds_pin = |pieces: &[Piece], group: &[usize]| {
            let joining = symbols.iter().filter(|s| s.joins()).flat_map(|s| &s.pins);
            kept.iter()
                .map(|(_, at)| at)
                .chain(joining)
                .any(|&at| group.iter().any(|&i| pieces[i].ends_at(at)))
        };
        let beside_cut = |pieces: &[Piece], group: &[usize]| {
            pieces.iter().filter(|p| p.gone).any(|gone| {
                group
                    .iter()
                    .any(|&i| gone.ends.iter().any(|&end| pieces[i].ends_at(end)))
            })
        };
        let alive = |pieces: &[Piece]| {
            let alive: Vec<usize> = (0..pieces.len()).filter(|&i| !pieces[i].gone).collect();
            connected(pieces, alive.into_iter())
        };
        for group in alive(&pieces) {
            if beside_cut(&pieces, &group) && !holds_pin(&pieces, &group) {
                for i in group {
                    pieces[i].gone = true;
                }
            }
        }
        for symbol in &symbols {
            let hanging = symbol.pins.iter().find(|&&p| {
                let cut_here = starts.iter().any(|&at| same(at, p))
                    || pieces.iter().any(|piece| piece.gone && piece.ends_at(p));
                cut_here && alive_at(&pieces, p).is_empty()
            });
            match hanging {
                Some((x, y)) if symbol.joins() => problems.push(format!(
                    "the wire to cut ends on a {} at ({x}, {y}), and what that connects cannot be read here: change this wire in the editor",
                    symbol.kind
                )),
                Some(_) => {
                    found.symbols.insert(symbol.id.clone(), symbol.kind.clone());
                }
                None => {}
            }
        }

        let unnamed_before: Vec<(String, BTreeSet<String>)> = nets
            .iter()
            .filter(|(net, pins)| net.starts_with('$') && pins.iter().any(|p| cut.contains_key(p)))
            .map(|(net, pins)| {
                let stay = pins.iter().filter(|p| !cut.contains_key(*p));
                (net.clone(), stay.cloned().collect())
            })
            .collect();
        for pin in cut.keys() {
            for pins in nets.values_mut() {
                pins.remove(pin);
            }
        }
        let net_of = |nets: &BTreeMap<String, BTreeSet<String>>, pin: &str| {
            let on = nets.iter().find(|(_, pins)| pins.contains(pin));
            on.map(|(net, _)| net.clone())
        };
        let named = |net: &String| !net.starts_with('$');
        let mut relabel: Vec<(String, String)> = Vec::new();
        for (pin, at) in kept {
            let lost = pieces.iter().any(|p| p.gone && p.ends_at(*at))
                && alive_at(&pieces, *at).is_empty();
            if !lost {
                continue;
            }
            match net_of(nets, pin) {
                Some(net) if named(&net) => relabel.push((net, pin.clone())),
                // A wire without a name held only what is being taken away.
                _ => nets.values_mut().for_each(|pins| {
                    pins.remove(pin);
                }),
            }
        }
        // Remaining drawings keep their name even when the label or symbol that gave it goes.
        let mut name_for: BTreeMap<usize, String> = BTreeMap::new();
        for group in alive(&pieces) {
            if !beside_cut(&pieces, &group) {
                continue;
            }
            let on_group = |p: Point| group.iter().any(|&i| pieces[i].ends_at(p));
            let Some(net) = kept
                .iter()
                .filter(|(_, at)| on_group(*at))
                .find_map(|(pin, _)| net_of(nets, pin).filter(named))
            else {
                continue;
            };
            let has_name = group.iter().any(|&i| wires[pieces[i].wire].net == net)
                || symbols.iter().any(|s| {
                    s.net == net
                        && !found.symbols.contains_key(&s.id)
                        && s.pins.iter().any(|&p| on_group(p))
                });
            if has_name {
                continue;
            }
            let wire = group
                .iter()
                .map(|&i| pieces[i].wire)
                .find(|&w| pieces.iter().any(|p| p.wire == w && p.gone))
                .unwrap_or(pieces[group[0]].wire);
            name_for.insert(wire, net);
        }
        for (index, wire) in wires.iter().enumerate() {
            let (gone, left): (Vec<usize>, Vec<usize>) = (0..pieces.len())
                .filter(|&i| pieces[i].wire == index)
                .partition(|&i| pieces[i].gone);
            if gone.is_empty() && !name_for.contains_key(&index) {
                continue;
            }
            found.wires.insert(wire.id.clone());
            if left.is_empty() {
                found.erased += 1;
            } else if !gone.is_empty() {
                found.shortened += 1;
            }
            let name = name_for
                .get(&index)
                .cloned()
                .or_else(|| (!wire.net.is_empty()).then(|| wire.net.clone()));
            for group in connected(&pieces, left.into_iter()) {
                let left = group
                    .iter()
                    .map(|&i| (pieces[i].ends[0], pieces[i].ends[1]));
                found.redrawn.push((left.collect(), name.clone()));
            }
        }
        // A name that a symbol carries may be none that a wire can, so nothing drawn here would
        // join it again.
        let drawn = found.redrawn.iter().filter_map(|(_, net)| net.as_ref());
        let given = drawn.chain(relabel.iter().map(|(net, _)| net));
        let refused: BTreeSet<String> = given.filter(|net| !valid_net(net)).cloned().collect();
        for net in &refused {
            let here = |pin: &String| kept.iter().any(|(id, _)| id == pin);
            let elsewhere: Vec<&str> = nets
                .get(net)
                .into_iter()
                .flatten()
                .filter(|pin| !here(pin))
                .map(String::as_str)
                .collect();
            let parted = match elsewhere.is_empty() {
                true => String::new(),
                false => format!(
                    ", which parts them from {} on other pages",
                    elsewhere.join(" ")
                ),
            };
            problems.push(format!(
                "net {net:?} cannot be cut in part, because no wire drawn here can carry its name ({NET_RULE}): name all its pins on this page in disconnect, and put those that stay on a new name in nets{parted}"
            ));
        }
        relabel.retain(|(net, _)| !refused.contains(net));
        for (net, pin) in relabel {
            if let Some(pins) = nets.get_mut(&net) {
                pins.remove(&pin);
            }
            found.labels.push(NetPins {
                net,
                pins: vec![pin],
                mark: NetMark::Label,
            });
        }
        // Without a name only the wire held these pins together, so a cut can part them.
        let surviving = alive(&pieces);
        let drawing_at = |pin: &String| {
            let (_, at) = kept.iter().find(|(id, _)| id == pin)?;
            surviving
                .iter()
                .position(|group| group.iter().any(|&i| pieces[i].ends_at(*at)))
        };
        for (net, pins) in unnamed_before {
            let mut together: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
            let mut alone = Vec::new();
            for pin in pins {
                match drawing_at(&pin) {
                    Some(drawing) => {
                        together.entry(drawing).or_default().insert(pin);
                    }
                    None => alone.push(BTreeSet::from([pin])),
                }
            }
            let groups: Vec<_> = together.into_values().chain(alone).collect();
            if groups.len() < 2 {
                continue;
            }
            let left = nets.remove(&net).unwrap_or_default();
            for (n, pins) in groups.iter().enumerate() {
                let pins: BTreeSet<String> = pins.intersection(&left).cloned().collect();
                nets.insert(format!("{net}_{n}"), pins);
            }
            found.parted.push((net, groups));
        }
        nets.retain(|_, pins| !pins.is_empty());
        Ok(found)
    }

    /// The wire objects to draw again, as `draw.js` takes them.
    pub(super) fn wire_objects(&self) -> impl Iterator<Item = Value> {
        self.redrawn.iter().map(|(pieces, net)| {
            let line: Vec<_> = pieces.iter().map(|(a, b)| [a.0, a.1, b.0, b.1]).collect();
            json!({"line": line, "net": net})
        })
    }

    /// Pin coordinates of symbols that survive this removal.
    pub(super) fn surviving_symbol_pins(&self, symbol_table: &Value) -> Result<Vec<Point>> {
        Ok(symbols(symbol_table)?
            .into_iter()
            .filter(|s| !self.symbols.contains_key(&s.id))
            .flat_map(|s| s.pins)
            .collect())
    }
}

/// Where wires on the page lead nowhere: a drawing that touches no pin, or the open end of a wire
/// without a name.
pub(super) fn dangling_wires(state: &Value) -> Result<Vec<String>> {
    let snapshot = &state["snapshot"];
    let wires = super::wires(snapshot)?;
    let symbols = symbols(&state["symbols"])?;
    let mut pins: Vec<Point> = Vec::new();
    for (name, part) in super::object(&snapshot["parts"])? {
        pins.extend(
            super::raw_pins(part, name)?
                .iter()
                .map(|pin| (pin.x, pin.y)),
        );
    }
    pins.extend(symbols.iter().filter(|s| s.joins()).flat_map(|s| &s.pins));
    let pieces = pieces_of(&wires);
    let pin_on = |p: Point| pins.iter().any(|&at| same(at, p));
    let mut dangling: Vec<Point> = Vec::new();
    for group in connected(&pieces, 0..pieces.len()) {
        let mut ends = group.iter().flat_map(|&i| pieces[i].ends);
        if !ends.any(pin_on) {
            dangling.push(pieces[group[0]].ends[0]);
            continue;
        }
        let unnamed = group
            .iter()
            .filter(|&&i| wires[pieces[i].wire].net.is_empty());
        dangling.extend(unnamed.flat_map(|&i| pieces[i].ends).filter(|&end| {
            alive_at(&pieces, end).len() == 1
                && !pin_on(end)
                && !symbols.iter().any(|s| s.pin_at(end))
        }));
    }
    Ok(dangling
        .iter()
        .map(|(x, y)| format!("({x}, {y})"))
        .collect())
}
