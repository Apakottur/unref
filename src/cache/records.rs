//! What the cache keeps of a file, and the hashes that tell whether it changed for other files.
//!
//! No line, column or comment goes into a hash, so that moving code or editing a comment changes
//! neither. The sets and maps are hashed by the sorted hashes of their entries, as they have no
//! stable order.

use std::hash::{Hash, Hasher};

use rustc_hash::{FxHashMap, FxHasher};
use serde::{Deserialize, Serialize};
use twox_hash::XxHash3_64;

use crate::definitions::Definition;
use crate::files::FileFacts;
use crate::ignores::IgnoreComment;
use crate::models::Finding;
use crate::references::{Binding, FileReads, Hints, References};
use crate::reveals::RevealComment;

/// What the cache keeps of a file as it was parsed, besides its reads: all of `FileFacts` but its
/// reads and hashes, which the row of the file keeps.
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
    super::store::encode(&FactsOut {
        definitions: &facts.definitions,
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

/// Decode a file as `encode_facts` encoded it, without its reads, with the hashes of its row.
pub(crate) fn decode_facts(
    bytes: &[u8],
    reads_hash: u64,
    interface_hash: u64,
) -> Option<FileFacts> {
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
        reads_hash,
        interface_hash,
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

/// Hash what other files can see of a file: its definitions without their positions, its references
/// other than its reads, its hints, the names that its `__getattr__` gives out, and whether it is a
/// script.
pub(crate) fn interface_hash(
    definitions: &[Definition],
    references: &References,
    hints: &Hints,
    lazy: &FxHashMap<String, Vec<Binding>>,
    is_script: bool,
) -> u64 {
    let mut hasher = XxHash3_64::new();
    definitions.hash(&mut hasher);
    references.hash(&mut hasher);
    hints.hash(&mut hasher);
    hash_set(lazy, &mut hasher);
    is_script.hash(&mut hasher);
    hasher.finish()
}

/// Hash the entries of a set or a map in an order that does not depend on how it holds them.
fn hash_set<T: Hash>(entries: impl IntoIterator<Item = T>, state: &mut impl Hasher) {
    // Each entry by FxHash, which costs far less than starting an xxh3 for each.
    let mut hashes: Vec<u64> = entries
        .into_iter()
        .map(|entry| {
            let mut hasher = FxHasher::default();
            entry.hash(&mut hasher);
            hasher.finish()
        })
        .collect();
    hashes.sort_unstable();
    state.write_usize(hashes.len());
    for hash in hashes {
        state.write_u64(hash);
    }
}

impl Hash for References {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Self {
            reads,
            imported_reads,
            attributes,
            members,
            keys,
            whole_reads,
            field_types,
            return_types,
            pattern_reads,
            passed_patterns,
            string_imports,
            pattern_imports,
            passed_self,
            imports,
            has_all,
            bindings,
            local_bindings,
            aliases,
            local_definitions,
            local_reads,
            local_objects,
            namespace_reads,
            has_name_patterns,
        } = self;
        hash_set(reads, state);
        hash_set(imported_reads, state);
        hash_set(attributes, state);
        hash_set(members, state);
        hash_set(keys, state);
        hash_set(whole_reads, state);
        hash_set(field_types, state);
        hash_set(return_types, state);
        hash_set(pattern_reads, state);
        hash_set(passed_patterns, state);
        hash_set(string_imports, state);
        hash_set(pattern_imports, state);
        hash_set(passed_self, state);
        hash_set(imports, state);
        has_all.hash(state);
        hash_set(bindings.iter(), state);
        hash_set(
            local_bindings
                .iter()
                .map(|(index, bindings)| (index, hash_entries(bindings))),
            state,
        );
        hash_set(aliases, state);
        hash_set(local_definitions, state);
        hash_set(local_reads, state);
        hash_set(local_objects, state);
        hash_set(namespace_reads, state);
        has_name_patterns.hash(state);
    }
}

/// The hash of the entries of a set or a map, in no order.
fn hash_entries<T: Hash>(entries: impl IntoIterator<Item = T>) -> u64 {
    let mut hasher = FxHasher::default();
    hash_set(entries, &mut hasher);
    hasher.finish()
}

impl Hash for FileReads {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Self {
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
        } = self;
        // The lists are gathered from sets, so their order is not kept either.
        hash_set(reads, state);
        hash_set(imported_reads, state);
        hash_set(attributes, state);
        hash_set(members, state);
        hash_set(keys, state);
        hash_set(whole_reads, state);
        hash_set(pattern_reads, state);
        hash_set(passed_patterns, state);
        hash_set(passed_self, state);
        hash_set(local_reads, state);
        hash_set(local_objects, state);
        hash_set(namespace_reads, state);
    }
}

impl Hash for Hints {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Self {
            local_calls,
            local_patterns,
            annotated_parameters,
            parameters,
            returned_calls,
            string_calls,
            string_keywords,
            pattern_calls,
            dotted_strings,
            settings_calls,
            config_objects,
            with_calls,
            lists,
            class_strings,
            type_adapters,
            interface_declarations,
        } = self;
        hash_set(local_calls, state);
        hash_set(local_patterns, state);
        hash_set(annotated_parameters, state);
        hash_set(parameters, state);
        hash_set(returned_calls, state);
        hash_set(string_calls, state);
        hash_set(string_keywords, state);
        hash_set(pattern_calls, state);
        hash_set(dotted_strings, state);
        hash_set(settings_calls, state);
        hash_set(config_objects, state);
        hash_set(with_calls, state);
        hash_set(lists, state);
        hash_set(class_strings, state);
        hash_set(type_adapters, state);
        hash_set(interface_declarations, state);
    }
}
