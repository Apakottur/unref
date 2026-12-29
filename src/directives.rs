//! Scan comment tokens once for ignore and reveal directives.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use ruff_python_ast::token::{TokenKind, Tokens};
use ruff_text_size::Ranged;

use crate::ignores::{IgnoreComment, parse_ignore_comment};
use crate::models::Finding;
use crate::positions::{SourcePositions, to_u32};
use crate::reveals::{RevealComment, parse_reveal_comment};

static START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#\s*unref:\s*(?:ignore|reveal)").expect("valid pattern"));

/// The comments and diagnostics, kept in source order separately for each directive kind.
#[derive(Default)]
pub(crate) struct Directives {
    pub ignore_comments: Vec<IgnoreComment>,
    pub ignore_findings: Vec<Finding>,
    pub reveal_comments: Vec<RevealComment>,
    pub reveal_findings: Vec<Finding>,
}

/// A directive's character offsets within its comment token.
pub(crate) struct Directive<'a> {
    pub characters: &'a [char],
    pub start: usize,
    pub end: usize,
    pub line: u32,
    column: u32,
}

impl Directive<'_> {
    /// Convert a character offset in the token to a one-based source column.
    pub(crate) fn column(&self, offset: usize) -> u32 {
        self.column + to_u32(offset)
    }
}

/// Find directives only in Python comments, including ones following other comments on a line.
pub(crate) fn find_directives(
    text: &str,
    tokens: &Tokens,
    positions: &SourcePositions,
    path: &Path,
) -> Directives {
    let mut directives = Directives::default();
    // Most modules have no directive.
    if !text.contains("unref:") {
        return directives;
    }
    for token in tokens
        .iter()
        .filter(|token| token.kind() == TokenKind::Comment)
    {
        let comment = &text[token.range()];
        let (line, column) = positions.line_column(token.start());
        let characters: Vec<char> = comment.chars().collect();
        let character_offset = |byte: usize| comment[..byte].chars().count();
        for found in START.find_iter(comment) {
            let directive = Directive {
                characters: &characters,
                start: character_offset(found.start()),
                end: character_offset(found.end()),
                line,
                column,
            };
            if found.as_str().ends_with("ignore") {
                parse_ignore_comment(
                    &directive,
                    path,
                    &mut directives.ignore_comments,
                    &mut directives.ignore_findings,
                );
            } else {
                parse_reveal_comment(
                    &directive,
                    path,
                    &mut directives.reveal_comments,
                    &mut directives.reveal_findings,
                );
            }
        }
    }
    directives
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ignores::IgnoredCode;
    use crate::models::Rule;

    fn find(source: &str) -> Directives {
        let parsed = ruff_python_parser::parse_module(source).expect("valid source");
        find_directives(
            source,
            parsed.tokens(),
            &SourcePositions::new(source),
            Path::new("a.py"),
        )
    }

    #[test]
    fn mixed_directives_preserve_unicode_columns_and_order() {
        let found = find(
            "é = 1 # 🦀 # unref: reveal# unref: ignore[unknown, unused-variable] # unref: revealed # unref: ignore[] # unref: reveal\n# unref: ignore[unused-class,] # unref: reveal\n",
        );
        assert_eq!(found.ignore_comments.len(), 2);
        assert_eq!(
            found.ignore_comments[0],
            IgnoreComment {
                line: 1,
                column: 26,
                end_column: 67,
                text: "unref: ignore[unknown, unused-variable]".to_string(),
                codes: vec![
                    IgnoredCode {
                        code: "unknown".to_string(),
                        column: 42
                    },
                    IgnoredCode {
                        code: "unused-variable".to_string(),
                        column: 51
                    },
                ],
            },
        );
        assert_eq!(found.ignore_comments[1].line, 2);
        assert_eq!(
            found.reveal_comments,
            vec![
                RevealComment {
                    line: 1,
                    column: 11
                },
                RevealComment {
                    line: 1,
                    column: 104
                },
                RevealComment {
                    line: 2,
                    column: 32
                },
            ],
        );
        assert_eq!(found.ignore_findings[0].end_column, 49);
        assert_eq!(found.ignore_findings[0].path, Path::new("a.py"));
        let diagnostics: Vec<_> = found
            .ignore_findings
            .iter()
            .chain(&found.reveal_findings)
            .map(|finding| {
                (
                    finding.line,
                    finding.column,
                    finding.code,
                    finding.name.as_str(),
                )
            })
            .collect();
        assert_eq!(
            diagnostics,
            vec![
                (1, 42, Rule::UnknownCode, "unknown"),
                (
                    1,
                    86,
                    Rule::InvalidIgnoreComment,
                    "expected the codes to ignore, in brackets"
                ),
                (
                    1,
                    83,
                    Rule::RevealedUsage,
                    "invalid reveal comment: expected nothing after `reveal`"
                ),
            ]
        );
    }

    #[test]
    fn strings_are_not_directives() {
        let found = find(
            "x = '# unref: ignore[] # unref: revealed'\ny = \"\"\"\n# unref: reveal\n# unref: ignore[unused-variable]\n\"\"\"\n",
        );
        assert_eq!(found.ignore_comments, [] as [IgnoreComment; 0]);
        assert_eq!(found.ignore_findings, [] as [Finding; 0]);
        assert_eq!(found.reveal_comments, [] as [RevealComment; 0]);
        assert_eq!(found.reveal_findings, [] as [Finding; 0]);
    }

    #[test]
    fn unrelated_comments_and_missing_marker() {
        for source in [
            "x = 1 # ordinary comment\n",
            "# unref: unknown\n# unref : reveal\n",
        ] {
            let found = find(source);
            assert_eq!(found.ignore_comments, [] as [IgnoreComment; 0]);
            assert_eq!(found.ignore_findings, [] as [Finding; 0]);
            assert_eq!(found.reveal_comments, [] as [RevealComment; 0]);
            assert_eq!(found.reveal_findings, [] as [Finding; 0]);
        }
    }
}
