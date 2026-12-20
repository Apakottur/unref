//! What the code of each owner of a project uses: the names, attributes, keys and objects it reads.

use std::sync::Arc;

use rayon::prelude::*;
use ruff_python_ast::name::Name;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::definitions::property_name;
use crate::references::{FileReads, Owner, Receiver, WholeRead};
use crate::resolver::{Resolver, imported_name, join};
use crate::sync::Memo;

use super::{Classes, CodeId, DefinitionId, Project, is_external, is_external_import};

/// What the code of an owner uses.
#[derive(Default)]
pub(super) struct Uses {
    /// The names of the modules of the project that the code uses, each with its module.
    pub(super) names: FxHashSet<(usize, Name)>,
    /// The names that the code reads as attributes of an object.
    pub(super) attributes: FxHashSet<Name>,
    /// The functions and classes that are local variables of a function, the members of a class read
    /// in its class body, and the members that a read through a class or its first parameter can
    /// stand for, that the code reads.
    pub(super) definitions: FxHashSet<DefinitionId>,
    /// Only allocate the less common kinds of reads when one occurs.
    pub(super) extra: Option<Box<ExtraUses>>,
}

impl Uses {
    fn extra_mut(&mut self) -> &mut ExtraUses {
        self.extra.get_or_insert_default()
    }
}

/// Reads of mapping keys, enums, module patterns, escaped modules and star imports.
#[derive(Default)]
pub(super) struct ExtraUses {
    /// The string keys that the code reads from a mapping.
    pub(super) keys: FxHashSet<String>,
    /// The objects of the modules of the project that the code reads, each with its module and its
    /// name in the module followed by the attributes that are read from it, in order.
    pub(super) objects: FxHashSet<(usize, Vec<Name>)>,
    /// The names that the code reads from some module whose name matches a pattern, each with the
    /// literal parts of the pattern, the first resolved, as `ModulePattern` holds them.
    pub(super) patterns: FxHashSet<(Vec<String>, Name)>,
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

    fn new(codes: usize) -> Self {
        Self {
            slots: vec![Self::NONE; codes],
            uses: Vec::new(),
        }
    }

    /// Get the uses of a code, to add to them.
    fn entry(&mut self, code: CodeId) -> &mut Uses {
        let slot = &mut self.slots[code];
        if *slot == Self::NONE {
            *slot = u32::try_from(self.uses.len()).expect("fewer codes than u32::MAX");
            self.uses.push(Uses::default());
        }
        &mut self.uses[*slot as usize]
    }

    /// Set the uses of a code that has none yet.
    fn insert(&mut self, code: CodeId, uses: Uses) {
        self.slots[code] = u32::try_from(self.uses.len()).expect("fewer codes than u32::MAX");
        self.uses.push(uses);
    }

    /// The uses of every code that uses something.
    pub(super) fn iter(&self) -> impl Iterator<Item = &Uses> {
        self.uses.iter()
    }

    /// Get the uses of a code, or None if it uses nothing.
    pub(super) fn get(&self, code: CodeId) -> Option<&Uses> {
        let slot = self.slots[code];
        (slot != Self::NONE).then(|| &self.uses[slot as usize])
    }
}

/// The objects that an imported name stands for, as `imported_objects` finds them, shared.
type Objects = Arc<[(usize, Vec<Name>)]>;

/// What the codes of one file use, in the order that each first uses something.
#[derive(Default)]
struct FileUses {
    positions: FxHashMap<CodeId, usize>,
    uses: Vec<(CodeId, Uses)>,
}

impl FileUses {
    /// Get the uses of a code, to add to them.
    fn entry(&mut self, code: CodeId) -> &mut Uses {
        let position = *self.positions.entry(code).or_insert_with(|| {
            self.uses.push((code, Uses::default()));
            self.uses.len() - 1
        });
        &mut self.uses[position].1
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
    reads: Vec<FileReads>,
    framework_reads: &[(usize, Owner, String)],
) -> AllUses {
    let resolver = classes.hierarchy.resolver();
    // The names of the TypedDicts, so that a value that cannot be one is not resolved.
    let mut typed_dict_names: FxHashSet<&str> = classes
        .typed_dicts()
        .map(|(class, _)| project.definitions[class].name.as_str())
        .collect();
    // And the variables of modules that are assigned one, such as `Message = Request | Response`.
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
    let star_imported_names: Memo<usize, Arc<Vec<(usize, Name)>>> = Memo::default();
    let imported_cache: Memo<String, Objects> = Memo::default();
    // An object is only read for the members of an enum, so the others, which are most, are not kept.
    let mut enum_names: FxHashMap<usize, FxHashSet<&str>> = FxHashMap::default();
    for (class, _) in classes.enums() {
        enum_names
            .entry(project.definition_files[class])
            .or_default()
            .insert(project.definitions[class].qualified_name.as_str());
    }
    let reads_enum = |file: usize, parts: &[Name]| {
        enum_names.get(&file).is_some_and(|names| {
            (1..=parts.len()).any(|index| names.contains(parts[..index].join(".").as_str()))
        })
    };
    // Each file is read on its own, and its uses are those of its own codes.
    let file_uses = |(file, reads): (usize, FileReads)| -> Vec<(CodeId, Uses)> {
        let mut uses = FileUses::default();
        let mut whole_reads = WholeReads::default();
        let references = &project.facts[file].references;
        let module = &project.names[file].name;
        for read in &reads.reads {
            let owner_uses = uses.entry(project.code(file, read.owner));
            owner_uses.names.insert((file, read.root.clone()));
            // A plain name needs no chain unless it can read an enum.
            if read.reads_object && enum_names.contains_key(&file) {
                let parts: Vec<_> = std::iter::once(&read.root)
                    .chain(&read.attributes)
                    .cloned()
                    .collect();
                if reads_enum(file, &parts) {
                    owner_uses.extra_mut().objects.insert((file, parts));
                }
            }
            // Each attribute, and the one read from the result of the call, is read from the
            // chain before it.
            if !read.attributes.is_empty() || read.called.is_some() {
                let mut written = join(module, &read.root);
                for attribute in &read.attributes {
                    owner_uses.add_member(classes.read_from(&written, attribute), attribute);
                    written.push('.');
                    written.push_str(attribute);
                }
                if let Some(called) = &read.called {
                    owner_uses.add_member(classes.read_from(&written, called), called);
                }
            }
        }

        for read in &reads.imported_reads {
            let owner_uses = uses.entry(project.code(file, read.owner));
            let Some(mut dotted) = imported_name(&project.names[file], &read.binding) else {
                owner_uses
                    .attributes
                    .extend(read.attributes.iter().chain(&read.called).cloned());
                continue;
            };
            // What follows the last name that a module of the project holds is read from an object.
            let mut first = 0;
            let mut end = dotted.len();
            for (index, attribute) in read.attributes.iter().enumerate() {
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
                let modules = passed_modules(project, &dotted);
                if !modules.is_empty() {
                    owner_uses.extra_mut().escaped.extend(modules);
                }
            }
            // The import alone does not use the name: a read of it does, in each module that it is
            // imported through.
            // Many files read the same imported names, so what each stands for is found once.
            let objects = imported_cache.get(dotted.as_str()).unwrap_or_else(|| {
                let objects: Objects = imported_objects(project, resolver, &dotted)
                    .into_iter()
                    .collect();
                imported_cache.insert(dotted.clone(), objects.clone());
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
                    .filter(|(file, parts)| reads_enum(*file, parts));
                for object in enums {
                    owner_uses.extra_mut().objects.insert(object.clone());
                }
            }
            if let Some(called) = &read.called {
                owner_uses.add_member(classes.read_from(&dotted, called), called);
            }
            for attribute in &read.attributes[first..] {
                owner_uses.add_member(classes.read_from(&dotted[..end], attribute), attribute);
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
            for &imported in project.files_by_name.get(&module).into_iter().flatten() {
                let owner_uses = uses.entry(project.code(file, import.owner));
                owner_uses.extra_mut().stars.insert(imported);
                let names = star_imported_names.get(&imported).unwrap_or_else(|| {
                    let names = Arc::new(imported_public_names(project, resolver, imported));
                    star_imported_names.insert(imported, names.clone());
                    names
                });
                owner_uses.names.extend(names.iter().cloned());
            }
        }

        for owner in &reads.passed_self {
            uses.entry(project.code(file, *owner))
                .extra_mut()
                .escaped
                .insert(file);
        }
        for (owner, pattern) in &reads.passed_patterns {
            let mut parts = pattern.parts.clone();
            if let Some(first) = project.names[file].resolve(Some(&parts[0]), pattern.level) {
                parts[0] = first;
                let matching = (0..project.files.len())
                    .filter(|&module| project.matches_pattern(module, &parts));
                uses.entry(project.code(file, *owner))
                    .extra_mut()
                    .escaped
                    .extend(matching);
            }
        }
        for (owner, pattern, name) in &reads.pattern_reads {
            let mut parts = pattern.parts.clone();
            if let Some(first) = project.names[file].resolve(Some(&parts[0]), pattern.level) {
                parts[0] = first;
                uses.entry(project.code(file, *owner))
                    .extra_mut()
                    .patterns
                    .insert((parts, name.clone()));
            }
        }
        for (owner, name) in &reads.attributes {
            uses.entry(project.code(file, *owner))
                .attributes
                .insert(name.clone());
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
            uses.entry(project.code(file, *owner))
                .add_member(found, name);
        }
        for (owner, name) in &reads.keys {
            uses.entry(project.code(file, *owner))
                .extra_mut()
                .keys
                .insert(name.clone());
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
                uses.entry(project.code(file, read.owner))
                    .definitions
                    .extend(fields);
            }
        }
        for (owner, index) in &reads.local_reads {
            uses.entry(project.code(file, *owner))
                .definitions
                .insert(project.first_definition[file] + index);
        }
        // The namespace of the module read as a whole reads each of its names.
        for owner in &reads.namespace_reads {
            let names = project
                .file_definitions(file)
                .iter()
                .filter(|definition| definition.class.is_none())
                .map(|definition| (file, Name::new(&definition.name)));
            uses.entry(project.code(file, *owner)).names.extend(names);
        }
        // An object of a function is read by its name in the module, such as an enum in a function.
        for (owner, index, attributes) in &reads.local_objects {
            let definition = &project.definitions[project.first_definition[file] + index];
            let mut parts = vec![Name::new(&definition.qualified_name)];
            parts.extend(attributes.iter().cloned());
            if reads_enum(file, &parts) {
                uses.entry(project.code(file, *owner))
                    .extra_mut()
                    .objects
                    .insert((file, parts));
            }
        }
        uses.uses
    };
    let found: Vec<Vec<(CodeId, Uses)>> =
        reads.into_par_iter().enumerate().map(file_uses).collect();
    let mut uses = AllUses::new(project.files.len() + project.definitions.len());
    uses.uses
        .reserve_exact(found.iter().map(Vec::len).sum::<usize>() + framework_reads.len());
    for (code, code_uses) in found.into_iter().flatten() {
        uses.insert(code, code_uses);
    }
    let mut whole_reads = WholeReads::default();
    // A framework that validates or serializes a TypedDict reads the values of its fields whole too.
    for (file, owner, value) in framework_reads {
        let fields = whole_read_fields(
            project,
            classes,
            &typed_dict_names,
            &mut whole_reads,
            *file,
            value,
            None,
            true,
        );
        if !fields.is_empty() {
            uses.entry(project.code(*file, *owner))
                .definitions
                .extend(fields);
        }
    }
    uses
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
fn passed_modules<'a>(project: &'a Project, full: &str) -> &'a [usize] {
    let Some(files) = project.files_by_name.get(full) else {
        return &[];
    };
    let (package, last) = full.rsplit_once('.').unwrap_or(("", full));
    for &file in project.files_by_name.get(package).into_iter().flatten() {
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
