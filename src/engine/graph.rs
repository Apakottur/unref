//! What the definitions of a project use, followed from the code of the modules.

use std::collections::VecDeque;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::names::{NameId, Names as NameTable};
use crate::references::Binding;
use crate::resolver::join;

use super::uses::imported_names;
use super::{AllUses, Classes, CodeId, DefinitionId, Project, Uses};

/// The definitions of a project and what the code of each module and function uses.
///
/// The code of a module runs when it is imported, and the code of a function only when it is called.
/// So a function that is unused uses nothing.
///
/// Names are held by their numbers in the table of names of the check, which the uses share.
pub(super) struct Graph<'a> {
    project: &'a Project,
    uses: &'a AllUses,
    names: &'a NameTable,
    /// The members of each enum of the project, by its file and the parts of its name in the module,
    /// with their names.
    enums: FxHashMap<usize, FxHashMap<Box<[NameId]>, Enum>>,
    by_name: FxHashMap<(usize, NameId), Vec<DefinitionId>>,
    /// The names of each module, as `by_name` holds them, for the modules that are read as objects.
    module_names: FxHashMap<usize, Vec<(NameId, DefinitionId)>>,
    /// The definitions that `by_name` holds, by their name only, for the names read from a module
    /// that is imported by a string.
    module_level: FxHashMap<NameId, Vec<DefinitionId>>,
    by_attribute: FxHashMap<NameId, Vec<DefinitionId>>,
    by_key: FxHashMap<NameId, Vec<DefinitionId>>,
    public: FxHashMap<usize, Vec<DefinitionId>>,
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
    imports: FxHashMap<CodeId, Vec<usize>>,
    /// Whether the code of each module is followed already.
    live: Vec<bool>,
    /// The roots that only count once their module is followed, by their file.
    deferred: FxHashMap<usize, Vec<DefinitionId>>,
}

/// The modules whose code runs, when only those reached from the roots by imports count.
pub(super) struct Reachable {
    /// The files whose code runs whatever imports them.
    pub(super) roots: Vec<usize>,
    /// The roots that only count once their module is followed, by their file.
    pub(super) deferred: FxHashMap<usize, Vec<DefinitionId>>,
}

/// The members of an enum, and their names.
type Enum = (Vec<DefinitionId>, FxHashSet<NameId>);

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
    attributes: FxHashSet<NameId>,
    keys: FxHashSet<NameId>,
    objects: FxHashSet<(usize, Box<[NameId]>)>,
    stars: FxHashSet<usize>,
    patterns: FxHashSet<(Box<[NameId]>, NameId)>,
    escaped: FxHashSet<usize>,
    /// The names of the modules read as objects, which any read of an attribute can stand for.
    loose: FxHashMap<NameId, Vec<DefinitionId>>,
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
            .extend(ids.into_iter().filter_map(|id| self.position[id]));
    }
}

impl<'a> Graph<'a> {
    /// Make the graph of a project, which keeps what first made each definition used if `track` is set.
    /// The names of the definitions are numbered in `names`, the table that numbered the uses.
    pub(super) fn new(
        project: &'a Project,
        uses: &'a AllUses,
        classes: &Classes,
        names: &'a NameTable,
        track: bool,
        reachable: Option<Reachable>,
    ) -> Self {
        let mut by_name: FxHashMap<(usize, NameId), Vec<DefinitionId>> = FxHashMap::default();
        let mut by_attribute: FxHashMap<NameId, Vec<DefinitionId>> = FxHashMap::default();
        let mut by_key: FxHashMap<NameId, Vec<DefinitionId>> = FxHashMap::default();
        let mut public: FxHashMap<usize, Vec<DefinitionId>> = FxHashMap::default();
        // Only a few modules are passed on as objects or star imported, and few names are
        // read through a module pattern. Index just those, even for code not yet reached.
        let mut escaped = FxHashSet::default();
        let mut star_imports = FxHashSet::default();
        let mut patterns = FxHashSet::default();
        for code in uses.extra() {
            escaped.extend(code.escaped.iter().copied());
            star_imports.extend(code.stars.iter().copied());
            patterns.extend(code.patterns.iter().map(|(_, name)| *name));
        }
        for (id, file, definition) in project.definitions_by_file() {
            // Only a definition of the module itself is read by its name. A function or class that is a
            // local variable of a function, and a member of a class read in its class body, are read
            // by their definition.
            let is_local = project.facts[file]
                .references
                .local_definitions
                .contains(&(id - project.first_definition[file]));
            if !is_local && definition.class.is_none() {
                by_name
                    .entry((file, names.intern(&definition.name)))
                    .or_insert_with(|| Vec::with_capacity(1))
                    .push(id);
            }
            // A field of a TypedDict is read as a key, and only a method or another attribute is read
            // as an attribute of an object.
            if classes.is_field(project, id) {
                by_key
                    .entry(names.intern(&definition.name))
                    .or_default()
                    .push(id);
            } else if definition.class.is_some() {
                for member in definition.member_names() {
                    by_attribute
                        .entry(names.intern(&member))
                        .or_default()
                        .push(id);
                }
            }
            // A star import imports the names in `__all__`, which are references of the module
            // already, or every public name of the module if there is no `__all__`. A method, an
            // attribute, or a function or class that is a local variable of a function is not a name
            // of the module.
            if star_imports.contains(&file)
                && !project.facts[file].references.has_all
                && !definition.name.starts_with('_')
                && definition.class.is_none()
                && !is_local
            {
                public.entry(file).or_default().push(id);
            }
        }
        let mut enums: FxHashMap<usize, FxHashMap<_, _>> = FxHashMap::default();
        for (class, members) in classes.enums() {
            let member_names: FxHashSet<NameId> = members
                .iter()
                .map(|id| names.intern(&project.definitions[*id].name))
                .collect();
            // The uses hold the name of an object read in the module by its parts, and the name of an
            // object of a function by its whole name followed by the attributes read. So the enum is
            // found by the name split at each of its dots, the first part holding all that comes before.
            let texts: Vec<&str> = project.definitions[class]
                .qualified_name
                .split('.')
                .collect();
            let parts: Vec<NameId> = texts.iter().map(|part| names.intern(part)).collect();
            let file_enums = enums.entry(project.definition_files[class]).or_default();
            for whole in 1..=parts.len() {
                let mut key = vec![names.intern(&texts[..whole].join("."))];
                key.extend(&parts[whole..]);
                let found = (members.to_vec(), member_names.clone());
                file_enums.insert(key.into_boxed_slice(), found);
            }
        }

        let mut module_names: FxHashMap<usize, Vec<(NameId, DefinitionId)>> = FxHashMap::default();
        let mut module_level: FxHashMap<NameId, Vec<DefinitionId>> = FxHashMap::default();
        for (&(file, name), ids) in &by_name {
            if escaped.contains(&file) {
                module_names
                    .entry(file)
                    .or_default()
                    .extend(ids.iter().map(|&id| (name, id)));
            }
            if patterns.contains(&name) {
                module_level.entry(name).or_default().extend(ids);
            }
        }
        let resolver = classes.hierarchy.resolver();
        for file in escaped {
            let imported = imported_names(project, resolver, file);
            let found = imported.into_iter().flat_map(|(name, (origin, original))| {
                // A name that has no number is the name of no definition of a module.
                let ids = names
                    .get(&original)
                    .and_then(|original| by_name.get(&(origin, original)))
                    .into_iter()
                    .flatten();
                let name = names.intern(&name);
                ids.map(move |&id| (name, id))
            });
            module_names.entry(file).or_default().extend(found);
        }

        let (start, deferred, imports) = match reachable {
            None => (
                (0..project.files.len()).collect(),
                FxHashMap::default(),
                FxHashMap::default(),
            ),
            Some(reachable) => (reachable.roots, reachable.deferred, module_imports(project)),
        };
        let mut graph = Self {
            project,
            uses,
            names,
            enums,
            by_name,
            module_names,
            module_level,
            by_attribute,
            by_key,
            public,
            implementations: classes.implementations(project),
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
    fn run_module(&mut self, file: usize) {
        if self.live[file] {
            return;
        }
        self.live[file] = true;
        self.pending.push_back(file);
        if let Some(roots) = self.deferred.remove(&file) {
            self.add(roots, Reason::Root);
        }
        let name = &self.project.names[file].name;
        let packages: Vec<usize> = name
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
            let Some(uses) = self.uses.get(code) else {
                for file in self.imports.get(&code).cloned().unwrap_or_default() {
                    self.run_module(file);
                }
                continue;
            };
            let mut seen = std::mem::take(&mut self.seen);
            self.look_up(uses, Some(&mut seen), &mut found);
            self.seen = seen;
            self.add(found.drain(..), Reason::Code(code));
            for file in self.imports.get(&code).cloned().unwrap_or_default() {
                self.run_module(file);
            }
        }
        self.used.clone()
    }

    /// Follow the code of more modules, as if a root imported them.
    pub(super) fn run_modules(&mut self, files: impl IntoIterator<Item = usize>) {
        for file in files {
            self.run_module(file);
        }
    }

    /// Check whether the code of a module is followed.
    pub(super) fn is_live(&self, file: usize) -> bool {
        self.live[file]
    }

    /// Get the project files that the code of a module or function imports, when only the modules
    /// that are reached from the roots run.
    pub(super) fn imported(&self, code: CodeId) -> &[usize] {
        self.imports.get(&code).map_or(&[], Vec::as_slice)
    }

    /// Find the definitions that the code of a module uses directly, as if it ran, among those that
    /// have a position, and get their positions.
    pub(super) fn reached_by_module(&self, file: usize, position: &[Option<usize>]) -> Vec<usize> {
        let mut reached = Kept {
            position,
            found: Vec::new(),
        };
        if let Some(uses) = self.uses.get(file) {
            self.look_up(uses, None, &mut reached);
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
        if !self.project.definitions[id].kind.is_function() {
            return reached.found;
        }
        let implementations = self.implementations.get(&id).into_iter().flatten();
        reached.extend(implementations.map(|&(_, method)| method));
        if let Some(uses) = self.uses.get(self.project.function_code(id)) {
            self.look_up(uses, None, &mut reached);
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
    /// With `seen`, a use that is in it already is skipped, and the others are added to it.
    fn look_up(
        &self,
        uses: &Uses,
        mut seen: Option<&mut Seen>,
        found: &mut impl Extend<DefinitionId>,
    ) {
        for name in &uses.names {
            found.extend(self.by_name.get(name).into_iter().flatten().copied());
        }
        for attribute in &uses.attributes {
            if seen
                .as_mut()
                .is_none_or(|seen| seen.attributes.insert(*attribute))
            {
                found.extend(
                    self.by_attribute
                        .get(attribute)
                        .into_iter()
                        .flatten()
                        .copied(),
                );
                let loose = &seen.as_deref().unwrap_or(&self.seen).loose;
                found.extend(loose.get(attribute).into_iter().flatten().copied());
            }
        }
        if let Some(extra) = &uses.extra {
            for read in &extra.patterns {
                if seen.as_mut().is_none_or(|seen| {
                    !seen.patterns.contains(read) && seen.patterns.insert(read.clone())
                }) {
                    found.extend(self.pattern_read(&read.0, read.1));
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
                                seen.loose.entry(*name).or_default().push(*id);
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
                if seen.as_mut().is_none_or(|seen| seen.keys.insert(*key)) {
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

    /// Find the definitions of a name in the modules whose names match a pattern, given by its literal
    /// parts as `ModulePattern` holds them.
    fn pattern_read(&self, parts: &[NameId], name: NameId) -> impl Iterator<Item = DefinitionId> {
        let parts: Vec<&str> = parts.iter().map(|&part| self.names.text(part)).collect();
        let ids = self.module_level.get(&name).into_iter().flatten();
        ids.copied().filter(move |&id| {
            self.project
                .matches_pattern(self.project.definition_files[id], &parts)
        })
    }

    /// Find the members of the enums that an object read uses as a whole.
    ///
    /// A member read as an attribute, as in `Color.RED`, is used by its name. Any other read of an enum,
    /// such as `Color(value)`, `list(Color)`, `Color.parse(text)` or an annotation, can reach any
    /// member, so it uses them all.
    fn enums_read(&self, file: usize, parts: &[NameId]) -> Vec<DefinitionId> {
        let mut found = Vec::new();
        let Some(enums) = self.enums.get(&file) else {
            return found;
        };
        for index in 1..=parts.len() {
            if let Some((members, names)) = enums.get(&parts[..index])
                && (index == parts.len() || !names.contains(&parts[index]))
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
            if self.used[id] {
                continue;
            }
            self.used[id] = true;
            if let Some(reasons) = &mut self.reasons {
                reasons[id] = Some(reason);
            }
            if self.project.definitions[id].kind.is_function() {
                self.pending.push_back(self.project.function_code(id));
            }
            for &(class, method) in self.implementations.get(&id).into_iter().flatten() {
                if self.used[class] {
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
                used[**abstract_method]
                    && implementations
                        .iter()
                        .any(|&(class, method)| method == id && used[class])
            })
            .map(|(abstract_method, _)| *abstract_method)
            .collect()
    }

    /// Get what first made a definition used, if the graph keeps it and the definition is used.
    pub(super) fn reason(&self, id: DefinitionId) -> Option<Reason> {
        self.reasons.as_ref()?[id]
    }

    /// Find the reads in the code of a module or function that can stand for a definition, as
    /// `look_up` finds them, once the definitions are used.
    pub(super) fn reads_of(&self, code: CodeId, id: DefinitionId) -> Vec<Read> {
        let mut reads = Vec::new();
        let Some(uses) = self.uses.get(code) else {
            return reads;
        };
        let definition = &self.project.definitions[id];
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
        for name in &uses.names {
            if holds(self.by_name.get(name)) {
                add(ReadKind::Name, self.names.text(name.1));
            }
        }
        for attribute in &uses.attributes {
            if holds(self.by_attribute.get(attribute)) || holds(self.seen.loose.get(attribute)) {
                add(ReadKind::Attribute, self.names.text(*attribute));
            }
        }
        if let Some(extra) = &uses.extra {
            for (parts, name) in &extra.patterns {
                if self.pattern_read(parts, *name).any(|found| found == id) {
                    add(ReadKind::Pattern, self.names.text(*name));
                }
            }
            for module in &extra.escaped {
                let names = self.module_names.get(module).into_iter().flatten();
                if names
                    .filter(|(name, _)| self.seen.attributes.contains(name))
                    .any(|(_, found)| *found == id)
                {
                    add(ReadKind::Module, &self.project.names[*module].name);
                }
            }
            for key in &extra.keys {
                if holds(self.by_key.get(key)) {
                    add(ReadKind::Key, self.names.text(*key));
                }
            }
            for (file, parts) in &extra.objects {
                if self.enums_read(*file, parts).contains(&id) {
                    let texts: Vec<&str> =
                        parts.iter().map(|&part| self.names.text(part)).collect();
                    add(ReadKind::Object, &texts.join("."));
                }
            }
            for module in &extra.stars {
                if holds(self.public.get(module)) {
                    add(ReadKind::Star, &self.project.names[*module].name);
                }
            }
        }
        if uses.definitions.contains(&id) {
            add(ReadKind::Member, &definition.qualified_name);
        }
        reads
    }
}

/// Find the project files that the code of each module and function imports: the module of each
/// import, and the module that a name imported from it is, if it is one. A module that is imported
/// runs the packages that it is in, which `run_module` follows.
fn module_imports(project: &Project) -> FxHashMap<CodeId, Vec<usize>> {
    let mut imports: FxHashMap<CodeId, Vec<usize>> = FxHashMap::default();
    for (file, facts) in project.facts.iter().enumerate() {
        let references = &facts.references;
        let module = &project.names[file];
        let mut add = |code: CodeId, binding: &Binding| {
            let Some(source) = module.resolve(binding.module.as_deref(), binding.level) else {
                return;
            };
            let mut found: Vec<usize> = Vec::new();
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
            add(file, binding);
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
        for (owner, binding) in &references.string_imports {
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
