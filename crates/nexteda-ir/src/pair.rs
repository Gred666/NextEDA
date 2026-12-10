//! Pairing objects across two snapshots with the three keys, and carrying what NextEDA attached
//! to them (intent, user values, waivers) over to the new keys.
use std::collections::{BTreeMap, BTreeSet};

use crate::{Item, fingerprint};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairedBy {
    Handle,
    Key,
    Fingerprint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair<K> {
    pub before: K,
    pub after: K,
    pub by: PairedBy,
    /// Paired without a stable handle although the object had one; attachments wait for the user.
    pub suspicious: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing<K> {
    pub pairs: Vec<Pair<K>>,
    pub removed: Vec<K>,
    pub added: Vec<K>,
}

/// Pair objects by stable handle, then logical key, then a fingerprint unique on both sides.
pub fn pair<T: Item>(before: &[T], after: &[T]) -> Pairing<T::Key> {
    let mut pairs = Vec::new();
    let mut done = (vec![false; before.len()], vec![false; after.len()]);
    let mut link = |b: usize, a: usize, by, suspicious, done: &mut (Vec<bool>, Vec<bool>)| {
        done.0[b] = true;
        done.1[a] = true;
        pairs.push(Pair {
            before: before[b].key().clone(),
            after: after[a].key().clone(),
            by,
            suspicious,
        });
    };
    // A handle shared by two objects on either side identifies neither. An object
    // with multiple handles must also have an unambiguous counterpart.
    let old_owner = unique(
        before
            .iter()
            .enumerate()
            .flat_map(|(i, item)| item.native().iter().map(move |handle| (handle.clone(), i))),
    );
    let new_owner = unique(
        after
            .iter()
            .enumerate()
            .flat_map(|(i, item)| item.native().iter().map(move |handle| (handle, i))),
    );
    let mut candidates = Vec::with_capacity(before.len());
    let mut claims = vec![0; after.len()];
    for (b, item) in before.iter().enumerate() {
        let owners: BTreeSet<usize> = item
            .native()
            .iter()
            .filter(|handle| old_owner.get(*handle) == Some(&Some(b)))
            .filter_map(|handle| new_owner.get(handle).copied().flatten())
            .collect();
        for &a in &owners {
            claims[a] += 1;
        }
        candidates.push(owners);
    }
    for (b, owners) in candidates.iter().enumerate() {
        if let (1, Some(&a)) = (owners.len(), owners.first())
            && claims[a] == 1
        {
            link(b, a, PairedBy::Handle, false, &mut done);
        }
    }
    let by_key: BTreeMap<&T::Key, usize> = (0..after.len())
        .filter(|&a| !done.1[a])
        .map(|a| (after[a].key(), a))
        .collect();
    for (b, item) in before.iter().enumerate() {
        if let Some(&a) = by_key.get(item.key())
            && !done.0[b]
        {
            let suspicious = !item.native().is_empty();
            link(b, a, PairedBy::Key, suspicious, &mut done);
        }
    }
    let prints = |items: &[T], done: &[bool]| {
        unique(
            items
                .iter()
                .enumerate()
                .filter(|(i, _)| !done[*i])
                .map(|(i, item)| (fingerprint(item), i)),
        )
    };
    let (old, new) = (prints(before, &done.0), prints(after, &done.1));
    for (print, b) in old {
        if let (Some(b), Some(Some(a))) = (b, new.get(&print).copied()) {
            link(b, a, PairedBy::Fingerprint, true, &mut done);
        }
    }
    let rest = |items: &[T], done: &[bool]| {
        items
            .iter()
            .zip(done)
            .filter(|(_, done)| !**done)
            .map(|(item, _)| item.key().clone())
            .collect()
    };
    Pairing {
        removed: rest(before, &done.0),
        added: rest(after, &done.1),
        pairs,
    }
}

fn unique<K: Ord>(entries: impl Iterator<Item = (K, usize)>) -> BTreeMap<K, Option<usize>> {
    let mut seen = BTreeMap::new();
    for (key, index) in entries {
        seen.entry(key)
            .and_modify(|owner: &mut Option<usize>| *owner = None)
            .or_insert(Some(index));
    }
    seen
}

/// Attachments after re-keying. Nothing is dropped: whatever cannot move safely is returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rekeyed<K, V> {
    pub carried: BTreeMap<K, V>,
    /// On suspicious pairs, until the user confirms the match.
    pub held: Vec<(Pair<K>, V)>,
    /// On objects that are gone or could not be paired.
    pub orphaned: Vec<(K, V)>,
}

pub fn rekey<K: Ord + Clone, V>(attached: BTreeMap<K, V>, pairing: &Pairing<K>) -> Rekeyed<K, V> {
    let pairs: BTreeMap<&K, &Pair<K>> = pairing.pairs.iter().map(|p| (&p.before, p)).collect();
    let mut out = Rekeyed {
        carried: BTreeMap::new(),
        held: Vec::new(),
        orphaned: Vec::new(),
    };
    for (key, value) in attached {
        match pairs.get(&key) {
            Some(pair) if pair.suspicious => out.held.push(((*pair).clone(), value)),
            Some(pair) => {
                out.carried.insert(pair.after.clone(), value);
            }
            None => out.orphaned.push((key, value)),
        }
    }
    out
}
