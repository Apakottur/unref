//! What the definitions of a project use, followed from the code of the modules.

use std::collections::VecDeque;

use rayon::prelude::*;
use ruff_python_ast::name::Name;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::definitions::Definition;
use crate::references::Binding;
use crate::resolver::join;

use super::class_members::ClassId;
use super::uses::imported_names;
use super::{AllUses, Classes, CodeId, DefinitionId, FileId, Project};

/// The definitions of a project and what the code of each module and function uses.
///
/// The code of a module runs when it is imported, and the code of a function only when it is called.
/// So a function that is unused uses nothing.
pub(super) struct Graph<'a> {
    project: &'a Project,
    uses: &'a AllUses,
    /// The members of each enum of the project, by its file and its name in the module, with their
    /// names.
    enums: FxHashMap<(FileId, String), (Vec<DefinitionId>, FxHashSet<String>)>,
    /// The definitions of each module itself, by its file and their name.
    by_name: Vec<FxHashMap<Name, Vec<DefinitionId>>>,
    /// The definitions that the names in each uses stand for, by the position of the uses.
    read_by_name: Vec<Box<[DefinitionId]>>,
    /// The names of each module, as `by_name` holds them, for the modules that are read as objects.
    module_names: FxHashMap<FileId, Vec<(Name, DefinitionId)>>,
    /// The definitions that `by_name` holds, by their name only, for the names read from a module
    /// that is imported by a string.
    module_level: FxHashMap<Name, Vec<DefinitionId>>,
    by_attribute: FxHashMap<Name, Vec<(ClassId, DefinitionId)>>,
    by_key: FxHashMap<String, Vec<DefinitionId>>,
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

/// What the uses of the code followed so far read, so that each is looked up once.
#[derive(Default)]
struct Seen {
    attributes: FxHashSet<Name>,
    keys: FxHashSet<String>,
    objects: FxHashSet<(FileId, Vec<Name>)>,
    stars: FxHashSet<FileId>,
    patterns: FxHashSet<(Vec<String>, Name)>,
    escaped: FxHashSet<FileId>,
    /// The names of the modules read as objects, which any read of an attribute can stand for.
    loose: FxHashMap<Name, Vec<DefinitionId>>,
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
        let read_by_name = uses
            .all()
            .par_iter()
            .map(|uses| {
                let names = uses.names.iter();
                names
                    .filter_map(|(file, name)| by_name[file.get()].get(name))
                    .flatten()
                    .copied()
                    .collect()
            })
            .collect();
        // A field of a TypedDict is read as a key.
        let mut by_key: FxHashMap<String, Vec<DefinitionId>> = FxHashMap::default();
        for &id in classes.typed_dicts().flat_map(|(_, fields)| fields) {
            let name = project.definitions[id.get()].name.clone();
            by_key.entry(name).or_default().push(id);
        }
        for fields in by_key.values_mut() {
            fields.sort_unstable();
        }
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
                (key, (members.to_vec(), names))
            })
            .collect();

        let mut module_names: FxHashMap<FileId, Vec<(Name, DefinitionId)>> = FxHashMap::default();
        let mut module_level: FxHashMap<Name, Vec<DefinitionId>> = FxHashMap::default();
        for &file in &escaped {
            let names = by_name[file.get()].iter();
            let found = names.flat_map(|(name, ids)| ids.iter().map(|&id| (name.clone(), id)));
            module_names.entry(file).or_default().extend(found);
        }
        if !patterns.is_empty() {
            for (name, ids) in by_name.iter().flatten() {
                if patterns.contains(name) {
                    module_level.entry(name.clone()).or_default().extend(ids);
                }
            }
        }
        // A module passed on as an object also gives out the names that it imports.
        let resolver = classes.hierarchy.resolver();
        for file in escaped {
            let names = imported_names(project, resolver, file);
            let found = names.into_iter().flat_map(|(name, (origin, original))| {
                let ids = by_name[origin.get()].get(&original).into_iter().flatten();
                ids.map(move |&id| (name.clone(), id))
            });
            module_names.entry(file).or_default().extend(found);
        }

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
            enums,
            by_name,
            read_by_name,
            module_names,
            module_level,
            by_key,
            public,
            implementations: classes.implementations(project),
            by_attribute: classes.into_attributes(),
            waiting: FxHashMap::default(),
            used: vec![false; project.definitions.len()],
            pending: VecDeque::new(),
            seen: Seen::default(),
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
        found.extend(self.read_by_name[position].iter().copied());
        for attribute in &uses.attributes {
            if seen
                .as_mut()
                .is_none_or(|seen| seen.attributes.insert(attribute.clone()))
            {
                found.extend(self.attributes(attribute));
                let loose = &seen.as_deref().unwrap_or(&self.seen).loose;
                found.extend(loose.get(attribute).into_iter().flatten().copied());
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
                            for (name, id) in names {
                                if seen.attributes.contains(name) {
                                    found.extend([*id]);
                                }
                                seen.loose.entry(name.clone()).or_default().push(*id);
                            }
                        }
                    }
                    None => found.extend(
                        names
                            .filter(|(name, _)| self.seen.attributes.contains(name))
                            .map(|(_, id)| *id),
                    ),
                }
            }
            for key in &extra.keys {
                if seen
                    .as_mut()
                    .is_none_or(|seen| !seen.keys.contains(key) && seen.keys.insert(key.clone()))
                {
                    found.extend(self.by_key.get(key).into_iter().flatten().copied());
                }
            }
            for read in &extra.objects {
                if seen.as_mut().is_none_or(|seen| {
                    !seen.objects.contains(read) && seen.objects.insert(read.clone())
                }) {
                    found.extend(self.enums_read(read.0, &read.1));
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
    fn attributes(&self, name: &str) -> impl Iterator<Item = DefinitionId> {
        self.by_attribute
            .get(name)
            .into_iter()
            .flatten()
            .map(|&(_, id)| id)
    }

    /// Find the definitions of a name in the modules whose names match a pattern, given by its literal
    /// parts as `ModulePattern` holds them.
    fn pattern_read(&self, parts: &[String], name: &Name) -> impl Iterator<Item = DefinitionId> {
        let ids = self.module_level.get(name).into_iter().flatten();
        ids.copied().filter(move |&id| {
            self.project
                .matches_pattern(self.project.definition_files[id.get()], parts)
        })
    }

    /// Find the members of the enums that an object read uses as a whole.
    ///
    /// A member read as an attribute, as in `Color.RED`, is used by its name. Any other read of an enum,
    /// such as `Color(value)`, `list(Color)`, `Color.parse(text)` or an annotation, can reach any
    /// member, so it uses them all.
    fn enums_read(&self, file: FileId, parts: &[Name]) -> Vec<DefinitionId> {
        let mut found = Vec::new();
        for index in 1..=parts.len() {
            if let Some((members, names)) = self.enums.get(&(file, parts[..index].join(".")))
                && (index == parts.len() || !names.contains(parts[index].as_str()))
            {
                found.extend(members);
            }
        }
        found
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
            if self.project.definitions[id.get()].kind.is_function() {
                self.pending.push_back(self.project.function_code(id));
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
            if self.attributes(attribute).any(|member| member == id)
                || holds(self.seen.loose.get(attribute))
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
                    .filter(|(name, _)| self.seen.attributes.contains(name))
                    .any(|(_, found)| *found == id)
                {
                    add(ReadKind::Module, &self.project.names[module.get()].name);
                }
            }
            for key in &extra.keys {
                if holds(self.by_key.get(key)) {
                    add(ReadKind::Key, key);
                }
            }
            for (file, parts) in &extra.objects {
                if self.enums_read(*file, parts).contains(&id) {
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
        }
        for (owner, binding) in references
            .dotted_imports
            .iter()
            .chain(&references.string_imports)
        {
            add(project.code(file, *owner), binding);
        }
        // A string with values in it can name any of the modules that match its literal parts.
        let patterns = references
            .pattern_imports
            .iter()
            .chain(&references.passed_patterns)
            .map(|(owner, pattern)| (owner, pattern))
            .chain(
                references
                    .pattern_reads
                    .iter()
                    .map(|(owner, pattern, _)| (owner, pattern)),
            )
            // Parts without a name, as in `f"{package}.{module}"`, match every module.
            .filter(|(_, pattern)| {
                let mut characters = pattern.parts.iter().flat_map(|part| part.chars());
                characters.any(char::is_alphanumeric)
            });
        for (owner, pattern) in patterns {
            let mut parts = pattern.parts.clone();
            if let Some(first) = module.resolve(Some(&parts[0]), pattern.level) {
                parts[0] = first;
                let matching = (0..project.files.len())
                    .map(FileId::new)
                    .filter(|&other| project.matches_pattern(other, &parts));
                imports
                    .entry(project.code(file, *owner))
                    .or_default()
                    .extend(matching);
            }
        }
    }
    imports
}
