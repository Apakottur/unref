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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::directives::find_directives;
    use crate::positions::SourcePositions;

    type Found = (Vec<(u32, u32)>, Vec<(u32, u32, String)>);

    fn find(source: &str) -> Found {
        let parsed = ruff_python_parser::parse_module(source).expect("valid source");
        let positions = SourcePositions::new(source);
        let directives =
            find_directives(source, parsed.tokens(), &positions, &PathBuf::from("a.py"));
        (
            directives
                .reveal_comments
                .iter()
                .map(|comment| (comment.line, comment.column))
                .collect(),
            directives
                .reveal_findings
                .iter()
                .map(|finding| (finding.line, finding.column, finding.name.clone()))
                .collect(),
        )
    }

    #[test]
    fn bare_comment() {
        assert_eq!(
            find("def f():  # unref: reveal\n    pass\n"),
            (vec![(1, 11)], vec![])
        );
    }

    #[test]
    fn after_and_before_other_comments() {
        assert_eq!(
            find("x = 1  # type: x  # unref: reveal  # why\n"),
            (vec![(1, 19)], vec![])
        );
    }

    #[test]
    fn extra_text_is_invalid() {
        let message = "invalid reveal comment: expected nothing after `reveal`".to_string();
        assert_eq!(
            find("x = 1  # unref: reveal[x]\nY = 2  # unref: revealed\n"),
            (vec![], vec![(1, 23, message.clone()), (2, 23, message)])
        );
    }

    #[test]
    fn ignore_comment_is_not_reveal() {
        assert_eq!(
            find("x = 1  # unref: ignore[unused-variable]\n"),
            (vec![], vec![])
        );
    }
}
