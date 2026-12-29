//! The findings of the `# unref: reveal` comments, which tell why the definitions of their line count
//! as used: what reads each of them, where, and the chain of reads that leads from the reader to a
//! root.

use std::cell::RefCell;
use std::path::Path;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::frameworks::FrameworkRules;
use crate::models::{Finding, Rule, fnmatch};

use super::graph::{Read, ReadKind, Reason};
use super::occurrences::{Occurrence, Spelling, occurrences};
use super::roots::Root;
use super::{CodeId, DefinitionId, FileId, Graph, Project};

/// The most usages that a revealed definition shows.
const MAX_USAGES: usize = 5;

/// What tells why the definitions of a project are used, once the graph has used them.
pub(super) struct Revealer<'a> {
    project: &'a Project,
    graph: &'a Graph<'a>,
    used: &'a [bool],
    rules: &'a FrameworkRules<'a>,
    /// The definitions that count as used whatever references them, each with why.
    roots: FxHashMap<DefinitionId, Root>,
    /// The definitions that an ignore comment makes used.
    ignored: FxHashSet<DefinitionId>,
    /// Where the names of each file read again are written.
    occurrences: RefCell<FxHashMap<FileId, Vec<Occurrence>>>,
}

/// A usage of a revealed definition.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Usage {
    /// Why it is a root, or how it is used other than by a read, shown before the reads.
    Note(String),
    /// It implements an abstract method that is used.
    Implements(DefinitionId),
    /// A read of it, by the file, line and column of the read, with what is read and its reader.
    Read {
        path: String,
        line: u32,
        column: u32,
        what: String,
        code: CodeId,
    },
}

/// Where a read is written, and how it is shown.
struct Located {
    line: u32,
    column: u32,
    what: String,
}

impl<'a> Revealer<'a> {
    pub(super) fn new(
        project: &'a Project,
        graph: &'a Graph<'a>,
        used: &'a [bool],
        rules: &'a FrameworkRules<'a>,
        roots: &[(DefinitionId, Root)],
        ignored: &[DefinitionId],
    ) -> Self {
        Self {
            project,
            graph,
            used,
            rules,
            roots: roots.iter().copied().collect(),
            ignored: ignored.iter().copied().collect(),
            occurrences: RefCell::default(),
        }
    }

    /// Tell why a used definition is used: the detail after its name and the lines under it.
    fn explain(&self, id: DefinitionId) -> (String, Vec<String>) {
        let mut usages = self.usages(id);
        usages.sort();
        usages.dedup();
        let detail = if usages.len() > MAX_USAGES {
            format!("is used, showing {MAX_USAGES} of {}:", usages.len())
        } else {
            "is used:".to_string()
        };
        let mut notes = Vec::new();
        for usage in usages.iter().take(MAX_USAGES) {
            match usage {
                Usage::Note(text) => notes.push(text.clone()),
                Usage::Implements(method) => {
                    notes.push(format!(
                        "implements '{}'",
                        self.project.definitions[method.get()].qualified_name
                    ));
                    notes.extend(self.chain(*method));
                }
                Usage::Read {
                    path,
                    line,
                    column,
                    what,
                    code,
                } => {
                    notes.push(format!(
                        "{path}:{line}:{column}  {what} in {}",
                        self.reader(*code)
                    ));
                    if let Some(function) = self.function_of(*code) {
                        notes.extend(self.chain(function));
                    }
                }
            }
        }
        (detail, notes)
    }

    /// Find the usages of a used definition: why it is a root, and each read of it in the code of a
    /// module or of a used function.
    fn usages(&self, id: DefinitionId) -> Vec<Usage> {
        let project = self.project;
        let mut usages = Vec::new();
        if let Some(root) = self.root(id) {
            usages.push(Usage::Note(root));
        }
        usages.extend(
            self.graph
                .implemented(id, self.used)
                .into_iter()
                .map(Usage::Implements),
        );
        let functions = (0..project.definitions.len())
            .map(DefinitionId::new)
            .filter(|&function| {
                self.used[function.get()] && project.definitions[function.get()].kind.is_function()
            })
            .map(|function| project.function_code(function));
        for code in (0..project.files.len())
            .map(FileId::new)
            .map(|file| project.module_code(file))
            .chain(functions)
        {
            for read in self.graph.reads_of(code, id) {
                let file = self.file_of(code);
                let path = project.files[file.get()].display().to_string();
                for located in self.locate(code, &read, id) {
                    usages.push(Usage::Read {
                        path: path.clone(),
                        line: located.line,
                        column: located.column,
                        what: located.what,
                        code,
                    });
                }
            }
        }
        if usages.is_empty() {
            usages.push(Usage::Note(self.shared(id)));
        }
        usages
    }

    /// Follow what first made a function used back to a root, as the lines under a usage that it reads
    /// in.
    fn chain(&self, mut function: DefinitionId) -> Vec<String> {
        let project = self.project;
        let mut lines = Vec::new();
        let mut seen = FxHashSet::default();
        while seen.insert(function) {
            if let Some(root) = self.root(function) {
                lines.push(format!("  <- {root}"));
                break;
            }
            match self.graph.reason(function) {
                Some(Reason::Code(code)) => {
                    let file = self.file_of(code);
                    let path = project.files[file.get()].display();
                    let located = self
                        .graph
                        .reads_of(code, function)
                        .iter()
                        .find_map(|read| self.locate(code, read, function).into_iter().next());
                    let line = match located {
                        Some(located) => format!(
                            "  <- {} at {path}:{}:{} in {}",
                            located.what,
                            located.line,
                            located.column,
                            self.reader(code)
                        ),
                        None => format!("  <- read in {}", self.reader(code)),
                    };
                    lines.push(line);
                    match self.function_of(code) {
                        Some(reader) => function = reader,
                        None => break,
                    }
                }
                Some(Reason::Implements(method)) => {
                    lines.push(format!(
                        "  <- implements '{}'",
                        project.definitions[method.get()].qualified_name
                    ));
                    function = method;
                }
                Some(Reason::Root) => break,
                None => {
                    lines.push(format!("  <- {}", self.shared(function)));
                    break;
                }
            }
        }
        lines
    }

    /// Tell why a definition is a root, if it is one, naming the framework that uses it.
    fn root(&self, id: DefinitionId) -> Option<String> {
        let label = match self.roots.get(&id) {
            Some(Root::Framework) => {
                let file = self.project.definition_files[id.get()];
                let user = self
                    .rules
                    .user(&self.project.definitions[id.get()], file.get());
                user.map_or(Root::Framework.label(), |framework| framework.name())
            }
            Some(root) => root.label(),
            None if self.ignored.contains(&id) => "ignore comment",
            None => return None,
        };
        Some(format!("root: {label}"))
    }

    /// Find where a read of a definition is written in the code that reads it: the names and
    /// attributes of its name, or else the imports of it, or else the strings and f-strings that it
    /// matches, as a name that is built when the code runs. A read that is not found is shown at the
    /// reader.
    fn locate(&self, code: CodeId, read: &Read, id: DefinitionId) -> Vec<Located> {
        let project = self.project;
        let definition = &project.definitions[id.get()];
        let file = self.file_of(code);
        let owner = self
            .function_of(code)
            .map(|function| project.local_index(function));
        let what = describe(read);
        let name = match read.kind {
            ReadKind::Star => "*",
            ReadKind::Module => read.text.rsplit('.').next().unwrap_or(&read.text),
            ReadKind::Object => read.text.split('.').next().unwrap_or(&read.text),
            ReadKind::Member => &definition.name,
            _ => &read.text,
        };
        let mut cache = self.occurrences.borrow_mut();
        let written = cache.entry(file).or_insert_with(|| {
            occurrences(&project.files[file.get()], project.file_definitions(file))
        });
        let in_code = || written.iter().filter(|found| found.owner == owner);
        let at = |found: &Occurrence, what: String| Located {
            line: found.line,
            column: found.column,
            what,
        };
        let spelled = |spelling: Spelling| -> Vec<Located> {
            in_code()
                .filter(|found| found.spelling == spelling && found.text == name)
                .map(|found| at(found, what.clone()))
                .collect()
        };
        let mut located = match read.kind {
            ReadKind::Key => spelled(Spelling::String),
            ReadKind::Star => spelled(Spelling::Import),
            _ => spelled(Spelling::Identifier),
        };
        if located.is_empty() {
            located = spelled(Spelling::Import);
        }
        if located.is_empty() {
            located = in_code()
                .filter_map(|found| match found.spelling {
                    Spelling::String if found.text == name => Some(at(found, what.clone())),
                    Spelling::Pattern if found.text != "*" && fnmatch(name, &found.text) => {
                        Some(at(found, format!("name pattern '{}'", found.text)))
                    }
                    _ => None,
                })
                .collect();
        }
        if located.is_empty() {
            let (line, column) = match self.function_of(code) {
                Some(function) => (
                    project.definitions[function.get()].line,
                    project.definitions[function.get()].column,
                ),
                None => (1, 1),
            };
            located.push(Located { line, column, what });
        }
        located
    }

    /// Tell how a definition that nothing reads is used: it shares its use with the other definitions
    /// of an overloaded function, or with the same definition of a file that has another path.
    fn shared(&self, id: DefinitionId) -> String {
        let project = self.project;
        let definition = &project.definitions[id.get()];
        let file = project.definition_files[id.get()];
        let overloaded = definition.kind.is_function()
            && project.ids_of_file(file).any(|other| {
                other != id
                    && project.definitions[other.get()].qualified_name == definition.qualified_name
            });
        if overloaded {
            "shared with the other definitions of the overloaded function".to_string()
        } else {
            "shared with the same file under another path".to_string()
        }
    }

    /// The file of a code.
    fn file_of(&self, code: CodeId) -> FileId {
        self.project.file_of_code(code)
    }

    fn function_of(&self, code: CodeId) -> Option<DefinitionId> {
        self.project.function_of(code)
    }

    /// The code of a module or function as a reader.
    fn reader(&self, code: CodeId) -> String {
        match self.function_of(code) {
            Some(function) => self.project.definitions[function.get()]
                .qualified_name
                .clone(),
            None => "module code".to_string(),
        }
    }
}

/// Show what a read reads.
fn describe(read: &Read) -> String {
    let text = &read.text;
    match read.kind {
        ReadKind::Name => format!("name '{text}'"),
        ReadKind::Attribute => format!("attribute '.{text}'"),
        ReadKind::Member => format!("member '{text}'"),
        ReadKind::Key => format!("key '{text}'"),
        ReadKind::Object => format!("enum '{text}' read whole"),
        ReadKind::Pattern => format!("name '{text}' of the modules imported by a pattern"),
        ReadKind::Star => format!("star import of '{text}'"),
        ReadKind::Module => format!("module '{text}' passed on"),
    }
}

/// Make the findings of the reveal comments of a file: one for each definition on the line of a
/// comment, and one for a comment with no definition on its line, along with those about the comments
/// that do not parse.
pub(super) fn reveal_findings(
    project: &Project,
    revealer: Option<&Revealer>,
    path: &Path,
    file: FileId,
    used: &[bool],
    is_transitive: &FxHashSet<DefinitionId>,
) -> Vec<Finding> {
    let file_facts = &project.facts[file.get()];
    let mut findings = file_facts.reveal_findings.clone();
    for comment in &file_facts.reveal_comments {
        let on_line: Vec<DefinitionId> = project
            .ids_of_file(file)
            .filter(|id| project.definitions[id.get()].line == comment.line)
            .collect();
        if on_line.is_empty() {
            findings.push(Finding::new(
                path.to_path_buf(),
                comment.line,
                comment.column,
                Rule::RevealedUsage,
                "no definition on this line".to_string(),
            ));
        }
        for id in on_line {
            let definition = &project.definitions[id.get()];
            let mut finding = Finding::new(
                path.to_path_buf(),
                definition.line,
                definition.column,
                Rule::RevealedUsage,
                definition.qualified_name.clone(),
            )
            .spanning(definition.name.chars().count());
            if used[id.get()] {
                if let Some(revealer) = revealer {
                    (finding.detail, finding.notes) = revealer.explain(id);
                }
            } else if is_transitive.contains(&id) {
                finding.detail = "is unused, only reached from unused code".to_string();
            } else {
                finding.detail = "is unused".to_string();
            }
            findings.push(finding);
        }
    }
    findings
}
