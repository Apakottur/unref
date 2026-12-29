//! Whether a name is from outside the project, where the modules outside it are looked for, and what
//! the imports of the scripts of a package stand for.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use ruff_python_stdlib::builtins::is_python_builtin;
use ruff_python_stdlib::sys::is_known_standard_library;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::external::{ExternalModules, environment_paths, standard_library};
use crate::files::FileFacts;
use crate::models::{Finding, Rule};
use crate::modules::{ModuleFiles, ModuleName, resolve};
use crate::references::Binding;
use crate::resolver::{Resolver, imported_name, join};

use super::{FileId, Project};

/// Check whether a function, as it is written in a module, is from outside the project: a builtin, or
/// a name that the module imports from outside the project. Any other name, such as a method of a local
/// variable, is not known.
pub(super) fn is_external(
    project: &Project,
    resolver: &Resolver,
    file: FileId,
    written: &str,
) -> bool {
    let root = written.split('.').next().unwrap_or(written);
    // The builtins of any version of Python.
    let is_known = project.facts[file.get()]
        .references
        .bindings
        .contains_key(root)
        || is_python_builtin(root, u8::MAX, false);
    is_known
        && resolver
            .aliases_written(file.get(), written)
            .iter()
            .all(|name| !project.files_by_name.holds(name))
}

/// Check whether a function, as it is written after a function-local import of its first name, is
/// from outside the project.
pub(super) fn is_external_import(
    project: &Project,
    file: FileId,
    binding: &Binding,
    written: &str,
) -> bool {
    let attributes = written
        .split_once('.')
        .map_or("", |(_, attributes)| attributes);
    imported_name(&project.names[file.get()], binding)
        .is_some_and(|imported| !project.files_by_name.holds(&join(&imported, attributes)))
}

/// Get the directories that a module from outside the project is looked for in.
///
/// A module from outside the project is looked for where the modules of the project are imported from
/// first, as an excluded module is, then in the directories of `PYTHONPATH`, in the site-packages of
/// the environment of the project, if there is one, and then in the standard library.
///
/// Returns the directories, with how many of the first of them are those of the project.
pub(super) fn search_path(
    roots: Vec<PathBuf>,
    python: Option<&Path>,
    directory: &Path,
) -> (Vec<PathBuf>, usize) {
    let mut search_path: Vec<PathBuf> = Vec::new();
    let mut seen: FxHashSet<PathBuf> = FxHashSet::default();
    // The directories of `PYTHONPATH` come before the installed packages, as Python puts them.
    let python_path: Vec<PathBuf> = std::env::var_os("PYTHONPATH").map_or_default(|paths| {
        std::env::split_paths(&paths)
            .map(|path| directory.join(path))
            .filter(|path| path.is_dir())
            .map(|path| resolve(&path))
            .collect()
    });
    for path in roots {
        if seen.insert(path.clone()) {
            search_path.push(path);
        }
    }
    let project_directories = search_path.len();
    let installed = python.map_or_default(|python| environment_paths(python, directory));
    for path in python_path
        .into_iter()
        .chain(installed)
        .chain(standard_library(python, directory))
    {
        if seen.insert(path.clone()) {
            search_path.push(path);
        }
    }
    (search_path, project_directories)
}

/// Make the absolute imports of the scripts in a package that only a module beside them can stand
/// for relative imports of it. Python runs a script with its own directory first on the import path,
/// so that `from helpers import name` in a script imports `helpers.py` beside it, and so do the
/// modules beside it that it imports in turn.
///
/// A module of the project or of the environment with the name comes first, as Python finds it when
/// the module is imported rather than run.
///
/// Return the files visited so the cache can account for imports that may have been rewritten.
pub(super) fn import_siblings(
    facts: &mut [FileFacts],
    names: &[ModuleName],
    files_by_name: &ModuleFiles,
    external: &mut ExternalModules,
) -> FxHashSet<FileId> {
    // The names of the modules and packages of the project, with every package above a module.
    let known: FxHashSet<&str> = files_by_name
        .names()
        .flat_map(|name| {
            name.match_indices('.')
                .map(|(index, _)| &name[..index])
                .chain([name.as_str()])
        })
        .collect();
    let package_of = |file: FileId| {
        let name = &names[file.get()];
        (!name.is_package)
            .then(|| name.name.rsplit_once('.').map(|(package, _)| package))
            .flatten()
    };
    let mut pending: Vec<FileId> = (0..facts.len())
        .map(FileId::new)
        .filter(|&file| facts[file.get()].is_script && package_of(file).is_some())
        .collect();
    let mut seen: FxHashSet<FileId> = pending.iter().copied().collect();
    // Decode the reads of the scripts on every thread, as the loop below follows one file at a time.
    facts.par_iter_mut().enumerate().for_each(|(file, facts)| {
        if seen.contains(&FileId::new(file)) {
            facts.reads.get_mut();
        }
    });
    let mut is_elsewhere: FxHashMap<String, bool> = FxHashMap::default();
    while let Some(file) = pending.pop() {
        let Some(package) = package_of(file) else {
            continue;
        };
        let mut siblings: Vec<String> = Vec::new();
        import_relative(&mut facts[file.get()], |module, level| {
            let Some(top) = module.and_then(|module| module.split('.').next()) else {
                return false;
            };
            let sibling = format!("{package}.{top}");
            let is_sibling = level == 0
                && !known.contains(top)
                && known.contains(sibling.as_str())
                && !*is_elsewhere
                    .entry(top.to_string())
                    .or_insert_with(|| external.exists(top));
            if is_sibling {
                siblings.push(sibling);
            }
            is_sibling
        });
        for sibling in siblings {
            for &imported in files_by_name.get(&sibling).into_iter().flatten() {
                if package_of(imported).is_some() && seen.insert(imported) {
                    pending.push(imported);
                }
            }
        }
    }
    seen
}

/// Make the imports of a file that `is_sibling` tells, by their module and their number of leading
/// dots, relative imports from its package.
fn import_relative(
    file_facts: &mut FileFacts,
    mut is_sibling: impl FnMut(Option<&str>, u32) -> bool,
) {
    let references = &mut file_facts.references;
    references.imports = std::mem::take(&mut references.imports)
        .into_iter()
        .map(|mut import| {
            if is_sibling(import.module.as_deref(), import.level) {
                import.level = 1;
            }
            import
        })
        .collect();
    references.dotted_imports = std::mem::take(&mut references.dotted_imports)
        .into_iter()
        .map(|(owner, mut binding)| {
            if is_sibling(binding.module.as_deref(), binding.level) {
                binding.level = 1;
            }
            (owner, binding)
        })
        .collect();
    for read in &mut file_facts.reads.get_mut().imported_reads {
        if is_sibling(read.binding.module.as_deref(), read.binding.level) {
            read.binding.level = 1;
        }
    }
    // Nothing else holds the bindings yet, so they are changed in place.
    for binding in Arc::make_mut(&mut references.bindings)
        .values_mut()
        .flatten()
        .chain(Arc::make_mut(&mut file_facts.lazy).values_mut().flatten())
    {
        if is_sibling(binding.module.as_deref(), binding.level) {
            binding.level = 1;
        }
    }
}

/// Find the packages that the base classes of the project are imported from and that are not found, in
/// the project or outside it.
///
/// The members of such a base class are not known, so the results for a class that inherits from it
/// can be wrong. A base class that is also imported from a module that is found, as in an `except
/// ImportError`, is not counted, nor is a module of the standard library, which is not found when no
/// Python is.
///
/// Returns a finding for each package, by its top-level name, at the first class that inherits from
/// it, grouped by the file of the class.
pub(super) fn missing_packages(
    project: &Project,
    resolver: &Resolver,
) -> FxHashMap<FileId, Vec<Finding>> {
    let mut found: FxHashMap<String, bool> = FxHashMap::default();
    // A module of the project can be imported by a shorter name than the one it has from the paths
    // that are checked, as a module next to a script is.
    let project_names: FxHashSet<&str> = project
        .names
        .iter()
        .flat_map(|name| name.name.split('.'))
        .collect();
    // The first class of each package, by its file, line and column.
    let mut first: FxHashMap<String, (&Path, u32, u32, FileId)> = FxHashMap::default();
    for file in (0..project.files.len()).map(FileId::new) {
        let symbols = resolver.module(file.get());
        for definition in project.file_definitions(file) {
            for base in &definition.bases {
                let written = base
                    .split_once('.')
                    .map_or(base.as_str(), |(first, _)| first);
                // A class of the module itself comes before an import of its name.
                if symbols.bases.contains_key(written) {
                    continue;
                }
                let bindings = symbols.bindings.get(written).into_iter().chain(
                    symbols
                        .local_bindings
                        .values()
                        .filter_map(|bindings| bindings.get(written)),
                );
                let packages: Vec<String> = bindings
                    .flatten()
                    .filter_map(|binding| imported_name(&symbols.name, binding))
                    .map(|name| {
                        name.split_once('.')
                            .map_or(name.as_str(), |(top, _)| top)
                            .to_string()
                    })
                    .collect();
                let is_found = |package: &String| {
                    *found.entry(package.clone()).or_insert_with(|| {
                        project_names.contains(package.as_str())
                            || resolver.exists(package)
                            // In any version of Python.
                            || (7..=15).any(|minor| is_known_standard_library(minor, package))
                    })
                };
                if packages.iter().any(is_found) {
                    continue;
                }
                let place = (
                    &*project.files[file.get()],
                    definition.line,
                    definition.column,
                    file,
                );
                for package in packages {
                    let earliest = first.entry(package).or_insert(place);
                    if place < *earliest {
                        *earliest = place;
                    }
                }
            }
        }
    }
    let mut missing: FxHashMap<FileId, Vec<Finding>> = FxHashMap::default();
    for (package, (path, line, column, file)) in first {
        missing.entry(file).or_default().push(Finding::new(
            path.to_path_buf(),
            line,
            column,
            Rule::ImportNotFound,
            package,
        ));
    }
    missing
}
