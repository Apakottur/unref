//! Reuse the last check only when the project, its configuration and its imports still match.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use twox_hash::XxHash3_64;

use crate::cache::{Cache, Contents, Entry, schedule};
use crate::config::Config;
use crate::external::ExternalInputs;
use crate::files::{FileFacts, analyze_file};
use crate::frameworks::{TypedDictReads, alembic};
use crate::models::{Finding, Rule};
use crate::modules::{Directories, ModuleName, module_name, resolve};
use crate::references::{FileReads, LazyReads, Owner};
use crate::resolver::Resolver;
use crate::timings::Timings;

use super::{Project, Uses, search_path};

/// Include the resolved targets of configured paths since their links can change.
pub(super) fn entry(cache: &Cache, options: &Config) -> Option<Entry> {
    let mut hash = XxHash3_64::new();
    hash.write(&postcard::to_allocvec(options).ok()?);
    std::env::current_dir().ok()?.hash(&mut hash);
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
    search_path(Vec::new(), options.python.as_deref())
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
/// after caching the new ones. A difference in serialization order just costs a miss.
fn edited_lines(cache: &Cache, path: &Path, old: u64, key: &mut u64) -> Option<BTreeMap<u32, u32>> {
    let before = cache.source(path, old)?;
    let mut facts = analyze_file(path, Some((cache, key))).ok()?;
    let previous = postcard::from_bytes::<FileFacts>(&before).ok()?;
    // The interface hash can depend on the order of the maps. Compare the underlying facts below.
    facts.interface = previous.interface;
    let definitions = previous.definitions;
    let mut lines = BTreeMap::new();
    for (previous, current) in definitions.iter().zip(&mut facts.definitions) {
        if let Some(line) = lines.insert(previous.line, current.line)
            && line != current.line
        {
            return None;
        }
        current.line = previous.line;
    }
    // Registration decorators and Django managers depend on which definition comes first.
    // An ignore applies to its own line, which might now hold a different definition.
    if !lines.values().is_sorted_by(|a, b| a < b)
        || !facts.ignore_comments.is_empty()
        || !facts.ignore_findings.is_empty()
        || postcard::to_allocvec(&facts).ok()? != before
    {
        return None;
    }
    Some(lines)
}

/// Keep the source keys for the per-file lookups even when the whole check cannot be reused.
pub(super) fn read(
    entry: &Entry,
    cache: &Cache,
    roots: &[PathBuf],
    files: &[Arc<Path>],
    sources: &[PathBuf],
    keys: &mut Vec<u64>,
    timings: &mut Timings,
) -> Option<Vec<Finding>> {
    let Some(bytes) = entry.read_bytes() else {
        timings.note("no earlier check to reuse");
        return None;
    };
    let (previous, rest) = postcard::take_from_bytes::<Vec<u64>>(&bytes).ok()?;
    if previous.len() != files.len() {
        timings.note("files added or removed");
        return None;
    }
    *keys = files
        .par_iter()
        .map(|path| Some(cache.source_key(path, cache.contents.hash(path).ok()?.0)))
        .collect::<Option<_>>()?;

    let changed = previous.iter().zip(&*keys).filter(|(old, new)| old != new);
    timings.note(format!("changed: {}", changed.count()));

    // The first edit that changes the facts of its file stops the rest. The facts that were found
    // by then are in the cache for the full check.
    let edits: FxHashMap<&Path, BTreeMap<u32, u32>> = files
        .par_iter()
        .zip(&previous)
        .zip(keys.par_iter_mut())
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
        entry.write(&(keys, names, external, &findings));
    }
    Some(findings)
}

/// The resolved uses refer to modules and definitions by index. The project key protects
/// those indices and everything shared across files during resolution. Each file has its
/// own key for what it reads, including the reads that frameworks contribute.
pub(super) struct CachedUses {
    entry: Entry,
    keys: Vec<u64>,
    contents: Arc<Contents>,
}

type Owners = Vec<(Owner, Uses)>;

impl CachedUses {
    pub(super) fn new(
        entry: &Entry,
        project: &Project,
        siblings: &FxHashSet<usize>,
        framework: &TypedDictReads,
        sources: impl Iterator<Item = u64>,
        contents: Arc<Contents>,
    ) -> Option<Self> {
        let mut hash = XxHash3_64::new();
        project.files.hash(&mut hash);
        project.sources.hash(&mut hash);
        project.names.hash(&mut hash);
        for (file, facts) in project.facts.iter().enumerate() {
            facts.interface?.hash(&mut hash);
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
            contents,
        })
    }

    /// A matching project lets us reuse the files whose reads still match, recomputing
    /// the rest. Keep the original table until the shared inputs change.
    pub(super) fn resolve(
        self,
        reads: Vec<LazyReads>,
        project: &Project,
        resolver: &Resolver,
        resolve: impl Fn((usize, FileReads)) -> Owners + Sync + Send,
        writes: &rayon::Scope<'_>,
    ) -> (Vec<Owners>, Option<ExternalInputs>) {
        if let Some(bytes) = self.entry.read_bytes()
            && let Some((external, saved)) = self.records(&bytes)
        {
            let found = reads
                .into_par_iter()
                .enumerate()
                .map(|(file, reads)| {
                    if let Some(data) = saved[file]
                        && let Some(owners) = decode(project, data)
                    {
                        return owners;
                    }
                    resolve((file, reads.into_reads()))
                })
                .collect();
            return (found, Some(external));
        }

        let (found, parts): (Vec<_>, Vec<_>) = reads
            .into_par_iter()
            .enumerate()
            .map(|(file, reads)| {
                let owners = resolve((file, reads.into_reads()));
                let bytes = encode(project, &owners);
                (owners, bytes)
            })
            .unzip();
        let external = resolver.external_inputs();
        schedule(writes, move || {
            let sizes: Vec<_> = parts.iter().map(Vec::len).collect();
            self.entry
                .write_parts(&(external, self.keys, sizes), &parts);
        });
        (found, None)
    }

    /// Split the verified entry into records so each worker can decode its own.
    fn records<'a>(&self, bytes: &'a [u8]) -> Option<(ExternalInputs, Vec<Option<&'a [u8]>>)> {
        let ((external, keys, sizes), mut data) =
            postcard::take_from_bytes::<(ExternalInputs, Vec<u64>, Vec<usize>)>(bytes).ok()?;
        if keys.len() != self.keys.len()
            || sizes.len() != keys.len()
            || !external.unchanged(&self.contents)
        {
            return None;
        }
        let mut saved = Vec::with_capacity(keys.len());
        for (file, size) in sizes.into_iter().enumerate() {
            let (part, rest) = data.split_at_checked(size)?;
            saved.push((keys[file] == self.keys[file]).then_some(part));
            data = rest;
        }
        Some((external, saved))
    }
}

/// The uses of an owner, with each definition as its file and its index in the file, which do not depend
/// on the definitions of the other files.
type Stored<N, A, E> = (Owner, N, A, Vec<(u32, u32)>, E);

fn encode(project: &Project, owners: &Owners) -> Vec<u8> {
    let number = |value: usize| u32::try_from(value).expect("fewer definitions than u32::MAX");
    let stored: Vec<Stored<_, _, _>> = owners
        .iter()
        .map(|(owner, uses)| {
            let definitions = uses.definitions.iter().map(|&id| {
                let file = project.definition_files[id];
                (number(file), number(id - project.first_definition[file]))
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

fn decode(project: &Project, data: &[u8]) -> Option<Owners> {
    let stored: Vec<Stored<_, _, _>> = postcard::from_bytes(data).ok()?;
    stored
        .into_iter()
        .map(|(owner, names, attributes, definitions, extra)| {
            let definitions = definitions
                .into_iter()
                .map(|(file, index)| {
                    Some(project.first_definition.get(file as usize)? + index as usize)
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
        .collect()
}
