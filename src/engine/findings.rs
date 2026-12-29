//! The findings of a project, and the unused definitions that only other unused definitions reach.

use std::path::Path;
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::ignores::apply_ignore_comments;
use crate::models::{Finding, Rule};
use crate::transitive::transitive;

use super::reveals::{Revealer, reveal_findings};
use super::{DefinitionId, FileId, Graph, Project};

/// The line of the finding of an unused module, which an ignore comment on that line ignores.
pub(super) const MODULE_LINE: u32 = 1;

/// The unused definitions and modules that only other unused definitions and modules reach.
pub(super) struct Transitive {
    definitions: FxHashSet<DefinitionId>,
    modules: FxHashSet<FileId>,
}

impl Transitive {
    /// Check whether an unused definition is reached only from what is unused too.
    pub(super) fn contains(&self, id: DefinitionId) -> bool {
        self.definitions.contains(&id)
    }
}

/// Find the unused definitions and modules that only other unused definitions and modules reach.
///
/// An unused function reaches what its code uses, as it would if it were used. An unused class reaches
/// what is defined in it, and an unused function what is defined in it, since deleting them deletes
/// those too. An ignored definition is used, so it reaches nothing here.
///
/// An unused module reaches what is defined in it and what its code uses, with the unused modules that
/// it imports, and the `__init__.py` of an unused package reaches the modules of the package, which
/// cannot be imported without it. An unused function also reaches the unused modules that it imports.
pub(super) fn transitive_findings(
    project: &Project,
    graph: &Graph,
    unused: &[DefinitionId],
    unused_modules: &[FileId],
) -> Transitive {
    let mut position: Vec<Option<usize>> = vec![None; project.definitions.len()];
    for (index, &id) in unused.iter().enumerate() {
        position[id.get()] = Some(index);
    }
    // The unused modules follow the unused definitions.
    let mut module_position: Vec<Option<usize>> = vec![None; project.files.len()];
    for (index, &file) in unused_modules.iter().enumerate() {
        module_position[file.get()] = Some(unused.len() + index);
    }
    // A module that imports itself, as from one of its functions, is not reached by that.
    let modules_of = |code: super::CodeId, own: FileId| {
        graph
            .imported(code)
            .iter()
            .filter(move |&&file| file != own)
            .filter_map(|&file| module_position[file.get()])
    };
    // What each unused definition reaches is looked up on its own.
    let mut successors: Vec<Vec<usize>> = unused
        .par_iter()
        .map(|&id| {
            let mut reached = graph.reached(id, &position);
            if !unused_modules.is_empty() {
                reached.extend(modules_of(
                    project.function_code(id),
                    project.definition_files[id.get()],
                ));
            }
            reached
        })
        .collect();
    successors.extend(unused_modules.iter().map(|&file| {
        let mut found = graph.reached_by_module(file, &position);
        found.extend(modules_of(project.module_code(file), file));
        if project.names[file.get()].is_package {
            let package = &project.names[file.get()].name;
            found.extend(unused_modules.iter().filter_map(|&other| {
                let name = project.names[other.get()]
                    .name
                    .strip_prefix(package.as_str())?;
                let name = name.strip_prefix('.')?;
                (!name.contains('.')).then(|| module_position[other.get()])?
            }));
        }
        found
    }));

    for (index, &id) in unused.iter().enumerate() {
        let (file, definition) = (
            project.definition_files[id.get()],
            &project.definitions[id.get()],
        );
        // A definition in a class is in the class first, even if the class is in a function.
        let container = definition.class.or(definition.owner);
        // A definition at the top level of a module, or in a class or function that is used, is in
        // the module.
        let container = container
            .and_then(|container| position[project.id(file, container).get()])
            .or(module_position[file.get()]);
        if let Some(container) = container {
            successors[container].push(index);
        }
    }

    let reached = transitive(&successors);
    Transitive {
        definitions: (0..unused.len())
            .filter(|&index| reached[index])
            .map(|index| unused[index])
            .collect(),
        modules: unused_modules
            .iter()
            .enumerate()
            .filter(|(index, _)| reached[unused.len() + index])
            .map(|(_, &file)| file)
            .collect(),
    }
}

/// Make the findings of a project.
///
/// Returns a finding for each unused definition, for each problem with an ignore comment, and for each
/// file that does not parse, sorted by file, line and column. An overloaded function is one finding,
/// at the definition that stands for it in `overloads`.
pub(super) fn findings(
    project: &Project,
    missing: &FxHashMap<FileId, Vec<Finding>>,
    discovered: &[Arc<Path>],
    syntax_errors: &FxHashMap<Arc<Path>, Finding>,
    used: &[bool],
    needed: &[DefinitionId],
    needed_modules: &[FileId],
    unused_modules: &[FileId],
    is_transitive: &Transitive,
    overloads: &[DefinitionId],
    revealer: Option<&Revealer>,
) -> Vec<Finding> {
    let file_of: FxHashMap<&Arc<Path>, FileId> = project
        .files
        .iter()
        .enumerate()
        .map(|(index, path)| (path, FileId::new(index)))
        .collect();
    let mut all = Vec::new();
    for path in discovered {
        if let Some(finding) = syntax_errors.get(path) {
            all.push(finding.clone());
            continue;
        }
        // A file that is read and parsed is in the project.
        let file = file_of[path];
        let mut file_findings: Vec<Finding> = project
            .ids_of_file(file)
            .filter(|id| !used[id.get()] && overloads[id.get()] == *id)
            .map(|id| {
                let definition = &project.definitions[id.get()];
                Finding {
                    transitive: is_transitive.contains(id),
                    ..Finding::new(
                        path.to_path_buf(),
                        definition.line,
                        definition.column,
                        definition.kind.code(),
                        definition.name.clone(),
                    )
                    .spanning(definition.name.chars().count())
                }
            })
            .collect();
        // A module that does not run is a finding at its start, by its name.
        if unused_modules.binary_search(&file).is_ok() {
            file_findings.push(Finding {
                transitive: is_transitive.modules.contains(&file),
                ..Finding::new(
                    path.to_path_buf(),
                    MODULE_LINE,
                    1,
                    Rule::UnusedModule,
                    project.names[file.get()].name.clone(),
                )
            });
        }

        // A code of an ignore comment that ignores nothing is a finding itself.
        let mut ignored: Vec<(u32, &str)> = needed
            .iter()
            .filter(|id| project.definition_files[id.get()] == file)
            .map(|id| {
                let definition = &project.definitions[id.get()];
                (definition.line, definition.kind.code().name())
            })
            .collect();
        if needed_modules.binary_search(&file).is_ok() {
            ignored.push((MODULE_LINE, Rule::UnusedModule.name()));
        }
        let file_facts = &project.facts[file.get()];
        // A package that is not found can be ignored at the class that its finding is at.
        let ignorable: Vec<Finding> = file_facts
            .ignore_findings
            .iter()
            .chain(missing.get(&file).into_iter().flatten())
            .cloned()
            .collect();
        file_findings.extend(apply_ignore_comments(
            path,
            &file_facts.ignore_comments,
            &ignorable,
            &ignored,
        ));
        // An ignore comment cannot ignore a revealed definition, which is reported so that the reveal
        // comment is not left in the code.
        file_findings.extend(reveal_findings(
            project,
            revealer,
            path,
            file,
            used,
            &is_transitive.definitions,
        ));
        file_findings.sort_by_key(|finding| (finding.line, finding.column, finding.code.name()));
        all.extend(file_findings);
    }
    all
}
