//! The `# unref: reveal` comments, which ask why the definitions of their line count as used.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::directives::Directive;
use crate::models::{Finding, Rule};

/// An `# unref: reveal` comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RevealComment {
    /// The line of the comment, starting at 1.
    pub line: u32,
    /// The column of the `#` of the comment, starting at 1.
    pub column: u32,
}

/// Parse a reveal directive and append its comment or diagnostic.
///
/// Only whitespace or another comment may follow `reveal`.
pub(crate) fn parse_reveal_comment(
    directive: &Directive<'_>,
    path: &Path,
    comments: &mut Vec<RevealComment>,
    findings: &mut Vec<Finding>,
) {
    let rest = directive.characters[directive.end..]
        .iter()
        .find(|character| !character.is_whitespace());
    if rest.is_none() || rest == Some(&'#') {
        comments.push(RevealComment {
            line: directive.line,
            column: directive.column(directive.start),
        });
    } else {
        findings.push(Finding::new(
            path.to_path_buf(),
            directive.line,
            directive.column(directive.end),
            Rule::RevealedUsage,
            "invalid reveal comment: expected nothing after `reveal`".to_string(),
        ));
    }
}
