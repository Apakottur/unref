//! Reuse the last check only when the project, its configuration and its imports still match.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use twox_hash::XxHash3_64;

use crate::cache::{Cache, Entry};
use crate::config::Config;
use crate::external::ExternalInputs;
use crate::files::{FileFacts, analyze_file};
use crate::frameworks::alembic;
use crate::models::{Finding, Rule};
use crate::modules::{Directories, ModuleName, module_name, resolve};

use super::{Project, search_path};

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
    let mut modules = project
        .files
        .iter()
        .zip(&project.sources)
        .zip(&project.names)
        .peekable();
    let names: Vec<_> = files
        .iter()
        .enumerate()
        .filter_map(|(index, file)| {
            let ((path, source), name) = modules.next_if(|((path, _), _)| *path == file)?;
            Some((index, module_key(path, source, name)))
        })
        .collect();
    entry.write(&(keys, names, external, findings));
}

/// A local rename or a comment can leave the input to the project analysis unchanged
/// apart from the lines of definitions. Compare all the facts at their previous lines,
/// after caching the new ones. A difference in serialization order just costs a miss.
fn edited_lines(cache: &Cache, path: &Path, old: u64, key: &mut u64) -> Option<BTreeMap<u32, u32>> {
    let before = cache.entry(path, old).read_bytes()?;
    let mut facts = analyze_file(path, Some((cache, key))).ok()?;
    let definitions = postcard::from_bytes::<FileFacts>(&before).ok()?.definitions;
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
    keys: &mut Vec<u64>,
) -> Option<Vec<Finding>> {
    let bytes = entry.read_bytes()?;
    let (previous, rest) = postcard::take_from_bytes::<Vec<u64>>(&bytes).ok()?;
    if previous.len() != files.len() {
        return None;
    }
    *keys = files
        .par_iter()
        .map(|path| Some(cache.source_key(path, &std::fs::read(path).ok()?)))
        .collect::<Option<_>>()?;

    // Only try a single edit. For larger changes analyze the files in parallel as usual.
    let mut edits = (0..files.len()).filter(|&i| previous[i] != keys[i]);
    let edit = if let Some(index) = edits.next() {
        if edits.next().is_some() {
            return None;
        }
        let path = &files[index];
        let lines = edited_lines(cache, path, previous[index], &mut keys[index])?;
        Some((path, lines))
    } else {
        None
    };
    let (names, rest) = postcard::take_from_bytes::<Vec<(usize, u64)>>(rest).ok()?;
    let directories = Directories::default();
    if !names.par_iter().all(|&(index, key)| {
        files.get(index).is_some_and(|path| {
            module_key(
                path,
                &resolve(path),
                &module_name(path, roots, &directories),
            ) == key
        })
    }) {
        return None;
    }
    let (external, rest) = postcard::take_from_bytes::<ExternalInputs>(rest).ok()?;
    if !external.unchanged() {
        return None;
    }
    let mut findings: Vec<Finding> = postcard::from_bytes(rest).ok()?;
    if let Some((path, lines)) = edit {
        for finding in &mut findings {
            // A reveal can quote the location of a read in any file, looked up from its source.
            if finding.code == Rule::RevealedUsage {
                return None;
            }
            if finding.path == **path {
                // An unused module stays at 1:1 and can change the order of findings.
                if finding.code == Rule::UnusedModule {
                    return None;
                }
                finding.line = *lines.get(&finding.line)?;
            }
        }
        entry.write(&(keys, names, external, &findings));
    }
    Some(findings)
}
