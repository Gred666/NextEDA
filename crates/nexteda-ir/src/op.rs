//! Typed edits, the diff they predict, and reconciliation against the re-read snapshot (D61).
//!
//! Ops never edit an IR the core keeps. An adapter applies them to the EDA project, re-reads it,
//! and [`reconcile`] compares that reading with what [`expect`] predicted.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::hash::content;
use crate::{
    Block, Component, ComponentKey, Fingerprint, Gap, Insufficient, Invalid, Ir, Item, Key, Member,
    Net, NetKey, PartIdentity, PinKey, Placement, Side, Source, SourceKind, fingerprint,
};

/// One edit addressed by logical identity. Ops run in order: each key and `expect` refer to the
/// design as the previous ops left it, starting from the snapshot the batch was planned on.
/// `expect` is the target's [`Fingerprint`]; `None` asserts the target does not exist yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    AddComponent {
        key: ComponentKey,
        part: PartIdentity,
    },
    RemoveComponent {
        key: ComponentKey,
        expect: Fingerprint,
    },
    ReplacePart {
        key: ComponentKey,
        part: PartIdentity,
        expect: Fingerprint,
    },
    /// Adds an unconnected pin to a net; only a named net can be created this way.
    Connect {
        pin: PinKey,
        net: NetKey,
        expect: Option<Fingerprint>,
    },
    Disconnect {
        pin: PinKey,
        net: NetKey,
        expect: Fingerprint,
    },
    RenameNet {
        net: NetKey,
        name: String,
        expect: Fingerprint,
    },
    Place {
        key: ComponentKey,
        side: Side,
        x_nm: i64,
        y_nm: i64,
        rotation_millideg: i32,
        expect: Option<Fingerprint>,
    },
}

/// Why a batch was refused before anything was sent to the EDA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    InvalidSnapshot(Invalid),
    /// The target is not what the op was planned against, e.g. the user edited it meanwhile (D49).
    Stale(Box<Stale>),
    Invalid {
        op: usize,
        reason: &'static str,
    },
    Insufficient {
        op: usize,
        cause: Insufficient,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stale {
    pub op: usize,
    pub key: Key,
    pub expected: Option<Fingerprint>,
    pub found: Option<Fingerprint>,
}

/// Objects whose outcome an op cannot predict, so any reading of them is accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loose {
    Key(Key),
    /// Pins of a component added in this batch come from its library symbol.
    PinsOf(ComponentKey),
    /// An EDA may keep a named net after its last member is removed.
    EmptyNet(NetKey),
}

/// The design the ops should produce and which op touched which object.
#[derive(Debug, Clone)]
pub struct Expected {
    pub state: Ir,
    pub touched: BTreeMap<Key, BTreeSet<usize>>,
    pub loose: Vec<Loose>,
}

fn touch(touched: &mut BTreeMap<Key, BTreeSet<usize>>, key: Key, op: usize) {
    touched.entry(key).or_default().insert(op);
}

impl Expected {
    fn is_loose(&self, key: &Key) -> bool {
        !self.touched.contains_key(key)
            && self.loose.iter().any(|loose| match (loose, key) {
                (Loose::Key(loose), key) => loose == key,
                (Loose::PinsOf(component), Key::Pin(pin)) => pin.component == *component,
                _ => false,
            })
    }
}

fn require_readable<T: Item>(block: &Block<T>) -> Result<(), Insufficient> {
    if block
        .coverage
        .gaps
        .iter()
        .any(|gap| matches!(gap, Gap::UnreadableField { .. }))
    {
        return Err(Insufficient::Incomplete(T::BLOCK));
    }
    Ok(())
}

fn comparable_items<T: Item>(block: &Block<T>) -> Result<&[T], Insufficient> {
    let items = block.all()?;
    require_readable(block)?;
    Ok(items)
}

/// Can the host compare every modeled block after a write? This checks data
/// availability, not permission or conformance; the sign-off gate is separate.
pub fn require_reconcilable(ir: &Ir) -> Result<(), Insufficient> {
    comparable_items(&ir.components)?;
    comparable_items(&ir.pins)?;
    comparable_items(&ir.nets)?;
    comparable_items(&ir.placements)?;
    Ok(())
}

/// Find `key` and check it against `expect`; `Ok(None)` means it provably does not exist.
fn locate<T: Item>(
    block: &Block<T>,
    key: &T::Key,
    expect: Option<&Fingerprint>,
    op: usize,
) -> Result<Option<usize>, Rejection> {
    let insufficient = |cause| Rejection::Insufficient { op, cause };
    let index = block.find_index(key).map_err(insufficient)?;
    require_readable(block).map_err(insufficient)?;
    let found = index.map(|i| fingerprint(&block.items[i]));
    if found.as_ref() == expect {
        Ok(index)
    } else {
        Err(Rejection::Stale(Box::new(Stale {
            op,
            key: T::address(key),
            expected: expect.cloned(),
            found,
        })))
    }
}

fn planned(op: usize) -> Source {
    Source {
        kind: SourceKind::Inference,
        document: "expected".into(),
        revision: "planned".into(),
        page: None,
        locator: Some(format!("op {op}")),
    }
}

/// Unnamed nets are keyed by their members, so the key follows membership changes.
fn rekey_net(net: &mut Net) {
    if let NetKey::Members { pins } = &mut net.key {
        *pins = net.members.iter().map(|m| m.pin.clone()).collect();
    }
}

/// Predict the design after `ops`, refusing the batch at the first op whose precondition fails.
pub fn expect(base: &Ir, ops: &[Op]) -> Result<Expected, Rejection> {
    base.validate().map_err(Rejection::InvalidSnapshot)?;
    let mut plan = Expected {
        state: base.clone(),
        touched: BTreeMap::new(),
        loose: Vec::new(),
    };
    for (i, op) in ops.iter().enumerate() {
        apply(&mut plan, i, op)?;
    }
    Ok(plan)
}

fn apply(plan: &mut Expected, i: usize, op: &Op) -> Result<(), Rejection> {
    let invalid = |reason| Rejection::Invalid { op: i, reason };
    let insufficient = |cause| Rejection::Insufficient { op: i, cause };
    let Expected {
        state,
        touched,
        loose,
    } = plan;
    match op {
        Op::AddComponent { key, part } => {
            locate(&state.components, key, None, i)?;
            state.components.items.push(Component {
                key: key.clone(),
                native: BTreeSet::new(),
                source: planned(i),
                part: Some(part.clone()),
                ext: Default::default(),
            });
            touch(touched, Key::Component(key.clone()), i);
            loose.push(Loose::PinsOf(key.clone()));
            loose.push(Loose::Key(Key::Placement(key.clone())));
        }
        Op::RemoveComponent { key, expect } => {
            let index = locate(&state.components, key, Some(expect), i)?.expect("found");
            comparable_items(&state.pins).map_err(insufficient)?;
            comparable_items(&state.nets).map_err(insufficient)?;
            let placement = state.placements.find_index(key).map_err(insufficient)?;
            require_readable(&state.placements).map_err(insufficient)?;
            state.components.items.remove(index);
            touch(touched, Key::Component(key.clone()), i);
            loose.retain(|entry| {
                !matches!(entry, Loose::PinsOf(component) | Loose::Key(Key::Placement(component)) if component == key)
            });
            let mut changed = Vec::new();
            state.pins.items.retain(|pin| {
                let keep = pin.key.component != *key;
                if !keep {
                    changed.push(Key::Pin(pin.key.clone()));
                }
                keep
            });
            if let Some(index) = placement {
                state.placements.items.remove(index);
                changed.push(Key::Placement(key.clone()));
            }
            state.nets.items.retain_mut(|net| {
                let (before, count) = (net.key.clone(), net.members.len());
                net.members.retain(|m| m.pin.component != *key);
                if net.members.len() == count {
                    return true;
                }
                rekey_net(net);
                changed.push(Key::Net(before.clone()));
                if net.members.is_empty() {
                    loose.push(Loose::EmptyNet(before));
                    return false;
                }
                changed.push(Key::Net(net.key.clone()));
                true
            });
            for key in changed {
                touch(touched, key, i);
            }
        }
        Op::ReplacePart { key, part, expect } => {
            let index = locate(&state.components, key, Some(expect), i)?.expect("found");
            state.components.items[index].part = Some(part.clone());
            touch(touched, Key::Component(key.clone()), i);
        }
        Op::Connect { pin, net, expect } => {
            let added = loose.iter().any(
                |loose| matches!(loose, Loose::PinsOf(component) if *component == pin.component),
            );
            let known = state
                .pins
                .find_index(pin)
                .map_err(|cause| Rejection::Insufficient { op: i, cause })?;
            if known.is_none() && !added {
                return Err(invalid("unknown pin"));
            }
            if comparable_items(&state.nets)
                .map_err(insufficient)?
                .iter()
                .any(|n| n.members.iter().any(|m| m.pin == *pin))
            {
                return Err(invalid("pin is already on a net"));
            }
            let member = Member {
                pin: pin.clone(),
                source: planned(i),
            };
            match locate(&state.nets, net, expect.as_ref(), i)? {
                Some(index) => {
                    let net = &mut state.nets.items[index];
                    net.members.insert(member);
                    rekey_net(net);
                    let after = net.key.clone();
                    touch(touched, Key::Net(after), i);
                }
                None if matches!(net, NetKey::Name { .. }) => state.nets.items.push(Net {
                    key: net.clone(),
                    native: BTreeSet::new(),
                    source: planned(i),
                    members: BTreeSet::from([member]),
                    ext: Default::default(),
                }),
                None => return Err(invalid("only a named net can be created")),
            }
            touch(touched, Key::Net(net.clone()), i);
        }
        Op::Disconnect { pin, net, expect } => {
            let index = locate(&state.nets, net, Some(expect), i)?.expect("found");
            let entry = &mut state.nets.items[index];
            let before = entry.members.len();
            entry.members.retain(|m| m.pin != *pin);
            if entry.members.len() == before {
                return Err(invalid("pin is not on this net"));
            }
            rekey_net(entry);
            let after = entry.key.clone();
            touch(touched, Key::Net(net.clone()), i);
            if entry.members.is_empty() {
                state.nets.items.remove(index);
                loose.push(Loose::EmptyNet(net.clone()));
            } else {
                touch(touched, Key::Net(after), i);
            }
        }
        Op::RenameNet { net, name, expect } => {
            let index = locate(&state.nets, net, Some(expect), i)?.expect("found");
            let renamed = NetKey::Name { name: name.clone() };
            locate(&state.nets, &renamed, None, i)?;
            state.nets.items[index].key = renamed.clone();
            touch(touched, Key::Net(net.clone()), i);
            touch(touched, Key::Net(renamed), i);
        }
        Op::Place {
            key,
            side,
            x_nm,
            y_nm,
            rotation_millideg,
            expect,
        } => {
            if !(0..360_000).contains(rotation_millideg) {
                return Err(invalid("rotation outside 0..360000"));
            }
            let component = state
                .components
                .find_index(key)
                .map_err(|cause| Rejection::Insufficient { op: i, cause })?;
            if component.is_none() {
                return Err(invalid("unknown component"));
            }
            let placement = Placement {
                key: key.clone(),
                native: BTreeSet::new(),
                source: planned(i),
                side: *side,
                x_nm: *x_nm,
                y_nm: *y_nm,
                rotation_millideg: *rotation_millideg,
                ext: Default::default(),
            };
            match locate(&state.placements, key, expect.as_ref(), i)? {
                Some(index) => state.placements.items[index] = placement,
                None => state.placements.items.push(placement),
            }
            touch(touched, Key::Placement(key.clone()), i);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The ops expected a change and the object is as it was.
    NotApplied,
    /// The object changed, but not into what the ops expected.
    Wrong,
    /// No op touched the object, yet it changed.
    Unexpected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub key: Key,
    pub outcome: Outcome,
    /// The ops that touched this object; empty for [`Outcome::Unexpected`].
    pub ops: BTreeSet<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reconciliation {
    pub mismatches: Vec<Mismatch>,
    /// Blocks that could not be compared in full; a batch with any is not verified.
    pub insufficient: Vec<Insufficient>,
    /// Malformed input snapshots cannot establish what happened.
    pub invalid: Vec<Invalid>,
}

impl Reconciliation {
    pub fn is_verified(&self) -> bool {
        self.mismatches.is_empty() && self.insufficient.is_empty() && self.invalid.is_empty()
    }
}

/// Compare the re-read `actual` with the prediction, object by object, in every modelled block.
pub fn reconcile(base: &Ir, expected: &Expected, actual: &Ir) -> Reconciliation {
    let mut out = Reconciliation::default();
    out.invalid.extend(base.validate().err());
    out.invalid.extend(actual.validate().err());
    if !out.invalid.is_empty() {
        return out;
    }
    let state = &expected.state;
    compare(
        &base.components,
        &state.components,
        &actual.components,
        expected,
        |_| false,
        &mut out,
    );
    compare(
        &base.pins,
        &state.pins,
        &actual.pins,
        expected,
        |_| false,
        &mut out,
    );
    compare(
        &base.nets,
        &state.nets,
        &actual.nets,
        expected,
        |net| net.members.is_empty() && expected.loose.contains(&Loose::EmptyNet(net.key.clone())),
        &mut out,
    );
    compare(
        &base.placements,
        &state.placements,
        &actual.placements,
        expected,
        |_| false,
        &mut out,
    );
    out
}

fn index<T: Item>(items: &[T]) -> BTreeMap<T::Key, &T> {
    items
        .iter()
        .map(|item| (item.key().clone(), item))
        .collect()
}

fn compare<T: Item>(
    base: &Block<T>,
    expected: &Block<T>,
    actual: &Block<T>,
    plan: &Expected,
    allow_unpredicted: impl Fn(&T) -> bool,
    out: &mut Reconciliation,
) {
    let (before, after) = match (comparable_items(base), comparable_items(actual)) {
        (Ok(before), Ok(after)) => (before, after),
        (before, after) => {
            out.insufficient
                .extend(before.err().into_iter().chain(after.err()));
            return;
        }
    };
    let (before, wanted, after) = (index(before), index(&expected.items), index(after));
    let keys: BTreeSet<&T::Key> = wanted.keys().chain(after.keys()).collect();
    for key in keys {
        let address = T::address(key);
        if plan.is_loose(&address)
            || (!wanted.contains_key(key)
                && after.get(key).is_some_and(|item| allow_unpredicted(item)))
        {
            continue;
        }
        let ops = plan.touched.get(&address);
        // Untouched objects must keep even their adapter-private fields.
        let view = |item: Option<&&T>| item.map(|item| content(*item, ops.is_none()));
        let (b, e, a) = (
            view(before.get(key)),
            view(wanted.get(key)),
            view(after.get(key)),
        );
        if e == a {
            continue;
        }
        let (outcome, ops) = match ops {
            Some(ops) if a == b => (Outcome::NotApplied, ops.clone()),
            Some(ops) => (Outcome::Wrong, ops.clone()),
            None => (Outcome::Unexpected, BTreeSet::new()),
        };
        out.mismatches.push(Mismatch {
            key: address,
            outcome,
            ops,
        });
    }
}
