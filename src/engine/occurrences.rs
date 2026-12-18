//! Where the names, attributes and strings of a module are written, by the function they are in, to
//! show where a revealed definition is read. Only the modules that read a revealed definition are
//! read again for them.

use std::path::Path;

use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_python_ast::{self as ast, Expr, ExprContext, Stmt};
use ruff_text_size::{Ranged, TextSize};
use rustc_hash::FxHashMap;

use crate::definitions::Definition;
use crate::files::decode_source;
use crate::positions::SourcePositions;
use crate::references::{Index, Owner};

/// How a name is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Spelling {
    /// A name or an attribute.
    Identifier,
    /// A name that is imported.
    Import,
    /// A string literal.
    String,
    /// An f-string, with `*` for each value in it, such as `visit_*` for `f"visit_{kind}"`.
    Pattern,
}

/// A name, attribute or string written in a module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Occurrence {
    /// The function whose code it is in, or None for the code of the module.
    pub(super) owner: Owner,
    pub(super) spelling: Spelling,
    pub(super) text: String,
    /// The line, starting at 1.
    pub(super) line: u32,
    /// The column, starting at 1.
    pub(super) column: u32,
}

/// Find where the names, attributes and strings of a module are written, by the function whose code
/// they are in, as its definitions give the functions. A module that cannot be read again has none.
pub(super) fn occurrences(
    path: &Path,
    definitions: &[Definition],
    locations: &[(u32, u32)],
) -> Vec<Occurrence> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let Ok(text) = decode_source(&bytes) else {
        return Vec::new();
    };
    let Ok(parsed) = ruff_python_parser::parse_module(&text) else {
        return Vec::new();
    };
    let positions = SourcePositions::new(&text);
    let functions = definitions
        .iter()
        .zip(locations)
        .enumerate()
        .filter(|(_, (definition, _))| definition.kind.is_function())
        .map(|(index, (_, &location))| (location, Index::new(index)))
        .collect();
    let mut scanner = Scanner {
        positions: &positions,
        functions,
        owner: None,
        found: Vec::new(),
    };
    scanner.visit_body(&parsed.syntax().body);
    scanner.found
}

struct Scanner<'a> {
    positions: &'a SourcePositions<'a>,
    /// The functions of the module, by the line and column of their names.
    functions: FxHashMap<(u32, u32), Index>,
    owner: Owner,
    found: Vec<Occurrence>,
}

impl Scanner<'_> {
    fn add(&mut self, spelling: Spelling, text: String, offset: TextSize) {
        let (line, column) = self.positions.line_column(offset);
        self.found.push(Occurrence {
            owner: self.owner,
            spelling,
            text,
            line,
            column,
        });
    }
}

impl<'a> Visitor<'a> for Scanner<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(function) => {
                // The decorators, the default values and the annotations are evaluated where the
                // function is defined.
                for decorator in &function.decorator_list {
                    self.visit_decorator(decorator);
                }
                for parameter in &*function.parameters {
                    if let Some(default) = parameter.default() {
                        self.visit_expr(default);
                    }
                    if let Some(annotation) = parameter.annotation() {
                        self.visit_expr(annotation);
                    }
                }
                if let Some(returns) = &function.returns {
                    self.visit_expr(returns);
                }
                let name = self.positions.line_column(function.name.start());
                let outer = self.owner;
                self.owner = self.functions.get(&name).copied().or(outer);
                self.visit_body(&function.body);
                self.owner = outer;
            }
            Stmt::Import(import) => {
                for alias in &import.names {
                    self.add(Spelling::Import, alias.name.to_string(), alias.start());
                }
            }
            Stmt::ImportFrom(import) => {
                for alias in &import.names {
                    self.add(Spelling::Import, alias.name.to_string(), alias.start());
                }
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Name(name) if name.ctx == ExprContext::Load => {
                self.add(Spelling::Identifier, name.id.to_string(), name.start());
            }
            Expr::Attribute(attribute) => {
                self.add(
                    Spelling::Identifier,
                    attribute.attr.to_string(),
                    attribute.attr.start(),
                );
            }
            Expr::StringLiteral(literal) => {
                self.add(
                    Spelling::String,
                    literal.value.to_str().to_string(),
                    literal.start(),
                );
            }
            Expr::FString(string) => {
                let pattern: String = string
                    .value
                    .elements()
                    .map(|element| match element {
                        ast::InterpolatedStringElement::Literal(literal) => literal.to_string(),
                        ast::InterpolatedStringElement::Interpolation(_) => "*".to_string(),
                    })
                    .collect();
                self.add(Spelling::Pattern, pattern, string.start());
            }
            _ => {}
        }
        walk_expr(self, expr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(source: &str) -> Vec<(Option<usize>, Spelling, String, u32, u32)> {
        let parsed = ruff_python_parser::parse_module(source).expect("valid source");
        let positions = SourcePositions::new(source);
        let functions = [((2, 5), Index::new(0))].into_iter().collect();
        let mut scanner = Scanner {
            positions: &positions,
            functions,
            owner: None,
            found: Vec::new(),
        };
        scanner.visit_body(&parsed.syntax().body);
        scanner
            .found
            .into_iter()
            .map(|found| {
                (
                    found.owner.map(Index::get),
                    found.spelling,
                    found.text,
                    found.line,
                    found.column,
                )
            })
            .collect()
    }

    #[test]
    fn names_by_function() {
        let source = "from m import a\n\
                      def f(x=a):\n    return getattr(x, f\"visit_{x}\").b\n\
                      f()\n";
        assert_eq!(
            scan(source),
            vec![
                (None, Spelling::Import, "a".to_string(), 1, 15),
                (None, Spelling::Identifier, "a".to_string(), 2, 9),
                (Some(0), Spelling::Identifier, "b".to_string(), 3, 37),
                (Some(0), Spelling::Identifier, "getattr".to_string(), 3, 12),
                (Some(0), Spelling::Identifier, "x".to_string(), 3, 20),
                (Some(0), Spelling::Pattern, "visit_*".to_string(), 3, 23),
                (Some(0), Spelling::Identifier, "x".to_string(), 3, 32),
                (None, Spelling::Identifier, "f".to_string(), 4, 1),
            ]
        );
    }
}
