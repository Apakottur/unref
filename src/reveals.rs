//! The `# unref: reveal` comments, which ask why the definitions of their line count as used.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use ruff_python_ast::token::{TokenKind, Tokens};
use ruff_text_size::Ranged;
use serde::{Deserialize, Serialize};

use crate::models::{Finding, Rule};
use crate::positions::{SourcePositions, to_u32};

/// The start of a reveal comment, which is the start of a comment, or follows another comment on its
/// line.
static START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#\s*unref:\s*reveal").expect("valid pattern"));

/// An `# unref: reveal` comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RevealComment {
    /// The line of the comment, starting at 1.
    pub line: u32,
    /// The column of the `#` of the comment, starting at 1.
    pub column: u32,
}

/// Find the `# unref: reveal` comments of a Python module.
///
/// `reveal` must be followed by the end of the comment, by spaces, or by another comment. Anything
/// else, such as `# unref: reveal[x]` or `# unref: revealed`, makes the comment reveal nothing and is
/// a finding.
///
/// Returns the comments that parse, and the findings about the others.
pub(crate) fn find_reveal_comments(
    text: &str,
    tokens: &Tokens,
    positions: &SourcePositions,
    path: &Path,
) -> (Vec<RevealComment>, Vec<Finding>) {
    let mut comments = Vec::new();
    let mut findings = Vec::new();
    // Most modules have no such comment.
    if !text.contains("unref:") {
        return (comments, findings);
    }
    for token in tokens
        .iter()
        .filter(|token| token.kind() == TokenKind::Comment)
    {
        let comment = &text[token.range()];
        let (line, column) = positions.line_column(token.start());
        // Offsets in the comment count characters, as columns do.
        let character_offset = |byte: usize| to_u32(comment[..byte].chars().count());
        for found in START.find_iter(comment) {
            let rest = comment[found.end()..].trim_start();
            if rest.is_empty() || rest.starts_with('#') {
                comments.push(RevealComment {
                    line,
                    column: column + character_offset(found.start()),
                });
            } else {
                findings.push(Finding::new(
                    path.to_path_buf(),
                    line,
                    column + character_offset(found.end()),
                    Rule::RevealedUsage,
                    "invalid reveal comment: expected nothing after `reveal`".to_string(),
                ));
            }
        }
    }
    (comments, findings)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    type Found = (Vec<(u32, u32)>, Vec<(u32, u32, String)>);

    fn find(source: &str) -> Found {
        let parsed = ruff_python_parser::parse_module(source).expect("valid source");
        let positions = SourcePositions::new(source);
        let (comments, findings) =
            find_reveal_comments(source, parsed.tokens(), &positions, &PathBuf::from("a.py"));
        (
            comments
                .iter()
                .map(|comment| (comment.line, comment.column))
                .collect(),
            findings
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
