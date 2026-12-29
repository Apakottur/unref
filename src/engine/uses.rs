//! What the code of each owner of a project uses: the names, attributes, keys and objects it reads.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use rayon::prelude::*;
use ruff_python_ast::name::Name;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use twox_hash::XxHash3_64;

use crate::definitions::property_name;
use crate::external::ExternalInputs;
use crate::frameworks::TypedDictReads;
use crate::references::{
    FileReads, ImportedRead, Index, LazyReads, Owner, Read, Receiver, WholeRead,
};
use crate::resolver::{Resolver, imported_name, join};
use crate::sync::Memo;

use super::cached::CachedUses;
use super::{Classes, CodeId, DefinitionId, FileId, Project, is_external, is_external_import};

/// What the code of an owner uses, in the order the graph follows it.
pub(super) struct Uses {
    /// The names of the modules of the project that the code uses, each with its module.
    pub(super) names: Box<[(FileId, Name)]>,
    /// The names that the code reads as attributes of an object.
    pub(super) attributes: Box<[Name]>,
    /// The functions and classes that are local variables of a function, the members of a class read
    /// in its class body, and the members that a read through a class or its first parameter can
    /// stand for, that the code reads.
    pub(super) definitions: Box<[DefinitionId]>,
    /// Only allocate the less common kinds of reads when one occurs.
    pub(super) extra: Option<Box<ExtraUses>>,
}

/// Reads of mapping keys, enums, module patterns, escaped modules and star imports.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct ExtraUses {
    /// The string keys that the code reads from a mapping.
    pub(super) keys: FxHashSet<String>,
    /// The objects of the modules of the project that the code reads, each with its module and its
    /// name in the module followed by the attributes that are read from it, in order.
    pub(super) objects: FxHashSet<(FileId, Vec<Name>)>,
    /// The names that the code reads from some module whose name matches a pattern, each with the
    /// literal parts of the pattern, the first resolved, as `ModulePattern` holds them.
    pub(super) patterns: FxHashSet<(Vec<String>, Name)>,
    /// The modules of the project that the code reads as objects, other than to read a name from them,
    /// such as by passing them to a function. Any name read from an object can be read from them.
    pub(super) escaped: FxHashSet<FileId>,
    /// The modules that the code star imports.
    pub(super) stars: FxHashSet<FileId>,
}

/// What the code of each module and function of a project uses, by its code. Most functions use
/// nothing that is kept here, so the uses are packed and each code has the position of its own.
pub(super) struct AllUses {
    /// The position of the uses of each code, or `NONE` if it uses nothing.
    slots: Vec<u32>,
    uses: Vec<Uses>,
}

impl AllUses {
    const NONE: u32 = u32::MAX;

    /// Each file has already collected all the reads of its owners, including framework reads.
    fn from_files(project: &Project, files: Vec<Vec<(Owner, Uses)>>) -> Self {
        let mut slots = vec![Self::NONE; project.code_count()];
        let mut uses = Vec::with_capacity(files.iter().map(Vec::len).sum());
        for (file, owners) in files.into_iter().enumerate() {
            let file = FileId::new(file);
            for (owner, reads) in owners {
                slots[project.code(file, owner).get()] =
                    u32::try_from(uses.len()).expect("fewer codes than u32::MAX");
                uses.push(reads);
            }
        }
        Self { slots, uses }
    }

    /// Only the owners with extra reads can use a module pattern, pass on a module or
    /// import it with a star.
    pub(super) fn extra(&self) -> impl Iterator<Item = &ExtraUses> {
        self.uses.iter().filter_map(|uses| uses.extra.as_deref())
    }

    /// Get the uses of every code that uses something, by their positions.
    pub(super) fn all(&self) -> &[Uses] {
        &self.uses
    }

    /// Get the position of the uses of a code, or None if it uses nothing.
    pub(super) fn position(&self, code: CodeId) -> Option<usize> {
        let slot = self.slots[code.get()];
        (slot != Self::NONE).then_some(slot as usize)
    }

    /// Get the uses of a code, or None if it uses nothing.
    pub(super) fn get(&self, code: CodeId) -> Option<&Uses> {
        self.position(code).map(|position| &self.uses[position])
    }
}

/// The objects that an imported name stands for, as `imported_objects` finds them, shared.
type Objects = Arc<[(FileId, Vec<Name>)]>;

/// Deduplicate reads while processing one file. Once the file is done the graph only
/// needs the entries, so release the space left for growth in each set.
#[derive(Default)]
struct UseSets {
    names: FxHashSet<(FileId, Name)>,
    attributes: FxHashSet<Name>,
    definitions: FxHashSet<DefinitionId>,
    extra: Option<Box<ExtraUses>>,
}

/// What the owners of one file use, in the order that each first uses something.
struct FileUses {
    /// Slot zero is the module. Each definition has the slot after its index in the file.
    positions: Vec<usize>,
    uses: Vec<(Owner, UseSets)>,
}

impl FileUses {
    fn new(definitions: usize) -> Self {
        Self {
            positions: vec![usize::MAX; definitions + 1],
            uses: Vec::new(),
        }
    }

    /// Get the uses of an owner, to add to them.
    fn entry(&mut self, owner: Owner) -> &mut UseSets {
        let position = &mut self.positions[owner.map_or(0, |index| index.get() + 1)];
        if *position == usize::MAX {
            *position = self.uses.len();
            self.uses.push((owner, UseSets::default()));
        }
        &mut self.uses[*position].1
    }
}

/// Find what the code of each owner uses.
///
/// A plain name refers to the module that it is read in, and an imported name to the module that it
/// is imported from. A member of a class of the project that is plain, as in `self.name`,
/// `super().name`, `Class.name` or `Class().name`, is matched in the classes that it can be in, and
/// any other attribute of an object by name only. A TypedDict of the project that is read as a whole,
/// or passed to a function from outside the project, has all its fields used, and those of the
/// TypedDicts that it inherits from, as does one that a framework reads whole, as in
/// `framework_reads`, each by its module, the function that reads it, and its name as it is written.
pub(super) fn find_uses(
    project: &Project,
    classes: &Classes,
    reads: Vec<LazyReads>,
    framework_reads: &TypedDictReads,
    cache: Option<CachedUses>,
    writes: &rayon::Scope<'_>,
) -> (AllUses, Option<ExternalInputs>) {
    let finder = UseFinder::new(project, classes, framework_reads);
    let resolve = |(file, reads): (FileId, FileReads)| finder.file_uses(file, reads);
    let (found, reused) = if let Some(cache) = cache {
        let shared = shared_inputs(project, classes, &finder.typed_dict_names);
        cache.resolve(
            reads,
            project,
            classes,
            shared,
            classes.hierarchy.resolver(),
            resolve,
            writes,
        )
    } else {
        (
            reads
                .into_par_iter()
                .enumerate()
                .map(|(file, reads)| resolve((FileId::new(file), reads.into_reads())))
                .collect(),
            None,
        )
    };
    // It has many small parts, which take a while to drop.
    let imported_objects = finder.imported_objects;
    rayon::spawn(move || drop(imported_objects));
    (AllUses::from_files(project, found), reused)
}

/// What the uses of each file are found from, which the threads that find them share.
struct UseFinder<'a> {
    project: &'a Project,
    classes: &'a Classes<'a>,
    resolver: &'a Resolver,
    framework_reads: &'a TypedDictReads<'a>,
    /// The names of the TypedDicts, and of the module variables assigned one.
    typed_dict_names: FxHashSet<&'a str>,
    /// The names of the fields of the TypedDicts. The graph matches string keys only to those, so
    /// that unrelated mapping reads need no space in the graph.
    field_names: FxHashSet<&'a str>,
    returns: Returns<'a>,
    /// The names of the enums of each module. An object is only read for the members of an enum, so
    /// the others, which are most, are not kept.
    enum_names: FxHashMap<FileId, FxHashSet<&'a str>>,
    /// The names that a star import of each module uses.
    star_imported_names: Memo<FileId, Arc<[(FileId, Name)]>>,
    /// The objects that each imported name stands for. Many files read the same imported names, so
    /// what each stands for is found once.
    imported_objects: Memo<String, Objects>,
}

impl<'a> UseFinder<'a> {
    fn new(
        project: &'a Project,
        classes: &'a Classes<'a>,
        framework_reads: &'a TypedDictReads<'a>,
    ) -> Self {
        let mut typed_dict_names = FxHashSet::default();
        let mut field_names = FxHashSet::default();
        for (class, fields) in classes.typed_dicts() {
            typed_dict_names.insert(project.definitions[class.get()].name.as_str());
            field_names.extend(
                fields
                    .iter()
                    .map(|&id| project.definitions[id.get()].name.as_str()),
            );
        }
        // Include module variables assigned a TypedDict, such as `Message = Request | Response`.
        let aliases: Vec<&str> = project
            .facts
            .iter()
            .flat_map(|facts| &facts.references.aliases)
            .filter(|(_, values)| {
                values.iter().any(|value| {
                    typed_dict_names.contains(value.rsplit('.').next().unwrap_or(value))
                })
            })
            .map(|(name, _)| name.as_str())
            .collect();
        typed_dict_names.extend(aliases);
        let mut enum_names: FxHashMap<FileId, FxHashSet<&str>> = FxHashMap::default();
        for (class, _) in classes.enums() {
            enum_names
                .entry(project.definition_files[class.get()])
                .or_default()
                .insert(project.definitions[class.get()].qualified_name.as_str());
        }
        Self {
            project,
            classes,
            resolver: classes.hierarchy.resolver(),
            framework_reads,
            returns: Returns::new(project, &typed_dict_names),
            typed_dict_names,
            field_names,
            enum_names,
            star_imported_names: Memo::default(),
            imported_objects: Memo::default(),
        }
    }

    /// Find what the code of each owner of a file uses. Each file is read on its own, and its uses
    /// are those of its own codes.
    fn file_uses(&self, file: FileId, reads: FileReads) -> Vec<(Owner, Uses)> {
        let mut uses = FileUses::new(self.project.file_definitions(file).len());
        let mut whole_reads = WholeReads::default();
        self.add_names(file, &reads.reads, &mut uses);
        self.add_imported_names(file, &reads.imported_reads, &mut uses);
        self.add_star_imports(file, &mut uses);
        self.add_passed_modules(file, &reads, &mut uses);
        for (owner, name) in reads.attributes {
            uses.entry(owner).attributes.insert(name);
        }
        self.add_members(file, &reads.members, &mut uses);
        for (owner, name) in reads.keys {
            if self.field_names.contains(name.as_str()) {
                uses.entry(owner).extra_mut().keys.insert(name);
            }
        }
        self.add_whole_reads(file, &reads.whole_reads, &mut whole_reads, &mut uses);
        for (owner, index) in reads.local_reads {
            uses.entry(owner)
                .definitions
                .insert(self.project.id(file, Index::new(index)));
        }
        self.add_namespace_reads(file, &reads.namespace_reads, &mut uses);
        self.add_local_objects(file, &reads.local_objects, &mut uses);
        self.add_framework_reads(file, &mut whole_reads, &mut uses);
        uses.uses
            .into_iter()
            .map(|(owner, sets)| (owner, sets.into_uses()))
            .collect()
    }

    /// Check whether an object of a module is an enum or read from one.
    fn reads_enum(&self, file: FileId, parts: &[Name]) -> bool {
        self.enum_names.get(&file).is_some_and(|names| {
            (1..=parts.len()).any(|index| names.contains(parts[..index].join(".").as_str()))
        })
    }

    /// Add the reads of the names of the module itself, and of what is read from them.
    fn add_names(&self, file: FileId, reads: &[Read], uses: &mut FileUses) {
        let module = &self.project.names[file.get()].name;
        for read in reads {
            let owner_uses = uses.entry(read.owner);
            owner_uses.names.insert((file, read.root.clone()));
            // A plain name needs no chain unless it can read an enum.
            if read.reads_object && self.enum_names.contains_key(&file) {
                let parts: Vec<_> = std::iter::once(&read.root)
                    .chain(&read.attributes)
                    .cloned()
                    .collect();
                if self.reads_enum(file, &parts) {
                    owner_uses.extra_mut().objects.insert((file, parts));
                }
            }
            // Each attribute, and the one read from the result of the call, is read from the
            // chain before it.
            if !read.attributes.is_empty() || read.called.is_some() {
                let mut written = join(module, &read.root);
                for attribute in &read.attributes {
                    owner_uses.add_member(self.classes.read_from(&written, attribute), attribute);
                    written.push('.');
                    written.push_str(attribute);
                }
                if let Some(called) = &read.called {
                    owner_uses.add_member(self.classes.read_from(&written, called), called);
                }
            }
        }
    }

    /// Add the reads of the names that the module imports, and of what is read from them.
    fn add_imported_names(&self, file: FileId, reads: &[ImportedRead], uses: &mut FileUses) {
        for read in reads {
            let owner_uses = uses.entry(read.owner);
            let Some(mut dotted) = imported_name(&self.project.names[file.get()], &read.binding)
            else {
                owner_uses
                    .attributes
                    .extend(read.attributes.iter().chain(&read.called).cloned());
                continue;
            };
            // What follows the last name that a module of the project holds is read from an object.
            let mut first = 0;
            let mut end = dotted.len();
            for (index, attribute) in read.attributes.iter().enumerate() {
                let module = self.project.files_by_name.contains(&dotted);
                dotted.push('.');
                dotted.push_str(attribute);
                if module {
                    first = index + 1;
                    end = dotted.len();
                }
            }
            // A module of the project read as an object, other than to read a name from it.
            if read.passed {
                let modules = passed_modules(self.project, &dotted);
                if !modules.is_empty() {
                    owner_uses.extra_mut().escaped.extend(modules);
                }
            }
            // The import alone does not use the name: a read of it does, in each module that it is
            // imported through.
            let objects = self
                .imported_objects
                .get(dotted.as_str())
                .unwrap_or_else(|| {
                    let objects: Objects = imported_objects(self.project, self.resolver, &dotted)
                        .into_iter()
                        .collect();
                    self.imported_objects
                        .insert(dotted.clone(), objects.clone());
                    objects
                });
            owner_uses.names.extend(
                objects
                    .iter()
                    .map(|(file, parts)| (*file, parts[0].clone())),
            );
            if read.reads_object {
                let enums = objects
                    .iter()
                    .filter(|(file, parts)| self.reads_enum(*file, parts));
                for object in enums {
                    owner_uses.extra_mut().objects.insert(object.clone());
                }
            }
            if let Some(called) = &read.called {
                owner_uses.add_member(self.classes.read_from(&dotted, called), called);
            }
            for attribute in &read.attributes[first..] {
                owner_uses.add_member(self.classes.read_from(&dotted[..end], attribute), attribute);
                end += 1 + attribute.len();
            }
        }
    }

    /// Add the modules that the module star imports, with the names that it gets through them.
    fn add_star_imports(&self, file: FileId, uses: &mut FileUses) {
        for import in &self.project.facts[file.get()].references.imports {
            if import.name != "*" {
                continue;
            }
            let module = self.project.names[file.get()]
                .resolve(import.module.as_deref(), import.level)
                .unwrap_or_default();
            for &imported in self
                .project
                .files_by_name
                .get(&module)
                .into_iter()
                .flatten()
            {
                let owner_uses = uses.entry(import.owner);
                owner_uses.extra_mut().stars.insert(imported);
                let names = self.star_imported_names.get(&imported).unwrap_or_else(|| {
                    let names: Arc<[_]> =
                        imported_public_names(self.project, self.resolver, imported).into();
                    self.star_imported_names.insert(imported, names.clone());
                    names
                });
                owner_uses.names.extend(names.iter().cloned());
            }
        }
    }

    /// Add the modules that are passed on as objects, and the names read through a module pattern.
    fn add_passed_modules(&self, file: FileId, reads: &FileReads, uses: &mut FileUses) {
        for owner in &reads.passed_self {
            uses.entry(*owner).extra_mut().escaped.insert(file);
        }
        for (owner, pattern) in &reads.passed_patterns {
            if let Some(parts) = pattern.resolve(&self.project.names[file.get()]) {
                let matching = (0..self.project.files.len())
                    .map(FileId::new)
                    .filter(|&module| self.project.names[module.get()].matches(&parts));
                for module in matching {
                    uses.entry(*owner).extra_mut().escaped.insert(module);
                }
            }
        }
        for (owner, pattern, name) in &reads.pattern_reads {
            if let Some(parts) = pattern.resolve(&self.project.names[file.get()]) {
                uses.entry(*owner)
                    .extra_mut()
                    .patterns
                    .insert((parts, name.clone()));
            }
        }
    }

    /// Add the reads of the members of the class of a method.
    fn add_members(&self, file: FileId, members: &[(Owner, Receiver, Name)], uses: &mut FileUses) {
        for (owner, receiver, name) in members {
            let (Receiver::Own(class) | Receiver::Super(class)) = *receiver;
            let is_super = matches!(receiver, Receiver::Super(_));
            let class = self.project.id(file, class);
            let mut found = self.classes.read_from_own(class, name, is_super);
            // An assignment to `self.name` that calls a setter is not an attribute of its own.
            if let Some(found) = &mut found
                && !found.is_empty()
                && let Some(plain) = property_name(name)
            {
                found.extend(self.classes.own_attributes(self.project, class, plain));
            }
            uses.entry(*owner).add_member(found, name);
        }
    }

    /// Add the fields of the TypedDicts that are read as a whole.
    fn add_whole_reads<'r>(
        &self,
        file: FileId,
        reads: &'r [WholeRead],
        whole_reads: &mut WholeReads<'r>,
        uses: &mut FileUses,
    ) where
        'a: 'r,
    {
        for read in reads {
            let mut fields = self.whole_read_fields(
                whole_reads,
                file,
                &read.value,
                read.key.as_deref(),
                read.reader.is_some(),
            );
            for (function_file, written) in
                self.returns.called(self.project, self.classes, file, read)
            {
                fields.extend(self.whole_read_fields(
                    whole_reads,
                    function_file,
                    written,
                    read.key.as_deref(),
                    read.reader.is_some(),
                ));
            }
            if !fields.is_empty()
                && read
                    .reader
                    .as_ref()
                    .is_none_or(|reader| match &read.local_import {
                        Some(binding) => is_external_import(self.project, file, binding, reader),
                        None => match reader.split_once("().") {
                            Some((class, method)) => is_inherited_external(
                                self.project,
                                self.classes,
                                file,
                                class,
                                method,
                            ),
                            None => is_external(self.project, self.resolver, file, reader),
                        },
                    })
            {
                uses.entry(read.owner).definitions.extend(fields);
            }
        }
    }

    /// Add the reads of the namespace of the module as a whole, each of which reads all its names.
    fn add_namespace_reads(&self, file: FileId, owners: &[Owner], uses: &mut FileUses) {
        for owner in owners {
            let names = self
                .project
                .file_definitions(file)
                .iter()
                .filter(|definition| definition.class.is_none())
                .map(|definition| (file, Name::new(&definition.name)));
            uses.entry(*owner).names.extend(names);
        }
    }

    /// Add the enums of a function that the function reads.
    fn add_local_objects(
        &self,
        file: FileId,
        objects: &[(Owner, usize, Vec<Name>)],
        uses: &mut FileUses,
    ) {
        // An object of a function is read by its name in the module, such as an enum in a function.
        for (owner, index, attributes) in objects {
            let definition =
                &self.project.definitions[self.project.id(file, Index::new(*index)).get()];
            let mut parts = vec![Name::new(&definition.qualified_name)];
            parts.extend(attributes.iter().cloned());
            if self.reads_enum(file, &parts) {
                uses.entry(*owner).extra_mut().objects.insert((file, parts));
            }
        }
    }

    /// Add the fields of the TypedDicts that a framework reads as a whole.
    fn add_framework_reads<'r>(
        &self,
        file: FileId,
        whole_reads: &mut WholeReads<'r>,
        uses: &mut FileUses,
    ) where
        'a: 'r,
    {
        // A framework that validates or serializes a TypedDict reads the values of its fields whole
        // too.
        for &(owner, value) in self.framework_reads.get(&file.get()).into_iter().flatten() {
            let fields = self.whole_read_fields(whole_reads, file, value, None, true);
            if !fields.is_empty() {
                uses.entry(owner).definitions.extend(fields);
            }
        }
    }

    /// Get the fields of the TypedDicts that a value read whole is the result of calling or is
    /// annotated with, as it is written in a module, or, for a key, those of the TypedDicts that the
    /// field of that name is annotated with. A function that reads a value whole, such as one that
    /// serializes it, reads the values of its fields whole too, as do nested reads.
    ///
    /// The fields of each read are kept, as a module reads the same value whole many times.
    fn whole_read_fields<'r>(
        &self,
        found: &mut WholeReads<'r>,
        file: FileId,
        value: &'r str,
        key: Option<&'r str>,
        nested: bool,
    ) -> Vec<DefinitionId> {
        if self.typed_dict_names.is_empty() {
            return Vec::new();
        }
        // A TypedDict is called by its name, or by a name that it is imported as.
        let (root, _) = value.split_once('.').unwrap_or((value, ""));
        let last = value.rsplit('.').next().unwrap_or(value);
        let mut imported = self.project.facts[file.get()]
            .references
            .bindings
            .get(root)
            .into_iter()
            .flatten()
            .filter_map(|binding| binding.name.as_deref());
        if !self.typed_dict_names.contains(last)
            && !imported.any(|name| self.typed_dict_names.contains(name))
        {
            return Vec::new();
        }
        if let Some(fields) = found.get(&(file, value, key, nested)) {
            return fields.clone();
        }
        let mut fields: Vec<DefinitionId> = self
            .classes
            .hierarchy
            .resolve(file.get(), value)
            .iter()
            .flat_map(|dotted| self.classes.fields_of(dotted))
            .collect();
        let mut followed = FxHashSet::default();
        if let Some(key) = key {
            fields.retain(|&field| self.project.definitions[field.get()].name == key);
            fields = field_type_fields(self.project, self.classes, &fields, &mut followed);
        } else if nested {
            let mut seen: FxHashSet<DefinitionId> = fields.iter().copied().collect();
            let mut next = fields.clone();
            while !next.is_empty() {
                next = field_type_fields(self.project, self.classes, &next, &mut followed);
                next.retain(|&field| seen.insert(field));
                fields.extend(&next);
            }
        }
        found.insert((file, value, key, nested), fields.clone());
        fields
    }
}

/// Hash the TypedDicts and enums of the project, with the functions that return a TypedDict. What reads
/// one follows more than its name, so a change to any of them changes the uses of any file.
fn shared_inputs(project: &Project, classes: &Classes, typed_dict_names: &FxHashSet<&str>) -> u64 {
    let mut hash = XxHash3_64::new();
    for (class, fields) in classes.typed_dicts() {
        let file = project.definition_files[class.get()];
        (file, &project.definitions[class.get()].qualified_name).hash(&mut hash);
        for &field in fields {
            project.definitions[field.get()].name.hash(&mut hash);
            let types = &project.facts[project.definition_files[field.get()].get()]
                .references
                .field_types;
            types.get(&project.local_index(field).get()).hash(&mut hash);
        }
    }
    for (class, _) in classes.enums() {
        let file = project.definition_files[class.get()];
        (file, &project.definitions[class.get()].qualified_name).hash(&mut hash);
    }
    // The maps have no order, so the hashes of their entries are added.
    let mut entries = 0u64;
    let mut add = |entry: &dyn Fn(&mut XxHash3_64)| {
        let mut hash = XxHash3_64::new();
        entry(&mut hash);
        entries = entries.wrapping_add(hash.finish());
    };
    for (file, facts) in project.facts.iter().enumerate() {
        let file = FileId::new(file);
        let is_typed_dict =
            |value: &String| typed_dict_names.contains(value.rsplit('.').next().unwrap_or(value));
        for (name, values) in &facts.references.aliases {
            if values.iter().any(is_typed_dict) {
                add(&|hash| (file, name, values).hash(hash));
            }
        }
        for (index, written) in &facts.references.return_types {
            if written.iter().any(is_typed_dict) {
                let name = &project.definitions[project.id(file, *index).get()].qualified_name;
                add(&|hash| (file, name, written).hash(hash));
            }
        }
    }
    entries.hash(&mut hash);
    hash.finish()
}

/// The functions and methods of the project whose return is annotated with a TypedDict, so that a call
/// of one that is read whole reads it whole.
struct Returns<'a> {
    /// The names of the functions.
    names: FxHashSet<&'a str>,
    /// The functions by their dotted names, each with its module and the dotted names of the annotation
    /// of its return as they are written.
    by_name: FxHashMap<String, (FileId, &'a [String])>,
}

impl<'a> Returns<'a> {
    fn new(project: &'a Project, typed_dict_names: &FxHashSet<&str>) -> Self {
        let mut names = FxHashSet::default();
        let mut by_name = FxHashMap::default();
        for (file, facts) in project.facts.iter().enumerate() {
            let file = FileId::new(file);
            for (index, written) in &facts.references.return_types {
                if !written.iter().any(|value| {
                    typed_dict_names.contains(value.rsplit('.').next().unwrap_or(value))
                }) {
                    continue;
                }
                let definition = &project.definitions[project.id(file, *index).get()];
                names.insert(definition.name.as_str());
                let dotted = join(&project.names[file.get()].name, &definition.qualified_name);
                by_name.insert(dotted, (file, written.as_slice()));
            }
        }
        Self { names, by_name }
    }

    /// Get the functions that a value read whole is the result of calling, each with its module and
    /// the annotation of its return, for a call of a function by its name, as imported, or of a method
    /// through its class, `self` or `cls`.
    fn called(
        &self,
        project: &Project,
        classes: &Classes,
        file: FileId,
        read: &WholeRead,
    ) -> Vec<(FileId, &'a str)> {
        let last = read.value.rsplit('.').next().unwrap_or(&read.value);
        if !self.names.contains(last) {
            return Vec::new();
        }
        let mut value = read.value.clone();
        if let Some(("self" | "cls", rest)) = read.value.split_once('.') {
            let Some(class) = read
                .owner
                .and_then(|owner| project.class_name(project.id(file, owner)))
            else {
                return Vec::new();
            };
            value = format!("{class}.{rest}");
        }
        classes
            .hierarchy
            .resolve(file.get(), &value)
            .iter()
            .filter_map(|dotted| self.by_name.get(dotted.as_str()))
            .flat_map(|&(function_file, written)| {
                written
                    .iter()
                    .map(move |value| (function_file, value.as_str()))
            })
            .collect()
    }
}

/// The fields of each whole read, by its module, its value, its key and whether it is nested.
type WholeReads<'a> = FxHashMap<(FileId, &'a str, Option<&'a str>, bool), Vec<DefinitionId>>;

/// Get the fields of the TypedDicts that some fields of TypedDicts are annotated with.
///
/// An annotation is followed once, as it is written in its module: many fields are annotated with the
/// same union of many TypedDicts, as the ones of the schemas of Pydantic are, and each of them would
/// give all the fields of the union again.
fn field_type_fields<'a>(
    project: &'a Project,
    classes: &Classes,
    fields: &[DefinitionId],
    followed: &mut FxHashSet<(FileId, &'a str)>,
) -> Vec<DefinitionId> {
    let mut found = Vec::new();
    for &field in fields {
        let file = project.definition_files[field.get()];
        let index = project.local_index(field).get();
        for written in project.facts[file.get()]
            .references
            .field_types
            .get(&index)
            .into_iter()
            .flatten()
        {
            if !followed.insert((file, written.as_str())) {
                continue;
            }
            for dotted in classes.hierarchy.resolve(file.get(), written).iter() {
                found.extend(classes.fields_of(dotted));
            }
        }
    }
    found
}

/// Check whether a method of a class, as it is written in a module, is one that a class of the project
/// inherits from a base class outside the project, such as `post` of `Session` where `Session`
/// inherits from `requests.Session`.
fn is_inherited_external(
    project: &Project,
    classes: &Classes,
    file: FileId,
    class: &str,
    method: &str,
) -> bool {
    classes.inherits_from_outside(
        project,
        &classes.hierarchy.resolve(file.get(), class),
        method,
    )
}

/// Find the modules of the project that a dotted name, as imported, stands for. A name of a package
/// stands for its module unless the package binds the name to something else, as
/// `from .directive import directive` does.
fn passed_modules<'a>(project: &'a Project, full: &str) -> &'a [FileId] {
    let Some(files) = project.files_by_name.get(full) else {
        return &[];
    };
    let (package, last) = full.rsplit_once('.').unwrap_or(("", full));
    for &file in project.files_by_name.get(package).into_iter().flatten() {
        let references = &project.facts[file.get()].references;
        let rebound = references
            .bindings
            .get(last)
            .into_iter()
            .flatten()
            .any(|binding| {
                imported_name(&project.names[file.get()], binding).is_none_or(|name| name != full)
            });
        let defined = project
            .file_definitions(file)
            .iter()
            .any(|definition| definition.class.is_none() && definition.name == last);
        if rebound || defined {
            return &[];
        }
    }
    files
}

/// Find the names that a star import of a module uses through the imports of the module: the public
/// names that it imports at its top level, in each module that they are imported through. A module
/// with `__all__` star exports only the names in it, which it reads already.
fn imported_public_names(
    project: &Project,
    resolver: &Resolver,
    file: FileId,
) -> Vec<(FileId, Name)> {
    let references = &project.facts[file.get()].references;
    if references.has_all {
        return Vec::new();
    }
    let module = &project.names[file.get()].name;
    references
        .bindings
        .keys()
        .filter(|name| !name.starts_with('_'))
        .flat_map(|name| imported_objects(project, resolver, &join(module, name)))
        .map(|(file, parts)| (file, parts[0].clone()))
        .collect()
}

/// Find the names that a module imports at its top level, each with the name of a module of the
/// project that it stands for, by that module.
pub(super) fn imported_names(
    project: &Project,
    resolver: &Resolver,
    file: FileId,
) -> Vec<(Name, (FileId, Name))> {
    let module = &project.names[file.get()].name;
    let bindings = project.facts[file.get()].references.bindings.keys();
    bindings
        .flat_map(|name| {
            imported_objects(project, resolver, &join(module, name))
                .into_iter()
                .filter(|(_, parts)| parts.len() == 1)
                .map(move |(origin, mut parts)| (Name::new(name), (origin, parts.remove(0))))
        })
        .collect()
}

/// Find the objects of the modules of the project that a dotted name stands for, through the modules
/// that import it in turn, star import it or give it out from their `__getattr__`.
///
/// Returns each object with each module of the project that a start of one of the names of it is, and
/// the rest of that name.
fn imported_objects(
    project: &Project,
    resolver: &Resolver,
    name: &str,
) -> FxHashSet<(FileId, Vec<Name>)> {
    let mut found = FxHashSet::default();
    for alias in resolver.project_aliases(name).iter() {
        for (index, _) in alias.match_indices('.') {
            for &module in project
                .files_by_name
                .get(&alias[..index])
                .into_iter()
                .flatten()
            {
                let rest = alias[index + 1..].split('.').map(Name::new).collect();
                found.insert((module, rest));
            }
        }
    }
    found
}

impl UseSets {
    /// Preserve the iteration order of each set, which determines the first path to
    /// a definition shown by a reveal comment.
    fn into_uses(self) -> Uses {
        Uses {
            names: self.names.into_iter().collect(),
            attributes: self.attributes.into_iter().collect(),
            definitions: self.definitions.into_iter().collect(),
            extra: self.extra,
        }
    }

    fn extra_mut(&mut self) -> &mut ExtraUses {
        self.extra.get_or_insert_default()
    }

    /// Add a read of a member: the definitions that it can stand for, or its name if it is not known
    /// what it is read from.
    fn add_member(&mut self, found: Option<Vec<DefinitionId>>, name: &Name) {
        match found {
            Some(found) => self.definitions.extend(found),
            None => {
                self.attributes.insert(name.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ruff_python_ast::name::Name;

    use super::{DefinitionId, FileId, FileUses, UseSets};
    use crate::references::Index;

    #[test]
    fn compact_uses_keep_the_order_of_distinct_reads() {
        let mut sets = UseSets::default();
        for id in [7, 3, 7, 1, 5] {
            sets.names.insert((FileId::new(id), Name::new("run")));
            sets.definitions.insert(DefinitionId::new(id));
        }
        sets.attributes.insert(Name::new("value"));
        sets.extra_mut().stars.insert(FileId::new(4));

        let names: Vec<_> = sets.names.iter().cloned().collect();
        let definitions: Vec<_> = sets.definitions.iter().copied().collect();
        let uses = sets.into_uses();
        assert_eq!(uses.names.as_ref(), names);
        assert_eq!(uses.definitions.as_ref(), definitions);
        assert_eq!(uses.attributes.as_ref(), &[Name::new("value")]);
        assert!(uses.extra.unwrap().stars.contains(&FileId::new(4)));
    }

    #[test]
    fn file_uses_keep_the_module_and_functions_separate() {
        let mut file = FileUses::new(5);
        let first = Some(Index::new(0));
        let last = Some(Index::new(4));
        file.entry(last).extra_mut().stars.insert(FileId::new(7));
        file.entry(None).definitions.insert(DefinitionId::new(1));
        file.entry(first).definitions.insert(DefinitionId::new(2));

        assert!(file.entry(None).definitions.contains(&DefinitionId::new(1)));
        assert!(
            !file
                .entry(first)
                .definitions
                .contains(&DefinitionId::new(1))
        );
        assert!(file.entry(first).extra.is_none());
        assert!(
            file.entry(last)
                .extra
                .as_ref()
                .unwrap()
                .stars
                .contains(&FileId::new(7))
        );
        assert_eq!(file.uses.len(), 3);
    }
}
