//! The names that a name built when the code runs can stand for, as `getattr(self, f"visit_{kind}")`
//! reads.

use ruff_python_ast::name::Name;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::files::FileFacts;
use crate::references::{ImportedRead, ModulePattern, NAME_GAP, Read, Receiver};
use crate::resolver::{imported_name, join};

use super::{Classes, Project};

/// Replace each name built when the code runs, in the references of the files, by each name of a
/// definition of the project that it matches, as for a read of that name.
///
/// A name read from a class of the project, through `self`, `cls`, `super()` or the class itself,
/// matches only the members of the classes that a read of a literal name would find. A chain of
/// attributes whose name matches none is read up to that name.
///
/// `facts` are the facts of the files of the project, taken out of it.
pub(super) fn expand_name_patterns(facts: &mut [FileFacts], project: &Project, classes: &Classes) {
    let mut names: Vec<&str> = project
        .definitions
        .iter()
        .map(|definition| definition.name.as_str())
        .collect::<FxHashSet<_>>()
        .into_iter()
        .collect();
    names.sort_unstable();
    let mut matcher = Matcher {
        names,
        found: FxHashMap::default(),
    };
    for (file, file_facts) in facts.iter_mut().enumerate() {
        let references = &mut file_facts.references;
        let module = &project.names[file].name;
        let read_has_pattern = |read: &Read| {
            is_pattern(&read.root) || has_pattern(&read.attributes, read.called.as_ref())
        };
        if references.reads.iter().any(read_has_pattern) {
            let reads = std::mem::take(&mut references.reads);
            for read in reads {
                if !read_has_pattern(&read) {
                    references.reads.insert(read);
                    continue;
                }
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
                        references.reads.insert(Read {
                            root: root.clone(),
                            attributes,
                            called,
                            ..read.clone()
                        });
                    }
                }
            }
        }
        let imported_has_pattern =
            |read: &ImportedRead| has_pattern(&read.attributes, read.called.as_ref());
        if references.imported_reads.iter().any(imported_has_pattern) {
            let reads = std::mem::take(&mut references.imported_reads);
            for read in reads {
                if !imported_has_pattern(&read) {
                    references.imported_reads.insert(read);
                    continue;
                }
                let start = imported_name(&project.names[file], &read.binding).unwrap_or_default();
                for (attributes, called) in
                    matcher.chains(classes, &start, &read.attributes, read.called.as_ref())
                {
                    references.imported_reads.insert(ImportedRead {
                        attributes,
                        called,
                        ..read.clone()
                    });
                }
            }
        }
        if references
            .members
            .iter()
            .any(|(_, _, name)| is_pattern(name))
        {
            let first = project.first_definition[file];
            references.members = std::mem::take(&mut references.members)
                .into_iter()
                .flat_map(|(owner, receiver, name)| {
                    if !is_pattern(&name) {
                        return vec![(owner, receiver, name)];
                    }
                    let (Receiver::Own(class) | Receiver::Super(class)) = receiver;
                    let is_super = matches!(receiver, Receiver::Super(_));
                    let class = first + class.get();
                    matcher
                        .matches(&name)
                        .iter()
                        .filter(|name| {
                            classes
                                .read_from_own(class, name, is_super)
                                .is_some_and(|found| !found.is_empty())
                        })
                        .map(|name| (owner, receiver.clone(), name.clone()))
                        .collect()
                })
                .collect();
        }
        if references
            .attributes
            .iter()
            .any(|(_, name)| is_pattern(name))
        {
            references.attributes = std::mem::take(&mut references.attributes)
                .into_iter()
                .flat_map(|(owner, name)| {
                    matcher
                        .expand(name)
                        .into_iter()
                        .map(move |name| (owner, name))
                })
                .collect();
        }
        if references
            .pattern_reads
            .iter()
            .any(|(_, _, name)| is_pattern(name))
        {
            references.pattern_reads = std::mem::take(&mut references.pattern_reads)
                .into_iter()
                .flat_map(|(owner, pattern, name)| {
                    matcher
                        .expand(name)
                        .into_iter()
                        .map(move |name| (owner, pattern.clone(), name))
                })
                .collect();
        }
    }
}

fn is_pattern(name: &Name) -> bool {
    name.contains(NAME_GAP)
}

fn has_pattern(attributes: &[Name], called: Option<&Name>) -> bool {
    attributes.iter().chain(called).any(is_pattern)
}

/// The names of the definitions of the project, sorted, with the names that each pattern matches.
struct Matcher<'a> {
    names: Vec<&'a str>,
    found: FxHashMap<Name, Vec<Name>>,
}

impl Matcher<'_> {
    /// Get the names of the definitions that a pattern matches.
    fn matches(&mut self, pattern: &Name) -> &[Name] {
        let names = &self.names;
        self.found.entry(pattern.clone()).or_insert_with(|| {
            let parts: Vec<String> = pattern.split(NAME_GAP).map(str::to_string).collect();
            // The names that start with the first part are next to each other.
            let start = names.partition_point(|name| *name < parts[0].as_str());
            names[start..]
                .iter()
                .take_while(|name| name.starts_with(parts[0].as_str()))
                .filter(|name| ModulePattern::matches(&parts, name))
                .map(Name::new)
                .collect()
        })
    }

    /// Get the names that a name stands for: itself, or those that it matches if it is a pattern.
    fn expand(&mut self, name: Name) -> Vec<Name> {
        if is_pattern(&name) {
            self.matches(&name).to_vec()
        } else {
            vec![name]
        }
    }

    /// Get the chains of attributes that a chain read from a dotted name stands for, each with the
    /// attribute read from the result of calling it, for each name that each pattern in it matches. A
    /// pattern read from a class of the project matches only the members of the class. A chain is cut
    /// before a pattern that matches no name.
    fn chains(
        &mut self,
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
