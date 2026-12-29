//! What each Python file defines and refers to, found for every file in parallel.

use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, LazyLock};

use rayon::prelude::*;
use regex::bytes::Regex;
use ruff_python_ast::{CmpOp, Expr, ModModule, Stmt};
use ruff_python_parser::Parsed;
use ruff_text_size::Ranged;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use twox_hash::XxHash3_64;

use crate::cache::Cache;
use crate::definitions::{Definition, Kind};
use crate::directives::{Directives, find_directives};
use crate::ignores::IgnoreComment;
use crate::models::{Finding, Rule};
use crate::positions::{SourcePositions, to_u32};
use crate::references::{Binding, Hints, Index, LazyReads, References, walk_module};
use crate::reveals::RevealComment;

/// The encoding declaration of a module (PEP 263), on one of its first two lines.
static CODING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[ \t\x0c]*#.*?coding[:=][ \t]*([-\w.]+)").expect("valid pattern")
});

/// What a Python file defines and refers to.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FileFacts {
    /// Inputs to resolving reads in other files, independent of map iteration order.
    /// Leaves out the positions of the definitions.
    pub interface: Option<u64>,
    /// The definitions of the file.
    pub definitions: Vec<Definition>,
    /// What the file refers to.
    pub references: References,
    /// The reads of the file that only the uses of its code are found from, which are taken once
    /// they are found.
    pub reads: LazyReads,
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

impl FileFacts {
    /// Compare every input except the derived fingerprint and the lines remapped by the caller.
    pub(crate) fn same_except_lines(&self, other: &Self) -> bool {
        let Self {
            interface: _,
            definitions,
            reads,
            references,
            hints,
            ignore_comments,
            ignore_findings,
            reveal_comments,
            reveal_findings,
            lazy,
            is_script,
        } = self;
        definitions.len() == other.definitions.len()
            && definitions.iter().zip(&other.definitions).all(|(a, b)| {
                a.column == b.column
                    && a.content() == b.content()
                    && a.relationships() == b.relationships()
            })
            && reads.same_reads(&other.reads) == Some(true)
            && references == &other.references
            && hints == &other.hints
            && ignore_comments == &other.ignore_comments
            && ignore_findings == &other.ignore_findings
            && reveal_comments == &other.reveal_comments
            && reveal_findings == &other.reveal_findings
            && lazy == &other.lazy
            && is_script == &other.is_script
    }
}

/// Find what each Python file defines and refers to, or a finding for a file that does not parse.
///
/// Each file is analyzed on its own, in the thread pool that the call runs in. With caching
/// enabled, keep the keys of the exact bytes read, in the same order as the files.
pub(crate) fn analyze_files(
    paths: &[Arc<Path>],
    cache: Option<&Cache>,
    keys: &mut Vec<u64>,
) -> Vec<Result<FileFacts, Finding>> {
    let Some(cache) = cache else {
        return paths
            .par_iter()
            .map(|path| analyze_file(path, None))
            .collect();
    };
    // The check for cached findings may already have read and hashed all the sources.
    let hashed = !keys.is_empty();
    keys.resize(paths.len(), 0);
    paths
        .par_iter()
        .zip(keys.par_iter_mut())
        .map(|(path, key)| {
            if hashed && let Some(facts) = cache.facts(path, *key) {
                return Ok(facts);
            }
            analyze_file(path, Some((cache, key)))
        })
        .collect()
}

/// Find what a Python file defines and refers to, or a finding if it cannot be read or does not parse.
pub(crate) fn analyze_file(
    path: &Path,
    cache: Option<(&Cache, &mut u64)>,
) -> Result<FileFacts, Finding> {
    let syntax_error = |line: u32, column: u32, name: String| {
        Finding::new(path.to_path_buf(), line, column, Rule::InvalidSyntax, name)
    };
    // A file that cannot be read, such as a given path that does not exist, has its own code,
    // `io-error`. A file that is read but cannot be decoded is a syntax error, as in Python.
    let io_error = |error: std::io::Error| Finding {
        code: Rule::IoError,
        ..syntax_error(1, 1, error.to_string())
    };
    let (bytes, cache) = match cache {
        None => (std::fs::read(path).map_err(io_error)?, None),
        Some((cache, key)) => {
            let (contents, bytes) = cache.contents.hash(path).map_err(io_error)?;
            *key = cache.source_key(path, contents);
            if let Some(facts) = cache.facts(path, *key) {
                return Ok(facts);
            }
            // The facts were not kept. The file can have changed since, so its key is that of what is read.
            let bytes = if let Some(bytes) = bytes {
                bytes
            } else {
                let bytes = std::fs::read(path).map_err(io_error)?;
                *key = cache.source_key(path, XxHash3_64::oneshot(&bytes));
                bytes
            };
            (bytes, Some((cache, *key)))
        }
    };

    let text = decode_source(&bytes)
        .map_err(|error| syntax_error(error.line, error.column, error.message))?;
    let positions = SourcePositions::new(&text);
    let parsed = ruff_python_parser::parse_module(&text).map_err(|error| {
        let (line, column) = positions.line_column(error.location.start());
        let (end_line, end_column) = positions.line_column(error.location.end());
        syntax_error(line, column, error.error.to_string()).ending_at(end_line, end_column)
    })?;

    let (definitions, mut references, hints) = walk_module(parsed.syntax(), &positions, false);
    let reads = references.take_reads();
    let Directives {
        ignore_comments,
        ignore_findings,
        reveal_comments,
        reveal_findings,
    } = find_directives(&text, parsed.tokens(), &positions, path);
    let lazy = Arc::new(lazy_imports(&parsed, &positions, &definitions, &references));
    let interface = cache.map(|_| interface(&definitions, &references, &lazy));
    let facts = FileFacts {
        interface,
        definitions,
        references,
        reads: LazyReads::Decoded(Box::new(reads)),
        hints,
        ignore_comments,
        ignore_findings,
        reveal_comments,
        reveal_findings,
        lazy,
        is_script: is_script(parsed.syntax()),
    };
    if let Some((cache, key)) = cache {
        cache.keep(path, key, &facts);
    }
    Ok(facts)
}

/// Hash what the reads of other files are resolved from. No read is resolved from the position of a
/// definition, so an edit that only moves definitions keeps the hash.
fn interface(
    definitions: &[Definition],
    references: &References,
    lazy: &FxHashMap<String, Vec<Binding>>,
) -> u64 {
    let mut hash = XxHash3_64::new();
    definitions.len().hash(&mut hash);
    for definition in definitions {
        definition.content().hash(&mut hash);
        definition.relationships().hash(&mut hash);
    }
    references.hash(&mut hash);
    crate::references::unordered_hash(lazy.iter()).hash(&mut hash);
    hash.finish()
}

/// What a module outside the project defines and imports, which its symbols are made of.
pub(crate) struct ModuleFacts {
    pub(crate) definitions: Vec<Definition>,
    pub(crate) references: References,
    pub(crate) lazy: Arc<FxHashMap<String, Vec<Binding>>>,
}

/// Find what a module outside the project defines and imports, or None if it does not parse.
/// Its reads, hints and comments are not looked for, since its code is not checked.
pub(crate) fn analyze_symbols(bytes: &[u8]) -> Option<ModuleFacts> {
    let text = decode_source(bytes).ok()?;
    let positions = SourcePositions::new(&text);
    let parsed = ruff_python_parser::parse_module(&text).ok()?;
    let (definitions, references, _) = walk_module(parsed.syntax(), &positions, true);
    let lazy = Arc::new(lazy_imports(&parsed, &positions, &definitions, &references));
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
        definitions.iter().position(|definition| {
            definition.kind == Kind::Function
                && definition.line == line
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
    use super::{FileFacts, analyze_file, decode_source, interface};
    use crate::references::{Binding, Index, LazyReads};
    use rustc_hash::{FxHashMap, FxHashSet};
    use std::sync::Arc;

    fn facts() -> FileFacts {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "class Example:\n    field: int = 1\n    def method(self):\n        return first + second\n").unwrap();
        analyze_file(file.path(), None).unwrap()
    }

    fn fingerprint(facts: &FileFacts) -> u64 {
        interface(&facts.definitions, &facts.references, &facts.lazy)
    }

    #[test]
    fn collection_order_is_not_identity() {
        let mut a = facts();
        let mut b = facts();
        // Different capacities and insertion orders exercise storage order, including nested maps.
        for (facts, reverse, capacity) in [(&mut a, false, 32), (&mut b, true, 256)] {
            let mut bindings =
                FxHashMap::with_capacity_and_hasher(capacity, rustc_hash::FxBuildHasher);
            let mut dotted_imports =
                FxHashSet::with_capacity_and_hasher(capacity, rustc_hash::FxBuildHasher);
            for i in 0..32 {
                let i = if reverse { 31 - i } else { i };
                bindings.insert(format!("name_{i}"), Vec::new());
                dotted_imports.insert((
                    None,
                    Binding {
                        module: Some(format!("package.module_{i}").into()),
                        level: 0,
                        name: None,
                    },
                ));
                facts
                    .references
                    .aliases
                    .insert(format!("alias_{i}"), vec![format!("target_{i}")]);
            }
            facts.references.dotted_imports = dotted_imports;
            facts.references.bindings = Arc::new(bindings.clone());
            facts
                .references
                .local_bindings
                .insert(Index::new(0), bindings.clone());
            facts.lazy = Arc::new(bindings);
        }
        b.reads.get_mut().reads.reverse();
        assert_ne!(
            postcard::to_allocvec(&a).unwrap(),
            postcard::to_allocvec(&b).unwrap()
        );
        assert!(a.same_except_lines(&b));
        assert_eq!(fingerprint(&a), fingerprint(&b));
        let restored: FileFacts =
            postcard::from_bytes(&postcard::to_allocvec(&b).unwrap()).unwrap();
        assert!(a.same_except_lines(&restored));
        assert_eq!(fingerprint(&a), fingerprint(&restored));
        b.references
            .local_bindings
            .get_mut(&Index::new(0))
            .unwrap()
            .remove("name_0");
        assert!(!a.same_except_lines(&b));
        assert_ne!(fingerprint(&a), fingerprint(&b));
    }

    #[test]
    fn dotted_imports_affect_interface() {
        let mut facts = facts();
        let mut fingerprints = FxHashSet::from_iter([fingerprint(&facts)]);
        // The module and its owner matter even if all other reference inputs stay the same.
        for (owner, module) in [
            (None, "package.first"),
            (None, "package.second"),
            (Some(Index::new(2)), "package.second"),
        ] {
            facts.references.dotted_imports = FxHashSet::from_iter([(
                owner,
                Binding {
                    module: Some(module.into()),
                    level: 0,
                    name: None,
                },
            )]);
            assert!(fingerprints.insert(fingerprint(&facts)));
        }
    }

    #[test]
    fn positions_and_relationships_have_distinct_roles() {
        let a = facts();
        let mut b = facts();
        b.definitions[1].line += 10;
        assert!(a.same_except_lines(&b));
        assert_eq!(fingerprint(&a), fingerprint(&b));
        b.definitions[1].column += 1;
        assert!(!a.same_except_lines(&b));
        assert_eq!(fingerprint(&a), fingerprint(&b));
        b.definitions[1].class = None;
        assert_eq!(a.definitions[1].content(), b.definitions[1].content());
        assert_ne!(fingerprint(&a), fingerprint(&b));
        b.definitions.swap(0, 1);
        assert!(!a.same_except_lines(&b));
        assert_ne!(fingerprint(&a), fingerprint(&b));
    }

    #[test]
    fn all_definition_content_is_compared() {
        let original = facts();
        let definition = &original.definitions[1];
        let value = serde_json::to_value(definition).unwrap();
        // Every content field, including assignment details, must affect the borrowed view.
        for (field, replacement) in [
            ("kind", serde_json::json!("Function")),
            ("name", serde_json::json!("other")),
            ("qualified_name", serde_json::json!("Other.field")),
            ("decorators", serde_json::json!(["registered"])),
            ("bases", serde_json::json!(["Base"])),
            ("other_bases", serde_json::json!(true)),
            ("metaclass", serde_json::json!("Meta")),
            ("unpacked", serde_json::json!(true)),
            ("assignment", serde_json::json!(null)),
        ] {
            let mut changed = value.clone();
            changed[field] = replacement;
            let changed: crate::definitions::Definition = serde_json::from_value(changed).unwrap();
            assert_ne!(definition.content(), changed.content(), "{field}");
        }
    }

    #[test]
    fn invalid_reads_are_a_cache_miss() {
        let a = facts();
        let mut b = facts();
        b.reads = LazyReads::Encoded(vec![255]);
        assert!(!a.same_except_lines(&b));
    }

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
