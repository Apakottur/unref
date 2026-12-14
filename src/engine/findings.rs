//! The findings of a project, and the unused definitions that only other unused definitions reach.

use std::path::Path;
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::ignores::apply_ignore_comments;
use crate::models::Finding;
use crate::transitive::transitive;

use super::reveals::{Revealer, reveal_findings};
use super::{DefinitionId, Graph, Project};

/// Find the unused definitions that only other unused definitions reach.
///
/// An unused function reaches what its code uses, as it would if it were used. An unused class reaches
/// what is defined in it, and an unused function what is defined in it, since deleting them deletes
/// those too. An ignored definition is used, so it reaches nothing here.
pub(super) fn transitive_definitions(
    project: &Project,
    graph: &Graph,
    unused: &[DefinitionId],
) -> FxHashSet<DefinitionId> {
    let mut position: Vec<Option<usize>> = vec![None; project.definitions.len()];
    for (index, &id) in unused.iter().enumerate() {
        position[id] = Some(index);
    }
    // What each unused definition reaches is looked up on its own.
    let mut successors: Vec<Vec<usize>> = unused
        .par_iter()
        .map(|&id| graph.reached(id, &position))
        .collect();

    for (index, &id) in unused.iter().enumerate() {
        let (file, definition) = (project.definition_files[id], &project.definitions[id]);
        // A definition in a class is in the class first, even if the class is in a function.
        let container = definition.class.or(definition.owner);
        if let Some(container) = container.and_then(|index| position[project.id(file, index)]) {
            successors[container].push(index);
        }
    }

    transitive(&successors)
        .into_iter()
        .enumerate()
        .filter(|(_, reached)| *reached)
        .map(|(index, _)| unused[index])
        .collect()
}

/// Make the findings of a project.
///
/// Returns a finding for each unused definition, for each problem with an ignore comment, and for each
/// file that does not parse, sorted by file, line and column. An overloaded function is one finding,
/// at the definition that stands for it in `overloads`.
pub(super) fn findings(
    project: &Project,
    missing: &FxHashMap<usize, Vec<Finding>>,
    discovered: &[Arc<Path>],
    syntax_errors: &FxHashMap<Arc<Path>, Finding>,
    used: &[bool],
    needed: &[DefinitionId],
    is_transitive: &FxHashSet<DefinitionId>,
    overloads: &[DefinitionId],
    revealer: Option<&Revealer>,
) -> Vec<Finding> {
    let file_of: FxHashMap<&Arc<Path>, usize> = project
        .files
        .iter()
        .enumerate()
        .map(|(index, path)| (path, index))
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
            .filter(|id| !used[*id] && overloads[*id] == *id)
            .map(|id| {
                let definition = &project.definitions[id];
                Finding {
                    path: path.to_path_buf(),
                    line: definition.line,
                    column: definition.column,
                    code: definition.kind.code(),
                    name: definition.name.clone(),
                    transitive: is_transitive.contains(&id),
                    detail: String::new(),
                    notes: Vec::new(),
                }
            })
            .collect();

        // A code of an ignore comment that ignores nothing is a finding itself.
        let ignored: Vec<(u32, &str)> = needed
            .iter()
            .filter(|id| project.definition_files[**id] == file)
            .map(|id| {
                let definition = &project.definitions[*id];
                (definition.line, definition.kind.code().name())
            })
            .collect();
        let file_facts = &project.facts[file];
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
            is_transitive,
        ));
        file_findings.sort_by_key(|finding| (finding.line, finding.column, finding.code.name()));
        all.extend(file_findings);
    }
    all
}
