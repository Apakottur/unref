//! The keys that a unit reads while it is computed: the interfaces of the files that it looks into,
//! the module names that it looks up, the modules outside the project that it asks for, and the
//! project context.
//!
//! Each thread keeps a stack of the keys of the units that it computes, as a unit can start another,
//! such as an answer of a cache of the resolver, while it is computed. A key is recorded in the unit
//! on top of the stack, if there is one, and costs little more than a push. A cached answer keeps the
//! keys of its first computation beside it, and records them again each time it is given out, so a
//! unit that reads an answer that another unit first computed reads its keys too.
//!
//! The names of the keys are numbered in the table of names of the check.

use std::cell::RefCell;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::names::{NameId, Names};
use crate::sync::{Memo, read, write};

/// A key that the result of a unit is computed from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Key {
    /// What other files see of a file of the project, by its index in this run.
    Interface(u32),
    /// The files of the project with a module name, none among them.
    ModuleName(NameId),
    /// A module outside the project with a name, or that there is none.
    External(NameId),
    /// The project context: the class hierarchy and members of every class, the TypedDicts and enums,
    /// and the module names of every file. It changes whenever the interface of any file does, a file
    /// is added or removed, a directory gains or loses an `__init__.py`, or a module outside the
    /// project that the last run looked for is found otherwise.
    ///
    /// It covers the `Interface` and `ModuleName` keys, so a unit that reads it keeps none of those.
    /// A narrower context would need them recorded again.
    Context,
}

/// A key as it is recorded: its kind in the two high bits, then the hash of the text of its name, then
/// the number of its name in the low 30 bits, or its file. Keys sort by their kind and then by what
/// does not depend on the threads, and two keys are the same if their packed keys are.
type Packed = u64;

/// The kinds of keys, in the order that they are sorted in.
const CONTEXT: u64 = 0;
const INTERFACE: u64 = 1;
const MODULE_NAME: u64 = 2;
const EXTERNAL: u64 = 3;

/// The bits of a packed key that number its name.
const NUMBER_BITS: u32 = 30;

/// Pack a key with a name.
fn pack_name(kind: u64, name: NameId) -> Packed {
    let number = name.number();
    // The highest number is left out, so that no packed key is `Stored::NONE`.
    assert!(number < (1 << NUMBER_BITS) - 1, "fewer names than 2^30");
    (kind << 62) | (u64::from(name.text_hash()) << NUMBER_BITS) | u64::from(number)
}

/// Pack the interface of a file.
fn pack_interface(file: usize) -> Packed {
    (INTERFACE << 62) | u64::from(u32::try_from(file).expect("fewer files than u32::MAX"))
}

/// Get the key back from a packed key.
fn unpack(packed: Packed) -> Key {
    let low = |bits: u32| u32::try_from(packed & ((1 << bits) - 1)).expect("fits its bits");
    let name = || {
        let hash = u32::try_from((packed >> NUMBER_BITS) & u64::from(u32::MAX)).expect("32 bits");
        NameId::from_parts(low(NUMBER_BITS), hash)
    };
    match packed >> 62 {
        CONTEXT => Key::Context,
        INTERFACE => Key::Interface(low(32)),
        MODULE_NAME => Key::ModuleName(name()),
        _ => Key::External(name()),
    }
}

/// The keys of one unit, each once, sorted by their kind and then by their file or the text of their
/// name, so that they are the same whatever the threads.
pub(crate) struct UnitKeys(Vec<Packed>);

impl UnitKeys {
    /// The keys of a unit as the cache kept them, each once, sorted as `Recorder::take` sorts them up to
    /// the order of names with the same hash, which is all that the cache needs.
    pub(crate) fn from_keys(keys: impl IntoIterator<Item = Key>) -> UnitKeys {
        let mut packed: Vec<Packed> = keys
            .into_iter()
            .map(|key| match key {
                Key::Context => CONTEXT << 62,
                Key::Interface(file) => pack_interface(file as usize),
                Key::ModuleName(name) => pack_name(MODULE_NAME, name),
                Key::External(name) => pack_name(EXTERNAL, name),
            })
            .collect();
        packed.sort_unstable();
        packed.dedup();
        UnitKeys(packed)
    }

    /// Count the keys.
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// Get the keys.
    #[cfg(test)]
    pub(crate) fn keys(&self) -> Vec<Key> {
        self.0.iter().map(|&packed| unpack(packed)).collect()
    }
}

/// The keys of the uses of each file, one after the other.
#[derive(Default)]
pub(crate) struct FileKeys {
    keys: Vec<Packed>,
    /// Where the keys of each file end, by the index of the file.
    ends: Vec<u32>,
}

impl FileKeys {
    /// Make room for the keys of a count of files, with a count of keys in all.
    pub(crate) fn with_capacity(files: usize, keys: usize) -> Self {
        Self {
            keys: Vec::with_capacity(keys),
            ends: Vec::with_capacity(files),
        }
    }

    /// Add the keys of the next file.
    pub(crate) fn push(&mut self, keys: &UnitKeys) {
        self.keys.extend_from_slice(&keys.0);
        self.ends
            .push(u32::try_from(self.keys.len()).expect("fewer keys than u32::MAX"));
    }

    /// Get the keys of a file, by its index.
    pub(crate) fn of(&self, file: usize) -> impl Iterator<Item = Key> {
        let start = file.checked_sub(1).map_or(0, |before| self.ends[before]) as usize;
        self.keys[start..self.ends[file] as usize]
            .iter()
            .map(|&packed| unpack(packed))
    }
}

/// A table of names that the name of a key is numbered in.
pub(crate) trait Intern {
    /// Get the number of a name, giving it one if it is new.
    fn intern(&self, name: &str) -> NameId;
}

impl Intern for Names {
    fn intern(&self, name: &str) -> NameId {
        Names::intern(self, name)
    }
}

/// A unit that a thread is computing.
struct Unit {
    /// Where its keys start in the list of the thread.
    own: usize,
    /// A number that no other unit of the thread has had lately, to tell the cached answers that the
    /// unit already read.
    number: u32,
    /// Whether the unit read the project context, which many reads do.
    context: bool,
}

/// The keys of the units that a thread is computing, the innermost last, all kept in one list.
#[derive(Default)]
struct Units {
    stack: Vec<Unit>,
    own: Vec<Packed>,
    /// The number of the next unit.
    next: u32,
    /// The number of the last unit that read each cached answer with several keys, by its cache and
    /// where its keys are there, so that a unit copies the keys of an answer once.
    seen: FxHashMap<(usize, u64), u32>,
    /// The keys of the unit that ended last, each once.
    ended: Vec<Packed>,
    /// The keys of a unit with many, as they are taken once each.
    taken: FxHashSet<Packed>,
}

/// The answers that a thread remembers having read, which it forgets between units past this count.
const SEEN_ROOM: usize = 1 << 12;

impl Units {
    /// Start a unit.
    fn start(&mut self) -> usize {
        if self.stack.is_empty() && self.seen.len() > SEEN_ROOM {
            self.seen.clear();
        }
        if self.next == u32::MAX {
            // The numbers start again, so the units that the answers were read by are forgotten.
            self.seen.clear();
            self.next = 0;
        }
        self.next += 1;
        self.stack.push(Unit {
            own: self.own.len(),
            number: self.next,
            context: false,
        });
        self.stack.len() - 1
    }

    /// Add a key that the unit on top read. A key is often read many times in a row, as in a loop
    /// over the modules that a name is in, and is then kept once.
    fn push(&mut self, key: Packed) {
        if let Some(unit) = self.stack.last()
            && (!unit.context || key >> 62 == EXTERNAL)
            && (self.own.len() == unit.own || self.own.last() != Some(&key))
        {
            self.own.push(key);
        }
    }

    /// End the unit on top, and keep its keys, each once, in `ended`, the project context first if
    /// the unit read it.
    fn end(&mut self) {
        let unit = self.stack.pop().expect("a unit that started");
        if unit.context {
            // The context covers the interfaces and the module names that the unit read before it.
            let mut index = unit.own;
            for position in unit.own..self.own.len() {
                if self.own[position] >> 62 == EXTERNAL {
                    self.own[index] = self.own[position];
                    index += 1;
                }
            }
            self.own.truncate(index);
        }
        let own = &mut self.own[unit.own..];
        self.ended.clear();
        if unit.context {
            self.ended.push(CONTEXT << 62);
        }
        if own.len() <= SORTED_ROOM {
            // The keys of one answer that the unit read are sorted already.
            if !own.is_sorted() {
                own.sort_unstable();
            }
            let first = self.ended.len();
            for &key in &*own {
                if self.ended.len() == first || self.ended.last() != Some(&key) {
                    self.ended.push(key);
                }
            }
        } else {
            // A unit that read many answers has many keys twice, which are told apart faster by hash.
            self.taken.clear();
            for &key in &*own {
                if self.taken.insert(key) {
                    self.ended.push(key);
                }
            }
        }
        self.own.truncate(unit.own);
    }
}

/// The count of keys of a unit up to which they are sorted to keep each once.
const SORTED_ROOM: usize = 64;

thread_local! {
    /// The units that this thread is computing.
    static UNITS: RefCell<Units> = RefCell::default();
}

/// Record that the unit looked into what other files see of a file of the project.
pub(crate) fn record_interface(file: usize) {
    UNITS.with_borrow_mut(|units| units.push(pack_interface(file)));
}

/// Record that the unit looked up the files of a module name, numbered in a table of names.
pub(crate) fn record_module_name(names: &impl Intern, name: &str) {
    UNITS.with_borrow_mut(|units| {
        if units.stack.last().is_some_and(|unit| !unit.context) {
            units.push(pack_name(MODULE_NAME, names.intern(name)));
        }
    });
}

/// Record that the unit asked for a module outside the project, numbered in a table of names.
pub(crate) fn record_external(names: &impl Intern, name: &str) {
    UNITS.with_borrow_mut(|units| {
        if !units.stack.is_empty() {
            units.push(pack_name(EXTERNAL, names.intern(name)));
        }
    });
}

/// Record that the unit read the project context.
pub(crate) fn record_context() {
    UNITS.with_borrow_mut(|units| {
        if let Some(unit) = units.stack.last_mut() {
            unit.context = true;
        }
    });
}

/// The keys of a cached answer: none, one, or several kept in the lists of the cache, in as little
/// room as one key.
///
/// One key is kept as it is packed. Several are kept as the project context is, with the list, where
/// they start in it, and their count in the low bits, which are never all zero.
#[derive(Clone, Copy)]
struct Stored(u64);

/// The keys of a cached answer, as `Stored` keeps them.
enum Answer {
    None,
    One(Packed),
    /// The list of the cache, where the keys start in it, and their count.
    Several(usize, usize, usize),
}

impl Stored {
    const NONE: Stored = Stored(u64::MAX);
    const LIST_BITS: u32 = 16;
    const START_BITS: u32 = 24;
    const COUNT_BITS: u32 = 22;

    fn several(list: usize, start: usize, count: usize) -> Stored {
        let fits = |value: usize, bits: u32| {
            let value = u64::try_from(value).expect("fits in 64 bits");
            assert!(value >> bits == 0, "fewer keys than the bits hold");
            value
        };
        Stored(
            (fits(list, Self::LIST_BITS) << (Self::START_BITS + Self::COUNT_BITS))
                | (fits(start, Self::START_BITS) << Self::COUNT_BITS)
                | fits(count, Self::COUNT_BITS),
        )
    }

    fn answer(self) -> Answer {
        let Stored(value) = self;
        if value == u64::MAX {
            return Answer::None;
        }
        if value >> 62 != CONTEXT || value == CONTEXT << 62 {
            return Answer::One(value);
        }
        let bits = |shift: u32, bits: u32| {
            usize::try_from((value >> shift) & ((1 << bits) - 1)).expect("fits in usize")
        };
        Answer::Several(
            bits(Self::START_BITS + Self::COUNT_BITS, Self::LIST_BITS),
            bits(Self::COUNT_BITS, Self::START_BITS),
            bits(0, Self::COUNT_BITS),
        )
    }
}

/// The keys that each list of keys of a cache has room for. A list is never grown past its room, so
/// that no list holds twice what it needs.
const LIST_ROOM: usize = 1 << 14;

/// A cache that threads share, which keeps the keys that each answer was computed from beside it, and
/// records them again each time it gives the answer out.
pub(crate) struct KeyedMemo<K, V> {
    memo: Memo<K, (V, Stored)>,
    /// The keys of the answers with several, each answer's one after the other. They are only added to.
    keys: RwLock<Vec<Vec<Packed>>>,
    /// Whether no unit reads the cache any more, so that it keeps no keys.
    closed: AtomicBool,
}

impl<K, V> Default for KeyedMemo<K, V> {
    fn default() -> Self {
        Self {
            memo: Memo::default(),
            keys: RwLock::default(),
            closed: AtomicBool::new(false),
        }
    }
}

impl<K: std::hash::Hash + Eq, V: Clone> KeyedMemo<K, V> {
    /// Get the answer of a key, and record the keys that it was computed from.
    pub(crate) fn get<Q>(&self, key: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
        Q: std::hash::Hash + Eq + ?Sized,
    {
        let (value, stored) = self.memo.get(key)?;
        self.replay(stored);
        Some(value)
    }

    /// Compute the answer of a key, as a unit of its own, and keep it with its keys.
    pub(crate) fn compute(&self, key: K, compute: impl FnOnce() -> V) -> V {
        if self.closed.load(Ordering::Relaxed) {
            let value = compute();
            self.memo.insert(key, (value.clone(), Stored::NONE));
            return value;
        }
        UNITS.with_borrow_mut(Units::start);
        let value = compute();
        let stored = UNITS.with_borrow_mut(|units| {
            units.end();
            match *units.ended.as_slice() {
                [] => Stored::NONE,
                [key] => Stored(key),
                ref several => self.keep(several),
            }
        });
        self.replay(stored);
        self.memo.insert(key, (value.clone(), stored));
        value
    }

    /// Forget the keys of the answers, and keep none from now on, once no unit reads the cache any
    /// more. A unit that reads it after that does not record the keys of its answers.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        *write(&self.keys) = Vec::new();
    }

    /// Keep the keys of an answer in the lists of the cache.
    fn keep(&self, keys: &[Packed]) -> Stored {
        let mut lists = write(&self.keys);
        let fits = lists
            .last()
            .is_some_and(|list| list.capacity() - list.len() >= keys.len());
        if !fits {
            lists.push(Vec::with_capacity(LIST_ROOM.max(keys.len())));
        }
        let index = lists.len() - 1;
        let list = &mut lists[index];
        let start = list.len();
        list.extend_from_slice(keys);
        Stored::several(index, start, keys.len())
    }

    /// Record the keys of an answer again, in the unit that this thread is computing.
    fn replay(&self, stored: Stored) {
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        match stored.answer() {
            Answer::None => {}
            Answer::One(key) if key >> 62 == CONTEXT => record_context(),
            Answer::One(key) => UNITS.with_borrow_mut(|units| units.push(key)),
            Answer::Several(list, start, count) => UNITS.with_borrow_mut(|units| {
                let Some(unit) = units.stack.last_mut() else {
                    return;
                };
                let number = unit.number;
                let answer = (std::ptr::from_ref(&self.keys).addr(), stored.0);
                if units.seen.insert(answer, number) == Some(number) {
                    return;
                }
                let lists = read(&self.keys);
                let keys = &lists[list][start..start + count];
                if keys[0] >> 62 == CONTEXT {
                    unit.context = true;
                }
                if unit.context {
                    // Only the modules outside the project are not covered by the context.
                    units
                        .own
                        .extend(keys.iter().filter(|&&key| key >> 62 == EXTERNAL));
                } else {
                    units.own.extend_from_slice(keys);
                }
            }),
        }
    }
}

/// Records the keys of one unit, such as the uses of one file, on the thread that computes it.
pub(crate) struct Recorder<'a> {
    names: &'a Names,
    /// The units that were on the stack of the thread when this one started.
    depth: usize,
}

impl<'a> Recorder<'a> {
    /// Start a unit on this thread, whose keys number their names in a table of names.
    pub(crate) fn start(names: &'a Names) -> Self {
        let depth = UNITS.with_borrow_mut(Units::start);
        Self { names, depth }
    }

    /// End the unit, and get its keys, each once, sorted by their kind and then by their file or the
    /// text of their name, so that they are the same whatever the threads.
    pub(crate) fn take(self) -> UnitKeys {
        let mut found: Vec<Packed> = UNITS.with_borrow_mut(|units| {
            assert_eq!(
                units.stack.len(),
                self.depth + 1,
                "units end in the order they start"
            );
            units.end();
            units.ended.clone()
        });
        found.sort_unstable();
        // The keys are sorted by their kind and the hash of the text of their name, which every table
        // shares, and then by the numbers of their names, which depend on the threads. Names with the
        // same hash are sorted again by their text.
        let text = |packed: Packed| match unpack(packed) {
            Key::ModuleName(name) | Key::External(name) => self.names.text(name),
            Key::Interface(_) | Key::Context => "",
        };
        let mut start = 0;
        while start < found.len() {
            let same = found[start] >> NUMBER_BITS;
            let mut end = start + 1;
            while end < found.len() && found[end] >> NUMBER_BITS == same {
                end += 1;
            }
            if end - start > 1 && found[start] >> 62 >= MODULE_NAME {
                found[start..end].sort_unstable_by_key(|&packed| text(packed));
            }
            start = end;
        }
        UnitKeys(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_of_a_cached_answer_are_recorded_again() {
        let names = Names::default();
        let memo: KeyedMemo<u32, u32> = KeyedMemo::default();
        let first = Recorder::start(&names);
        memo.compute(1, || {
            record_interface(3);
            record_module_name(&names, "b");
            7
        });
        let first = first.take().keys();
        let second = Recorder::start(&names);
        assert_eq!(memo.get(&1), Some(7));
        record_external(&names, "os");
        let second = second.take().keys();
        let b = names.intern("b");
        assert_eq!(first, vec![Key::Interface(3), Key::ModuleName(b)]);
        assert_eq!(
            second,
            vec![
                Key::Interface(3),
                Key::ModuleName(b),
                Key::External(names.intern("os"))
            ]
        );
    }

    #[test]
    fn keys_of_an_answer_with_one_key_are_recorded_again() {
        let names = Names::default();
        let memo: KeyedMemo<u32, u32> = KeyedMemo::default();
        memo.compute(1, || {
            record_context();
            7
        });
        let second = Recorder::start(&names);
        memo.get(&1);
        assert_eq!(second.take().keys(), vec![Key::Context]);
    }

    #[test]
    fn context_covers_interfaces_and_module_names() {
        let names = Names::default();
        let memo: KeyedMemo<u32, u32> = KeyedMemo::default();
        memo.compute(1, || {
            record_interface(2);
            record_external(&names, "yaml");
            record_context();
            7
        });
        let unit = Recorder::start(&names);
        record_interface(3);
        record_module_name(&names, "b");
        memo.get(&1);
        record_interface(4);
        record_external(&names, "os");
        let os = names.intern("os");
        let yaml = names.intern("yaml");
        let mut expected = vec![Key::Context, Key::External(os), Key::External(yaml)];
        if os.text_hash() > yaml.text_hash() {
            expected.swap(1, 2);
        }
        assert_eq!(unit.take().keys(), expected);
    }

    #[test]
    fn file_keys_are_found_by_file() {
        let mut keys = FileKeys::with_capacity(3, 3);
        keys.push(&UnitKeys(vec![pack_interface(0)]));
        keys.push(&UnitKeys(Vec::new()));
        keys.push(&UnitKeys(vec![CONTEXT << 62, pack_interface(1)]));
        let of = |file| keys.of(file).collect::<Vec<_>>();
        assert_eq!(of(0), vec![Key::Interface(0)]);
        assert_eq!(of(1), vec![]);
        assert_eq!(of(2), vec![Key::Context, Key::Interface(1)]);
    }
}
