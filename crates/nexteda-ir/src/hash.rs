//! Canonical serialization and the object → block → snapshot hashes.
use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::{Block, BlockId, Item};

/// Hash of an object's content without its identity, provenance or adapter-private fields: the
/// third key for matching objects across snapshots and the precondition of an op.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fingerprint(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hashes {
    pub blocks: BTreeMap<BlockId, String>,
    pub snapshot: String,
}

/// Compact JSON with object keys in code point order and `-0.0` written as `0.0`.
///
/// Key order comes from serde_json's default `BTreeMap`; the `canonical_keys_are_sorted` test
/// fails if a dependency turns on `preserve_order`.
pub fn canonical(value: &impl Serialize) -> Vec<u8> {
    let value = serde_json::to_value(value).expect("IR types serialize to JSON");
    let mut out = Vec::new();
    write(&value, &mut out);
    out
}

fn write(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Number(n) if n.as_f64() == Some(0.0) && n.is_f64() => out.extend(b"0.0"),
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            out.push(b'{');
            for (i, (key, item)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key).expect("writing to a Vec cannot fail");
                out.push(b':');
                write(item, out);
            }
            out.push(b'}');
        }
        scalar => serde_json::to_writer(out, scalar).expect("writing to a Vec cannot fail"),
    }
}

fn sha256(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").expect("writing into a String cannot fail");
    }
    hex
}

/// Hash of the whole object, including its key, handles, provenance and `ext`.
pub fn object_hash(value: &impl Serialize) -> String {
    sha256(&canonical(value))
}

pub fn fingerprint<T: Item>(item: &T) -> Fingerprint {
    content(item, false)
}

/// Content without identity and provenance; `with_ext` keeps the adapter-private fields.
pub(crate) fn content<T: Item>(item: &T, with_ext: bool) -> Fingerprint {
    let Value::Object(mut content) = serde_json::to_value(item).expect("IR types serialize") else {
        unreachable!("IR objects serialize to JSON objects")
    };
    for field in ["key", "native", "source"] {
        content.remove(field);
    }
    if !with_ext {
        content.remove("ext");
    }
    T::strip_nested_sources(&mut content);
    Fingerprint(object_hash(&content))
}

/// The block hash covers the coverage and the multiset of object hashes, so it does not depend
/// on the order the adapter listed objects in.
pub(crate) fn block_hash<T: Item>(block: &Block<T>) -> String {
    let mut objects: Vec<String> = block.items.iter().map(object_hash).collect();
    objects.sort_unstable();
    let mut content = Map::new();
    content.insert(
        "coverage".into(),
        serde_json::to_value(&block.coverage).expect("IR types serialize"),
    );
    content.insert("objects".into(), objects.into());
    object_hash(&content)
}

pub(crate) fn snapshot_hash(blocks: &BTreeMap<BlockId, String>) -> String {
    object_hash(blocks)
}
