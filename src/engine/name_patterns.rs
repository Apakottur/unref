//! The names that a name built when the code runs can stand for, as `getattr(self, f"visit_{kind}")`
//! reads.

use std::sync::Arc;

use rayon::prelude::*;
use ruff_python_ast::name::Name;
use rustc_hash::FxHashSet;

use crate::references::{ImportedRead, LazyReads, ModulePattern, NAME_GAP, Read, Receiver};
use crate::resolver::{imported_name, join};
use crate::sync::Memo;

use super::{Classes, FileId, Project};

/// Replace each name built when the code runs, in the references of the files, by each name of a
/// definition of the project that it matches, as for a read of that name.
///
/// A name read from a class of the project, through `self`, `cls`, `super()` or the class itself,
/// matches only the members of the classes that a read of a literal name would find. A chain of
/// attributes whose name matches none is read up to that name.
///
/// `reads` are the reads of the files of the project, taken out of their facts.
pub(super) fn expand_name_patterns(reads: &mut [LazyReads], project: &Project, classes: &Classes) {
    if !project
        .facts
        .iter()
        .any(|file_facts| file_facts.references.has_name_patterns)
    {
        return;
    }
    let mut by_first: Vec<Vec<&str>> = vec![Vec::new(); 256];
    for definition in &project.definitions {
        let name = definition.name.as_str();
        if let Some(&first) = name.as_bytes().first() {
            by_first[usize::from(first)].push(name);
        }
    }
    let matcher = Matcher {
        by_first,
        found: Memo::default(),
    };
    reads
        .par_iter_mut()
        .enumerate()
        .for_each(|(file, references)| {
            let file = FileId::new(file);
            if !project.facts[file.get()].references.has_name_patterns {
                return;
            }
            let references = references.get_mut();
            let module = &project.names[file.get()].name;
            let reads: Vec<Read> = references
                .reads
                .extract_if(.., |read| {
                    is_pattern(&read.root) || has_pattern(&read.attributes, read.called.as_ref())
                })
                .collect();
            for read in reads {
                let roots = if is_pattern(&read.root) {
                    matcher.matches(&read.root).to_vec()
                } else {
                    vec![read.root.clone()]
                };
                for root in roots {
                    let start = join(module, &root);
                    let chains =
                        matcher.chains(classes, &start, &read.attributes, read.called.as_ref());
                    for (attributes, called) in chains {
                        references.reads.push(Read {
                            root: root.clone(),
                            attributes,
                            called,
                            ..read.clone()
                        });
                    }
                }
            }
            let reads: Vec<ImportedRead> = references
                .imported_reads
                .extract_if(.., |read| {
                    has_pattern(&read.attributes, read.called.as_ref())
                })
                .collect();
            for read in reads {
                let start =
                    imported_name(&project.names[file.get()], &read.binding).unwrap_or_default();
                for (attributes, called) in
                    matcher.chains(classes, &start, &read.attributes, read.called.as_ref())
                {
                    references.imported_reads.push(ImportedRead {
                        attributes,
                        called,
                        ..read.clone()
                    });
                }
            }
            let members: Vec<_> = references
                .members
                .extract_if(.., |(_, _, name)| is_pattern(name))
                .collect();
            for (owner, receiver, name) in members {
                let (Receiver::Own(class) | Receiver::Super(class)) = receiver;
                let is_super = matches!(receiver, Receiver::Super(_));
                let class = project.id(file, class);
                for name in matcher.matches(&name).iter() {
                    if classes
                        .read_from_own(class, name, is_super)
                        .is_some_and(|found| !found.is_empty())
                    {
                        references
                            .members
                            .push((owner, receiver.clone(), name.clone()));
                    }
                }
            }
            let attributes: Vec<_> = references
                .attributes
                .extract_if(.., |(_, name)| is_pattern(name))
                .collect();
            for (owner, name) in attributes {
                let names = matcher.matches(&name);
                references
                    .attributes
                    .extend(names.iter().map(|name| (owner, name.clone())));
            }
            let pattern_reads: Vec<_> = references
                .pattern_reads
                .extract_if(.., |(_, _, name)| is_pattern(name))
                .collect();
            for (owner, pattern, name) in pattern_reads {
                let names = matcher.matches(&name);
                references.pattern_reads.extend(
                    names
                        .iter()
                        .map(|name| (owner, pattern.clone(), name.clone())),
                );
            }
        });
}

fn is_pattern(name: &Name) -> bool {
    name.contains(NAME_GAP)
}

fn has_pattern(attributes: &[Name], called: Option<&Name>) -> bool {
    attributes.iter().chain(called).any(is_pattern)
}

/// The names of the definitions of the project, by their first byte, with the names that each pattern
/// matches. A scan of the names of one byte is much faster than sorting them all.
struct Matcher<'a> {
    by_first: Vec<Vec<&'a str>>,
    found: Memo<Name, Arc<[Name]>>,
}

impl Matcher<'_> {
    /// Get the names of the definitions that a pattern matches.
    fn matches(&self, pattern: &Name) -> Arc<[Name]> {
        if let Some(found) = self.found.get(pattern) {
            return found;
        }
        let parts: Vec<String> = pattern.split(NAME_GAP).map(str::to_string).collect();
        let candidates: &[Vec<&str>] = match parts[0].as_bytes().first() {
            Some(&first) => std::slice::from_ref(&self.by_first[usize::from(first)]),
            None => &self.by_first,
        };
        let names: FxHashSet<&str> = candidates
            .iter()
            .flatten()
            .copied()
            .filter(|name| ModulePattern::matches(&parts, name))
            .collect();
        let found: Arc<[Name]> = names.into_iter().map(Name::new).collect();
        self.found.insert(pattern.clone(), found.clone());
        found
    }

    /// Get the chains of attributes that a chain read from a dotted name stands for, each with the
    /// attribute read from the result of calling it, for each name that each pattern in it matches. A
    /// pattern read from a class of the project matches only the members of the class. A chain is cut
    /// before a pattern that matches no name.
    fn chains(
        &self,
        classes: &Classes,
        start: &str,
        attributes: &[Name],
        called: Option<&Name>,
    ) -> Vec<(Vec<Name>, Option<Name>)> {
        let mut chains = vec![(Vec::new(), None)];
        let mut cut = Vec::new();
        for (index, name) in attributes.iter().chain(called).enumerate() {
            let is_called = index == attributes.len();
            let mut next = Vec::new();
            for (chain, _) in chains {
                let names = if is_pattern(name) {
                    let written = join(start, &chain.join("."));
                    let is_class = classes.is_class(&written);
                    self.matches(name)
                        .iter()
                        .filter(|name| {
                            !is_class
                                || classes
                                    .read_from(&written, name)
                                    .is_some_and(|found| !found.is_empty())
                        })
                        .cloned()
                        .collect()
                } else {
                    vec![name.clone()]
                };
                if names.is_empty() {
                    cut.push((chain.clone(), None));
                }
                for name in names {
                    let mut chain = chain.clone();
                    if is_called {
                        next.push((chain, Some(name)));
                    } else {
                        chain.push(name);
                        next.push((chain, None));
                    }
                }
            }
            chains = next;
        }
        chains.extend(cut);
        chains.sort_unstable();
        chains.dedup();
        chains
    }
}
