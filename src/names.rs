//! A table that keeps each name once and numbers it, so that the rest of the check can pass numbers around.

use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::RwLock;

use rustc_hash::{FxBuildHasher, FxHashMap};

use crate::sync::{read, write};

/// The number of a name in a table of names, with the hash of its text.
///
/// Threads that number names at once give numbers in the order that they happen to reach the table,
/// so a number is hashed by the hash of its text instead, which does not depend on them. A set of
/// numbers that is filled in the same order is then always in the same order, whatever the threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NameId {
    /// The part of the table, in the low bits, and the position in it, in the others.
    number: u32,
    hash: u32,
}

impl NameId {
    /// The hash of the text of the name, which is the same in every table and whatever the threads.
    pub(crate) fn text_hash(self) -> u32 {
        self.hash
    }

    /// The name of a number in a table, with the hash of its text, as `number` and `text_hash` give them.
    pub(crate) fn from_parts(number: u32, hash: u32) -> NameId {
        NameId { number, hash }
    }

    /// The number of the name in its table, which is all that is kept of it on disk.
    pub(crate) fn number(self) -> u32 {
        self.number
    }
}

impl Hash for NameId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u32(self.hash);
    }
}

/// The number of parts of a table, each with its own lock, so that threads seldom wait for each other.
const PARTS: usize = 64;
/// The count of the bits of a number that give its part.
const PART_BITS: u32 = PARTS.trailing_zeros();
/// The bits of a number, or of the hash of a name, that give its part.
const PART_MASK: u32 = (1 << PART_BITS) - 1;

/// The names of a part of a table and their numbers, which are kept together under one lock so that
/// they never differ.
struct Part {
    /// The number of each name.
    ids: FxHashMap<&'static str, NameId>,
    /// The name at each position, in the order the positions were given.
    texts: Vec<&'static str>,
}

/// Names that threads share, each kept once and numbered.
///
/// Each name falls in a part of the table by its hash, and is numbered by its part and its position
/// there. The text of a name is leaked, so that it can be handed out for as long as the program runs
/// without holding a lock. A table lives as long as the check does, and the names in it are not freed
/// one by one.
pub(crate) struct Names {
    parts: [RwLock<Part>; PARTS],
}

/// The names that each part has room for at first. A large project has tens of thousands of names,
/// and a part that grows does so under its lock, while the threads that want the part wait.
const PART_ROOM: usize = 1024;

impl Default for Part {
    fn default() -> Self {
        Self {
            ids: FxHashMap::with_capacity_and_hasher(PART_ROOM, FxBuildHasher),
            texts: Vec::with_capacity(PART_ROOM),
        }
    }
}

impl Default for Names {
    fn default() -> Self {
        Self {
            parts: std::array::from_fn(|_| RwLock::default()),
        }
    }
}

impl Names {
    /// Get the number of a name, giving it one if it is new.
    pub(crate) fn intern(&self, name: &str) -> NameId {
        self.intern_text(name).0
    }

    /// Get the number of a name, giving it one if it is new, with the text of the name that the table
    /// keeps, which lives as long as the program does.
    pub(crate) fn intern_text(&self, name: &str) -> (NameId, &'static str) {
        let (part, hash) = Self::place(name);
        let lock = &self.parts[part];
        if let Some((text, id)) = read(lock).ids.get_key_value(name) {
            return (*id, text);
        }
        let mut part_names = write(lock);
        // Another thread may have added the name while this one waited for the lock.
        if let Some((text, id)) = part_names.ids.get_key_value(name) {
            return (*id, text);
        }
        Self::push(&mut part_names, hash, name)
    }

    /// Get the number of a name, if it has one.
    pub(crate) fn get(&self, name: &str) -> Option<NameId> {
        let (part, _) = Self::place(name);
        read(&self.parts[part]).ids.get(name).copied()
    }

    /// Get the name of a number. The number must be one that this table gave.
    pub(crate) fn text(&self, id: NameId) -> &'static str {
        let part = (id.number & PART_MASK) as usize;
        read(&self.parts[part]).texts[(id.number >> PART_BITS) as usize]
    }

    /// Get the name of a stored number, with the hash of its text, or `None` if the table has no such number.
    ///
    /// The table keeps no hash apart from the text, so the hash is made again from the text as `intern` does.
    pub(crate) fn id(&self, number: u32) -> Option<NameId> {
        let part = (number & PART_MASK) as usize;
        let text = *read(&self.parts[part])
            .texts
            .get((number >> PART_BITS) as usize)?;
        let (_, hash) = Self::place(text);
        Some(NameId { number, hash })
    }

    /// Count the names.
    pub(crate) fn len(&self) -> usize {
        self.parts.iter().map(|part| read(part).texts.len()).sum()
    }

    /// The count of the names, as `to_bytes` writes it first.
    pub(crate) fn count_bytes(&self) -> [u8; 4] {
        Self::length(self.len()).to_le_bytes()
    }

    /// Write the names as bytes: the count as a little-endian `u32`, then for each name its length as a
    /// little-endian `u32` and its UTF-8 bytes, part by part and in each part in the order of the positions.
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let parts: Vec<_> = self.parts.iter().map(read).collect();
        let count: usize = parts.iter().map(|part| part.texts.len()).sum();
        let length: usize = parts
            .iter()
            .flat_map(|part| &part.texts)
            .map(|text| 4 + text.len())
            .sum();
        let mut bytes = Vec::with_capacity(4 + length);
        bytes.extend_from_slice(&Self::length(count).to_le_bytes());
        for text in parts.iter().flat_map(|part| &part.texts) {
            bytes.extend_from_slice(&Self::length(text.len()).to_le_bytes());
            bytes.extend_from_slice(text.as_bytes());
        }
        bytes
    }

    /// Read names written by `to_bytes`, each with the number it had. Return `None` if a length runs past
    /// the end of the bytes, if bytes are left over, if a name is not UTF-8, if a name is there twice, or
    /// if a part has more names than its numbers can hold. Any bytes give `Some` or `None`, never a panic,
    /// and nothing is allocated ahead of the bytes that are there.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Names> {
        let (count, mut rest) = Self::split_u32(bytes)?;
        let names = Names::default();
        for _ in 0..count {
            let (length, after) = Self::split_u32(rest)?;
            let (text, after) = after.split_at_checked(length as usize)?;
            let text = std::str::from_utf8(text).ok()?;
            let (part, hash) = Self::place(text);
            let mut part_names = write(&names.parts[part]);
            // A part full to the bits of a number would make `push` panic.
            if part_names.ids.contains_key(text) || part_names.texts.len() >> (32 - PART_BITS) != 0
            {
                return None;
            }
            Self::push(&mut part_names, hash, text);
            rest = after;
        }
        rest.is_empty().then_some(names)
    }

    /// Get the part of the table that a name falls in, and the hash that its number keeps.
    fn place(name: &str) -> (usize, u32) {
        let hash = FxBuildHasher.hash_one(name);
        // The maps of the parts use the low and the high bits of the hash, so the middle ones pick it.
        let hash = u32::try_from(hash >> 32).unwrap_or_default();
        ((hash & PART_MASK) as usize, hash)
    }

    /// Give a new name of a part the next position in it.
    fn push(part_names: &mut Part, hash: u32, name: &str) -> (NameId, &'static str) {
        let position = Self::position(part_names.texts.len());
        let id = NameId {
            number: (position << PART_BITS) | (hash & PART_MASK),
            hash,
        };
        let text: &'static str = Box::leak(name.into());
        part_names.ids.insert(text, id);
        part_names.texts.push(text);
        (id, text)
    }

    /// Turn a length into a `u32`. A check that has more than four billion names has run out of memory long before.
    fn length(length: usize) -> u32 {
        u32::try_from(length).expect("fewer than 2^32 names")
    }

    /// Turn a position in a part into a `u32` with room for the part below it. A part with more than
    /// sixty million names is from a check that has run out of memory long before.
    fn position(position: usize) -> u32 {
        u32::try_from(position)
            .ok()
            .filter(|position| position >> (32 - PART_BITS) == 0)
            .expect("fewer than 2^26 names in a part")
    }

    /// Split a little-endian `u32` off the front of the bytes.
    fn split_u32(bytes: &[u8]) -> Option<(u32, &[u8])> {
        let (head, rest) = bytes.split_first_chunk::<4>()?;
        Some((u32::from_le_bytes(*head), rest))
    }
}

#[cfg(test)]
mod tests {
    use super::Names;

    #[test]
    fn interns_once() {
        let names = Names::default();
        let first = names.intern("save");
        assert_eq!(names.intern("save"), first);
        assert_ne!(names.intern("load"), first);
        assert_eq!(names.text(first), "save");
        assert_eq!(names.get("load").map(|id| names.text(id)), Some("load"));
        assert_eq!(names.get("missing"), None);
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn round_trips() {
        let names = Names::default();
        let ids: Vec<_> = ["a", "b.c", ""]
            .iter()
            .map(|name| names.intern(name))
            .collect();
        let loaded = Names::from_bytes(&names.to_bytes()).expect("reads back");
        for (id, name) in ids.iter().zip(["a", "b.c", ""]) {
            assert_eq!(loaded.text(*id), name);
            assert_eq!(loaded.get(name), Some(*id));
        }
        assert!(Names::from_bytes(&[1, 2, 3]).is_none());
    }

    #[test]
    fn turns_numbers_back_into_names() {
        let names = Names::default();
        let words = ["a", "b.c", "", "save", "load", "x.y.z", "é"];
        let ids: Vec<_> = words.iter().map(|name| names.intern(name)).collect();
        let loaded = Names::from_bytes(&names.to_bytes()).expect("reads back");
        for id in ids {
            assert_eq!(names.id(id.number()), Some(id));
            assert_eq!(loaded.id(id.number()), Some(id));
        }
        assert_eq!(names.id(u32::MAX), None);
        assert_eq!(names.id(names.intern("a").number() + (1 << 20)), None);
    }
}
