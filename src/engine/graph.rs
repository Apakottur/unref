//! What the definitions of a project use, followed from the code of the modules.

use std::collections::VecDeque;

use rayon::prelude::*;
use ruff_python_ast::name::Name;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::definitions::Definition;
use crate::references::Binding;
use crate::resolver::join;

use super::class_members::{MemberId, Members};
use super::ids::GroupId;
use super::uses::{ExtraUses, imported_names};
use super::{AllUses, Classes, CodeId, DefinitionId, FileId, Project, Uses};

/// The definitions of a project and what the code of each module and function uses.
///
/// The code of a module runs when it is imported, and the code of a function only when it is called.
/// So a function that is unused uses nothing.
pub(super) struct Graph<'a> {
    project: &'a Project,
    uses: &'a AllUses,
    /// The fields of the TypedDicts and the members of the enums, which are read together.
    groups: Groups,
    /// The groups that each uses reads, by the position of the uses.
    read_groups: Lists<GroupId>,
    /// The definitions of each module itself, by its file and their name.
    by_name: Vec<FxHashMap<Name, Vec<DefinitionId>>>,
    /// The definitions that the names in each uses stand for, by the position of the uses.
    read_by_name: Lists<DefinitionId>,
    /// The names in each uses that are read as attributes and that a definition has, by the position
    /// of the uses.
    read_as_attribute: Lists<MemberId>,
    /// The names of each module, as `by_name` holds them, for the modules that are read as objects.
    module_names: FxHashMap<FileId, Vec<(MemberId, DefinitionId)>>,
    /// The definitions that `by_name` holds, by their name only, for the names read from a module
    /// that is imported by a string.
    module_level: FxHashMap<Name, Vec<DefinitionId>>,
    /// The members of the classes, and the names of `module_names`.
    members: Members,
    public: FxHashMap<FileId, Vec<DefinitionId>>,
    /// The implementations of each abstract method, each with the definition of its class. An
    /// implementation is used once both the abstract method and its class are.
    implementations: FxHashMap<DefinitionId, Vec<(DefinitionId, DefinitionId)>>,
    /// The implementations of used abstract methods, each with its abstract method, by the class that
    /// is not used yet.
    waiting: FxHashMap<DefinitionId, Vec<(DefinitionId, DefinitionId)>>,
    /// What is used so far, and the code that is left to follow, in the order it is found. A code is
    /// left to follow once: a module at the start, and a function when it is first used.
    used: Vec<bool>,
    pending: VecDeque<CodeId>,
    seen: Seen,
    /// What first made each definition used, kept only to reveal it. The code is followed in the order
    /// it is found, so the reasons lead back to a root by a shortest chain.
    reasons: Option<Vec<Option<Reason>>>,
    /// The project files that the code of each module and function imports, with their packages.
    imports: FxHashMap<CodeId, Vec<FileId>>,
    /// Whether the code of each module is followed already.
    live: Vec<bool>,
    /// The roots that only count once their module is followed, by their file.
    deferred: FxHashMap<FileId, Vec<DefinitionId>>,
}

/// The modules whose code runs, when only those reached from the roots by imports count.
pub(super) struct Reachable {
    /// The files whose code runs whatever imports them.
    pub(super) roots: Vec<FileId>,
    /// The roots that only count once their module is followed, by their file.
    pub(super) deferred: FxHashMap<FileId, Vec<DefinitionId>>,
}

/// What first made a definition used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reason {
    /// It is a root of the call that used it.
    Root,
    /// The code of a module or function reads it.
    Code(CodeId),
    /// It implements an abstract method, given by its id, that is used, in a class that is used.
    Implements(DefinitionId),
}

/// A read, in the code of a module or function, that can stand for a definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Read {
    pub(super) kind: ReadKind,
    /// The name that is read, as the kind shows it.
    pub(super) text: String,
}

/// How a code reads a definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReadKind {
    /// A name of a module, by its name or imported.
    Name,
    /// An attribute of an object that is not known, matched by its name only.
    Attribute,
    /// A member found through its class, such as `self.name`, or a definition read exactly.
    Member,
    /// A string key of a mapping, for a field of a TypedDict.
    Key,
    /// An enum read as a whole.
    Object,
    /// A name read from the modules whose names match a pattern.
    Pattern,
    /// A star import of the module.
    Star,
    /// The module passed on as an object, whose names are read as attributes.
    Module,
}

/// The definitions that one read uses together: the fields of the TypedDicts with the name of a key,
/// and the members of an enum that is read as a whole.
struct Groups {
    /// The fields of each key.
    keys: FxHashMap<String, GroupId>,
    /// The members of each enum of the project, by its file and its name in the module, with their
    /// names.
    enums: FxHashMap<(FileId, String), (GroupId, FxHashSet<String>)>,
    definitions: Vec<Vec<DefinitionId>>,
}

impl Groups {
    fn new(project: &Project, classes: &Classes) -> Self {
        let mut definitions: Vec<Vec<DefinitionId>> = Vec::new();
        let mut keys: FxHashMap<String, GroupId> = FxHashMap::default();
        for &id in classes.typed_dicts().flat_map(|(_, fields)| fields) {
            let name = project.definitions[id.get()].name.clone();
            let group = *keys.entry(name).or_insert_with(|| {
                definitions.push(Vec::new());
                GroupId::new(definitions.len() - 1)
            });
            definitions[group.get()].push(id);
        }
        for fields in &mut definitions {
            fields.sort_unstable();
        }
        let enums = classes
            .enums()
            .map(|(class, members)| {
                let names = members
                    .iter()
                    .map(|id| project.definitions[id.get()].name.clone())
                    .collect();
                let key = (
                    project.definition_files[class.get()],
                    project.definitions[class.get()].qualified_name.clone(),
                );
                definitions.push(members.to_vec());
                (key, (GroupId::new(definitions.len() - 1), names))
            })
            .collect();
        Self {
            keys,
            enums,
            definitions,
        }
    }

    /// The number of groups.
    fn len(&self) -> usize {
        self.definitions.len()
    }

    /// Get the definitions of a group.
    fn of(&self, group: GroupId) -> &[DefinitionId] {
        &self.definitions[group.get()]
    }

    /// Get the fields that a key reads.
    fn key(&self, key: &str) -> Option<GroupId> {
        self.keys.get(key).copied()
    }

    /// Find the enums that an object read uses as a whole.
    ///
    /// A member read as an attribute, as in `Color.RED`, is used by its name. Any other read of an enum,
    /// such as `Color(value)`, `list(Color)`, `Color.parse(text)` or an annotation, can reach any
    /// member, so it uses them all.
    fn enums_read(&self, file: FileId, parts: &[Name]) -> impl Iterator<Item = GroupId> {
        (1..=parts.len()).filter_map(move |index| {
            let (group, names) = self.enums.get(&(file, parts[..index].join(".")))?;
            (index == parts.len() || !names.contains(parts[index].as_str())).then_some(*group)
        })
    }

    /// Add the groups that a code reads.
    fn read_by(&self, uses: &ExtraUses, found: &mut Vec<GroupId>) {
        found.extend(uses.keys.iter().filter_map(|key| self.key(key)));
        for (file, parts) in &uses.objects {
            found.extend(self.enums_read(*file, parts));
        }
    }
}

/// A list for each uses, by the position of the uses. They follow each other in one allocation, as
/// the graph reads a short list of most of the uses, and in an order of its own.
struct Lists<T> {
    items: Vec<T>,
    /// Where the list of each position ends.
    ends: Vec<usize>,
}

impl<T: Copy + Send> Lists<T> {
    /// Make the list of each uses, on every thread.
    fn new(uses: &AllUses, add: impl Fn(&Uses, &mut Vec<T>) + Sync) -> Self {
        let chunks: Vec<(Vec<T>, Vec<usize>)> = uses
            .all()
            .par_chunks(1024)
            .map(|chunk| {
                let mut items = Vec::new();
                let ends = chunk.iter().map(|uses| {
                    add(uses, &mut items);
                    items.len()
                });
                let ends = ends.collect();
                (items, ends)
            })
            .collect();
        let mut items = Vec::with_capacity(chunks.iter().map(|(items, _)| items.len()).sum());
        let mut ends = Vec::with_capacity(uses.all().len());
        for (chunk, chunk_ends) in chunks {
            ends.extend(chunk_ends.into_iter().map(|end| items.len() + end));
            items.extend(chunk);
        }
        Self { items, ends }
    }

    fn get(&self, position: usize) -> &[T] {
        let start = position
            .checked_sub(1)
            .map_or(0, |before| self.ends[before]);
        &self.items[start..self.ends[position]]
    }
}

/// What the uses of the code followed so far read, so that each is looked up once.
#[derive(Default)]
struct Seen {
    /// Whether each name of the members is read.
    attributes: Vec<bool>,
    /// Whether each group is read.
    groups: Vec<bool>,
    stars: FxHashSet<FileId>,
    patterns: FxHashSet<(Vec<String>, Name)>,
    escaped: FxHashSet<FileId>,
    /// The names of the modules read as objects, which any read of an attribute can stand for.
    loose: FxHashMap<MemberId, Vec<DefinitionId>>,
}

/// The definitions that are found and that have a position, by their positions. A name that is read
/// as an attribute finds every definition with the name, and few of them have one.
struct Kept<'a> {
    position: &'a [Option<usize>],
    found: Vec<usize>,
}

impl Extend<DefinitionId> for Kept<'_> {
    fn extend<T: IntoIterator<Item = DefinitionId>>(&mut self, ids: T) {
        self.found
            .extend(ids.into_iter().filter_map(|id| self.position[id.get()]));
    }
}

impl<'a> Graph<'a> {
    /// Make the graph of a project, which keeps what first made each definition used if `track` is set.
    pub(super) fn new(
        project: &'a Project,
        uses: &'a AllUses,
        classes: Classes,
        track: bool,
        reachable: Option<Reachable>,
    ) -> Self {
        // Only a few modules are passed on as objects or star imported, and few names are
        // read through a module pattern. Index just those, even for code not yet reached.
        let mut escaped = FxHashSet::default();
        let mut star_imports = FxHashSet::default();
        let mut patterns = FxHashSet::default();
        for code in uses.extra() {
            escaped.extend(code.escaped.iter().copied());
            star_imports.extend(code.stars.iter().copied());
            patterns.extend(code.patterns.iter().map(|(_, name)| name));
        }
        let by_name: Vec<FxHashMap<Name, Vec<DefinitionId>>> = (0..project.files.len())
            .into_par_iter()
            .map(FileId::new)
            .map(|file| {
                let mut names: FxHashMap<Name, Vec<DefinitionId>> = FxHashMap::default();
                for (id, definition) in module_level_definitions(project, file) {
                    names
                        .entry(Name::new(&definition.name))
                        .or_insert_with(|| Vec::with_capacity(1))
                        .push(id);
                }
                names
            })
            .collect();
        let read_by_name = Lists::new(uses, |uses, found| {
            for (file, name) in &uses.names {
                found.extend(by_name[file.get()].get(name).into_iter().flatten());
            }
        });
        let groups = Groups::new(project, &classes);
        let read_groups = Lists::new(uses, |uses, found| {
            if let Some(extra) = &uses.extra {
                groups.read_by(extra, found);
            }
        });
        // A star import imports the names in `__all__`, which are references of the module already, or
        // every public name of the module if there is no `__all__`.
        let public = star_imports
            .into_iter()
            .filter(|&file| !project.facts[file.get()].references.has_all)
            .map(|file| {
                let names = module_level_definitions(project, file)
                    .filter(|(_, definition)| !definition.name.starts_with('_'))
                    .map(|(id, _)| id);
                (file, names.collect())
            })
            .collect();
        let resolver = classes.hierarchy.resolver();
        let implementations = classes.implementations(project);
        let mut members = classes.into_members();
        let mut module_names: FxHashMap<FileId, Vec<(MemberId, DefinitionId)>> =
            FxHashMap::default();
        let mut module_level: FxHashMap<Name, Vec<DefinitionId>> = FxHashMap::default();
        for &file in &escaped {
            let found = module_names.entry(file).or_default();
            for (name, ids) in &by_name[file.get()] {
                let name = members.add(name);
                found.extend(ids.iter().map(|&id| (name, id)));
            }
        }
        if !patterns.is_empty() {
            for (name, ids) in by_name.iter().flatten() {
                if patterns.contains(name) {
                    module_level.entry(name.clone()).or_default().extend(ids);
                }
            }
        }
        // A module passed on as an object also gives out the names that it imports.
        for file in escaped {
            let found = module_names.entry(file).or_default();
            for (name, (origin, original)) in imported_names(project, resolver, file) {
                if let Some(ids) = by_name[origin.get()].get(&original) {
                    let name = members.add(&name);
                    found.extend(ids.iter().map(|&id| (name, id)));
                }
            }
        }
        let read_as_attribute = Lists::new(uses, |uses, found| {
            found.extend(uses.attributes.iter().filter_map(|name| members.id(name)));
        });

        let (start, deferred, imports) = match reachable {
            None => (
                (0..project.files.len()).map(FileId::new).collect(),
                FxHashMap::default(),
                FxHashMap::default(),
            ),
            Some(reachable) => (reachable.roots, reachable.deferred, module_imports(project)),
        };
        let mut graph = Self {
            project,
            uses,
            read_groups,
            by_name,
            read_by_name,
            module_names,
            module_level,
            public,
            implementations,
            read_as_attribute,
            waiting: FxHashMap::default(),
            used: vec![false; project.definitions.len()],
            pending: VecDeque::new(),
            seen: Seen {
                attributes: vec![false; members.len()],
                groups: vec![false; groups.len()],
                ..Seen::default()
            },
            members,
            groups,
            reasons: track.then(|| vec![None; project.definitions.len()]),
            imports,
            live: vec![false; project.files.len()],
            deferred,
        };
        // The code of every module runs, or only that of the roots and what they import.
        for file in start {
            graph.run_module(file);
        }
        graph
    }

    /// Follow the code of a module, and of the packages that it is in, which run when it is imported,
    /// and use the roots that wait for it.
    fn run_module(&mut self, file: FileId) {
        if self.live[file.get()] {
            return;
        }
        self.live[file.get()] = true;
        self.pending.push_back(self.project.module_code(file));
        if let Some(roots) = self.deferred.remove(&file) {
            self.add(roots, Reason::Root);
        }
        let name = &self.project.names[file.get()].name;
        let packages: Vec<FileId> = name
            .match_indices('.')
            .filter_map(|(index, _)| self.project.files_by_name.get(&name[..index]))
            .flatten()
            .copied()
            .collect();
        for package in packages {
            self.run_module(package);
        }
    }

    /// Use more definitions, and get all the definitions that are used so far: the roots of every call,
    /// and the definitions that the code of the modules uses, directly or through the functions that
    /// it uses.
    ///
    /// The first call also uses what the code of the modules uses. Each later call goes on from where
    /// the one before stopped.
    pub(super) fn use_definitions(
        &mut self,
        roots: impl IntoIterator<Item = DefinitionId>,
    ) -> Vec<bool> {
        self.add(roots, Reason::Root);
        let mut found = Vec::new();
        while let Some(code) = self.pending.pop_front() {
            let Some(position) = self.uses.position(code) else {
                for file in self.imports.get(&code).cloned().unwrap_or_default() {
                    self.run_module(file);
                }
                continue;
            };
            let mut seen = std::mem::take(&mut self.seen);
            self.look_up(position, Some(&mut seen), &mut found);
            self.seen = seen;
            self.add(found.drain(..), Reason::Code(code));
            for file in self.imports.get(&code).cloned().unwrap_or_default() {
                self.run_module(file);
            }
        }
        self.used.clone()
    }

    /// Follow the code of more modules, as if a root imported them.
    pub(super) fn run_modules(&mut self, files: impl IntoIterator<Item = FileId>) {
        for file in files {
            self.run_module(file);
        }
    }

    /// Check whether the code of a module is followed.
    pub(super) fn is_live(&self, file: FileId) -> bool {
        self.live[file.get()]
    }

    /// Get the project files that the code of a module or function imports, when only the modules
    /// that are reached from the roots run.
    pub(super) fn imported(&self, code: CodeId) -> &[FileId] {
        self.imports.get(&code).map_or(&[], Vec::as_slice)
    }

    /// Find the definitions that the code of a module uses directly, as if it ran, among those that
    /// have a position, and get their positions.
    pub(super) fn reached_by_module(&self, file: FileId, position: &[Option<usize>]) -> Vec<usize> {
        let mut reached = Kept {
            position,
            found: Vec::new(),
        };
        if let Some(uses_position) = self.uses.position(self.project.module_code(file)) {
            self.look_up(uses_position, None, &mut reached);
        }
        reached.found
    }

    /// Find the definitions that the code of a function uses directly, as if it were used, among those
    /// that have a position, and get their positions, sorted. A definition that is not a function
    /// reaches nothing.
    ///
    /// An abstract method also reaches its implementations, whether their class is used or not: an
    /// implementation in an unused class is reached through its class anyway.
    pub(super) fn reached(&self, id: DefinitionId, position: &[Option<usize>]) -> Vec<usize> {
        let mut reached = Kept {
            position,
            found: Vec::new(),
        };
        if !self.project.definitions[id.get()].kind.is_function() {
            return reached.found;
        }
        let implementations = self.implementations.get(&id).into_iter().flatten();
        reached.extend(implementations.map(|&(_, method)| method));
        if let Some(uses_position) = self.uses.position(self.project.function_code(id)) {
            self.look_up(uses_position, None, &mut reached);
        }
        reached.found.sort_unstable();
        reached.found.dedup();
        reached.found
    }

    /// Find the definitions that the uses of a code can stand for: the names by their module, the
    /// attributes and keys by their name, the members of the enums that are read as a whole, and the
    /// public names of the modules that are star imported, and the definitions that the code reads
    /// exactly: functions and classes defined in a function, and members found through a class.
    ///
    /// The uses are given by their position.
    ///
    /// With `seen`, a use that is in it already is skipped, and the others are added to it.
    fn look_up(
        &self,
        position: usize,
        mut seen: Option<&mut Seen>,
        found: &mut impl Extend<DefinitionId>,
    ) {
        let uses = &self.uses.all()[position];
        found.extend(self.read_by_name.get(position).iter().copied());
        for &attribute in self.read_as_attribute.get(position) {
            if seen
                .as_mut()
                .is_none_or(|seen| !std::mem::replace(&mut seen.attributes[attribute.get()], true))
            {
                found.extend(self.attributes(attribute));
                let loose = &seen.as_deref().unwrap_or(&self.seen).loose;
                found.extend(loose.get(&attribute).into_iter().flatten().copied());
            }
        }
        if let Some(extra) = &uses.extra {
            for read in &extra.patterns {
                if seen.as_mut().is_none_or(|seen| {
                    !seen.patterns.contains(read) && seen.patterns.insert(read.clone())
                }) {
                    found.extend(self.pattern_read(&read.0, &read.1));
                }
            }
            for &module in &extra.escaped {
                let names = self.module_names.get(&module).into_iter().flatten();
                match seen.as_mut() {
                    Some(seen) => {
                        if seen.escaped.insert(module) {
                            for &(name, id) in names {
                                if seen.attributes[name.get()] {
                                    found.extend([id]);
                                }
                                seen.loose.entry(name).or_default().push(id);
                            }
                        }
                    }
                    None => found.extend(
                        names
                            .filter(|(name, _)| self.seen.attributes[name.get()])
                            .map(|(_, id)| *id),
                    ),
                }
            }
            for &group in self.read_groups.get(position) {
                if seen
                    .as_mut()
                    .is_none_or(|seen| !std::mem::replace(&mut seen.groups[group.get()], true))
                {
                    found.extend(self.groups.of(group).iter().copied());
                }
            }
            for star in &extra.stars {
                if seen.as_mut().is_none_or(|seen| seen.stars.insert(*star)) {
                    found.extend(self.public.get(star).into_iter().flatten().copied());
                }
            }
        }
        found.extend(uses.definitions.iter().copied());
    }

    /// The members an attribute can read when its class is unknown.
    fn attributes(&self, name: MemberId) -> impl Iterator<Item = DefinitionId> {
        self.members.of(name).iter().map(|&(_, id)| id)
    }

    /// Find the definitions of a name in the modules whose names match a pattern, given by its literal
    /// parts as `ModulePattern` holds them.
    fn pattern_read(&self, parts: &[String], name: &Name) -> impl Iterator<Item = DefinitionId> {
        let ids = self.module_level.get(name).into_iter().flatten();
        ids.copied().filter(move |&id| {
            let file = self.project.definition_files[id.get()];
            self.project.names[file.get()].matches(parts)
        })
    }

    /// Mark definitions as used for a reason, with the implementations of abstract methods that they
    /// make used, and queue the code of the functions among them.
    fn add(&mut self, definitions: impl IntoIterator<Item = DefinitionId>, reason: Reason) {
        let mut queue: Vec<(DefinitionId, Reason)> =
            definitions.into_iter().map(|id| (id, reason)).collect();
        while let Some((id, reason)) = queue.pop() {
            if self.used[id.get()] {
                continue;
            }
            self.used[id.get()] = true;
            if let Some(reasons) = &mut self.reasons {
                reasons[id.get()] = Some(reason);
            }
            // Only the code of a function uses or imports something.
            let code = self.project.function_code(id);
            if self.uses.position(code).is_some() || self.imports.contains_key(&code) {
                self.pending.push_back(code);
            }
            for &(class, method) in self.implementations.get(&id).into_iter().flatten() {
                if self.used[class.get()] {
                    queue.push((method, Reason::Implements(id)));
                } else {
                    self.waiting.entry(class).or_default().push((method, id));
                }
            }
            queue.extend(
                self.waiting
                    .remove(&id)
                    .into_iter()
                    .flatten()
                    .map(|(method, abstract_method)| (method, Reason::Implements(abstract_method))),
            );
        }
    }

    /// Get the used abstract methods that a method implements in a used class.
    pub(super) fn implemented(&self, id: DefinitionId, used: &[bool]) -> Vec<DefinitionId> {
        self.implementations
            .iter()
            .filter(|(abstract_method, implementations)| {
                used[abstract_method.get()]
                    && implementations
                        .iter()
                        .any(|&(class, method)| method == id && used[class.get()])
            })
            .map(|(abstract_method, _)| *abstract_method)
            .collect()
    }

    /// Get what first made a definition used, if the graph keeps it and the definition is used.
    pub(super) fn reason(&self, id: DefinitionId) -> Option<Reason> {
        self.reasons.as_ref()?[id.get()]
    }

    /// Find the reads in the code of a module or function that can stand for a definition, as
    /// `look_up` finds them, once the definitions are used.
    pub(super) fn reads_of(&self, code: CodeId, id: DefinitionId) -> Vec<Read> {
        let mut reads = Vec::new();
        let Some(uses) = self.uses.get(code) else {
            return reads;
        };
        let definition = &self.project.definitions[id.get()];
        let mut add = |kind: ReadKind, text: &str| {
            let read = Read {
                kind,
                text: text.to_string(),
            };
            if !reads.contains(&read) {
                reads.push(read);
            }
        };
        let holds = |ids: Option<&Vec<DefinitionId>>| ids.is_some_and(|ids| ids.contains(&id));
        for (file, name) in &uses.names {
            if holds(self.by_name[file.get()].get(name)) {
                add(ReadKind::Name, name);
            }
        }
        for attribute in &uses.attributes {
            let Some(name) = self.members.id(attribute) else {
                continue;
            };
            if self.attributes(name).any(|member| member == id) || holds(self.seen.loose.get(&name))
            {
                add(ReadKind::Attribute, attribute);
            }
        }
        if let Some(extra) = &uses.extra {
            for (parts, name) in &extra.patterns {
                if self.pattern_read(parts, name).any(|found| found == id) {
                    add(ReadKind::Pattern, name);
                }
            }
            for module in &extra.escaped {
                let names = self.module_names.get(module).into_iter().flatten();
                if names
                    .filter(|(name, _)| self.seen.attributes[name.get()])
                    .any(|(_, found)| *found == id)
                {
                    add(ReadKind::Module, &self.project.names[module.get()].name);
                }
            }
            for key in &extra.keys {
                if self
                    .groups
                    .key(key)
                    .is_some_and(|group| self.groups.of(group).contains(&id))
                {
                    add(ReadKind::Key, key);
                }
            }
            for (file, parts) in &extra.objects {
                if self
                    .groups
                    .enums_read(*file, parts)
                    .any(|group| self.groups.of(group).contains(&id))
                {
                    add(ReadKind::Object, &parts.join("."));
                }
            }
            for module in &extra.stars {
                if holds(self.public.get(module)) {
                    add(ReadKind::Star, &self.project.names[module.get()].name);
                }
            }
        }
        if uses.definitions.contains(&id) {
            add(ReadKind::Member, &definition.qualified_name);
        }
        reads
    }
}

/// Get the definitions of a module itself, which are read by their name, with their ids. A function or
/// class that is a local variable of a function, and a member of a class read in its class body, are
/// read by their definition.
fn module_level_definitions(
    project: &Project,
    file: FileId,
) -> impl Iterator<Item = (DefinitionId, &Definition)> {
    let local = &project.facts[file.get()].references.local_definitions;
    let definitions = project.file_definitions(file).iter().enumerate();
    definitions
        .filter(|(index, definition)| definition.class.is_none() && !local.contains(index))
        .map(move |(index, definition)| {
            (
                project.id(file, crate::references::Index::new(index)),
                definition,
            )
        })
}

/// Find the project files that the code of each module and function imports: the module of each
/// import, and the module that a name imported from it is, if it is one. A module that is imported
/// runs the packages that it is in, which `run_module` follows.
fn module_imports(project: &Project) -> FxHashMap<CodeId, Vec<FileId>> {
    let mut imports: FxHashMap<CodeId, Vec<FileId>> = FxHashMap::default();
    for (file, facts) in project.facts.iter().enumerate() {
        let file = FileId::new(file);
        let references = &facts.references;
        let module = &project.names[file.get()];
        let mut add = |code: CodeId, binding: &Binding| {
            let Some(source) = module.resolve(binding.module.as_deref(), binding.level) else {
                return;
            };
            let mut found: Vec<FileId> = Vec::new();
            found.extend(project.files_by_name.get(&source).into_iter().flatten());
            if let Some(name) = &binding.name {
                let dotted = join(&source, name);
                found.extend(project.files_by_name.get(&dotted).into_iter().flatten());
            }
            if !found.is_empty() {
                imports.entry(code).or_default().extend(found);
            }
        };
        for binding in references.bindings.values().flatten() {
            add(project.module_code(file), binding);
        }
        for (function, bindings) in &references.local_bindings {
            let code = project.function_code(project.id(file, *function));
            for binding in bindings.values().flatten() {
                add(code, binding);
            }
        }
        for import in &references.imports {
            let binding = Binding {
                module: import.module.clone(),
                level: import.level,
                name: (import.name != "*").then(|| import.name.clone()),
            };
            add(project.code(file, import.owner), &binding);
            if import.name == "*"
                && let Some(source) = module.resolve(import.module.as_deref(), import.level)
            {
                // A star import of a package also imports the submodules in its `__all__`.
                for &package in project.files_by_name.get(&source).into_iter().flatten() {
                    for name in &project.facts[package.get()].references.unbound_all {
                        let binding = Binding {
                            name: Some(name.clone()),
                            ..binding.clone()
                        };
                        add(project.code(file, import.owner), &binding);
                    }
                }
            }
        }
        for (owner, binding) in references
            .dotted_imports
            .iter()
            .chain(&references.string_imports)
        {
            add(project.code(file, *owner), binding);
        }
        // A string with values in it can name any of the modules that match its literal parts.
        for (owner, pattern) in &references.pattern_imports {
            // Parts without a name, as in `f"{package}.{module}"`, match every module.
            let parts = pattern.resolve(module).filter(|parts| {
                let mut characters = parts.iter().flat_map(|part| part.chars());
                characters.any(char::is_alphanumeric)
            });
            if let Some(parts) = parts {
                let matching = (0..project.files.len())
                    .map(FileId::new)
                    .filter(|&other| project.names[other.get()].matches(&parts));
                imports
                    .entry(project.code(file, *owner))
                    .or_default()
                    .extend(matching);
            }
        }
    }
    imports
}
