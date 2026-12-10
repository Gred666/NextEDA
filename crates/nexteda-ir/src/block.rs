use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{BlockId, ComponentKey, Key, NativeRef, NetKey, PartIdentity, PinKey, Source};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageStatus {
    Complete,
    Partial,
    Absent,
}

/// Why a block is not complete. The first two lead to insufficient data (D51); the third is
/// stopped at the gate (D59).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Gap {
    /// Native objects of this kind exist but have no IR counterpart yet.
    UnmappedObjects {
        native_kind: String,
        count: u64,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        handles: BTreeSet<NativeRef>,
    },
    /// This adapter cannot read the field for any object in the block.
    UnreadableField { field: String },
    /// The block relies on a capability not yet verified on this client build.
    UnverifiedCapability { capability: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub status: CoverageStatus,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub gaps: BTreeSet<Gap>,
}

/// Insufficient data: the only answer an accessor gives instead of a value it does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Insufficient {
    BlockAbsent(BlockId),
    /// Some native objects were not mapped, so the list cannot prove absence.
    Incomplete(BlockId),
    FieldUnreadable {
        block: BlockId,
        field: &'static str,
    },
    ValueMissing {
        block: BlockId,
        field: &'static str,
    },
    WrongDimension {
        expected: crate::Dimension,
        found: crate::Dimension,
    },
}

/// An object stored in a block.
pub trait Item: Serialize + DeserializeOwned + Clone + Debug {
    const BLOCK: BlockId;
    /// False for placeholder blocks, which must stay absent.
    const MODELED: bool = true;
    type Key: Ord + Clone + Debug;
    fn key(&self) -> &Self::Key;
    fn native(&self) -> &BTreeSet<NativeRef>;
    /// The block-qualified address ops and diffs use for this key.
    fn address(key: &Self::Key) -> Key;
    /// Remove provenance nested below the top level before fingerprinting.
    fn strip_nested_sources(_content: &mut Map<String, Value>) {}
}

/// A block always says how much of the design it covers; an absent block defaults to absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound = "T: Item")]
pub struct Block<T> {
    pub coverage: Coverage,
    #[serde(default)]
    pub items: Vec<T>,
}

impl<T> Default for Block<T> {
    fn default() -> Self {
        Self {
            coverage: Coverage {
                status: CoverageStatus::Absent,
                gaps: BTreeSet::new(),
            },
            items: Vec::new(),
        }
    }
}

impl<T: Item> Block<T> {
    /// Objects that were read. Enough to inspect an object, not to prove one does not exist.
    pub fn items(&self) -> Result<&[T], Insufficient> {
        match self.coverage.status {
            CoverageStatus::Absent => Err(Insufficient::BlockAbsent(T::BLOCK)),
            _ => Ok(&self.items),
        }
    }

    /// Every object of this kind in the design; fails when some native objects were not mapped.
    pub fn all(&self) -> Result<&[T], Insufficient> {
        let items = self.items()?;
        let unmapped = self
            .coverage
            .gaps
            .iter()
            .any(|gap| matches!(gap, Gap::UnmappedObjects { .. }));
        if unmapped {
            Err(Insufficient::Incomplete(T::BLOCK))
        } else {
            Ok(items)
        }
    }

    /// `Ok(None)` only when the block is known to hold every object.
    pub fn find(&self, key: &T::Key) -> Result<Option<&T>, Insufficient> {
        Ok(self.find_index(key)?.map(|index| &self.items[index]))
    }

    pub fn find_index(&self, key: &T::Key) -> Result<Option<usize>, Insufficient> {
        match self.items()?.iter().position(|item| item.key() == key) {
            Some(index) => Ok(Some(index)),
            None => self.all().map(|_| None),
        }
    }

    /// Read an optional field of an object of this block through its coverage.
    pub fn field<'a, V>(
        &self,
        field: &'static str,
        value: Option<&'a V>,
    ) -> Result<&'a V, Insufficient> {
        self.items()?;
        let unreadable = self
            .coverage
            .gaps
            .iter()
            .any(|gap| matches!(gap, Gap::UnreadableField { field: name } if name == field));
        if unreadable {
            return Err(Insufficient::FieldUnreadable {
                block: T::BLOCK,
                field,
            });
        }
        value.ok_or(Insufficient::ValueMissing {
            block: T::BLOCK,
            field,
        })
    }
}

/// Adapter-private fields keyed by adapter id (`ext.<adapter_id>.*`): passed through and hashed,
/// never interpreted by the core.
pub type Ext = BTreeMap<String, Value>;

/// Semantic capability states of D52.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityState {
    Declared,
    Present,
    Verified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Software {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    pub ir_version: String,
    pub adapter: Software,
    /// The EDA client build the adapter talked to; omitted for file and in-memory adapters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<Software>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub capabilities: BTreeMap<String, CapabilityState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub key: ComponentKey,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub native: BTreeSet<NativeRef>,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<PartIdentity>,
    #[serde(default, skip_serializing_if = "Ext::is_empty")]
    pub ext: Ext,
}

impl Component {
    pub const PART: &str = "part";
}

impl Item for Component {
    const BLOCK: BlockId = BlockId::Components;
    type Key = ComponentKey;
    fn key(&self) -> &ComponentKey {
        &self.key
    }
    fn native(&self) -> &BTreeSet<NativeRef> {
        &self.native
    }
    fn address(key: &ComponentKey) -> Key {
        Key::Component(key.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub key: PinKey,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub native: BTreeSet<NativeRef>,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Symbol unit the pin belongs to: 1 for single-unit parts, 0 for pins shared by all units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<u32>,
    #[serde(default, skip_serializing_if = "Ext::is_empty")]
    pub ext: Ext,
}

impl Pin {
    pub const NAME: &str = "name";
    pub const UNIT: &str = "unit";
}

impl Item for Pin {
    const BLOCK: BlockId = BlockId::Pins;
    type Key = PinKey;
    fn key(&self) -> &PinKey {
        &self.key
    }
    fn native(&self) -> &BTreeSet<NativeRef> {
        &self.native
    }
    fn address(key: &PinKey) -> Key {
        Key::Pin(key.clone())
    }
}

/// One pin on a net with its own provenance, so imports and board copies can tell read, measured
/// and inferred connections apart.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub pin: PinKey,
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Net {
    pub key: NetKey,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub native: BTreeSet<NativeRef>,
    pub source: Source,
    pub members: BTreeSet<Member>,
    #[serde(default, skip_serializing_if = "Ext::is_empty")]
    pub ext: Ext,
}

impl Item for Net {
    const BLOCK: BlockId = BlockId::Nets;
    type Key = NetKey;
    fn key(&self) -> &NetKey {
        &self.key
    }
    fn native(&self) -> &BTreeSet<NativeRef> {
        &self.native
    }
    fn address(key: &NetKey) -> Key {
        Key::Net(key.clone())
    }
    fn strip_nested_sources(content: &mut Map<String, Value>) {
        if let Some(Value::Array(members)) = content.get_mut("members") {
            for member in members.iter_mut().filter_map(Value::as_object_mut) {
                member.remove("source");
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Top,
    Bottom,
}

/// Where a component's footprint sits. Coordinates are rounded by the adapter, which documents
/// its rounding rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub key: ComponentKey,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub native: BTreeSet<NativeRef>,
    pub source: Source,
    pub side: Side,
    pub x_nm: i64,
    pub y_nm: i64,
    /// Counter-clockwise, `0..360_000`.
    pub rotation_millideg: i32,
    #[serde(default, skip_serializing_if = "Ext::is_empty")]
    pub ext: Ext,
}

impl Item for Placement {
    const BLOCK: BlockId = BlockId::Placements;
    type Key = ComponentKey;
    fn key(&self) -> &ComponentKey {
        &self.key
    }
    fn native(&self) -> &BTreeSet<NativeRef> {
        &self.native
    }
    fn address(key: &ComponentKey) -> Key {
        Key::Placement(key.clone())
    }
}

/// Item types of blocks not modelled yet (M2–M4). They have no values, so these blocks stay
/// absent until a later minor version replaces each type with a struct.
macro_rules! unmodeled {
    ($($name:ident => $block:ident),* $(,)?) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name {}

        impl Item for $name {
            const BLOCK: BlockId = BlockId::$block;
            const MODELED: bool = false;
            type Key = $name;
            fn key(&self) -> &$name {
                self
            }
            fn native(&self) -> &BTreeSet<NativeRef> {
                match *self {}
            }
            fn address(key: &$name) -> Key {
                match *key {}
            }
        }
    )*};
}

unmodeled! {
    OutlineItem => Outline,
    StackupLayer => Stackup,
    Footprint => Footprints,
    Track => Tracks,
    Via => Vias,
    Zone => Zones,
    Keepout => Keepouts,
    Constraint => Constraints,
}
