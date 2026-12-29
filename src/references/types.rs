//! What a Python module refers to, as the walk of its syntax tree finds it.

use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;
use std::sync::Arc;

use ruff_python_ast::name::Name;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

/// A name that a module imports: the module it is imported from, as it is written, the number of
/// leading dots, and the imported name. The name is None for `import module`, which binds the module
/// itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Binding {
    pub module: Option<Name>,
    pub level: u32,
    pub name: Option<Name>,
}

/// The names that a scope imports, each with what it stands for. A name is bound to each module or
/// name that it is imported from, as by an import and its fallback in an `except ImportError`.
pub(crate) type Bindings = FxHashMap<String, Vec<Binding>>;

/// A definition of a module, by its index in the definitions of the module, in the order of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Index(NonZeroU32);

impl Index {
    /// Make the index of a definition from its position in the definitions of its module, which has
    /// fewer than `u32::MAX` of them.
    pub(crate) fn new(index: usize) -> Self {
        // Store one more than the index so that an optional index also fits in four bytes.
        let value = u32::try_from(index)
            .ok()
            .and_then(|i| i.checked_add(1))
            .and_then(NonZeroU32::new);
        Self(value.expect("fewer definitions in a module than u32::MAX"))
    }

    /// The index, to look the definition up in the definitions of its module.
    pub(crate) fn get(self) -> usize {
        (self.0.get() - 1) as usize
    }
}

/// The code that a reference or a definition is in: the function that it is in, or None for code that
/// runs when the module is imported.
pub(crate) type Owner = Option<Index>;

/// What stands between the literal parts of a name that is built when the code runs, such as
/// `visit_` in `getattr(self, f"visit_{kind}")`, which reads each name that holds the parts in order.
pub(crate) const NAME_GAP: char = '\0';

/// A read of a name, or of a chain of attributes that starts with one (`package.module.name`).
///
/// The names are kept as the syntax tree holds them, which copies a long name without allocating.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Read {
    pub owner: Owner,
    pub root: Name,
    /// The attributes, in order.
    pub attributes: Vec<Name>,
    /// Whether it reads the object, which a type hint of a parameter does not.
    pub reads_object: bool,
    /// The attribute read from the result of calling the chain, such as `name` in `Class().name`.
    pub called: Option<Name>,
    /// Whether the object is passed on: given to a function, assigned, put in a container, or returned.
    pub passed: bool,
}

/// A read of an imported name, or of a chain of attributes that starts with one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct ImportedRead {
    pub owner: Owner,
    pub binding: Binding,
    pub attributes: Vec<Name>,
    pub reads_object: bool,
    pub called: Option<Name>,
    pub passed: bool,
}

/// The object that a member is read from, when the class that it is in is plain, with the class.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum Receiver {
    /// The first parameter of a method of the class, as `self.name` or `cls.name`.
    Own(Index),
    /// `super()` in a method of the class, or `super(Class, self)`.
    Super(Index),
}

/// A name that is imported from another module (`from module import name`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Import {
    pub owner: Owner,
    /// The module, as it is written.
    pub module: Option<Name>,
    /// The number of leading dots.
    pub level: u32,
    /// The name, `*` for a star import.
    pub name: Name,
}

/// The modules that a string with values in it can name, as `import_module(f"plugins.{name}")` does:
/// those whose names hold its literal parts in order, with any text between them. The first part is
/// written as for an `import` statement, with the number of leading dots. There are always at least two
/// parts, the first and the last of which can be empty.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct ModulePattern {
    pub parts: Vec<String>,
    pub level: u32,
}

impl ModulePattern {
    /// The pattern of any module.
    pub(crate) fn any() -> Self {
        Self {
            parts: vec![String::new(), String::new()],
            level: 0,
        }
    }

    /// Check whether the name of a module matches the pattern, once its first part is resolved.
    pub(crate) fn matches(parts: &[String], module: &str) -> bool {
        let [first, middle @ .., last] = parts else {
            return false;
        };
        let Some(mut rest) = module.strip_prefix(first.as_str()) else {
            return false;
        };
        for part in middle {
            let Some(index) = rest.find(part.as_str()) else {
                return false;
            };
            rest = &rest[index + part.len()..];
        }
        rest.ends_with(last.as_str())
    }
}

/// A value that is read as a whole, which reads every key of a TypedDict.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct WholeRead {
    pub owner: Owner,
    /// The dotted name of what the value is the result of calling, as it is written, such as
    /// `RetryEvent` for `event = RetryEvent(...)`.
    pub value: String,
    /// The dotted name of the function that the value is passed to, as it is written, such as
    /// `json.dumps`, or `Session().post` for a method of an instance made by a call, or None when it
    /// is read by `**`, a loop or a method of a mapping. It reads every key if it is from outside the
    /// project, or a method that a class of the project inherits from outside it.
    pub reader: Option<String>,
    /// The key of the value that is read whole instead of the value itself, as `identity` for
    /// `f(**column["identity"])`, which reads the TypedDict that the field of that name holds.
    pub key: Option<String>,
    /// The import of the function that holds the read, if the reader starts with a name that it
    /// imports, such as `j` after `import json as j`.
    pub local_import: Option<Binding>,
}

/// What a Python module refers to, which the engine follows to find what is used.
///
/// Each reference is made from an owner: the function that it is in, or the module itself.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct References {
    /// The reads of the names of the module itself, without the local variables and parameters. A name
    /// that is listed in `__all__` is read as a plain name. A read of a name that the module
    /// imports, at its top level or declared `global`, also reads its own name, without the object,
    /// such as a fallback definition in an `except ImportError`.
    pub reads: FxHashSet<Read>,
    /// The reads of the imported names, as for `reads`.
    pub imported_reads: FxHashSet<ImportedRead>,
    /// The names that are read as an attribute of something other than a name, such as a call
    /// (`call().name`) or a local variable, and those that a class pattern matches by keyword.
    pub attributes: FxHashSet<(Owner, Name)>,
    /// The names that are read as a member of the class of a method, through its first parameter or
    /// `super()`.
    pub members: FxHashSet<(Owner, Receiver, Name)>,
    /// The string keys that are read from a mapping: `value["name"]`, `value.get("name")`,
    /// `"name" in value`, or a mapping pattern (`case {"name": ...}`).
    pub keys: FxHashSet<(Owner, String)>,
    /// The values that are read as a whole, or passed to a function: `{**value}`, `f(**value)`,
    /// `for key in value`, `value.items()` or `f(value)`, when the value is the result of a call, or a
    /// local variable that is assigned one.
    pub whole_reads: FxHashSet<WholeRead>,
    /// The attributes of the class bodies that are annotated, by their index in the definitions of the
    /// module, each with the dotted names of the types of the annotation and of its elements as they
    /// are written, as `annotation_names` and `annotation_element_names` get them. A field of a
    /// TypedDict that is read whole holds a value of each of them.
    pub field_types: FxHashMap<usize, Vec<String>>,
    /// The functions whose return is annotated, by their index in the definitions of the module, each
    /// with the dotted names of the annotation as they are written, one for each side of a union. A call
    /// of one that is read whole reads a TypedDict among them whole.
    pub return_types: FxHashMap<Index, Vec<String>>,
    /// The names that are read as attributes of a module imported by a string with values in it, as
    /// `module.name` after `module = import_module(f"plugins.{name}")`, each with the modules that it
    /// can be read from.
    pub pattern_reads: FxHashSet<(Owner, ModulePattern, Name)>,
    /// The modules whose names match a pattern that are passed on, as `return module` after
    /// `module = import_module(f"plugins.{name}")`.
    pub passed_patterns: FxHashSet<(Owner, ModulePattern)>,
    /// The modules that are imported by their dotted name without `as`, as `import package.module`,
    /// which binds only `package` but runs the module too.
    pub dotted_imports: FxHashSet<(Owner, Binding)>,
    /// The modules that are imported by a string, as `import_module("package.module")`, each as the
    /// import that it stands for.
    pub string_imports: FxHashSet<(Owner, Binding)>,
    /// The modules whose names match a pattern that are imported by a string with values in it, as
    /// `import_module(f"plugins.{name}")`, without those of a string with no literal part.
    pub pattern_imports: FxHashSet<(Owner, ModulePattern)>,
    /// The owners that pass on the module itself, as `sys.modules[__name__]`.
    pub passed_self: FxHashSet<Owner>,
    /// The names that are imported from another module. A star import has the name `*`.
    pub imports: FxHashSet<Import>,
    /// Whether the module defines `__all__`.
    pub has_all: bool,
    /// The names that the module imports at its top level, each with what it stands for.
    pub bindings: Arc<Bindings>,
    /// The names that the functions of the module import, by the index of the function in the
    /// definitions of the module, each with what it stands for.
    pub local_bindings: FxHashMap<Index, Bindings>,
    /// The variables of the module that are assigned a dotted name at its top level, such as `Base =
    /// logging.Handler`, each with the dotted names that it is assigned as they are written, without
    /// their type arguments.
    pub aliases: FxHashMap<String, Vec<String>>,
    /// The functions and classes that are local variables of a function, by their index in the
    /// definitions of the module. A read of their name elsewhere is not a reference to them.
    pub local_definitions: FxHashSet<usize>,
    /// The reads of the functions and classes that are local variables of a function, and of the
    /// members of a class in its class body, each with the index of the definition in the definitions
    /// of the module.
    pub local_reads: FxHashSet<(Owner, usize)>,
    /// The reads of the objects of the functions and classes that are local variables of a function,
    /// each with the index of the definition in the definitions of the module and the attributes read
    /// from it, in order, as in `Color.parse` for an enum.
    pub local_objects: FxHashSet<(Owner, usize, Vec<Name>)>,
    /// The owners that read every name of the module through its namespace, as by iterating
    /// `globals()` or passing it on.
    pub namespace_reads: FxHashSet<Owner>,
    /// Whether the module reads a name built when the code runs, as `getattr(self, f"visit_{kind}")`,
    /// whose literal parts are joined by `NAME_GAP`.
    pub has_name_patterns: bool,
}

/// Feed unordered collections in a stable order, preserving element boundaries and counts.
pub(crate) fn unordered_hash<T: Hash>(items: impl IntoIterator<Item = T>) -> Vec<u64> {
    let mut hashes: Vec<_> = items
        .into_iter()
        .map(|item| {
            let mut hash = twox_hash::XxHash3_64::new();
            item.hash(&mut hash);
            hash.finish()
        })
        .collect();
    hashes.sort_unstable();
    hashes
}

impl Hash for References {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Self {
            reads,
            imported_reads,
            attributes,
            members,
            keys,
            whole_reads,
            field_types,
            return_types,
            pattern_reads,
            passed_patterns,
            dotted_imports,
            string_imports,
            pattern_imports,
            passed_self,
            imports,
            has_all,
            bindings,
            local_bindings,
            aliases,
            local_definitions,
            local_reads,
            local_objects,
            namespace_reads,
            has_name_patterns,
        } = self;
        unordered_hash(reads.iter()).hash(state);
        unordered_hash(imported_reads.iter()).hash(state);
        unordered_hash(attributes.iter()).hash(state);
        unordered_hash(members.iter()).hash(state);
        unordered_hash(keys.iter()).hash(state);
        unordered_hash(whole_reads.iter()).hash(state);
        unordered_hash(field_types.iter()).hash(state);
        unordered_hash(return_types.iter()).hash(state);
        unordered_hash(pattern_reads.iter()).hash(state);
        unordered_hash(passed_patterns.iter()).hash(state);
        unordered_hash(dotted_imports.iter()).hash(state);
        unordered_hash(string_imports.iter()).hash(state);
        unordered_hash(pattern_imports.iter()).hash(state);
        unordered_hash(passed_self.iter()).hash(state);
        unordered_hash(imports.iter()).hash(state);
        has_all.hash(state);
        unordered_hash(bindings.iter()).hash(state);
        unordered_hash(
            local_bindings
                .iter()
                .map(|(owner, bindings)| (owner, unordered_hash(bindings.iter()))),
        )
        .hash(state);
        unordered_hash(aliases.iter()).hash(state);
        unordered_hash(local_definitions.iter()).hash(state);
        unordered_hash(local_reads.iter()).hash(state);
        unordered_hash(local_objects.iter()).hash(state);
        unordered_hash(namespace_reads.iter()).hash(state);
        has_name_patterns.hash(state);
    }
}

/// The reads of a module that only the uses of its code are found from, taken out of its references
/// so that they are freed once its uses are found. Each is as its field of `References`, in a list:
/// the sets that they are gathered in hold room for more, which the lists that are kept do not.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct FileReads {
    pub reads: Vec<Read>,
    pub imported_reads: Vec<ImportedRead>,
    pub attributes: Vec<(Owner, Name)>,
    pub members: Vec<(Owner, Receiver, Name)>,
    pub keys: Vec<(Owner, String)>,
    pub whole_reads: Vec<WholeRead>,
    pub pattern_reads: Vec<(Owner, ModulePattern, Name)>,
    pub passed_patterns: Vec<(Owner, ModulePattern)>,
    pub passed_self: Vec<Owner>,
    pub local_reads: Vec<(Owner, usize)>,
    pub local_objects: Vec<(Owner, usize, Vec<Name>)>,
    pub namespace_reads: FxHashSet<Owner>,
}

impl PartialEq for FileReads {
    fn eq(&self, other: &Self) -> bool {
        // These vectors were taken from sets; their storage order has no meaning.
        let Self {
            reads,
            imported_reads,
            attributes,
            members,
            keys,
            whole_reads,
            pattern_reads,
            passed_patterns,
            passed_self,
            local_reads,
            local_objects,
            namespace_reads,
        } = self;
        reads.iter().collect::<FxHashSet<_>>() == other.reads.iter().collect::<FxHashSet<_>>()
            && imported_reads.iter().collect::<FxHashSet<_>>()
                == other.imported_reads.iter().collect::<FxHashSet<_>>()
            && attributes.iter().collect::<FxHashSet<_>>()
                == other.attributes.iter().collect::<FxHashSet<_>>()
            && members.iter().collect::<FxHashSet<_>>()
                == other.members.iter().collect::<FxHashSet<_>>()
            && keys.iter().collect::<FxHashSet<_>>() == other.keys.iter().collect::<FxHashSet<_>>()
            && whole_reads.iter().collect::<FxHashSet<_>>()
                == other.whole_reads.iter().collect::<FxHashSet<_>>()
            && pattern_reads.iter().collect::<FxHashSet<_>>()
                == other.pattern_reads.iter().collect::<FxHashSet<_>>()
            && passed_patterns.iter().collect::<FxHashSet<_>>()
                == other.passed_patterns.iter().collect::<FxHashSet<_>>()
            && passed_self.iter().collect::<FxHashSet<_>>()
                == other.passed_self.iter().collect::<FxHashSet<_>>()
            && local_reads.iter().collect::<FxHashSet<_>>()
                == other.local_reads.iter().collect::<FxHashSet<_>>()
            && local_objects.iter().collect::<FxHashSet<_>>()
                == other.local_objects.iter().collect::<FxHashSet<_>>()
            && namespace_reads == &other.namespace_reads
    }
}

/// The reads of a file, which are decoded from the cache only if its uses have to be found again.
#[derive(Debug)]
pub(crate) enum LazyReads {
    Encoded(Vec<u8>),
    Decoded(Box<FileReads>),
}

impl LazyReads {
    /// Compare decoded facts, never the serialized collection order. A bad payload is a miss.
    pub(crate) fn same_reads(&self, other: &Self) -> Option<bool> {
        fn get(reads: &LazyReads) -> &FileReads {
            match reads {
                LazyReads::Decoded(reads) => reads,
                LazyReads::Encoded(_) => unreachable!("encoded reads were decoded above"),
            }
        }
        let decode = |reads: &Self| match reads {
            Self::Encoded(bytes) => postcard::from_bytes::<FileReads>(bytes).map(Some).ok(),
            Self::Decoded(_) => Some(None),
        };
        let left = decode(self)?;
        let right = decode(other)?;
        Some(
            left.as_ref().unwrap_or_else(|| get(self))
                == right.as_ref().unwrap_or_else(|| get(other)),
        )
    }

    pub(crate) fn get_mut(&mut self) -> &mut FileReads {
        if let Self::Encoded(encoded) = self {
            *self = Self::Decoded(Box::new(Self::decode(encoded)));
        }
        match self {
            Self::Decoded(reads) => reads,
            Self::Encoded(_) => unreachable!("the reads were just decoded"),
        }
    }

    /// The encoded reads, which hold each name as it is written, or None if they are decoded.
    pub(crate) fn encoded(&self) -> Option<&[u8]> {
        match self {
            Self::Encoded(encoded) => Some(encoded),
            Self::Decoded(_) => None,
        }
    }

    pub(crate) fn into_reads(self) -> FileReads {
        match self {
            Self::Encoded(encoded) => Self::decode(&encoded),
            Self::Decoded(reads) => *reads,
        }
    }

    fn decode(encoded: &[u8]) -> FileReads {
        postcard::from_bytes(encoded).expect("the cache verified the facts that hold the reads")
    }
}

impl Default for LazyReads {
    fn default() -> Self {
        Self::Decoded(Box::default())
    }
}

impl Serialize for LazyReads {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Encoded(encoded) => serializer.serialize_bytes(encoded),
            Self::Decoded(reads) => serializer
                .serialize_bytes(&postcard::to_allocvec(reads).map_err(serde::ser::Error::custom)?),
        }
    }
}

impl<'de> Deserialize<'de> for LazyReads {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::Encoded(<&[u8]>::deserialize(deserializer)?.to_vec()))
    }
}

impl References {
    /// Take the reads that only the uses are found from out of the references, which keep the rest.
    pub(crate) fn take_reads(&mut self) -> FileReads {
        FileReads {
            reads: std::mem::take(&mut self.reads).into_iter().collect(),
            imported_reads: std::mem::take(&mut self.imported_reads)
                .into_iter()
                .collect(),
            attributes: std::mem::take(&mut self.attributes).into_iter().collect(),
            members: std::mem::take(&mut self.members).into_iter().collect(),
            keys: std::mem::take(&mut self.keys).into_iter().collect(),
            whole_reads: std::mem::take(&mut self.whole_reads).into_iter().collect(),
            pattern_reads: std::mem::take(&mut self.pattern_reads)
                .into_iter()
                .collect(),
            passed_patterns: std::mem::take(&mut self.passed_patterns)
                .into_iter()
                .collect(),
            passed_self: std::mem::take(&mut self.passed_self).into_iter().collect(),
            local_reads: std::mem::take(&mut self.local_reads).into_iter().collect(),
            local_objects: std::mem::take(&mut self.local_objects)
                .into_iter()
                .collect(),
            namespace_reads: std::mem::take(&mut self.namespace_reads)
                .into_iter()
                .collect(),
        }
    }
}

/// What a Python module reveals about its values that only the rules of frameworks read, such as the
/// variables that hold an application of a web framework, or the modules that Django names by a
/// string. The walk finds them with the references, and the engine leaves them to the frameworks.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Hints {
    /// The local variables of the functions that are assigned the result of a call.
    pub local_calls: LocalCalls,
    /// The local variables of the functions that are assigned some module whose name matches a
    /// pattern, as `module = import_module(f"plugins.{name}")`, with the pattern.
    pub local_patterns: FxHashMap<(Index, String), ModulePattern>,
    /// The annotated parameters of the functions, by the function and the name of the parameter, each
    /// with the dotted name of its annotation as it is written, without its type arguments, such as
    /// `Flask` for `app: Flask`.
    pub annotated_parameters: FxHashMap<(Index, String), String>,
    /// The parameters in definition order. The walk adds all the parameters of a function
    /// before visiting any function nested in it.
    pub parameters: Vec<(Index, Name)>,
    /// The functions that return or yield the result of a call, or a local variable that is assigned
    /// one, each with the dotted names of what they call as they are written, such as `Flask` for
    /// `return Flask(__name__)`.
    pub returned_calls: FxHashMap<Index, Vec<String>>,
    /// The calls of the functions and methods whose string arguments frameworks read, each by the
    /// dotted name of what it calls as it is written, such as `os.environ.setdefault`, and its leading
    /// positional arguments that are string literals.
    pub string_calls: FxHashSet<(String, Vec<String>)>,
    /// The keyword arguments of the calls that can change the settings of Django that are string
    /// literals, each by the dotted name of what the call calls as it is written, such as
    /// `override_settings`, the keyword and its value.
    pub string_keywords: FxHashSet<(String, String, String)>,
    /// The first arguments of the same calls that are strings with values in them, such as
    /// `f"{app}.urls"`, each by the dotted name of what the call calls as it is written, as the
    /// pattern of the modules that they can name.
    pub pattern_calls: FxHashSet<(String, ModulePattern)>,
    /// The string literals at the top level of the module, outside its functions, that are dotted
    /// names, such as `"app.middleware.Timing"`, which a settings module of Django can name an object
    /// by, each with the name that its statement assigns or changes, such as `MIDDLEWARE`, or an empty
    /// string.
    pub dotted_strings: FxHashSet<(String, String)>,
    /// The calls that can change the settings of Django, by their keyword arguments, each by the dotted
    /// name of what it calls as it is written, such as `override_settings`, with the dotted names in
    /// the string literals of its keyword arguments, each with its keyword.
    pub settings_calls: FxHashSet<(String, Vec<(String, String)>)>,
    /// The calls of `config.from_object`, whose argument Flask reads the uppercase attributes of, each
    /// by the function that it is in, the dotted name of what it calls as it is written, such as
    /// `app.config.from_object`, and its argument.
    pub config_objects: FxHashSet<(Owner, String, ConfigObject)>,
    /// The variables that `with` binds to the result of calling a context manager, by the function
    /// that they are in and their name, each with the dotted names of what is called as they are
    /// written, such as `contextlib.ExitStack` for `with contextlib.ExitStack() as stack`.
    pub with_calls: FxHashMap<(Owner, String), Vec<String>>,
    /// The variables that are assigned a list display, such as `handlers = []`, by the function that
    /// they are in and their name.
    pub lists: FxHashSet<(Owner, String)>,
    /// The strings that name members of a class or of its instances, by the class that they are in:
    /// those of the options of Django's admin, such as `list_display = ["name"]`, the `method`
    /// argument of a filter of `django-filter`, such as `name = CharFilter(method="filter_name")`, and
    /// the methods that a `Method` field of Marshmallow names, such as `fields.Method("get_name")`.
    pub class_strings: FxHashSet<(Index, ClassString)>,
    /// The calls of `TypeAdapter`, each by the function that it is in, the dotted name of what it calls
    /// as it is written, such as `pydantic.TypeAdapter`, and the dotted names of the types of its type
    /// and of their elements as they are written, as `annotation_names` and `annotation_element_names`
    /// get them.
    pub type_adapters: FxHashSet<(Owner, String, Vec<String>)>,
    /// The calls that can declare the interfaces of zope.interface that a class implements or
    /// provides, each with the class, the dotted name of what it calls as it is written, such as
    /// `implementer`, and the dotted names of the interfaces as they are written.
    pub interface_declarations: FxHashSet<(Implementer, String, Vec<String>)>,
}

impl Hints {
    /// Look up a parameter by searching only the names of its function.
    pub(crate) fn has_parameter(&self, function: Index, name: &str) -> bool {
        let start = self
            .parameters
            .partition_point(|(index, _)| *index < function);
        self.parameters[start..]
            .iter()
            .take_while(|(index, _)| *index == function)
            .any(|(_, parameter)| parameter == name)
    }
}

/// The class that a call can declare interfaces of zope.interface for.
#[derive(Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum Implementer {
    /// The class that the call decorates, such as `@implementer(IClock)`.
    Decorated(Index),
    /// The class that the call names first, as it is written, such as `Clock` in
    /// `classImplements(Clock, IClock)` at the top level of the module.
    Named(String),
}

/// A string of a class body that names a member, with where it is written.
#[derive(Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum ClassString {
    /// In an option of Django's admin, such as `list_display`.
    AdminOption(String),
    /// In an argument of a call that names a method: the `method` argument, such as
    /// `CharFilter(method="filter_name")`, or the first positional argument, or the `serialize` or
    /// `deserialize` argument, of a call whose last name is `Method`, such as
    /// `fields.Method("get_name")` of Marshmallow. With the dotted name of what the call calls as it
    /// is written, which is empty when it has none, and the name of the method.
    Method(String, String),
}

/// What `config.from_object` of Flask is given: a dotted name as it is written, such as `Config` or
/// `__name__`, or a string that names a module or a class in it, such as `"config.Production"`.
#[derive(Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum ConfigObject {
    Name(String),
    String(String),
}

/// The local variables of each function of a module that are assigned the result of a call, by the
/// function and the name of the variable, each with the dotted names of what they call as they are
/// written, such as `FastAPI` for `app = FastAPI()`.
pub(crate) type LocalCalls = FxHashMap<(Index, String), Vec<String>>;

#[cfg(test)]
mod tests {
    use super::{Index, Owner};

    #[test]
    fn optional_definition_index() {
        assert_eq!(size_of::<Owner>(), size_of::<u32>());
        for position in [0, 1, u32::MAX as usize - 1] {
            let owner = Some(Index::new(position));
            assert_eq!(owner.map(Index::get), Some(position));
        }
    }
}
