//! The classes of a project with their members, to match a member read from an object of a class, and
//! the TypedDicts and enums among them.

use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use rayon::prelude::*;
use ruff_python_ast::name::Name;
use rustc_hash::{FxHashMap, FxHashSet};
use twox_hash::XxHash3_64;

use crate::classes::ClassHierarchy;
use crate::definitions::{Definition, Kind, property_name};
use crate::resolver::join;

use super::{DefinitionId, FileId, Project};

/// `Protocol`, as `typing` and `typing_extensions` give it out, whose members a class has without
/// inheriting from it.
const PROTOCOLS: [&str; 2] = ["typing.Protocol", "typing_extensions.Protocol"];
const ABSTRACT_METHOD: &str = "abc.abstractmethod";
/// `TypedDict`, as `typing` and `typing_extensions` give it out.
const TYPED_DICTS: [&str; 2] = ["typing.TypedDict", "typing_extensions.TypedDict"];
/// `Enum`, which `IntEnum`, `StrEnum`, `Flag` and the other enums of `enum` inherit from.
const ENUMS: [&str; 1] = ["enum.Enum"];

/// The key of a class, as `Classes::lineage_keys` gives it.
pub(super) type ClassKey = (u64, bool, bool, Vec<u64>);

/// A class of the project, by its index among the classes.
pub(super) use super::ids::{ClassId, MemberId};

/// The members of the classes by their name. Each name has an id, so that code that reads the same
/// names many times finds each by its name once.
#[derive(Default)]
pub(super) struct Members {
    ids: FxHashMap<Name, MemberId>,
    /// The members of each name, each with its class.
    members: Vec<Vec<(ClassId, DefinitionId)>>,
}

impl Members {
    /// Get the id of a name, which gets one without any member if it has none.
    pub(super) fn add(&mut self, name: &Name) -> MemberId {
        if let Some(id) = self.id(name) {
            return id;
        }
        let id = MemberId::new(self.members.len());
        self.ids.insert(name.clone(), id);
        self.members.push(Vec::new());
        id
    }

    /// Get the id of a name, or None if it has none.
    pub(super) fn id(&self, name: &str) -> Option<MemberId> {
        self.ids.get(name).copied()
    }

    /// The number of names.
    pub(super) fn len(&self) -> usize {
        self.members.len()
    }

    /// Get the members of a name, each with its class.
    pub(super) fn of(&self, id: MemberId) -> &[(ClassId, DefinitionId)] {
        &self.members[id.get()]
    }

    fn get(&self, name: &str) -> Option<&[(ClassId, DefinitionId)]> {
        self.id(name).map(|id| self.of(id))
    }
}

/// The classes of the project, with their members, so that a member read from an object whose class
/// is plain is matched in the classes that the object can be an instance of.
///
/// The fields of a TypedDict are read as keys rather than as attributes, and the members of an enum
/// are all used by a read of the enum as a whole, so the attributes of those classes are kept too.
pub(super) struct Classes<'a> {
    pub(super) hierarchy: &'a ClassHierarchy,
    /// The class of each definition of a class, by its id, or `None` for another definition. Classes
    /// of one name in a module are one class.
    ids: Vec<Option<ClassId>>,
    /// The definition of each class, the first of its name in its module.
    pub(super) definitions: Vec<DefinitionId>,
    /// The classes by their dotted names, such as `package.module.Class`.
    by_dotted: FxHashMap<String, Vec<ClassId>>,
    /// The base classes of each class in the project, directly or not.
    ancestors: Vec<Vec<ClassId>>,
    /// The classes of the project that inherit from each class, directly or not.
    descendants: Vec<Vec<ClassId>>,
    /// Whether each class is a metaclass, whose instances are classes of their own.
    metaclasses: Vec<bool>,
    /// Whether each class inherits from `TypedDict`, directly or not.
    typed_dicts: Vec<bool>,
    /// Whether each class inherits from `Enum`, directly or not.
    enums: Vec<bool>,
    /// The attributes of each TypedDict and enum, and none for another class.
    attributes: Vec<Vec<DefinitionId>>,
    /// The classes that a member read from the first parameter of a method of each class can be in,
    /// and from `super()` in it, found when first needed.
    lineages: Vec<[OnceLock<Vec<ClassId>>; 2]>,
    /// The members of the classes, by their name and then their class. A field of a `TypedDict` is
    /// read as a key instead.
    by_member: Members,
    /// The members, by their name, of the classes that any member read can stand for: the
    /// protocols, which a class matches without inheriting from them, and the classes that inherit
    /// from a base class that is not known, such as a call or a variable, and the classes that
    /// inherit from those.
    loose: FxHashMap<Name, Vec<DefinitionId>>,
    is_loose: Vec<bool>,
}

/// The classes of the project and what they inherit from, which their members are added to.
pub(super) struct Inheritance {
    ids: Vec<Option<ClassId>>,
    definitions: Vec<DefinitionId>,
    by_dotted: FxHashMap<String, Vec<ClassId>>,
    protocols: Vec<bool>,
    unknown_bases: Vec<bool>,
    /// Whether each class is a metaclass, a TypedDict and an enum, with its base classes in the
    /// project.
    inherited: Vec<(bool, bool, bool, Vec<ClassId>)>,
}

impl Inheritance {
    /// Find what the classes of the project inherit from, on every thread.
    pub(super) fn new(project: &Project, hierarchy: &ClassHierarchy) -> Self {
        let mut ids = vec![None; project.definitions.len()];
        let mut definitions = Vec::new();
        let mut by_dotted: FxHashMap<String, Vec<ClassId>> = FxHashMap::default();
        for (definition_id, file, definition) in project.definitions_by_file() {
            if definition.kind != Kind::Class {
                continue;
            }
            // A class merged into one before it has the id of that one.
            if let Some(first) = definition.merged_into {
                ids[definition_id.get()] = ids[project.id(file, first).get()];
                continue;
            }
            let id = ClassId::new(definitions.len());
            ids[definition_id.get()] = Some(id);
            definitions.push(definition_id);
            let dotted = join(&project.names[file.get()].name, &definition.qualified_name);
            by_dotted.entry(dotted).or_default().push(id);
        }
        let mut protocols = vec![false; definitions.len()];
        let mut unknown_bases = vec![false; definitions.len()];
        // The base classes of each class are resolved on their own, which takes most of the time.
        let class_definitions: Vec<(DefinitionId, FileId, &Definition)> = project
            .definitions_by_file()
            .filter(|(_, _, definition)| definition.kind == Kind::Class)
            .collect();
        let bases: Vec<(bool, bool)> = class_definitions
            .par_iter()
            .map(|&(_, file, definition)| {
                let name = &definition.qualified_name;
                let mut is_protocol = false;
                let mut is_unknown = definition.other_bases;
                for base in &definition.bases {
                    let names = hierarchy.resolve_in(file.get(), name, base);
                    is_protocol |= PROTOCOLS.iter().any(|protocol| names.contains(*protocol));
                    is_unknown |= is_unknown_class(project, &by_dotted, file, base, &names);
                }
                (is_protocol, is_unknown)
            })
            .collect();
        for (&(definition_id, _, _), (is_protocol, is_unknown)) in
            class_definitions.iter().zip(bases)
        {
            // The loop above gave an id to every class.
            let id = ids[definition_id.get()].expect("definition is a class");
            protocols[id.get()] |= is_protocol;
            unknown_bases[id.get()] |= is_unknown;
        }
        let inherited: Vec<(bool, bool, bool, Vec<ClassId>)> = definitions
            .par_iter()
            .map(|&definition_id| {
                let file = project.definition_files[definition_id.get()];
                let dotted = hierarchy.ancestors(
                    file.get(),
                    &project.definitions[definition_id.get()].qualified_name,
                );
                let mut found: Vec<ClassId> = dotted
                    .iter()
                    .flat_map(|ancestor| by_dotted.get(ancestor).into_iter().flatten().copied())
                    .collect();
                found.sort_unstable();
                found.dedup();
                (
                    dotted.contains("type"),
                    TYPED_DICTS.iter().any(|base| dotted.contains(*base)),
                    ENUMS.iter().any(|base| dotted.contains(*base)),
                    found,
                )
            })
            .collect();
        Self {
            ids,
            definitions,
            by_dotted,
            protocols,
            unknown_bases,
            inherited,
        }
    }
}

impl<'a> Classes<'a> {
    /// Find the members of the classes, on one thread.
    pub(super) fn new(
        project: &Project,
        hierarchy: &'a ClassHierarchy,
        inheritance: Inheritance,
    ) -> Self {
        let Inheritance {
            ids,
            definitions,
            by_dotted,
            protocols,
            unknown_bases,
            inherited,
        } = inheritance;
        let mut ancestors = Vec::new();
        let mut metaclasses = Vec::new();
        let mut typed_dicts = Vec::new();
        let mut enums = Vec::new();
        for (is_metaclass, is_typed_dict, is_enum, found) in inherited {
            metaclasses.push(is_metaclass);
            typed_dicts.push(is_typed_dict);
            enums.push(is_enum);
            ancestors.push(found);
        }
        let mut descendants = vec![Vec::new(); definitions.len()];
        for (id, found) in ancestors.iter().enumerate() {
            let id = ClassId::new(id);
            for &ancestor in found {
                if ancestor != id {
                    descendants[ancestor.get()].push(id);
                }
            }
        }
        // What a class inherits from is not known if what one of its base classes inherits from is not.
        // A subclass of a protocol inherits from it as from any other class, so only the protocol
        // itself is matched by name.
        let is_loose: Vec<bool> = ancestors
            .iter()
            .enumerate()
            .map(|(id, found)| {
                let id = ClassId::new(id);
                protocols[id.get()]
                    || std::iter::once(&id)
                        .chain(found)
                        .any(|&class| unknown_bases[class.get()])
            })
            .collect();
        let mut by_member = Members::default();
        let mut loose: FxHashMap<Name, Vec<DefinitionId>> = FxHashMap::default();
        let mut attributes = vec![Vec::new(); definitions.len()];
        for (id, definition) in project.definitions.iter().enumerate() {
            let id = DefinitionId::new(id);
            if let Some(class) = project.class_of(id) {
                let class = ids[class.get()].expect("definition is a class");
                if definition.kind == Kind::Attribute
                    && (typed_dicts[class.get()] || enums[class.get()])
                {
                    attributes[class.get()].push(id);
                    // A field of a TypedDict is read as a key instead.
                    if typed_dicts[class.get()] {
                        continue;
                    }
                }
                for name in definition.member_names() {
                    if is_loose[class.get()] {
                        loose.entry(name.clone()).or_default().push(id);
                    }
                    let name = by_member.add(&name);
                    let members = &mut by_member.members[name.get()];
                    // Most names have one member.
                    members.reserve_exact(usize::from(members.is_empty()));
                    members.push((class, id));
                }
            }
        }
        // Most names occur in only one class. Keep one list per name instead of a map
        // of classes with a list for each. Nested and merged classes can occur out of order.
        for members in &mut by_member.members {
            members.sort_unstable();
        }
        Self {
            hierarchy,
            ids,
            definitions,
            by_dotted,
            ancestors,
            lineages: std::iter::repeat_with(Default::default)
                .take(descendants.len())
                .collect(),
            descendants,
            metaclasses,
            typed_dicts,
            enums,
            attributes,
            by_member,
            loose,
            is_loose,
        }
    }

    /// Once all reads through classes have been resolved, the graph needs the same members
    /// by name alone. Restore definition order so that reveal comments follow the same reads first.
    pub(super) fn into_members(mut self) -> Members {
        for members in &mut self.by_member.members {
            members.sort_unstable_by_key(|&(_, id)| id);
        }
        self.by_member
    }

    /// What the reads through each class depend on: the hash of its dotted name, whether it is a metaclass
    /// or matched by name only, and the hashes of the dotted names of its base classes, sorted.
    pub(super) fn lineage_keys(&self, project: &Project) -> Vec<ClassKey> {
        let hashes: Vec<u64> = self
            .definitions
            .par_iter()
            .map(|&id| {
                let mut hash = XxHash3_64::new();
                project.definition_files[id.get()].hash(&mut hash);
                project.definitions[id.get()].qualified_name.hash(&mut hash);
                hash.finish()
            })
            .collect();
        let mut keys: Vec<ClassKey> = (0..self.definitions.len())
            .map(|class| {
                (
                    hashes[class],
                    self.metaclasses[class],
                    self.is_loose[class],
                    self.ancestors[class]
                        .iter()
                        .map(|&id| hashes[id.get()])
                        .collect(),
                )
            })
            .collect();
        keys.sort_unstable();
        keys
    }

    /// Get the names of the members of some classes, by the hashes of `lineage_keys`.
    pub(super) fn names_in(
        &self,
        project: &Project,
        classes: &FxHashSet<u64>,
    ) -> FxHashSet<String> {
        let mut found = FxHashSet::default();
        for (id, definition) in project.definitions.iter().enumerate() {
            let id = DefinitionId::new(id);
            let Some(class) = project.class_of(id) else {
                continue;
            };
            let class =
                self.definitions[self.ids[class.get()].expect("definition is a class").get()];
            let mut hash = XxHash3_64::new();
            project.definition_files[class.get()].hash(&mut hash);
            project.definitions[class.get()]
                .qualified_name
                .hash(&mut hash);
            if classes.contains(&hash.finish()) {
                found.insert(definition.name.clone());
            }
        }
        found
    }

    /// Get the TypedDicts that have fields, each with its definition and its fields.
    pub(super) fn typed_dicts(&self) -> impl Iterator<Item = (DefinitionId, &[DefinitionId])> {
        self.with_attributes(&self.typed_dicts)
    }

    /// Get the enums that have members, each with its definition and its members.
    pub(super) fn enums(&self) -> impl Iterator<Item = (DefinitionId, &[DefinitionId])> {
        self.with_attributes(&self.enums)
    }

    /// Get the fields of the TypedDicts of a dotted name, such as `package.module.Event`.
    pub(super) fn fields_of(&self, dotted: &str) -> impl Iterator<Item = DefinitionId> {
        self.by_dotted
            .get(dotted)
            .into_iter()
            .flatten()
            .filter(|&&class| self.typed_dicts[class.get()])
            .flat_map(|&class| self.attributes[class.get()].iter().copied())
    }

    /// Get the classes of a kind that have attributes, each with its definition and its attributes.
    fn with_attributes<'s>(
        &'s self,
        kind: &'s [bool],
    ) -> impl Iterator<Item = (DefinitionId, &'s [DefinitionId])> {
        kind.iter()
            .enumerate()
            .filter(|&(class, &is_kind)| is_kind && !self.attributes[class].is_empty())
            .map(|(class, _)| (self.definitions[class], &*self.attributes[class]))
    }

    /// Find the members of a name in classes and their base classes.
    ///
    /// Returns None if none of them has a member of that name, since the member then comes from
    /// somewhere unknown, such as a base class outside the project or a class decorator. For a
    /// setter key, a class that has a member of the name of the attribute but no setter of it has
    /// a plain attribute written, so none is found.
    pub(super) fn members(
        &self,
        classes: impl IntoIterator<Item = ClassId>,
        name: &str,
    ) -> Option<Vec<DefinitionId>> {
        let by_class = self.by_member.get(name)?;
        let plain = property_name(name).and_then(|plain| self.by_member.get(plain));
        let mut found = Vec::new();
        let mut has_plain = false;
        for class in classes {
            found.extend(members_of(by_class, class));
            has_plain |= plain.is_some_and(|plain| members_of(plain, class).next().is_some());
        }
        if found.is_empty() {
            return has_plain.then(Vec::new);
        }
        found.extend(self.loose.get(name).into_iter().flatten());
        Some(found)
    }

    /// Find the members that a name read from a dotted name can stand for, as `name` in
    /// `package.module.Class.name` or `Class().name`: those of the class and of its base classes.
    ///
    /// Returns None if the dotted name is not a class of the project, or if the class has no such
    /// member.
    pub(super) fn read_from(&self, written: &str, name: &str) -> Option<Vec<DefinitionId>> {
        // A name outside the project is not followed: following it reads the sources of the modules
        // outside the project, which can give out a class of the project only by importing it. The
        // member is then read by its name alone, as one of an object that is not known.
        if !self.hierarchy.resolver().may_hold(written) {
            return None;
        }
        let classes: Vec<ClassId> = self
            .hierarchy
            .follow_name(written)
            .iter()
            .flat_map(|dotted| self.by_dotted.get(dotted).into_iter().flatten().copied())
            .collect();
        if classes.is_empty() {
            return None;
        }
        // An assignment to an attribute of a class replaces it rather than calls a setter.
        if property_name(name).is_some() {
            return Some(Vec::new());
        }
        self.members(classes, name)
    }

    /// Check whether a dotted name, as `read_from` takes it, is a class of the project.
    pub(super) fn is_class(&self, written: &str) -> bool {
        // As in `read_from`, a name that no module of the project holds is not followed.
        self.hierarchy.resolver().may_hold(written)
            && self
                .hierarchy
                .follow_name(written)
                .iter()
                .any(|dotted| self.by_dotted.contains_key(dotted))
    }

    /// Check whether a method of the classes of some dotted names, those of a class with its base
    /// classes, is inherited from a base class outside the project: one of the names is outside the
    /// project, and none of the classes of the project among them has a member of that name.
    pub(super) fn inherits_from_outside(
        &self,
        project: &Project,
        names: &FxHashSet<String>,
        name: &str,
    ) -> bool {
        let classes: Vec<ClassId> = names
            .iter()
            .flat_map(|dotted| self.by_dotted.get(dotted).into_iter().flatten().copied())
            .collect();
        !classes.is_empty()
            && names
                .iter()
                .any(|dotted| !project.files_by_name.holds(dotted))
            && self.members(classes, name).is_none()
    }

    /// Find the members that a name read from the first parameter of a method of a class can stand
    /// for, or from `super()` in it.
    ///
    /// The object can be an instance of the class or of a class that inherits from it, so a member is
    /// looked for in those classes and in their base classes, as a base class can call a method that
    /// a subclass overrides, or one of another base class of a subclass. `super()` skips the class and
    /// the classes that inherit from it.
    ///
    /// Returns None if the class is a metaclass, or if none of those classes has such a member.
    pub(super) fn read_from_own(
        &self,
        class: DefinitionId,
        name: &str,
        skip_own: bool,
    ) -> Option<Vec<DefinitionId>> {
        let id = self.ids[class.get()].expect("definition is a class");
        if self.metaclasses[id.get()] || self.by_member.id(name).is_none() {
            return None;
        }
        let lineage = self.lineages[id.get()][usize::from(skip_own)].get_or_init(|| {
            let mut lineage: FxHashSet<ClassId> = FxHashSet::default();
            for &instance in std::iter::once(&id).chain(&self.descendants[id.get()]) {
                lineage.insert(instance);
                lineage.extend(&self.ancestors[instance.get()]);
            }
            if skip_own {
                lineage.remove(&id);
                for descendant in &self.descendants[id.get()] {
                    lineage.remove(descendant);
                }
            }
            lineage.into_iter().collect()
        });
        self.members(lineage.iter().copied(), name)
    }

    /// Find the attributes of a name that a class defines itself, such as by an assignment to
    /// `self.name` in a method.
    pub(super) fn own_attributes(
        &self,
        project: &Project,
        class: DefinitionId,
        name: &str,
    ) -> Vec<DefinitionId> {
        let id = self.ids[class.get()].expect("definition is a class");
        self.by_member
            .get(name)
            .into_iter()
            .flat_map(|members| members_of(members, id))
            .filter(|&member| project.definitions[member.get()].kind == Kind::Attribute)
            .collect()
    }

    /// Find the implementations of each abstract method: the members of its name in the classes that
    /// inherit from its class, each with the definition of its class.
    pub(super) fn implementations(
        &self,
        project: &Project,
    ) -> FxHashMap<DefinitionId, Vec<(DefinitionId, DefinitionId)>> {
        // Most definitions are left out before a decorator is resolved, which takes most of the time.
        (0..project.definitions.len())
            .into_par_iter()
            .filter_map(|index| {
                let id = DefinitionId::new(index);
                let definition = &project.definitions[index];
                if !definition.kind.is_function() || definition.decorators.is_empty() {
                    return None;
                }
                let class = self.ids[project.class_of(id)?.get()].expect("definition is a class");
                let by_class = self.by_member.get(definition.name.as_str())?;
                let found: Vec<(DefinitionId, DefinitionId)> = self.descendants[class.get()]
                    .iter()
                    .flat_map(|&subclass| {
                        members_of(by_class, subclass)
                            .map(move |member| (self.definitions[subclass.get()], member))
                    })
                    .collect();
                let file = project.definition_files[index].get();
                let is_abstract = |decorator: &String| {
                    let names = &[ABSTRACT_METHOD];
                    self.hierarchy.resolves_to(file, decorator, names)
                };
                (!found.is_empty() && definition.decorators.iter().any(is_abstract))
                    .then_some((id, found))
            })
            .collect()
    }
}

/// The definitions of one member name in a class, in definition order.
fn members_of(
    members: &[(ClassId, DefinitionId)],
    class: ClassId,
) -> impl Iterator<Item = DefinitionId> {
    let start = members.partition_point(|&(id, _)| id < class);
    members[start..]
        .iter()
        .take_while(move |&&(id, _)| id == class)
        .map(|&(_, member)| member)
}

/// Check whether a base class of a class, as it is written in its module, is not known: it is
/// none of the classes of the project, but a variable or another name of a module of the project.
///
/// `names` are the dotted names that the base class stands for.
fn is_unknown_class(
    project: &Project,
    by_dotted: &FxHashMap<String, Vec<ClassId>>,
    file: FileId,
    written: &str,
    names: &FxHashSet<String>,
) -> bool {
    if names.iter().any(|name| by_dotted.contains_key(name)) {
        return false;
    }
    names.iter().any(|name| {
        if name == written && !written.contains('.') {
            // A name that the module neither imports nor defines as a class or function, such as a
            // builtin or a variable of the module.
            return project.file_definitions(file).iter().any(|definition| {
                definition.class.is_none()
                    && definition.owner.is_none()
                    && definition.name == written
            });
        }
        project.files_by_name.holds(name)
    })
}
