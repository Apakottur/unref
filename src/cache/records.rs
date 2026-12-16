//! What the cache keeps of a file, and how to tell whether a file changed for the other files.
//!
//! A file that changed is compared with what the cache kept of it: its reads, and what other files see
//! of it, its interface. No line, column or comment is compared, so that moving code or editing a
//! comment changes neither. The sets are compared as sets, whatever order they were gathered in.

use std::hash::{Hash, Hasher};

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use twox_hash::XxHash3_64;

use crate::definitions::Definition;
use crate::files::FileFacts;
use crate::ignores::IgnoreComment;
use crate::models::Finding;
use crate::references::{Binding, FileReads, Hints, References};
use crate::reveals::RevealComment;

/// What the cache keeps of a file as it was parsed, besides its reads: all of `FileFacts` but its
/// reads.
#[derive(Serialize)]
struct FactsOut<'a> {
    definitions: &'a [Definition],
    positions: &'a [(u32, u32)],
    references: &'a References,
    hints: &'a Hints,
    ignore_comments: &'a [IgnoreComment],
    ignore_findings: &'a [Finding],
    reveal_comments: &'a [RevealComment],
    reveal_findings: &'a [Finding],
    lazy: &'a FxHashMap<String, Vec<Binding>>,
    is_script: bool,
}

/// `FactsOut` as it is read back.
#[derive(Deserialize)]
struct FactsIn {
    definitions: Vec<Definition>,
    positions: Vec<(u32, u32)>,
    references: References,
    hints: Hints,
    ignore_comments: Vec<IgnoreComment>,
    ignore_findings: Vec<Finding>,
    reveal_comments: Vec<RevealComment>,
    reveal_findings: Vec<Finding>,
    lazy: FxHashMap<String, Vec<Binding>>,
    is_script: bool,
}

/// Encode what the cache keeps of a parsed file, but its reads, which `encode_reads` encodes.
pub(crate) fn encode_facts(facts: &FileFacts) -> Vec<u8> {
    encode_facts_with(&facts.definitions, facts)
}

/// `encode_facts` of a file whose definitions were moved out of its facts, to `definitions`.
pub(crate) fn encode_facts_with(definitions: &[Definition], facts: &FileFacts) -> Vec<u8> {
    super::store::encode(&FactsOut {
        definitions,
        positions: &facts.positions,
        references: &facts.references,
        hints: &facts.hints,
        ignore_comments: &facts.ignore_comments,
        ignore_findings: &facts.ignore_findings,
        reveal_comments: &facts.reveal_comments,
        reveal_findings: &facts.reveal_findings,
        lazy: &facts.lazy,
        is_script: facts.is_script,
    })
}

/// Decode a file as `encode_facts` encoded it, without its reads.
pub(crate) fn decode_facts(bytes: &[u8]) -> Option<FileFacts> {
    let facts: FactsIn = super::store::decode_whole(bytes)?;
    Some(FileFacts {
        definitions: facts.definitions,
        positions: facts.positions,
        references: facts.references,
        reads: FileReads::default(),
        hints: facts.hints,
        ignore_comments: facts.ignore_comments,
        ignore_findings: facts.ignore_findings,
        reveal_comments: facts.reveal_comments,
        reveal_findings: facts.reveal_findings,
        lazy: std::sync::Arc::new(facts.lazy),
        is_script: facts.is_script,
    })
}

/// Encode the reads of a file.
pub(crate) fn encode_reads(reads: &FileReads) -> Vec<u8> {
    super::store::encode(reads)
}

/// Decode the reads of a file.
pub(crate) fn decode_reads(bytes: &[u8]) -> Option<FileReads> {
    super::store::decode_whole(bytes)
}

/// The xxh3 hash of a value.
pub(crate) fn hash_of<T: Hash + ?Sized>(value: &T) -> u64 {
    let mut hasher = XxHash3_64::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Tell whether what other files see of a file is the same in two parses of it: its definitions
/// without their positions, its references other than its reads, its hints, the names that its
/// `__getattr__` gives out, and whether it is a script.
pub(crate) fn same_interface(old: &FileFacts, new: &FileFacts) -> bool {
    old.definitions == new.definitions
        && old.references == new.references
        && old.hints == new.hints
        && old.lazy == new.lazy
        && old.is_script == new.is_script
}

/// Tell whether two parses of a file read the same. The lists of the reads are gathered from sets, so
/// they are compared as sets.
pub(crate) fn same_reads(old: &FileReads, new: &FileReads) -> bool {
    let FileReads {
        reads,
        imported_reads,
        attributes,
        members,
        keys,
        whole_reads,
        pattern_reads,
        passed_patterns,
        passed_self,
        local_reads,
        local_objects,
        namespace_reads,
    } = old;
    same_set(reads, &new.reads)
        && same_set(imported_reads, &new.imported_reads)
        && same_set(attributes, &new.attributes)
        && same_set(members, &new.members)
        && same_set(keys, &new.keys)
        && same_set(whole_reads, &new.whole_reads)
        && same_set(pattern_reads, &new.pattern_reads)
        && same_set(passed_patterns, &new.passed_patterns)
        && same_set(passed_self, &new.passed_self)
        && same_set(local_reads, &new.local_reads)
        && same_set(local_objects, &new.local_objects)
        && *namespace_reads == new.namespace_reads
}

/// Tell whether two lists that were gathered from sets hold the same entries.
fn same_set<T: Hash + Eq>(old: &[T], new: &[T]) -> bool {
    old.len() == new.len() && {
        let old: FxHashSet<&T> = old.iter().collect();
        new.iter().all(|entry| old.contains(entry))
    }
}
