//! The findings of the `# unref: reveal` comments, which tell why the definitions of their line count
//! as used.

use std::path::Path;

use rustc_hash::FxHashSet;

use crate::models::{Finding, Rule};

use super::{DefinitionId, Project};

/// Make the findings of the reveal comments of a file: one for each definition on the line of a
/// comment, and one for a comment with no definition on its line, along with those about the comments
/// that do not parse.
pub(super) fn reveal_findings(
    project: &Project,
    path: &Path,
    file: usize,
    used: &[bool],
    is_transitive: &FxHashSet<DefinitionId>,
) -> Vec<Finding> {
    let file_facts = &project.facts[file];
    let mut findings = file_facts.reveal_findings.clone();
    for comment in &file_facts.reveal_comments {
        let revealed: Vec<DefinitionId> = project
            .ids_of_file(file)
            .filter(|id| project.definitions[*id].line == comment.line)
            .collect();
        if revealed.is_empty() {
            findings.push(Finding::new(
                path.to_path_buf(),
                comment.line,
                comment.column,
                Rule::RevealedUsage,
                "no definition on this line".to_string(),
            ));
        }
        for id in revealed {
            let definition = &project.definitions[id];
            let mut finding = Finding::new(
                path.to_path_buf(),
                definition.line,
                definition.column,
                Rule::RevealedUsage,
                definition.qualified_name.clone(),
            );
            finding.detail = if used[id] {
                "is used".to_string()
            } else if is_transitive.contains(&id) {
                "is unused, only reached from unused code".to_string()
            } else {
                "is unused".to_string()
            };
            findings.push(finding);
        }
    }
    findings
}
