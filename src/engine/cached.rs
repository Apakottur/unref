//! Reuse the last check only when the project, its configuration and its imports still match.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use twox_hash::XxHash3_64;

use crate::cache::{Cache, Entry};
use crate::config::Config;
use crate::external::ExternalInputs;
use crate::frameworks::alembic;
use crate::models::Finding;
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

/// Check the source keys first so an edit doesn't require decoding the old findings.
pub(super) fn read(
    entry: &Entry,
    cache: &Cache,
    roots: &[PathBuf],
    files: &[Arc<Path>],
) -> Option<Vec<Finding>> {
    let bytes = entry.read_bytes()?;
    let (keys, rest) = postcard::take_from_bytes::<Vec<u64>>(&bytes).ok()?;
    if keys.len() != files.len()
        || !files.par_iter().zip(keys).all(|(path, key)| {
            std::fs::read(path).is_ok_and(|bytes| cache.source_key(path, &bytes) == key)
        })
    {
        return None;
    }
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
    postcard::from_bytes(rest).ok()
}
