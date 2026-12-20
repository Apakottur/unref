//! What each Python file defines and refers to, found for every file in parallel.

use std::path::Path;
use std::sync::{Arc, LazyLock};

use rayon::prelude::*;
use regex::bytes::Regex;
use ruff_python_ast::{CmpOp, Expr, ModModule, Stmt};
use ruff_python_parser::Parsed;
use ruff_text_size::Ranged;
use rustc_hash::FxHashMap;

use crate::definitions::{Definition, Kind};
use crate::ignores::{IgnoreComment, find_ignore_comments};
use crate::models::{Finding, Rule};
use crate::positions::{SourcePositions, to_u32};
use crate::references::{Binding, FileReads, Hints, Index, References, walk_module};
use crate::reveals::{RevealComment, find_reveal_comments};

/// The encoding declaration of a module (PEP 263), on one of its first two lines.
static CODING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[ \t\x0c]*#.*?coding[:=][ \t]*([-\w.]+)").expect("valid pattern")
});

/// What a Python file defines and refers to.
#[derive(Debug)]
pub(crate) struct FileFacts {
    /// The definitions of the file.
    pub definitions: Vec<Definition>,
    /// The line and column of the name of each definition, by its index, each starting at 1. The
    /// column is in characters.
    pub positions: Vec<(u32, u32)>,
    /// What the file refers to.
    pub references: References,
    /// The reads of the file that only the uses of its code are found from, which are taken once
    /// they are found.
    pub reads: FileReads,
    /// What the file reveals that only the rules of frameworks read.
    pub hints: Hints,
    /// The ignore comments of the file that parse.
    pub ignore_comments: Vec<IgnoreComment>,
    /// The findings about the ignore comments of the file, which they can ignore themselves.
    pub ignore_findings: Vec<Finding>,
    /// The reveal comments of the file that parse.
    pub reveal_comments: Vec<RevealComment>,
    /// The findings about the reveal comments of the file that do not parse.
    pub reveal_findings: Vec<Finding>,
    /// The names that the file gives out from its `__getattr__`, each with the imports of it.
    pub lazy: Arc<FxHashMap<String, Vec<Binding>>>,
    /// Whether the file is run as a script: it checks `if __name__ == "__main__":` at its top level.
    pub is_script: bool,
}

/// Find what each Python file defines and refers to, or a finding for a file that does not parse.
///
/// Each file is analyzed on its own, in the thread pool that the call runs in.
pub(crate) fn analyze_files(paths: &[Arc<Path>]) -> Vec<Result<FileFacts, Finding>> {
    paths.par_iter().map(analyze_file).collect()
}

/// Find what a Python file defines and refers to, or a finding if it cannot be read or does not parse.
pub(crate) fn analyze_file(path: &Arc<Path>) -> Result<FileFacts, Finding> {
    let syntax_error = |line: u32, column: u32, name: String| {
        Finding::new(path.to_path_buf(), line, column, Rule::InvalidSyntax, name)
    };
    // A file that cannot be read, such as a given path that does not exist, has its own code, as
    // ruff's `io-error`. A file that is read but cannot be decoded is a syntax error, as in Python.
    let bytes = std::fs::read(path).map_err(|error| Finding {
        code: Rule::IoError,
        ..syntax_error(1, 1, error.to_string())
    })?;
    let text = decode_source(&bytes)
        .map_err(|error| syntax_error(error.line, error.column, error.message))?;
    let positions = SourcePositions::new(&text);
    let parsed = ruff_python_parser::parse_module(&text).map_err(|error| {
        let (line, column) = positions.line_column(error.location.start());
        syntax_error(line, column, error.error.to_string())
    })?;

    let (definitions, definition_positions, mut references, hints) =
        walk_module(parsed.syntax(), &positions, false);
    let reads = references.take_reads();
    let (ignore_comments, ignore_findings) =
        find_ignore_comments(&text, parsed.tokens(), &positions, path);
    let (reveal_comments, reveal_findings) =
        find_reveal_comments(&text, parsed.tokens(), &positions, path);
    let lazy = Arc::new(lazy_imports(
        &parsed,
        &positions,
        &definitions,
        &definition_positions,
        &references,
    ));
    let is_script = is_script(parsed.syntax());
    Ok(FileFacts {
        definitions,
        positions: definition_positions,
        references,
        reads,
        hints,
        ignore_comments,
        ignore_findings,
        reveal_comments,
        reveal_findings,
        lazy,
        is_script,
    })
}

/// What a module outside the project defines and imports, which its symbols are made of.
pub(crate) struct ModuleFacts {
    pub(crate) definitions: Vec<Definition>,
    pub(crate) references: References,
    pub(crate) lazy: Arc<FxHashMap<String, Vec<Binding>>>,
}

/// Find what a module outside the project defines and imports, or None if it cannot be read or does
/// not parse. Its reads, hints and comments are not looked for, since its code is not checked.
pub(crate) fn analyze_symbols(path: &Path) -> Option<ModuleFacts> {
    let bytes = std::fs::read(path).ok()?;
    let text = decode_source(&bytes).ok()?;
    let positions = SourcePositions::new(&text);
    let parsed = ruff_python_parser::parse_module(&text).ok()?;
    let (definitions, definition_positions, references, _) =
        walk_module(parsed.syntax(), &positions, true);
    let lazy = Arc::new(lazy_imports(
        &parsed,
        &positions,
        &definitions,
        &definition_positions,
        &references,
    ));
    Some(ModuleFacts {
        definitions,
        references,
        lazy,
    })
}

/// Check whether a module checks `if __name__ == "__main__":` at its top level, in either order.
fn is_script(module: &ModModule) -> bool {
    module.body.iter().any(|stmt| {
        let Stmt::If(stmt_if) = stmt else {
            return false;
        };
        let Expr::Compare(compare) = &*stmt_if.test else {
            return false;
        };
        let [CmpOp::Eq] = &*compare.ops else {
            return false;
        };
        let [left, right] = &*compare.operands else {
            return false;
        };
        let is_name = |expr: &Expr| matches!(expr, Expr::Name(name) if name.id == "__name__");
        let is_main = |expr: &Expr| {
            matches!(expr, Expr::StringLiteral(literal) if literal.value.to_str() == "__main__")
        };
        (is_name(left) && is_main(right)) || (is_main(left) && is_name(right))
    })
}

/// Why the source of a module cannot be decoded, with the line and the column where it fails.
#[derive(Debug)]
pub(crate) struct DecodeError {
    pub line: u32,
    pub column: u32,
    pub message: String,
}

/// Decode the source of a module as Python does: UTF-8, or the encoding that it declares (PEP 263).
/// A byte order mark is dropped, and then only UTF-8 can be declared.
pub(crate) fn decode_source(bytes: &[u8]) -> Result<String, DecodeError> {
    let (bom, bytes) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(rest) => (true, rest),
        None => (false, bytes),
    };
    let error = |message: String| DecodeError {
        line: 1,
        column: 1,
        message,
    };
    let Some(declared) = declared_encoding(bytes) else {
        return utf8(bytes);
    };
    let name = declared.to_lowercase().replace('_', "-");
    let is_utf8 = name == "utf-8" || name.starts_with("utf-8-");
    if bom && !is_utf8 {
        return Err(error(format!("encoding problem: {declared} with BOM")));
    }
    // Python takes `latin-1-unix` and the like as Latin-1.
    let is_latin1 = ["latin-1", "iso-8859-1", "iso-latin-1"]
        .iter()
        .any(|latin1| name == *latin1 || name.starts_with(&format!("{latin1}-")))
        || ["latin1", "iso8859-1", "l1"].contains(&name.as_str());
    match name.as_str() {
        _ if is_utf8 => utf8(bytes),
        "utf8" => utf8(bytes),
        // Latin-1 maps each byte to the character with its value, where the WHATWG encodings that
        // `encoding_rs` implements map it to Windows-1252.
        _ if is_latin1 => Ok(bytes.iter().map(|&byte| char::from(byte)).collect()),
        // ASCII is strict, where WHATWG takes it as Windows-1252.
        "ascii" | "us-ascii" | "646" => match bytes.iter().position(|byte| !byte.is_ascii()) {
            None => Ok(bytes.iter().map(|&byte| char::from(byte)).collect()),
            Some(_) => Err(error(format!(
                "(unicode error) '{declared}' codec can't decode the source"
            ))),
        },
        _ => {
            let encoding = encoding_rs::Encoding::for_label(name.as_bytes())
                .ok_or_else(|| error(format!("unknown encoding: {declared}")))?;
            let (text, _, had_errors) = encoding.decode(bytes);
            if had_errors {
                return Err(error(format!(
                    "(unicode error) '{declared}' codec can't decode the source"
                )));
            }
            Ok(text.into_owned())
        }
    }
}

/// The encoding that a module declares on one of its first two lines, if it declares one.
fn declared_encoding(bytes: &[u8]) -> Option<String> {
    let mut lines = bytes.split(|&byte| byte == b'\n');
    let first = lines.next().unwrap_or_default();
    let mut declared = CODING.captures(first);
    // The declaration can be on the second line only if the first line is a comment or blank.
    if declared.is_none() {
        let trimmed = first.trim_ascii_start();
        if trimmed.is_empty() || trimmed.starts_with(b"#") {
            declared = lines.next().and_then(|second| CODING.captures(second));
        }
    }
    declared.map(|declared| String::from_utf8_lossy(&declared[1]).into_owned())
}

/// Decode UTF-8, or find the first byte that is not valid.
fn utf8(bytes: &[u8]) -> Result<String, DecodeError> {
    String::from_utf8(bytes.to_vec()).map_err(|error| {
        let position = error.utf8_error().valid_up_to();
        // The bytes before the invalid one are valid, so they are counted as characters.
        let before = String::from_utf8_lossy(&bytes[..position]);
        let line_start = before.rfind('\n').map_or(0, |index| index + 1);
        DecodeError {
            line: to_u32(before.matches('\n').count() + 1),
            column: to_u32(before[line_start..].chars().count() + 1),
            message: format!(
                "(unicode error) 'utf-8' codec can't decode byte {:#04x}",
                bytes[position]
            ),
        }
    })
}

/// Get the names that a module gives out from its `__getattr__` (PEP 562), which imports them when
/// they are first read, such as `ThreadPoolExecutor` in `concurrent.futures`.
///
/// A name is given out when the `__getattr__` of the module imports it with `from module import name`.
/// The code of the function is not run, so the condition that the import is under is not checked.
///
/// Returns the names, each with the imports of it in `__getattr__`, as the module imports them.
fn lazy_imports(
    parsed: &Parsed<ModModule>,
    positions: &SourcePositions,
    definitions: &[Definition],
    definition_positions: &[(u32, u32)],
    references: &References,
) -> FxHashMap<String, Vec<Binding>> {
    // The last definition of `__getattr__` at the top level of the module is the one that counts.
    let line = parsed
        .syntax()
        .body
        .iter()
        .rev()
        .find_map(|stmt| match stmt {
            Stmt::FunctionDef(function) if function.name.as_str() == "__getattr__" => {
                Some(positions.line_column(function.name.start()).0)
            }
            _ => None,
        });
    let mut lazy: FxHashMap<String, Vec<Binding>> = FxHashMap::default();
    // No two functions of a module have their name at the same place.
    let Some(function) = line.and_then(|line| {
        definitions
            .iter()
            .zip(definition_positions)
            .position(|(definition, position)| {
                definition.kind == Kind::Function
                    && position.0 == line
                    && definition.name == "__getattr__"
            })
    }) else {
        return lazy;
    };
    let function = Index::new(function);
    for import in &references.imports {
        if import.owner == Some(function) && import.name != "*" {
            lazy.entry(import.name.to_string())
                .or_default()
                .push(Binding {
                    module: import.module.clone(),
                    level: import.level,
                    name: Some(import.name.clone()),
                });
        }
    }
    lazy
}

#[cfg(test)]
mod tests {
    use super::decode_source;

    #[test]
    fn encodings() {
        assert_eq!(decode_source(b"x = 1\n").unwrap(), "x = 1\n");
        assert_eq!(decode_source(&[0xEF, 0xBB, 0xBF, b'x']).unwrap(), "x");
        assert_eq!(
            decode_source(b"# -*- coding: latin-1 -*-\n\"\xe9\"\n").unwrap(),
            "# -*- coding: latin-1 -*-\n\"\u{e9}\"\n"
        );
        assert_eq!(
            decode_source(b"#!/usr/bin/env python\n# coding=latin-1\n\"\x80\"\n").unwrap(),
            "#!/usr/bin/env python\n# coding=latin-1\n\"\u{80}\"\n"
        );
        assert!(decode_source(b"# coding: ascii\n\"\xe9\"\n").is_err());
        assert_eq!(
            decode_source(b"# coding: latin-1-unix\n\"\xe9\"\n").unwrap(),
            "# coding: latin-1-unix\n\"\u{e9}\"\n"
        );
        let error = decode_source(b"x = 1\ny = \"\xe9\"\n").err().unwrap();
        assert_eq!((error.line, error.column), (2, 6));
        assert!(
            decode_source(&[
                0xEF, 0xBB, 0xBF, b'#', b' ', b'c', b'o', b'd', b'i', b'n', b'g', b':', b'l', b'1'
            ])
            .is_err()
        );
    }
}

#[cfg(test)]
mod change_tests {
    use std::path::Path;
    use std::sync::Arc;

    use crate::cache::{
        decode_facts, decode_reads, encode_facts, encode_reads, same_interface, same_reads,
    };

    fn facts(source: &str) -> super::FileFacts {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path: Arc<Path> = Arc::from(directory.path().join("module.py"));
        std::fs::write(&path, source).expect("writes");
        super::analyze_file(&path).expect("parses")
    }

    /// Tell whether the reads and the interface of a file are the same after an edit, as a run with a
    /// cache tells, with the parse before the edit as the cache kept it.
    fn same(before: &str, after: &str) -> (bool, bool) {
        let before = facts(before);
        let kept = decode_facts(&encode_facts(&before)).expect("decodes");
        let kept_reads = decode_reads(&encode_reads(&before.reads)).expect("decodes");
        let after = facts(after);
        (
            same_reads(&kept_reads, &after.reads),
            same_interface(&kept, &after),
        )
    }

    #[test]
    fn comments_change_nothing() {
        let changed = same(
            "def f():\n    return g()\n",
            "# note\n\ndef f():\n    # why\n    return g()\n",
        );
        assert_eq!(changed, (true, true));
    }

    #[test]
    fn a_body_changes_the_reads_only() {
        // Unmatched plain names are discarded, so both calls need a definition in the module.
        let changed = same(
            "def g(): pass\ndef h(): pass\ndef f():\n    g()\n",
            "def g(): pass\ndef h(): pass\ndef f():\n    h()\n",
        );
        assert_eq!(changed, (false, true));
    }

    #[test]
    fn a_definition_changes_the_interface() {
        let changed = same(
            "def f():\n    return g()\n",
            "def f():\n    return g()\n\ndef k():\n    pass\n",
        );
        assert!(!changed.1);
    }

    #[test]
    fn blank_lines_change_nothing() {
        let changed = same(
            "def f():\n    return g()\n",
            "\n\ndef f():\n    return g()\n",
        );
        assert_eq!(changed, (true, true));
    }

    #[test]
    fn an_order_of_imports_or_reads_changes_nothing() {
        // As a tool that sorts the imports does: the names are gathered in sets.
        let names: Vec<String> = (0..40).map(|index| format!("name_{index}")).collect();
        let write = |names: &[String]| {
            let imports: Vec<String> = names
                .iter()
                .map(|name| format!("from package import {name}"))
                .collect();
            let calls: Vec<String> = names
                .iter()
                .map(|name| format!("    {name}.go()"))
                .collect();
            format!(
                "{}\n\n\ndef f():\n{}\n",
                imports.join("\n"),
                calls.join("\n")
            )
        };
        let reversed: Vec<String> = names.iter().rev().cloned().collect();
        assert_eq!(same(&write(&names), &write(&reversed)), (true, true));
    }
}
