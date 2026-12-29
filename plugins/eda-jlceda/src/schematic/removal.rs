//! Take parts and pins off a page without touching what was not named.
//!
//! The editor's own delete calls take too much or too little (measured on 4.1.128):
//! `removePinWires` and `withWires` delete whole wire objects, which can hold other pins'
//! connections, and leave power symbols hanging. So the pieces to take away are worked out here:
//! from each pin along the wire up to the next pin, joint or symbol. A wire object that loses
//! pieces is deleted and what is left of it drawn again.
use super::{NET_RULE, NetMark, NetPins, Point, same, valid_net};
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

/// A component that is not a part, such as a power or ground symbol.
struct Symbol {
    id: String,
    kind: String,
    net: String,
    pins: Vec<Point>,
}

/// What to delete from the page, and what to draw back so that nothing else changes.
#[derive(Debug, Default)]
pub(super) struct Removal {
    /// Primitive IDs of the parts' symbols to delete; the planner fills these in.
    pub(super) parts: Vec<String>,
    /// Primitive IDs of the wire objects and symbols (with their type) to delete.
    pub(super) wires: BTreeSet<String>,
    pub(super) symbols: BTreeMap<String, String>,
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

fn alive_at(pieces: &[Piece], p: Point) -> Vec<usize> {
    let alive = pieces.iter().enumerate();
    alive
        .filter(|(_, piece)| !piece.gone && piece.ends_at(p))
        .map(|(i, _)| i)
        .collect()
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

    /// Cut the `cut` pins off the page. `kept` are all other pins; `nets` is updated to what the
    /// page holds afterwards, less the pins in `labels`, which are to be put back on theirs.
    pub(super) fn plan(
        cut: &BTreeMap<String, Point>,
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
        for (pin, &at) in cut {
            if let Some((other, _)) = kept.iter().find(|(_, p)| same(*p, at)) {
                problems.push(format!(
                    "{pin} touches {other} without a wire between them, so they cannot be parted"
                ));
            }
        }
        let symbols = symbols(symbol_table)?;
        let pin_on = |p: Point| {
            cut.values().any(|&at| same(at, p)) || kept.iter().any(|&(_, at)| same(at, p))
        };
        let symbol_on = |p: Point| symbols.iter().any(|s| s.pins.iter().any(|&at| same(at, p)));
        let mut pieces: Vec<Piece> = wires
            .iter()
            .enumerate()
            .flat_map(|(wire, w)| {
                w.pieces.iter().map(move |&(from, to)| Piece {
                    wire,
                    ends: [from, to],
                    gone: false,
                })
            })
            .collect();
        for &pin in cut.values() {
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
        // What is left of a cut drawing is of no use without a pin on it.
        let holds_pin = |pieces: &[Piece], group: &[usize]| {
            kept.iter()
                .any(|&(_, at)| group.iter().any(|&i| pieces[i].ends_at(at)))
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
            let on_cut = symbol
                .pins
                .iter()
                .any(|&p| cut.values().any(|&at| same(at, p)));
            let hanging = symbol.pins.iter().any(|&p| {
                pieces.iter().any(|piece| piece.gone && piece.ends_at(p))
                    && alive_at(&pieces, p).is_empty()
                    && !kept.iter().any(|&(_, at)| same(at, p))
            });
            if on_cut || hanging {
                found.symbols.insert(symbol.id.clone(), symbol.kind.clone());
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
        let symbol_stays = |s: &Symbol, p: Point| {
            !found.symbols.contains_key(&s.id) && s.pins.iter().any(|&q| same(q, p))
        };
        let mut relabel: Vec<(String, String)> = Vec::new();
        for (pin, at) in kept {
            let lost = pieces.iter().any(|p| p.gone && p.ends_at(*at))
                && alive_at(&pieces, *at).is_empty()
                && !symbols.iter().any(|s| symbol_stays(s, *at));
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
        // A symbol may carry a name that no wire can, so nothing drawn here would join it again.
        let given = name_for.values().chain(relabel.iter().map(|(net, _)| net));
        let refused: BTreeSet<String> = given.filter(|net| !valid_net(net)).cloned().collect();
        for net in &refused {
            problems.push(format!(
                "net {net:?} has its name from a symbol and a wire cannot carry it ({NET_RULE}), so it cannot be cut in part: name all its pins on this page in disconnect, and put those that stay on a new name in nets"
            ));
        }
        relabel.retain(|(net, _)| !refused.contains(net));

        for (index, wire) in wires.iter().enumerate() {
            let of_wire = (0..pieces.len()).filter(|&i| pieces[i].wire == index);
            if !of_wire.clone().any(|i| pieces[i].gone) && !name_for.contains_key(&index) {
                continue;
            }
            found.wires.insert(wire.id.clone());
            let name = name_for
                .get(&index)
                .cloned()
                .or_else(|| (!wire.net.is_empty()).then(|| wire.net.clone()));
            for group in connected(&pieces, of_wire.filter(|&i| !pieces[i].gone)) {
                let left = group
                    .iter()
                    .map(|&i| (pieces[i].ends[0], pieces[i].ends[1]));
                found.redrawn.push((left.collect(), name.clone()));
            }
        }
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
        if !symbol_table.is_object() {
            return Ok(Vec::new());
        }
        Ok(symbols(symbol_table)?
            .into_iter()
            .filter(|s| !self.symbols.contains_key(&s.id))
            .flat_map(|s| s.pins)
            .collect())
    }
}

/// Wire IDs on the page that are dangling: either part of a wire component that touches no
/// component pin at all, or an unnamed wire with an open tip not on any pin or symbol.
pub(super) fn dangling_wires(state: &Value) -> Result<Vec<String>> {
    let snapshot = &state["snapshot"];
    let wire_list = super::wires(snapshot)?;
    if wire_list.is_empty() {
        return Ok(Vec::new());
    }
    let mut pin_points: Vec<Point> = Vec::new();
    for (name, part) in super::object(&snapshot["parts"])? {
        for pin in super::raw_pins(part, name)? {
            pin_points.push((pin.x, pin.y));
        }
    }
    let symbol_points: Vec<Point> = if state["symbols"].is_object() {
        symbols(&state["symbols"])?
            .into_iter()
            .flat_map(|s| s.pins)
            .collect()
    } else {
        Vec::new()
    };
    let pin_on = |p: Point| pin_points.iter().any(|&at| same(at, p));
    let symbol_on = |p: Point| symbol_points.iter().any(|&at| same(at, p));
    let pieces: Vec<Piece> = wire_list
        .iter()
        .enumerate()
        .flat_map(|(wire, w)| {
            w.pieces.iter().map(move |&(from, to)| Piece {
                wire,
                ends: [from, to],
                gone: false,
            })
        })
        .collect();
    let mut dangling = BTreeSet::new();
    for group in connected(&pieces, 0..pieces.len()) {
        let has_pin = group
            .iter()
            .any(|&i| pieces[i].ends.iter().any(|&end| pin_on(end)));
        if !has_pin {
            for &i in &group {
                dangling.insert(wire_list[pieces[i].wire].id.clone());
            }
        }
    }
    for piece in &pieces {
        let wire = &wire_list[piece.wire];
        if !wire.net.is_empty() {
            continue;
        }
        let open_tip = piece
            .ends
            .iter()
            .any(|&end| alive_at(&pieces, end).len() == 1 && !pin_on(end) && !symbol_on(end));
        if open_tip {
            dangling.insert(wire.id.clone());
        }
    }
    Ok(dangling.into_iter().collect())
}
