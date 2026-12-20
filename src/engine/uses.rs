//! What the code of each owner of a project uses: the names, attributes, keys and objects it reads.

use std::cell::RefCell;
use std::sync::Arc;

use rayon::prelude::*;
use ruff_python_ast::name::Name;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

use crate::cache::keys::{
    FileKeys, Intern, KeyedMemo, Recorder, UnitKeys, record_context, record_external,
    record_interface, record_module_name,
};
use crate::definitions::property_name;
use crate::frameworks::TypedDictReads;
use crate::names::{NameId, Names as NameTable};
use crate::references::{FileReads, Owner, Receiver, WholeRead};
use crate::resolver::{Resolver, imported_name, join};

use super::{Classes, CodeId, DefinitionId, Project, is_external, is_external_import};

/// What the code of an owner uses.
#[derive(Default)]
pub(super) struct Uses {
    /// The names of the modules of the project that the code uses, each with its module, by their
    /// numbers in the table of names of the check, as are the names, keys and parts below.
    pub(super) names: FxHashSet<(usize, NameId)>,
    /// The names that the code reads as attributes of an object.
    pub(super) attributes: FxHashSet<NameId>,
    /// The functions and classes that are local variables of a function, the members of a class read
    /// in its class body, and the members that a read through a class or its first parameter can
    /// stand for, that the code reads.
    pub(super) definitions: FxHashSet<DefinitionId>,
    /// Only allocate the less common kinds of reads when one occurs.
    pub(super) extra: Option<Box<ExtraUses>>,
}

/// Reads of mapping keys, enums, module patterns, escaped modules and star imports.
#[derive(Default)]
pub(super) struct ExtraUses {
    /// The string keys that the code reads from a mapping.
    pub(super) keys: FxHashSet<NameId>,
    /// The objects of the modules of the project that the code reads, each with its module and the
    /// parts of its name in the module followed by the attributes that are read from it, in order.
    pub(super) objects: FxHashSet<(usize, Box<[NameId]>)>,
    /// The names that the code reads from some module whose name matches a pattern, each with the
    /// literal parts of the pattern, the first resolved, as `ModulePattern` holds them.
    pub(super) patterns: FxHashSet<(Box<[NameId]>, NameId)>,
    /// The modules of the project that the code reads as objects, other than to read a name from them,
    /// such as by passing them to a function. Any name read from an object can be read from them.
    pub(super) escaped: FxHashSet<usize>,
    /// The modules that the code star imports.
    pub(super) stars: FxHashSet<usize>,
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
        let mut slots = vec![Self::NONE; project.files.len() + project.definitions.len()];
        let mut uses = Vec::with_capacity(files.iter().map(Vec::len).sum());
        for (file, owners) in files.into_iter().enumerate() {
            for (owner, reads) in owners {
                slots[project.code(file, owner)] =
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

    /// Get the uses of a code, or None if it uses nothing.
    pub(super) fn get(&self, code: CodeId) -> Option<&Uses> {
        let slot = self.slots[code];
        (slot != Self::NONE).then(|| &self.uses[slot as usize])
    }
}

/// The objects that an imported name stands for, as `imported_objects` finds them, shared.
/// Each object is kept with the number of its first part too, as it is read for each read of the name.
type Objects = Arc<[(usize, NameId, Vec<Name>)]>;

/// What the codes of one file use, each with its code, and the keys that the uses of the file read.
pub(super) type FileFound = (Vec<(Owner, Uses)>, UnitKeys);

/// What the owners of one file use, in the order that each first uses something.
struct FileUses {
    /// Slot zero is the module. Each definition has the slot after its index in the file.
    positions: Vec<usize>,
    uses: Vec<(Owner, Uses)>,
}

impl FileUses {
    fn new(definitions: usize) -> Self {
        Self {
            positions: vec![usize::MAX; definitions + 1],
            uses: Vec::new(),
        }
    }

    /// Get the uses of an owner, to add to them.
    fn entry(&mut self, owner: Owner) -> &mut Uses {
        let position = &mut self.positions[owner.map_or(0, |index| index.get() + 1)];
        if *position == usize::MAX {
            *position = self.uses.len();
            self.uses.push((owner, Uses::default()));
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
///
/// The names that are found are numbered in `names`.
///
/// Returns the uses with the keys that the uses of each file read, by its index: the interfaces of the
/// files that it looked into, the module names that it looked up, the modules outside the project that
/// it asked for, and the project context if it read it. With `record`, it also returns the reads, which
/// the cache keeps, and none otherwise.
pub(super) fn find_uses(
    project: &Project,
    names: &NameTable,
    classes: &Classes,
    reads: Vec<FileReads>,
    framework_reads: &TypedDictReads,
    reused: Vec<Option<FileFound>>,
    record: bool,
) -> (AllUses, FileKeys, Vec<FileReads>) {
    let resolver = classes.hierarchy.resolver();
    // The graph matches string keys only to TypedDict fields. Keep their names so that
    // unrelated mapping reads need no space in the graph.
    let mut typed_dict_names = FxHashSet::default();
    let mut field_names = FxHashSet::default();
    for (class, fields) in classes.typed_dicts() {
        typed_dict_names.insert(project.definitions[class].name.as_str());
        field_names.extend(
            fields
                .iter()
                .map(|&id| project.definitions[id].name.as_str()),
        );
    }
    // Include module variables assigned a TypedDict, such as `Message = Request | Response`.
    let aliases: Vec<&str> = project
        .facts
        .iter()
        .flat_map(|facts| &facts.references.aliases)
        .filter(|(_, values)| {
            values
                .iter()
                .any(|value| typed_dict_names.contains(value.rsplit('.').next().unwrap_or(value)))
        })
        .map(|(name, _)| name.as_str())
        .collect();
    typed_dict_names.extend(aliases);
    let returns = Returns::new(project, &typed_dict_names);
    // The answers that the files share keep the keys that they were found from, which each file that
    // reads them records.
    let star_imported_names: KeyedMemo<usize, Arc<Vec<(usize, NameId)>>> = KeyedMemo::default();
    let imported_cache: KeyedMemo<String, Objects> = KeyedMemo::default();
    // An object is only read for the members of an enum, so the others, which are most, are not kept.
    let mut enum_names: FxHashMap<usize, FxHashSet<&str>> = FxHashMap::default();
    for (class, _) in classes.enums() {
        enum_names
            .entry(project.definition_files[class])
            .or_default()
            .insert(project.definitions[class].qualified_name.as_str());
    }
    // Which classes are enums depends on the classes of the whole project.
    let reads_enum = |file: usize, parts: &[Name]| {
        record_context();
        enum_names.get(&file).is_some_and(|names| {
            (1..=parts.len()).any(|index| names.contains(parts[..index].join(".").as_str()))
        })
    };
    // Each file is read on its own, and its uses are those of its own codes.
    let file_uses = |file: usize, reads: &FileReads| -> FileFound {
        let names = &FileNames::new(names);
        // Without a cache, the keys are not recorded.
        let recorder = record.then(|| Recorder::start(names.table));
        // The file reads its own interface, such as its imports, besides its reads.
        record_interface(file);
        // A name built when the code runs was replaced by the names of the definitions of the whole
        // project that it matches, and a framework reads a TypedDict whole by what the hints of the
        // file resolve to: both depend on the project context.
        let file_facts = &project.facts[file];
        if file_facts.references.has_name_patterns
            || !file_facts.hints.type_adapters.is_empty()
            || !file_facts.references.field_types.is_empty()
        {
            record_context();
        }
        // The imports of a script were made relative where a module beside it has their name, and no
        // module of the project or outside it does.
        if file_facts.is_script {
            record_context();
            for module in file_facts
                .references
                .imports
                .iter()
                .filter_map(|import| import.module.as_deref())
            {
                record_external(names, module.split('.').next().unwrap_or(module));
            }
        }
        let mut uses = FileUses::new(project.file_definitions(file).len());
        let mut whole_reads = WholeReads::default();
        let references = &project.facts[file].references;
        let module = &project.names[file].name;
        for read in &reads.reads {
            let owner_uses = uses.entry(read.owner);
            owner_uses.names.insert((file, names.intern(&read.root)));
            // A plain name needs no chain unless it can read an enum.
            if read.reads_object {
                record_context();
            }
            if read.reads_object && enum_names.contains_key(&file) {
                let parts: Vec<_> = std::iter::once(&read.root)
                    .chain(&read.attributes)
                    .cloned()
                    .collect();
                if reads_enum(file, &parts) {
                    owner_uses
                        .extra_mut()
                        .objects
                        .insert((file, intern_all(names, &parts)));
                }
            }
            // Each attribute, and the one read from the result of the call, is read from the
            // chain before it.
            if !read.attributes.is_empty() || read.called.is_some() {
                let mut written = join(module, &read.root);
                for attribute in &read.attributes {
                    owner_uses.add_member(names, classes.read_from(&written, attribute), attribute);
                    written.push('.');
                    written.push_str(attribute);
                }
                if let Some(called) = &read.called {
                    owner_uses.add_member(names, classes.read_from(&written, called), called);
                }
            }
        }

        for read in &reads.imported_reads {
            let owner_uses = uses.entry(read.owner);
            let Some(mut dotted) = imported_name(&project.names[file], &read.binding) else {
                owner_uses.attributes.extend(
                    read.attributes
                        .iter()
                        .chain(&read.called)
                        .map(|attribute| names.intern(attribute)),
                );
                continue;
            };
            // What follows the last name that a module of the project holds is read from an object.
            let mut first = 0;
            let mut end = dotted.len();
            for (index, attribute) in read.attributes.iter().enumerate() {
                record_module_name(names, &dotted);
                let module = project.files_by_name.contains_key(&dotted);
                dotted.push('.');
                dotted.push_str(attribute);
                if module {
                    first = index + 1;
                    end = dotted.len();
                }
            }
            // A module of the project read as an object, other than to read a name from it.
            if read.passed {
                let modules = passed_modules(project, names, &dotted);
                if !modules.is_empty() {
                    owner_uses.extra_mut().escaped.extend(modules);
                }
            }
            // The import alone does not use the name: a read of it does, in each module that it is
            // imported through.
            // Many files read the same imported names, so what each stands for is found once.
            let objects = imported_cache.get(dotted.as_str()).unwrap_or_else(|| {
                imported_cache.compute(dotted.clone(), || {
                    imported_objects(project, resolver, &dotted)
                        .into_iter()
                        .map(|(file, parts)| (file, names.intern(&parts[0]), parts))
                        .collect()
                })
            });
            owner_uses
                .names
                .extend(objects.iter().map(|(file, first, _)| (*file, *first)));
            if read.reads_object {
                let enums = objects
                    .iter()
                    .filter(|(file, _, parts)| reads_enum(*file, parts))
                    .map(|(file, _, parts)| (*file, intern_all(names, parts)));
                for object in enums {
                    owner_uses.extra_mut().objects.insert(object);
                }
            }
            if let Some(called) = &read.called {
                owner_uses.add_member(names, classes.read_from(&dotted, called), called);
            }
            for attribute in &read.attributes[first..] {
                owner_uses.add_member(
                    names,
                    classes.read_from(&dotted[..end], attribute),
                    attribute,
                );
                end += 1 + attribute.len();
            }
        }

        for import in &references.imports {
            if import.name != "*" {
                continue;
            }
            let module = project.names[file]
                .resolve(import.module.as_deref(), import.level)
                .unwrap_or_default();
            record_module_name(names, &module);
            for &imported in project.files_by_name.get(&module).into_iter().flatten() {
                let owner_uses = uses.entry(import.owner);
                owner_uses.extra_mut().stars.insert(imported);
                let found = star_imported_names.get(&imported).unwrap_or_else(|| {
                    star_imported_names.compute(imported, || {
                        let found = imported_public_names(project, resolver, imported)
                            .into_iter()
                            .map(|(file, name)| (file, names.intern(&name)))
                            .collect();
                        Arc::new(found)
                    })
                });
                owner_uses.names.extend(found.iter().copied());
            }
        }

        for owner in &reads.passed_self {
            uses.entry(*owner).extra_mut().escaped.insert(file);
        }
        for (owner, pattern) in &reads.passed_patterns {
            let mut parts = pattern.parts.clone();
            if let Some(first) = project.names[file].resolve(Some(&parts[0]), pattern.level) {
                parts[0] = first;
                // The modules that match depend on the names of every module.
                record_context();
                let matching = (0..project.files.len())
                    .filter(|&module| project.matches_pattern(module, &parts));
                for module in matching {
                    uses.entry(*owner).extra_mut().escaped.insert(module);
                }
            }
        }
        for (owner, pattern, name) in &reads.pattern_reads {
            let mut parts = pattern.parts.clone();
            if let Some(first) = project.names[file].resolve(Some(&parts[0]), pattern.level) {
                parts[0] = first;
                uses.entry(*owner)
                    .extra_mut()
                    .patterns
                    .insert((intern_all(names, &parts), names.intern(name)));
            }
        }
        for (owner, name) in &reads.attributes {
            uses.entry(*owner).attributes.insert(names.intern(name));
        }
        for (owner, receiver, name) in &reads.members {
            let (Receiver::Own(class) | Receiver::Super(class)) = *receiver;
            let is_super = matches!(receiver, Receiver::Super(_));
            let class = project.id(file, class);
            let mut found = classes.read_from_own(class, name, is_super);
            // An assignment to `self.name` that calls a setter is not an attribute of its own.
            if let Some(found) = &mut found
                && !found.is_empty()
                && let Some(plain) = property_name(name)
            {
                found.extend(classes.own_attributes(project, class, plain));
            }
            uses.entry(*owner).add_member(names, found, name);
        }
        for (owner, name) in &reads.keys {
            record_context();
            if field_names.contains(name.as_str()) {
                uses.entry(*owner)
                    .extra_mut()
                    .keys
                    .insert(names.intern(name));
            }
        }
        for read in &reads.whole_reads {
            let mut fields = whole_read_fields(
                project,
                classes,
                &typed_dict_names,
                &mut whole_reads,
                file,
                &read.value,
                read.key.as_deref(),
                read.reader.is_some(),
            );
            for (function_file, written) in returns.called(project, classes, file, read) {
                fields.extend(whole_read_fields(
                    project,
                    classes,
                    &typed_dict_names,
                    &mut whole_reads,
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
                        Some(binding) => is_external_import(project, file, binding, reader),
                        None => match reader.split_once("().") {
                            Some((class, method)) => {
                                is_inherited_external(project, classes, file, class, method)
                            }
                            None => is_external(project, resolver, file, reader),
                        },
                    })
            {
                uses.entry(read.owner).definitions.extend(fields);
            }
        }
        for (owner, index) in &reads.local_reads {
            uses.entry(*owner)
                .definitions
                .insert(project.first_definition[file] + index);
        }
        // The namespace of the module read as a whole reads each of its names.
        for owner in &reads.namespace_reads {
            let read = project
                .file_definitions(file)
                .iter()
                .filter(|definition| definition.class.is_none())
                .map(|definition| (file, names.intern(&definition.name)));
            uses.entry(*owner).names.extend(read);
        }
        // An object of a function is read by its name in the module, such as an enum in a function.
        for (owner, index, attributes) in &reads.local_objects {
            let definition = &project.definitions[project.first_definition[file] + index];
            // The whole qualified name is the first part, as an object of a function is read by it.
            let mut parts = vec![Name::new(&definition.qualified_name)];
            parts.extend(attributes.iter().cloned());
            if reads_enum(file, &parts) {
                uses.entry(*owner)
                    .extra_mut()
                    .objects
                    .insert((file, intern_all(names, &parts)));
            }
        }
        // The fields that a framework reads whole, found apart from the reads of the file itself.
        let mut whole_reads = WholeReads::default();
        for &(owner, value) in framework_reads.get(&file).into_iter().flatten() {
            let fields = whole_read_fields(
                project,
                classes,
                &typed_dict_names,
                &mut whole_reads,
                file,
                value,
                None,
                true,
            );
            if !fields.is_empty() {
                uses.entry(owner).definitions.extend(fields);
            }
        }
        let keys = recorder.map_or_else(|| UnitKeys::from_keys([]), Recorder::take);
        (uses.uses, keys)
    };
    // The uses of a file that the cache kept, and whose keys did not change, are not found again.
    let mut reused = reused;
    reused.resize_with(reads.len(), || None);
    // The reads of each file are freed once its uses are found, unless they are recorded.
    let (found, kept): (Vec<FileFound>, Vec<Option<FileReads>>) = reads
        .into_par_iter()
        .zip(reused)
        .enumerate()
        .map(|(file, (reads, reused))| {
            let found = reused.unwrap_or_else(|| file_uses(file, &reads));
            (found, record.then_some(reads))
        })
        .unzip();
    let kept: Vec<FileReads> = kept.into_iter().flatten().collect();
    let mut keys = FileKeys::with_capacity(
        found.len(),
        found.iter().map(|(_, file_keys)| file_keys.len()).sum(),
    );
    let files = found
        .into_iter()
        .map(|(file_uses, file_keys)| {
            keys.push(&file_keys);
            file_uses
        })
        .collect();
    let uses = AllUses::from_files(project, files);
    (uses, keys, kept)
}

/// The functions and methods of the project whose return is annotated with a TypedDict, so that a call
/// of one that is read whole reads it whole.
struct Returns<'a> {
    /// The names of the functions.
    names: FxHashSet<&'a str>,
    /// The functions by their dotted names, each with its module and the dotted names of the annotation
    /// of its return as they are written.
    by_name: FxHashMap<String, (usize, &'a [String])>,
}

impl<'a> Returns<'a> {
    fn new(project: &'a Project, typed_dict_names: &FxHashSet<&str>) -> Self {
        let mut names = FxHashSet::default();
        let mut by_name = FxHashMap::default();
        for (file, facts) in project.facts.iter().enumerate() {
            for (index, written) in &facts.references.return_types {
                if !written.iter().any(|value| {
                    typed_dict_names.contains(value.rsplit('.').next().unwrap_or(value))
                }) {
                    continue;
                }
                let definition = &project.definitions[project.id(file, *index)];
                names.insert(definition.name.as_str());
                let dotted = join(&project.names[file].name, &definition.qualified_name);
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
        file: usize,
        read: &WholeRead,
    ) -> Vec<(usize, &'a str)> {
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
            .resolve(file, &value)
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
type WholeReads<'a> = FxHashMap<(usize, &'a str, Option<&'a str>, bool), Vec<DefinitionId>>;

/// Get the fields of the TypedDicts that a value read whole is the result of calling or is annotated
/// with, as it is written in a module, or, for a key, those of the TypedDicts that the field of that
/// name is annotated with. A function that reads a value whole, such as one that serializes it, reads
/// the values of its fields whole too, as do nested reads.
///
/// The fields of each read are kept, as a module reads the same value whole many times.
fn whole_read_fields<'a>(
    project: &'a Project,
    classes: &Classes,
    typed_dict_names: &FxHashSet<&str>,
    found: &mut WholeReads<'a>,
    file: usize,
    value: &'a str,
    key: Option<&'a str>,
    nested: bool,
) -> Vec<DefinitionId> {
    // The TypedDicts and their fields depend on the classes of the whole project.
    record_context();
    if typed_dict_names.is_empty() {
        return Vec::new();
    }
    // A TypedDict is called by its name, or by a name that it is imported as.
    let (root, _) = value.split_once('.').unwrap_or((value, ""));
    let last = value.rsplit('.').next().unwrap_or(value);
    let mut imported = project.facts[file]
        .references
        .bindings
        .get(root)
        .into_iter()
        .flatten()
        .filter_map(|binding| binding.name.as_deref());
    if !typed_dict_names.contains(last) && !imported.any(|name| typed_dict_names.contains(name)) {
        return Vec::new();
    }
    if let Some(fields) = found.get(&(file, value, key, nested)) {
        return fields.clone();
    }
    let mut fields: Vec<DefinitionId> = classes
        .hierarchy
        .resolve(file, value)
        .iter()
        .flat_map(|dotted| classes.fields_of(dotted))
        .collect();
    let mut followed = FxHashSet::default();
    if let Some(key) = key {
        fields.retain(|&field| project.definitions[field].name == key);
        fields = field_type_fields(project, classes, &fields, &mut followed);
    } else if nested {
        let mut seen: FxHashSet<DefinitionId> = fields.iter().copied().collect();
        let mut next = fields.clone();
        while !next.is_empty() {
            next = field_type_fields(project, classes, &next, &mut followed);
            next.retain(|&field| seen.insert(field));
            fields.extend(&next);
        }
    }
    found.insert((file, value, key, nested), fields.clone());
    fields
}

/// Get the fields of the TypedDicts that some fields of TypedDicts are annotated with.
///
/// An annotation is followed once, as it is written in its module: many fields are annotated with the
/// same union of many TypedDicts, as the ones of the schemas of Pydantic are, and each of them would
/// give all the fields of the union again.
fn field_type_fields<'a>(
    project: &'a Project,
    classes: &Classes,
    fields: &[DefinitionId],
    followed: &mut FxHashSet<(usize, &'a str)>,
) -> Vec<DefinitionId> {
    let mut found = Vec::new();
    for &field in fields {
        let file = project.definition_files[field];
        let index = field - project.first_definition[file];
        for written in project.facts[file]
            .references
            .field_types
            .get(&index)
            .into_iter()
            .flatten()
        {
            if !followed.insert((file, written.as_str())) {
                continue;
            }
            for dotted in classes.hierarchy.resolve(file, written).iter() {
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
    file: usize,
    class: &str,
    method: &str,
) -> bool {
    classes.inherits_from_outside(project, &classes.hierarchy.resolve(file, class), method)
}

/// Find the modules of the project that a dotted name, as imported, stands for. A name of a package
/// stands for its module unless the package binds the name to something else, as
/// `from .directive import directive` does.
fn passed_modules<'a>(project: &'a Project, names: &FileNames, full: &str) -> &'a [usize] {
    record_module_name(names, full);
    let Some(files) = project.files_by_name.get(full) else {
        return &[];
    };
    let (package, last) = full.rsplit_once('.').unwrap_or(("", full));
    record_module_name(names, package);
    for &file in project.files_by_name.get(package).into_iter().flatten() {
        record_interface(file);
        let references = &project.facts[file].references;
        let rebound = references
            .bindings
            .get(last)
            .into_iter()
            .flatten()
            .any(|binding| {
                imported_name(&project.names[file], binding).is_none_or(|name| name != full)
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
    file: usize,
) -> Vec<(usize, Name)> {
    record_interface(file);
    let references = &project.facts[file].references;
    if references.has_all {
        return Vec::new();
    }
    let module = &project.names[file].name;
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
    file: usize,
) -> Vec<(Name, (usize, Name))> {
    let module = &project.names[file].name;
    let bindings = project.facts[file].references.bindings.keys();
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
) -> FxHashSet<(usize, Vec<Name>)> {
    let mut found = FxHashSet::default();
    for alias in resolver.project_aliases(name).iter() {
        for (index, _) in alias.match_indices('.') {
            record_module_name(resolver.names(), &alias[..index]);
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

impl Uses {
    fn extra_mut(&mut self) -> &mut ExtraUses {
        self.extra.get_or_insert_default()
    }

    /// Add a read of a member: the definitions that it can stand for, or its name if it is not known
    /// what it is read from.
    fn add_member(&mut self, names: &FileNames, found: Option<Vec<DefinitionId>>, name: &str) {
        match found {
            Some(found) => self.definitions.extend(found),
            None => {
                self.attributes.insert(names.intern(name));
            }
        }
    }
}

/// Number each of the parts of a name, in order.
fn intern_all(names: &FileNames, parts: &[impl AsRef<str>]) -> Box<[NameId]> {
    parts
        .iter()
        .map(|part| names.intern(part.as_ref()))
        .collect()
}

/// The table of names of the check, seen from the uses of one file. The numbers of the names that the
/// file reads are kept here too, so that the threads that read files at once take the lock of the
/// table once for each name of a file, rather than for each read of it.
struct FileNames<'a> {
    table: &'a NameTable,
    numbers: RefCell<FxHashMap<&'static str, NameId>>,
}

impl Intern for FileNames<'_> {
    fn intern(&self, name: &str) -> NameId {
        FileNames::intern(self, name)
    }
}

impl<'a> FileNames<'a> {
    /// Start with no names of the file.
    fn new(table: &'a NameTable) -> Self {
        Self {
            table,
            // A file reads about a hundred names, so the map seldom grows.
            numbers: RefCell::new(FxHashMap::with_capacity_and_hasher(128, FxBuildHasher)),
        }
    }

    /// Get the number of a name, giving it one if it is new.
    fn intern(&self, name: &str) -> NameId {
        if let Some(id) = self.numbers.borrow().get(name) {
            return *id;
        }
        let (id, text) = self.table.intern_text(name);
        self.numbers.borrow_mut().insert(text, id);
        id
    }
}

#[cfg(test)]
mod tests {
    use crate::cache::keys::Key;
    use crate::config::Config;
    use crate::engine::check;
    use crate::timings::Timings;

    /// Check a project of the given files, and get the keys that the uses of each read, by the name
    /// of the file, with the index of each file by its name.
    fn keys_of(files: &[(&str, &str)]) -> (FileKeys, impl Fn(&str) -> Key) {
        let directory = tempfile::tempdir().unwrap();
        for (name, source) in files {
            std::fs::write(directory.path().join(name), source).unwrap();
        }
        let root = directory.path().to_path_buf();
        let options = Config {
            root: root.clone(),
            ..Config::default()
        };
        let found = check(&options, &[root], &mut Timings::new(false), true);
        let names: Vec<String> = found
            .files
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        let interface = {
            let names = names.clone();
            move |name: &str| {
                let index = names.iter().position(|file| file == name).unwrap();
                Key::Interface(u32::try_from(index).expect("a test has few files"))
            }
        };
        let keys = names
            .into_iter()
            .enumerate()
            .map(|(index, name)| (name, found.keys.of(index).collect()))
            .collect();
        (keys, interface)
    }

    /// The keys of the uses of each file, by the name of the file.
    type FileKeys = Vec<(String, Vec<Key>)>;

    /// Whether the keys of a file hold a key, or the project context, which covers the interfaces and
    /// the module names.
    fn covers(keys: &[Key], key: Key) -> bool {
        keys.contains(&key) || keys.contains(&Key::Context)
    }

    fn keys_for<'a>(keys: &'a [(String, Vec<Key>)], name: &str) -> &'a [Key] {
        &keys.iter().find(|(file, _)| file == name).unwrap().1
    }

    #[test]
    fn keys_of_uses_name_the_files_looked_into() {
        let (keys, interface) = keys_of(&[
            ("a.py", "from b import x\nx()\n"),
            ("b.py", "def x():\n    pass\n"),
            ("c.py", "def y():\n    pass\n"),
        ]);
        let a = keys_for(&keys, "a.py");
        assert!(covers(a, interface("b.py")), "{a:?}");
        assert!(!a.contains(&interface("c.py")), "{a:?}");
    }

    #[test]
    fn keys_of_uses_follow_a_re_export() {
        let (keys, interface) = keys_of(&[
            ("a.py", "from b import x\nx()\n"),
            ("b.py", "from c import x\n"),
            ("c.py", "def x():\n    pass\n"),
        ]);
        let a = keys_for(&keys, "a.py");
        assert!(covers(a, interface("b.py")), "{a:?}");
        assert!(covers(a, interface("c.py")), "{a:?}");
    }

    #[test]
    fn keys_of_a_shared_answer_are_recorded_by_each_file() {
        let (keys, interface) = keys_of(&[
            ("a.py", "from b import x\nx()\n"),
            ("d.py", "from b import x\nx()\n"),
            ("b.py", "from c import x\n"),
            ("c.py", "def x():\n    pass\n"),
        ]);
        for name in ["a.py", "d.py"] {
            let found = keys_for(&keys, name);
            assert!(covers(found, interface("b.py")), "{name}: {found:?}");
            assert!(covers(found, interface("c.py")), "{name}: {found:?}");
        }
    }

    #[test]
    fn keys_of_uses_are_sorted_once_each() {
        let (keys, _) = keys_of(&[
            ("a.py", "import os\nfrom b import x\nx()\nos.path.join()\n"),
            ("b.py", "from c import x\n"),
            ("c.py", "def x():\n    pass\n"),
        ]);
        for (_, file_keys) in &keys {
            for (index, key) in file_keys.iter().enumerate() {
                assert!(!file_keys[index + 1..].contains(key), "{file_keys:?}");
            }
        }
    }
}

#[cfg(test)]
mod file_uses_tests {
    use super::FileUses;
    use crate::references::Index;

    #[test]
    fn file_uses_keep_the_module_and_functions_separate() {
        let mut file = FileUses::new(5);
        let first = Some(Index::new(0));
        let last = Some(Index::new(4));
        file.entry(last).extra_mut().stars.insert(7);
        file.entry(None).definitions.insert(1);
        file.entry(first).definitions.insert(2);

        assert!(file.entry(None).definitions.contains(&1));
        assert!(!file.entry(first).definitions.contains(&1));
        assert!(file.entry(first).extra.is_none());
        assert!(file.entry(last).extra.as_ref().unwrap().stars.contains(&7));
        assert_eq!(file.uses.len(), 3);
    }
}
