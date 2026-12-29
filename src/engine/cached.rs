//! Reuse the last check only when the project, its configuration and its imports still match.

use std::collections::{BTreeMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use twox_hash::XxHash3_64;

use crate::cache::{Cache, Contents, Entry, schedule};
use crate::config::Config;
use crate::definitions::Definition;
use crate::external::ExternalInputs;
use crate::files::{FileFacts, analyze_file};
use crate::frameworks::{TypedDictReads, alembic};
use crate::models::{Finding, Rule};
use crate::modules::{Directories, ModuleName, module_name, resolve};
use crate::references::{FileReads, LazyReads, Owner, References};
use crate::timings::Timings;

use super::class_members::ClassKey;
use super::{Classes, FileId, Project, Uses, search_path};

/// Include the resolved targets of configured paths since their links can change.
pub(super) fn entry(cache: &Cache, options: &Config) -> Option<Entry> {
    let mut hash = XxHash3_64::new();
    hash.write(&postcard::to_allocvec(options).ok()?);
    options.working_directory.hash(&mut hash);
    resolve(&options.root).hash(&mut hash);
    for path in options
        .overrides
        .iter()
        .flat_map(|item| &item.paths)
        .chain(options.sphinx_configuration.iter().flatten())
        .chain(&options.django_settings)
    {
        resolve(path).hash(&mut hash);
    }
    // Project import roots follow from the module names and sources. Rebuild the rest of
    // Python's search path, including PYTHONPATH, the environment and its .pth files.
    search_path(
        Vec::new(),
        options.python.as_deref(),
        &options.working_directory,
    )
    .0
    .hash(&mut hash);
    Some(cache.findings(hash.finish()))
}

/// An unchanged source can have a different name or role after a link, an __init__.py or
/// an Alembic template changes. The alternate root name follows from the source and project root.
fn module_key(path: &Path, source: &Path, name: &ModuleName) -> u64 {
    let mut hash = XxHash3_64::new();
    source.hash(&mut hash);
    name.name.hash(&mut hash);
    name.is_package.hash(&mut hash);
    name.inner.hash(&mut hash);
    alembic::is_migration(path).hash(&mut hash);
    alembic::is_environment(path).hash(&mut hash);
    hash.finish()
}

/// Only files that parsed have module names. Store their positions in discovery order so the
/// next run can validate them without parsing files with syntax errors again.
pub(super) fn write(
    entry: &Entry,
    keys: Vec<u64>,
    files: &[Arc<Path>],
    project: &Project,
    external: ExternalInputs,
    findings: &[Finding],
) {
    let module_keys: Vec<u64> = project
        .files
        .par_iter()
        .zip(&project.sources)
        .zip(&project.names)
        .map(|((path, source), name)| module_key(path, source, name))
        .collect();
    let mut modules = project.files.iter().zip(module_keys).peekable();
    let names: Vec<_> = files
        .iter()
        .enumerate()
        .filter_map(|(index, file)| {
            let (_, key) = modules.next_if(|(path, _)| *path == file)?;
            Some((index, key))
        })
        .collect();
    entry.write(&(keys, names, external, findings));
}

/// A local rename or a comment can leave the input to the project analysis unchanged
/// apart from the lines of definitions. Compare all the facts at their previous lines,
/// after caching the new ones, independently of collection storage order.
fn edited_lines(cache: &Cache, path: &Path, old: u64, key: &mut u64) -> Option<BTreeMap<u32, u32>> {
    let before = cache.source(path, old)?;
    let facts = analyze_file(path, Some((cache, key))).ok()?;
    let previous = postcard::from_bytes::<FileFacts>(&before).ok()?;
    let mut lines = BTreeMap::new();
    for (previous, current) in previous.definitions.iter().zip(&facts.definitions) {
        if let Some(line) = lines.insert(previous.line, current.line)
            && line != current.line
        {
            return None;
        }
    }
    // Registration decorators and Django managers depend on which definition comes first.
    // An ignore applies to its own line, which might now hold a different definition.
    if !lines.values().is_sorted_by(|a, b| a < b)
        || !facts.ignore_comments.is_empty()
        || !facts.ignore_findings.is_empty()
        || !facts.same_except_lines(&previous)
    {
        return None;
    }
    Some(lines)
}

/// The key of the source of each file, now and in the last check. `read` leaves both empty if there is
/// no last check, if it had another number of files, or if a file cannot be read.
#[derive(Default)]
pub(super) struct SourceKeys {
    pub(super) current: Vec<u64>,
    pub(super) previous: Vec<u64>,
}

/// Get the findings of the last check if they still hold.
///
/// Keep the source keys for the per-file lookups even when the whole check cannot be reused.
pub(super) fn read(
    entry: &Entry,
    cache: &Cache,
    roots: &[PathBuf],
    files: &[Arc<Path>],
    sources: &[PathBuf],
    timings: &mut Timings,
) -> (SourceKeys, Option<Vec<Finding>>) {
    let Some(bytes) = entry.read_bytes() else {
        timings.note("no earlier check to reuse");
        return (SourceKeys::default(), None);
    };
    let Some((mut keys, rest)) = source_keys(&bytes, cache, files, timings) else {
        return (SourceKeys::default(), None);
    };
    let findings = reused_findings(entry, cache, roots, files, sources, &mut keys, rest);
    (keys, findings)
}

/// Get the source keys of the last check and of now, with the rest of what the last check wrote.
fn source_keys<'a>(
    bytes: &'a [u8],
    cache: &Cache,
    files: &[Arc<Path>],
    timings: &mut Timings,
) -> Option<(SourceKeys, &'a [u8])> {
    let (previous, rest) = postcard::take_from_bytes::<Vec<u64>>(bytes).ok()?;
    if previous.len() != files.len() {
        timings.note("files added or removed");
        return None;
    }
    let current: Vec<u64> = files
        .par_iter()
        .map(|path| Some(cache.source_key(path, cache.contents.hash(path).ok()?.0)))
        .collect::<Option<_>>()?;

    let changed = previous
        .iter()
        .zip(&current)
        .filter(|(old, new)| old != new);
    timings.note(format!("changed: {}", changed.count()));
    Some((SourceKeys { current, previous }, rest))
}

/// Get the findings of the last check, at their new lines, if the edits since then cannot change them.
/// Update the key of each file that is analyzed again.
fn reused_findings(
    entry: &Entry,
    cache: &Cache,
    roots: &[PathBuf],
    files: &[Arc<Path>],
    sources: &[PathBuf],
    keys: &mut SourceKeys,
    rest: &[u8],
) -> Option<Vec<Finding>> {
    // The first edit that changes the facts of its file stops the rest. The facts that were found
    // by then are in the cache for the full check.
    let edits: FxHashMap<&Path, BTreeMap<u32, u32>> = files
        .par_iter()
        .zip(&keys.previous)
        .zip(keys.current.par_iter_mut())
        .filter(|((_, previous), key)| *previous != &**key)
        .map(|((path, previous), key)| Some((&**path, edited_lines(cache, path, *previous, key)?)))
        .collect::<Option<_>>()?;
    let (names, rest) = postcard::take_from_bytes::<Vec<(usize, u64)>>(rest).ok()?;
    let directories = Directories::default();
    if !names.par_iter().all(|&(index, key)| {
        files.get(index).is_some_and(|path| {
            module_key(
                path,
                &sources[index],
                &module_name(path, roots, &directories),
            ) == key
        })
    }) {
        return None;
    }
    let (external, rest) = postcard::take_from_bytes::<ExternalInputs>(rest).ok()?;
    if !external.unchanged(&cache.contents) {
        return None;
    }
    let mut findings: Vec<Finding> = postcard::from_bytes(rest).ok()?;
    if !edits.is_empty() {
        for finding in &mut findings {
            // A reveal can quote the location of a read in any file, looked up from its source.
            if finding.code == Rule::RevealedUsage {
                return None;
            }
            if let Some(lines) = edits.get(&*finding.path) {
                // An unused module stays at 1:1 and can change the order of findings.
                if finding.code == Rule::UnusedModule {
                    return None;
                }
                // A name is on one line.
                finding.line = *lines.get(&finding.line)?;
                finding.end_line = finding.line;
            }
        }
        entry.write(&(&keys.current, names, external, &findings));
    }
    Some(findings)
}

/// With more edited files than this, as after a switch to another branch, the uses are all found again.
const MAX_EDITED: usize = 200;

/// Get the facts that the edited files had in the last check, to find what the edits changed for the
/// other files.
pub(super) fn facts_before(
    cache: &Cache,
    files: &[Arc<Path>],
    keys: &SourceKeys,
) -> FxHashMap<Arc<Path>, FileFacts> {
    let edited: Vec<usize> = (0..keys.previous.len())
        .filter(|&index| keys.previous[index] != keys.current[index])
        .collect();
    if edited.len() > MAX_EDITED {
        return FxHashMap::default();
    }
    edited
        .into_par_iter()
        .filter_map(|index| {
            let facts = cache.facts(&files[index], keys.previous[index])?;
            Some((files[index].clone(), facts))
        })
        .collect()
}

/// The uses of the last check, reused for the files whose uses the edits since then cannot change. The key
/// of the entry has the files and their names. Each file has its own key for what it reads, including
/// the reads that frameworks contribute. The uses of a file that was not edited are found again only if
/// it can read a name that an edit changed.
pub(super) struct CachedUses {
    entry: Entry,
    keys: Vec<u64>,
    /// The hash of what the reads of other files are resolved from, for each file.
    interfaces: Vec<u64>,
    contents: Arc<Contents>,
    /// The facts that the edited files had in the last check.
    before: FxHashMap<Arc<Path>, FileFacts>,
}

type Owners = Vec<(Owner, Uses)>;

/// What the uses were found from, before the uses of each file.
#[derive(Serialize, Deserialize)]
struct Header {
    external: ExternalInputs,
    keys: Vec<u64>,
    interfaces: Vec<u64>,
    /// The hash of `shared_inputs`.
    shared: u64,
    classes: Vec<ClassKey>,
    /// The size of the encoded uses of each file, which follow.
    sizes: Vec<usize>,
}

/// What the edits changed for the files that were not edited.
struct Changes {
    /// The files whose uses are found again.
    is_affected: Vec<bool>,
    /// The new index of each definition of an edited file, or None if it is gone.
    moved: FxHashMap<FileId, Vec<Option<usize>>>,
}

/// The encoded uses of a file: those of the last check, or new ones.
enum Part {
    Kept(Range<usize>),
    New(Vec<u8>),
}

impl CachedUses {
    pub(super) fn new(
        entry: &Entry,
        project: &Project,
        siblings: &FxHashSet<FileId>,
        framework: &TypedDictReads,
        sources: impl Iterator<Item = u64>,
        contents: Arc<Contents>,
        before: FxHashMap<Arc<Path>, FileFacts>,
    ) -> Option<Self> {
        let mut hash = XxHash3_64::new();
        project.files.hash(&mut hash);
        project.sources.hash(&mut hash);
        project.names.hash(&mut hash);
        let mut interfaces = Vec::with_capacity(project.files.len());
        for (file, facts) in project.facts.iter().enumerate() {
            let file = FileId::new(file);
            interfaces.push(facts.interface?);
            // Only scripts and the siblings they import can have imports rewritten.
            siblings.contains(&file).hash(&mut hash);
        }
        let mut keys: Vec<_> = sources.collect();
        for (&file, reads) in framework {
            let mut hash = XxHash3_64::with_seed(keys[file]);
            reads.hash(&mut hash);
            keys[file] = hash.finish();
        }
        Some(Self {
            entry: entry.uses(hash.finish()),
            keys,
            interfaces,
            contents,
            before,
        })
    }

    /// Decode the uses of the files that the edits cannot change, and find those of the others.
    pub(super) fn resolve(
        self,
        mut reads: Vec<LazyReads>,
        project: &Project,
        classes: &Classes,
        shared: u64,
        resolve: impl Fn((FileId, FileReads)) -> Owners + Sync + Send,
        writes: &rayon::Scope<'_>,
    ) -> (Vec<Owners>, Option<ExternalInputs>) {
        let class_keys = classes.lineage_keys(project);
        let bytes = self.entry.read_bytes().unwrap_or_default();
        let saved = self.saved(&bytes, shared).and_then(|(header, ranges)| {
            let changes = self.changes(&header, project, classes, &class_keys, &reads)?;
            Some((header, ranges, changes))
        });
        let is_current = saved
            .as_ref()
            .is_some_and(|(header, _, _)| header.interfaces == self.interfaces);

        let found: Vec<(Owners, Part)> = reads
            .par_iter_mut()
            .enumerate()
            .map(|(file, reads)| {
                let file = FileId::new(file);
                if let Some((_, ranges, changes)) = &saved
                    && !changes.is_affected[file.get()]
                    && let Some((owners, is_same)) =
                        decode(project, &bytes[ranges[file.get()].clone()], &changes.moved)
                {
                    let part = if is_same {
                        Part::Kept(ranges[file.get()].clone())
                    } else {
                        Part::New(encode(project, &owners))
                    };
                    return (owners, part);
                }
                let owners = resolve((file, std::mem::take(reads).into_reads()));
                // The table of the last check is kept if only the code of functions changed.
                let part = if is_current {
                    Part::New(Vec::new())
                } else {
                    Part::New(encode(project, &owners))
                };
                (owners, part)
            })
            .collect();
        let (found, parts): (Vec<_>, Vec<_>) = found.into_iter().unzip();
        let reused = saved.map(|(header, _, _)| header.external);
        if !is_current {
            let mut external = classes.hierarchy.resolver().external_inputs();
            if let Some(previous) = &reused {
                external.include(previous.clone());
            }
            schedule(writes, move || {
                let parts: Vec<&[u8]> = parts
                    .iter()
                    .map(|part| match part {
                        Part::Kept(range) => &bytes[range.clone()],
                        Part::New(bytes) => bytes,
                    })
                    .collect();
                let header = Header {
                    external,
                    keys: self.keys,
                    interfaces: self.interfaces,
                    shared,
                    classes: class_keys,
                    sizes: parts.iter().map(|part| part.len()).collect(),
                };
                self.entry.write_parts(&header, parts.into_iter());
            });
        }
        (found, reused)
    }

    /// Read what the uses were found from, with where those of each file are.
    fn saved(&self, bytes: &[u8], shared: u64) -> Option<(Header, Vec<Range<usize>>)> {
        let (header, data) = postcard::take_from_bytes::<Header>(bytes).ok()?;
        if header.keys.len() != self.keys.len()
            || header.sizes.len() != self.keys.len()
            || header.interfaces.len() != self.keys.len()
            || header.shared != shared
            || !header.external.unchanged(&self.contents)
        {
            return None;
        }
        let mut start = bytes.len() - data.len();
        let mut ranges = Vec::with_capacity(header.sizes.len());
        for size in &header.sizes {
            let end = start.checked_add(*size).filter(|&end| end <= bytes.len())?;
            ranges.push(start..end);
            start = end;
        }
        Some((header, ranges))
    }

    /// Find the files whose uses the edits can change, or None if that can be any file.
    fn changes(
        &self,
        header: &Header,
        project: &Project,
        classes: &Classes,
        class_keys: &[ClassKey],
        reads: &[LazyReads],
    ) -> Option<Changes> {
        let mut changes = Changes {
            is_affected: header
                .keys
                .iter()
                .zip(&self.keys)
                .map(|(old, new)| old != new)
                .collect(),
            moved: FxHashMap::default(),
        };
        let mut names: FxHashSet<String> = FxHashSet::default();
        let mut has_other_exports: FxHashSet<FileId> = FxHashSet::default();
        for (file, facts) in project.facts.iter().enumerate() {
            let file = FileId::new(file);
            if header.interfaces[file.get()] == self.interfaces[file.get()] {
                continue;
            }
            let before = self.before.get(&project.files[file.get()])?;
            let (old, new) = (&before.references, &facts.references);
            if before.interface != Some(header.interfaces[file.get()])
                || before.lazy != facts.lazy
                || stars(old) != stars(new)
            {
                return None;
            }
            if old.has_all != new.has_all {
                has_other_exports.insert(file);
            }
            let definitions = project.file_definitions(file);
            names.extend(changed_definitions(&before.definitions, definitions));
            names.extend(changed_keys(&old.bindings, &new.bindings));
            names.extend(changed_keys(&old.aliases, &new.aliases));
            changes
                .moved
                .insert(file, moved(&before.definitions, definitions));
        }
        if changes.moved.is_empty() {
            return Some(changes);
        }

        names.extend(names_of_changed_classes(
            project,
            classes,
            &header.classes,
            class_keys,
        ));
        add_other_names(project, &mut names);
        if names.is_empty() && has_other_exports.is_empty() {
            return Some(changes);
        }

        let pattern: Vec<String> = names.iter().map(|name| regex::escape(name)).collect();
        let pattern = regex::bytes::Regex::new(&pattern.join("|")).ok()?;
        // A star import reads the names that its module imports without a mention of them.
        let gives_out: Vec<bool> = project
            .facts
            .par_iter()
            .enumerate()
            .map(|(file, facts)| {
                let mut bound = facts.references.bindings.keys();
                has_other_exports.contains(&FileId::new(file))
                    || bound.any(|name| names.contains(name))
            })
            .collect();
        let can_change = |file: FileId| {
            let references = &project.facts[file.get()].references;
            // Any name can match a name that is built when the code runs.
            references.has_name_patterns
                || reads[file.get()]
                    .encoded()
                    .is_none_or(|encoded| !names.is_empty() && pattern.is_match(encoded))
                || references
                    .imports
                    .iter()
                    .filter(|import| import.name == "*")
                    .filter_map(|import| {
                        project.names[file.get()].resolve(import.module.as_deref(), import.level)
                    })
                    .filter_map(|module| project.files_by_name.get(&module))
                    .flatten()
                    .any(|&module| gives_out[module.get()])
        };
        changes
            .is_affected
            .par_iter_mut()
            .enumerate()
            .for_each(|(file, is_affected)| {
                *is_affected = *is_affected || can_change(FileId::new(file));
            });
        Some(changes)
    }
}

/// Get the names of the members of the classes that are new, gone or have other base classes, and of
/// their base classes. A member is looked for in the classes related to the one that it is read from, so
/// each of those names can stand for something else.
fn names_of_changed_classes(
    project: &Project,
    classes: &Classes,
    old: &[ClassKey],
    new: &[ClassKey],
) -> FxHashSet<String> {
    if old == new {
        return FxHashSet::default();
    }
    let old: FxHashSet<&ClassKey> = old.iter().collect();
    let new: FxHashSet<&ClassKey> = new.iter().collect();
    let related: FxHashSet<u64> = old
        .symmetric_difference(&new)
        .flat_map(|(class, _, _, ancestors)| std::iter::once(class).chain(ancestors))
        .copied()
        .collect();
    classes.names_in(project, &related)
}

/// Add the other names that the modules give out some names by, as `import x as y` and `y = x` do.
fn add_other_names(project: &Project, names: &mut FxHashSet<String>) {
    loop {
        let found: Vec<String> = project
            .facts
            .par_iter()
            .flat_map_iter(|facts| {
                let bindings = facts.references.bindings.iter().filter(|(_, bindings)| {
                    let mut imported = bindings.iter().filter_map(|binding| binding.name.as_ref());
                    imported.any(|name| names.contains(name.as_str()))
                });
                let aliases = facts.references.aliases.iter().filter(|(_, values)| {
                    let mut parts = values.iter().flat_map(|value| value.split('.'));
                    parts.any(|part| names.contains(part))
                });
                bindings
                    .map(|(name, _)| name)
                    .chain(aliases.map(|(name, _)| name))
                    .filter(|name| !names.contains(*name))
                    .cloned()
            })
            .collect();
        if found.is_empty() {
            return;
        }
        names.extend(found);
    }
}

/// The modules that a module star imports, as they are written.
fn stars(references: &References) -> FxHashSet<(Option<&str>, u32)> {
    references
        .imports
        .iter()
        .filter(|import| import.name == "*")
        .map(|import| (import.module.as_deref(), import.level))
        .collect()
}

/// The keys whose values are not the same in two maps.
fn changed_keys<V: PartialEq>(
    old: &FxHashMap<String, V>,
    new: &FxHashMap<String, V>,
) -> Vec<String> {
    old.iter()
        .filter(|(key, value)| new.get(*key) != Some(value))
        .chain(new.iter().filter(|(key, _)| !old.contains_key(*key)))
        .map(|(key, _)| key.clone())
        .collect()
}

/// The names of the definitions that are not the same in two versions of a file, wherever they are.
fn changed_definitions(old: &[Definition], new: &[Definition]) -> Vec<String> {
    let mut count: FxHashMap<_, (i32, &str)> = FxHashMap::default();
    for (definitions, step) in [(old, 1), (new, -1)] {
        for definition in definitions {
            let key = definition.content();
            count.entry(key).or_insert((0, &definition.name)).0 += step;
        }
    }
    count
        .into_values()
        .filter(|(count, _)| *count != 0)
        .map(|(_, name)| name.to_string())
        .collect()
}

/// Get the new index of each definition of a file, by its qualified name and its order among those
/// that have the same one.
fn moved(old: &[Definition], new: &[Definition]) -> Vec<Option<usize>> {
    let mut indices: FxHashMap<&str, VecDeque<usize>> = FxHashMap::default();
    for (index, definition) in new.iter().enumerate() {
        indices
            .entry(&definition.qualified_name)
            .or_default()
            .push_back(index);
    }
    old.iter()
        .map(|definition| {
            indices
                .get_mut(definition.qualified_name.as_str())?
                .pop_front()
        })
        .collect()
}

/// The uses of an owner, with each definition as its file and its index in the file, which an edit of
/// another file does not change.
type Stored<N, A, E> = (Owner, N, A, Vec<(u32, u32)>, E);

fn encode(project: &Project, owners: &Owners) -> Vec<u8> {
    let stored: Vec<Stored<_, _, _>> = owners
        .iter()
        .map(|(owner, uses)| {
            let definitions = uses.definitions.iter().map(|&id| {
                let file = project.definition_files[id.get()];
                let index = project.local_index(id).get();
                (
                    u32::try_from(file.get()).expect("fewer files than u32::MAX"),
                    u32::try_from(index).expect("fewer definitions than u32::MAX"),
                )
            });
            (
                *owner,
                &uses.names,
                &uses.attributes,
                definitions.collect(),
                &uses.extra,
            )
        })
        .collect();
    postcard::to_allocvec(&stored).unwrap_or_default()
}

/// Decode the uses of a file, and tell whether they are encoded the same now, or None if they have a
/// definition that is gone.
fn decode(
    project: &Project,
    data: &[u8],
    moved: &FxHashMap<FileId, Vec<Option<usize>>>,
) -> Option<(Owners, bool)> {
    let stored: Vec<Stored<_, _, _>> = postcard::from_bytes(data).ok()?;
    let mut is_same = true;
    let owners = stored
        .into_iter()
        .map(|(owner, names, attributes, definitions, extra)| {
            let definitions = definitions
                .into_iter()
                .map(|(file, old)| {
                    let (file, old) = (FileId::new(file as usize), old as usize);
                    let index = match moved.get(&file) {
                        Some(indices) => (*indices.get(old)?)?,
                        None => old,
                    };
                    is_same &= index == old;
                    project.restored_id(file, index)
                })
                .collect::<Option<_>>()?;
            let uses = Uses {
                names,
                attributes,
                definitions,
                extra,
            };
            Some((owner, uses))
        })
        .collect::<Option<_>>()?;
    Some((owners, is_same))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tests::project;
    use crate::files::analyze_symbols;
    use crate::references::Index;

    #[test]
    fn stored_definitions_survive_global_offsets_and_local_moves() {
        let before = project(&[
            "def first(): pass\n",
            "def target(): pass\ndef other(): pass\n",
        ]);
        let file = FileId::new(1);
        let owners = vec![(
            Some(Index::new(0)),
            Uses {
                names: Box::default(),
                attributes: Box::default(),
                definitions: Box::new([before.id(file, Index::new(0))]),
                extra: None,
            },
        )];
        let encoded = encode(&before, &owners);
        // Adding a definition to an earlier file changes global ids, but not stored pairs.
        let after = project(&[
            "def first(): pass\ndef added(): pass\n",
            "def target(): pass\ndef other(): pass\n",
        ]);
        let (decoded, same) = decode(&after, &encoded, &FxHashMap::default()).unwrap();
        assert!(same);
        assert_eq!(decoded[0].0, owners[0].0);
        assert_eq!(decoded[0].1.definitions[0], after.id(file, Index::new(0)));
        assert_ne!(decoded[0].1.definitions[0], owners[0].1.definitions[0]);
        assert_eq!(encode(&after, &decoded), encoded);

        let reordered = project(&["", "def other(): pass\ndef target(): pass\n"]);
        let moved = FxHashMap::from_iter([(file, vec![Some(1), Some(0)])]);
        let (decoded, same) = decode(&reordered, &encoded, &moved).unwrap();
        assert!(!same);
        assert_eq!(
            decoded[0].1.definitions[0],
            reordered.id(file, Index::new(1))
        );

        let removed = FxHashMap::from_iter([(file, vec![None, Some(0)])]);
        assert!(decode(&after, &encoded, &removed).is_none());
        assert!(decode(&project(&[""]), &encoded, &FxHashMap::default()).is_none());
        assert!(decode(&project(&["", ""]), &encoded, &FxHashMap::default()).is_none());
    }

    #[test]
    fn changed_definition_content_preserves_multiplicity() {
        let old = analyze_symbols(b"def one(): pass\ndef two(): pass\n")
            .unwrap()
            .definitions;
        let mut new = old.clone();
        new.reverse();
        for definition in &mut new {
            definition.line += 10;
            definition.column += 2;
            definition.class = Some(Index::new(0));
            definition.function = Some(Index::new(0));
            definition.owner = Some(Index::new(0));
            definition.merged_into = Some(Index::new(0));
        }
        assert_eq!(changed_definitions(&old, &new), Vec::<String>::new());
        new.push(old[0].clone());
        assert_eq!(changed_definitions(&old, &new), ["one"]);
        new.pop();
        new[0].decorators = vec!["registered".into()].into_boxed_slice();
        let changed = changed_definitions(&old, &new);
        assert_ne!(changed, Vec::<String>::new());
        assert!(changed.iter().all(|name| name == "two"));
    }
}
