//! NextEDA engineering data model (D61): a read-only projection of the EDA project, which stays
//! the source of truth. See `docs/工程数据模型IR.md` for the identity, version and hash rules.
mod block;
mod hash;
mod key;
mod op;
mod pair;
mod value;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

pub use block::*;
pub use hash::{Fingerprint, Hashes, canonical, fingerprint, object_hash};
pub use key::*;
pub use op::*;
pub use pair::*;
pub use value::*;

/// Semantic version of the IR shape. 0.x until the first IR is persisted in a project; from 1.0.0
/// on, fields are only added (see the version rules in the IR document).
pub const IR_VERSION: &str = "0.1.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockId {
    Meta,
    Components,
    Pins,
    Nets,
    Placements,
    Outline,
    Stackup,
    Footprints,
    Tracks,
    Vias,
    Zones,
    Keepouts,
    Constraints,
}

/// One adapter's reading of one design at one moment. A missing block reads as absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ir {
    pub meta: Meta,
    #[serde(default)]
    pub components: Block<Component>,
    #[serde(default)]
    pub pins: Block<Pin>,
    #[serde(default)]
    pub nets: Block<Net>,
    #[serde(default)]
    pub placements: Block<Placement>,
    #[serde(default)]
    pub outline: Block<OutlineItem>,
    #[serde(default)]
    pub stackup: Block<StackupLayer>,
    #[serde(default)]
    pub footprints: Block<Footprint>,
    #[serde(default)]
    pub tracks: Block<Track>,
    #[serde(default)]
    pub vias: Block<Via>,
    #[serde(default)]
    pub zones: Block<Zone>,
    #[serde(default)]
    pub keepouts: Block<Keepout>,
    #[serde(default)]
    pub constraints: Block<Constraint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    pub block: BlockId,
    pub message: String,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.block, self.message)
    }
}

impl std::error::Error for Invalid {}

fn invalid(block: BlockId, message: impl Into<String>) -> Invalid {
    Invalid {
        block,
        message: message.into(),
    }
}

fn check_coverage<T: Item>(block: &Block<T>) -> Result<(), Invalid> {
    let coverage = &block.coverage;
    if !T::MODELED && coverage.status != CoverageStatus::Absent {
        return Err(invalid(
            T::BLOCK,
            "this block is not modelled yet and must be absent",
        ));
    }
    match coverage.status {
        CoverageStatus::Absent if !block.items.is_empty() => {
            return Err(invalid(T::BLOCK, "an absent block holds no objects"));
        }
        CoverageStatus::Complete if !coverage.gaps.is_empty() => {
            return Err(invalid(T::BLOCK, "a complete block lists no gaps"));
        }
        CoverageStatus::Partial if coverage.gaps.is_empty() => {
            return Err(invalid(T::BLOCK, "a partial block names its gaps"));
        }
        _ => {}
    }
    Ok(())
}

// A missing key disproves a reference only if the object inventory is exhaustive.
// Even an incomplete inventory must not contain duplicate keys.
fn inventory<T: Item>(block: &Block<T>) -> Result<Option<BTreeSet<&T::Key>>, Invalid> {
    let mut keys = BTreeSet::new();
    for item in &block.items {
        if !keys.insert(item.key()) {
            return Err(invalid(T::BLOCK, format!("duplicate key {:?}", item.key())));
        }
    }
    Ok(block.all().is_ok().then_some(keys))
}

fn check_source(block: BlockId, source: &Source) -> Result<(), Invalid> {
    if source.is_complete() {
        Ok(())
    } else {
        Err(invalid(block, format!("incomplete source {source:?}")))
    }
}

macro_rules! for_each_block {
    ($ir:expr, $f:ident) => {
        [
            $f(&$ir.components),
            $f(&$ir.pins),
            $f(&$ir.nets),
            $f(&$ir.placements),
            $f(&$ir.outline),
            $f(&$ir.stackup),
            $f(&$ir.footprints),
            $f(&$ir.tracks),
            $f(&$ir.vias),
            $f(&$ir.zones),
            $f(&$ir.keepouts),
            $f(&$ir.constraints),
        ]
    };
}

fn tagged_hash<T: Item>(block: &Block<T>) -> (BlockId, String) {
    (T::BLOCK, hash::block_hash(block))
}

impl Ir {
    /// An IR with every block absent, for adapters to fill in.
    pub fn new(meta: Meta) -> Self {
        Self {
            meta,
            components: Block::default(),
            pins: Block::default(),
            nets: Block::default(),
            placements: Block::default(),
            outline: Block::default(),
            stackup: Block::default(),
            footprints: Block::default(),
            tracks: Block::default(),
            vias: Block::default(),
            zones: Block::default(),
            keepouts: Block::default(),
            constraints: Block::default(),
        }
    }

    /// Structural rules an adapter's output must meet before the core uses it.
    pub fn validate(&self) -> Result<(), Invalid> {
        for_each_block!(self, check_coverage)
            .into_iter()
            .collect::<Result<(), _>>()?;
        // Only these four blocks can hold objects. Reuse the uniqueness indexes for
        // foreign keys instead of scanning the board once per pin or net member.
        let components = inventory(&self.components)?;
        let pins = inventory(&self.pins)?;
        inventory(&self.nets)?;
        inventory(&self.placements)?;
        let missing_component = |key: &ComponentKey| {
            components
                .as_ref()
                .is_some_and(|known| !known.contains(key))
        };
        for component in &self.components.items {
            check_source(BlockId::Components, &component.source)?;
        }
        for pin in &self.pins.items {
            check_source(BlockId::Pins, &pin.source)?;
            if missing_component(&pin.key.component) {
                return Err(invalid(
                    BlockId::Pins,
                    format!("pin {:?} references a missing component", pin.key),
                ));
            }
        }
        for placement in &self.placements.items {
            check_source(BlockId::Placements, &placement.source)?;
            if missing_component(&placement.key) {
                return Err(invalid(
                    BlockId::Placements,
                    format!("placement references missing component {:?}", placement.key),
                ));
            }
            if !(0..360_000).contains(&placement.rotation_millideg) {
                return Err(invalid(BlockId::Placements, "rotation outside 0..360000"));
            }
        }
        let mut assigned_pins = BTreeSet::new();
        for (index, net) in self.nets.items.iter().enumerate() {
            check_source(BlockId::Nets, &net.source)?;
            let mut members = BTreeSet::new();
            for member in &net.members {
                check_source(BlockId::Nets, &member.source)?;
                if pins
                    .as_ref()
                    .is_some_and(|known| !known.contains(&member.pin))
                {
                    return Err(invalid(
                        BlockId::Nets,
                        format!("net {index} references missing pin {:?}", member.pin),
                    ));
                }
                if pins.is_none() && missing_component(&member.pin.component) {
                    return Err(invalid(
                        BlockId::Nets,
                        format!(
                            "net {index} references missing component {:?}",
                            member.pin.component
                        ),
                    ));
                }
                if !members.insert(&member.pin) {
                    return Err(invalid(BlockId::Nets, "a pin appears twice on one net"));
                }
                if !assigned_pins.insert(&member.pin) {
                    return Err(invalid(BlockId::Nets, "a pin belongs to more than one net"));
                }
            }
            if let NetKey::Members { pins: key } = &net.key
                && !key.iter().eq(members.iter().copied())
            {
                return Err(invalid(
                    BlockId::Nets,
                    "an unnamed net's key is its member pins",
                ));
            }
        }
        Ok(())
    }

    pub fn hashes(&self) -> Hashes {
        let mut blocks: BTreeMap<BlockId, String> =
            for_each_block!(self, tagged_hash).into_iter().collect();
        blocks.insert(BlockId::Meta, object_hash(&self.meta));
        let snapshot = hash::snapshot_hash(&blocks);
        Hashes { blocks, snapshot }
    }
}
