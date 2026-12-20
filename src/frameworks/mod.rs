//! The definitions that frameworks find, call or read by themselves, which count as used.
//!
//! The rules follow what the frameworks do with their default settings. Each framework has a module of
//! its own, which describes them.
//!
//! pytest and unittest find the methods of a test class through its base classes as well, so a base
//! class of a test class, wherever it is, holds tests.
//!
//! Each framework is a type that implements [`Rules`]: it is made from a [`Context`], a read-only view
//! of the project that the frameworks share, learns from the definitions of the project in one pass
//! that serves every framework, and then answers whether it uses a definition. A framework whose rules
//! do not apply is not made, so it does no work. To add a framework, add a module for it here, a
//! variant with its name to `frameworks!` in `models.rs`, and an arm that makes it to `make`.

mod alembic;
mod celery;
mod click;
mod cyclopts;
mod dataclasses;
mod decorators;
mod django;
mod factory_boy;
mod fastapi;
mod flask;
mod flask_restful;
mod flask_sqlalchemy;
mod locust;
mod marshmallow;
mod members;
mod pydantic;
mod pytest;
mod registries;
mod rest_framework;
mod sphinx;
mod sqlalchemy;
mod stdlib;
mod strawberry;
mod typer;
mod unittest;
mod zope_interface;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::classes::ClassHierarchy;
use crate::definitions::{Definition, Kind};
use crate::models::Framework;
use crate::modules::ModuleName;
use crate::references::{Hints, Index, ModulePattern, Owner, References};
use crate::resolver::Names;

use decorators::{DecoratorIndex, Decorators};
use members::{MemberIndex, Members};

/// The HTTP methods, which name methods of FastAPI's applications and routers, of Flask's
/// `MethodView`, and of the resources of Flask-RESTful and Flask-RESTX.
const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

const CLASS_VARIABLES: [&str; 2] = ["typing.ClassVar", "typing_extensions.ClassVar"];

/// Check whether a set of dotted names has one of the given names.
fn has_any(names: &FxHashSet<String>, wanted: &[&str]) -> bool {
    wanted.iter().any(|name| names.contains(*name))
}

/// Check whether a set of dotted names has a name in a package that ends with one of the given ends,
/// such as `rest_framework.fields.CharField` in `rest_framework` for `Field`. An end that starts with
/// a dot ends the name at a dot, such as `.Column` for `sqlalchemy.schema.Column`.
fn has_end(names: &FxHashSet<String>, package: &str, ends: &[&str]) -> bool {
    names.iter().any(|name| {
        name.strip_prefix(package)
            .filter(|rest| rest.starts_with('.'))
            .is_some_and(|rest| ends.iter().any(|end| rest.ends_with(end)))
    })
}

/// A file of a project, with its definitions, what it refers to, and its hints for frameworks.
pub(crate) struct ProjectFile<'a> {
    pub path: &'a Path,
    pub definitions: &'a [Definition],
    /// The line and column of the name of each definition, by its index.
    pub positions: &'a [(u32, u32)],
    pub references: &'a References,
    pub hints: &'a Hints,
}

/// The settings of the frameworks that the options give.
pub(crate) struct Settings<'a> {
    /// The configuration files of Sphinx, as resolved paths, or None to find them by their contents.
    pub sphinx_configuration: Option<&'a FxHashSet<PathBuf>>,
    /// The settings modules of Django that are given, as resolved paths, besides those that are found.
    pub django_setting_files: &'a FxHashSet<PathBuf>,
    /// The settings modules of Django that are given by their dotted names, besides those that are
    /// found, such as by the options of pytest.
    pub django_setting_modules: &'a [String],
}

/// The project as the frameworks see it, which they share, with what they ask of it.
pub(crate) struct Context<'a> {
    /// The files of the project, by their indices.
    files: &'a [ProjectFile<'a>],
    /// The module name of each file of the project, by its index.
    module_names: &'a [ModuleName],
    /// The name that each file is also imported by from the project root, if it has one.
    root_names: &'a [Option<String>],
    hierarchy: &'a ClassHierarchy,
    /// How pytest collects each file, shared with the search for fixtures.
    pytest_files: OnceLock<Vec<pytest::Collection>>,
    /// The fixtures of pytest, which are found once, when a framework first asks for them.
    fixtures: OnceLock<pytest::Fixtures>,
    /// The functions at the top level that return or yield the result of a call, which are found
    /// once, when a framework first asks for them.
    returning_functions: OnceLock<FxHashMap<String, (usize, Index)>>,
}

/// The TypedDicts that frameworks read whole, grouped by module. Each read gives its owner
/// and the dotted name as written in the module.
pub(crate) type TypedDictReads<'a> = FxHashMap<usize, Vec<(Owner, &'a str)>>;

/// The rules of one framework.
///
/// The framework is made with `new`, which can look at the whole project. Then each file of the project
/// is passed to `file`, followed by its classes to `class` and its variables that are assigned the
/// result of a call to `variable_call`, in the order of the files. Then `finish` is called, and from
/// then on `uses`.
trait Rules: Send + Sync {
    /// Make the rules of the framework for a project.
    fn new(context: &Context, settings: &Settings) -> Self
    where
        Self: Sized;

    /// Learn from a file of the project, by its index, before its definitions.
    fn file(&mut self, _context: &Context, _module: usize) {}

    /// Learn from a class of a module.
    fn class(&mut self, _context: &Context, _module: usize, _class: &Definition) {}

    /// Learn from a variable of a module that is first assigned the result of a call.
    fn variable_call(
        &mut self,
        _context: &Context,
        _module: usize,
        _variable: &Definition,
        _call: &Call,
    ) {
    }

    /// Learn what needs every definition of the project to have been seen.
    fn finish(&mut self, _context: &Context) {}

    /// Get the members of the subclasses of some classes that the framework reads or calls by their
    /// names.
    fn members(&self) -> &'static [Members] {
        &[]
    }

    /// Get the decorators that register what they decorate with the framework.
    fn decorators(&self) -> &'static [Decorators] {
        &[]
    }

    /// Check whether the framework finds, calls or reads a definition of a module by itself, besides
    /// the members that `members` gives and what the decorators that `decorators` gives register.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool;

    /// Check whether the framework runs or imports a module by itself, by its path or by a name that
    /// no import of the project gives, such as a `conftest.py` of pytest.
    fn runs(&self, _context: &Context, _module: usize) -> bool {
        false
    }

    /// Record the TypedDicts that the framework reads whole by validating or serializing them.
    fn typed_dict_reads<'a>(&self, _context: &'a Context, _reads: &mut TypedDictReads<'a>) {}
}

/// Make the rules of a framework.
fn make(framework: Framework, context: &Context, settings: &Settings) -> Box<dyn Rules> {
    match framework {
        Framework::Pytest => Box::new(pytest::Pytest::new(context, settings)),
        Framework::Unittest => Box::new(unittest::Unittest::new(context, settings)),
        Framework::Stdlib => Box::new(stdlib::Stdlib::new(context, settings)),
        Framework::Pydantic => Box::new(pydantic::Pydantic::new(context, settings)),
        Framework::Marshmallow => Box::new(marshmallow::Marshmallow::new(context, settings)),
        Framework::Dataclasses => Box::new(dataclasses::Dataclasses::new(context, settings)),
        Framework::Sqlalchemy => Box::new(sqlalchemy::Sqlalchemy::new(context, settings)),
        Framework::Alembic => Box::new(alembic::Alembic::new(context, settings)),
        Framework::Fastapi => Box::new(fastapi::Fastapi::new(context, settings)),
        Framework::Flask => Box::new(flask::Flask::new(context, settings)),
        Framework::FlaskRestful => Box::new(flask_restful::FlaskRestful::new(context, settings)),
        Framework::FlaskSqlalchemy => {
            Box::new(flask_sqlalchemy::FlaskSqlalchemy::new(context, settings))
        }
        Framework::Sphinx => Box::new(sphinx::Sphinx::new(context, settings)),
        Framework::Django => Box::new(django::Django::new(context, settings)),
        Framework::Drf => Box::new(rest_framework::RestFramework::new(context, settings)),
        Framework::Celery => Box::new(celery::Celery::new(context, settings)),
        Framework::Locust => Box::new(locust::Locust::new(context, settings)),
        Framework::FactoryBoy => Box::new(factory_boy::FactoryBoy::new(context, settings)),
        Framework::Click => Box::new(click::Click::new(context, settings)),
        Framework::Typer => Box::new(typer::Typer::new(context, settings)),
        Framework::Cyclopts => Box::new(cyclopts::Cyclopts::new(context, settings)),
        Framework::Strawberry => Box::new(strawberry::Strawberry::new(context, settings)),
        Framework::ZopeInterface => Box::new(zope_interface::ZopeInterface::new(context, settings)),
    }
}

/// What a variable is first assigned the result of calling: its dotted name as it is written, and the
/// dotted names that it resolves to, which are found once, when a framework first asks for them.
struct Call<'c> {
    written: &'c str,
    resolved: OnceLock<Names>,
}

impl Call<'_> {
    /// Get the dotted names that the call resolves to in a module.
    fn resolved(&self, context: &Context, module: usize) -> &FxHashSet<String> {
        self.resolved
            .get_or_init(|| context.hierarchy.resolve(module, self.written))
    }
}

/// The rules of the frameworks of a project.
pub(crate) struct FrameworkRules<'a> {
    context: Context<'a>,
    /// The rules of each framework that applies, in the order of `Framework::ALL`.
    rules: Vec<Box<dyn Rules>>,
    /// The framework of each of the rules.
    frameworks: Vec<Framework>,
    /// The members that the frameworks that apply read or call by their names.
    members: MemberIndex,
    /// The decorators that register what they decorate with the frameworks that apply.
    decorators: DecoratorIndex,
}

impl<'a> FrameworkRules<'a> {
    /// Make the rules of the given frameworks, for the files of a project, each with its definitions.
    pub(crate) fn new(
        frameworks: &FxHashSet<Framework>,
        files: &'a [ProjectFile<'a>],
        module_names: &'a [ModuleName],
        root_names: &'a [Option<String>],
        hierarchy: &'a ClassHierarchy,
        settings: &Settings,
    ) -> Self {
        let context = Context {
            files,
            module_names,
            root_names,
            hierarchy,
            pytest_files: OnceLock::new(),
            fixtures: OnceLock::new(),
            returning_functions: OnceLock::new(),
        };
        let enabled: Vec<Framework> = Framework::ALL
            .iter()
            .copied()
            .filter(|framework| frameworks.contains(framework))
            .collect();
        // Each framework reads the definitions on its own, so the frameworks are served at once.
        let rules: Vec<Box<dyn Rules>> = enabled
            .par_iter()
            .map(|&framework| {
                let mut rules = make(framework, &context, settings);
                for (module, file) in files.iter().enumerate() {
                    rules.file(&context, module);
                    for definition in file.definitions {
                        if definition.kind == Kind::Class {
                            rules.class(&context, module, definition);
                        } else if definition.kind == Kind::Variable
                            && let Some(written) = definition.call()
                        {
                            let call = Call {
                                written,
                                resolved: OnceLock::new(),
                            };
                            rules.variable_call(&context, module, definition, &call);
                        }
                    }
                }
                rules.finish(&context);
                rules
            })
            .collect();
        let mut members = MemberIndex::default();
        let mut decorators = DecoratorIndex::default();
        for framework in &rules {
            members.add(framework.members());
            decorators.add(framework.decorators());
        }
        Self {
            context,
            rules,
            frameworks: enabled,
            members,
            decorators,
        }
    }

    /// Check whether a framework finds, calls or reads a definition of a module by itself.
    pub(crate) fn uses(&self, definition: &Definition, module: usize) -> bool {
        self.members.uses(&self.context, definition, module)
            || self.decorators.uses(&self.context, definition, module)
            || self
                .rules
                .iter()
                .any(|framework| framework.uses(&self.context, definition, module))
    }

    /// Check whether a framework runs or imports a module by itself.
    pub(crate) fn runs(&self, module: usize) -> bool {
        self.rules
            .iter()
            .any(|framework| framework.runs(&self.context, module))
    }

    /// Get the first framework that uses a definition of a module, to reveal it. The tables of each
    /// framework are tried alone, as the joined ones do not keep the framework of an entry.
    pub(crate) fn user(&self, definition: &Definition, module: usize) -> Option<Framework> {
        let context = &self.context;
        let position = self.rules.iter().position(|framework| {
            let mut members = MemberIndex::default();
            members.add(framework.members());
            let mut decorators = DecoratorIndex::default();
            decorators.add(framework.decorators());
            members.uses(context, definition, module)
                || decorators.uses(context, definition, module)
                || framework.uses(context, definition, module)
        })?;
        Some(self.frameworks[position])
    }

    /// Get the TypedDicts that the frameworks read whole, by module.
    pub(crate) fn typed_dict_reads(&self) -> TypedDictReads<'_> {
        let mut reads = TypedDictReads::default();
        for framework in &self.rules {
            framework.typed_dict_reads(&self.context, &mut reads);
        }
        reads
    }
}

// The small helpers are inlined, as the rules of each framework call them for each definition of the
// project.
impl<'a> Context<'a> {
    /// Get the name in its module of the class that a definition of a module is in.
    #[inline]
    fn class_name(&self, definition: &Definition, module: usize) -> Option<&'a str> {
        let class = definition.class?;
        Some(&self.files[module].definitions[class.get()].qualified_name)
    }

    /// Get the fixtures of pytest.
    fn fixtures(&self) -> &pytest::Fixtures {
        self.fixtures.get_or_init(|| pytest::Fixtures::new(self))
    }

    /// Get the functions at the top level that return or yield the result of a call, by their
    /// dotted names, each with its module and its index.
    fn returning_functions(&self) -> &FxHashMap<String, (usize, Index)> {
        self.returning_functions
            .get_or_init(|| registries::returning_functions(self))
    }

    /// Get the file of a module.
    #[inline]
    fn path(&self, module: usize) -> &'a Path {
        self.files[module].path
    }

    /// Check whether a class of a module inherits from one of the given classes, by their dotted
    /// names.
    #[inline]
    fn inherits(&self, module: usize, class: &str, bases: &[&str]) -> bool {
        self.hierarchy.inherits(module, class, bases)
    }

    /// Check whether a class of a module inherits from a class of a package whose name ends with one of
    /// the given ends.
    #[inline]
    fn inherits_end(&self, module: usize, class: &str, package: &str, ends: &[&str]) -> bool {
        has_end(&self.hierarchy.ancestors(module, class), package, ends)
    }

    /// Check whether a variable or attribute of a module is first assigned the result of calling a
    /// class or function of a package whose name ends with one of the given ends, or a subclass of
    /// such a class.
    #[inline]
    fn calls_end(
        &self,
        definition: &Definition,
        module: usize,
        package: &str,
        ends: &[&str],
    ) -> bool {
        definition
            .call()
            .is_some_and(|call| has_end(&self.hierarchy.resolve(module, call), package, ends))
    }

    /// Get the attributes of the class that a definition of a module is in.
    fn class_attributes(
        &self,
        definition: &Definition,
        module: usize,
    ) -> impl Iterator<Item = &'a Definition> {
        let class = definition.class;
        self.files[module].definitions.iter().filter(move |other| {
            other.kind == Kind::Attribute && class.is_some() && other.class == class
        })
    }

    /// Get the line of the name of a definition of a module, which is one of its definitions.
    fn line(&self, definition: &Definition, module: usize) -> u32 {
        let file = &self.files[module];
        let index = file
            .definitions
            .iter()
            .position(|other| std::ptr::eq(other, definition));
        index.map_or(0, |index| file.positions[index].0)
    }

    /// Check whether an expression of a module resolves to one of the given dotted names.
    #[inline]
    fn resolves_to(&self, module: usize, expression: &str, names: &[&str]) -> bool {
        self.hierarchy.resolves_to(module, expression, names)
    }

    /// Check whether a definition of a module has a decorator that resolves to one of the given
    /// dotted names.
    #[inline]
    fn is_decorated(&self, definition: &Definition, module: usize, names: &[&str]) -> bool {
        definition
            .decorators
            .iter()
            .any(|decorator| self.resolves_to(module, decorator, names))
    }

    /// Get the modules of the project whose names match a pattern that is written in a module, by their
    /// names or by their names from the project root.
    fn pattern_modules(
        &self,
        module: usize,
        pattern: &ModulePattern,
    ) -> impl Iterator<Item = usize> + '_ {
        let mut parts = pattern.parts.clone();
        let resolved = self.module_names[module]
            .resolve(Some(&parts[0]), pattern.level)
            .map(|first| {
                parts[0] = first;
                parts
            });
        (0..self.module_names.len()).filter(move |&other| {
            resolved.as_ref().is_some_and(|parts| {
                ModulePattern::matches(parts, &self.module_names[other].name)
                    || self.root_names[other]
                        .as_ref()
                        .is_some_and(|root_name| ModulePattern::matches(parts, root_name))
            })
        })
    }

    /// Get the dotted name of a class or variable of a module, as it is among the base classes of a
    /// class.
    #[inline]
    fn dotted_name(&self, module: usize, name: &str) -> String {
        [self.module_names[module].name.as_str(), ".", name].concat()
    }

    /// Check whether an attribute of a module is annotated, and not as a class variable.
    #[inline]
    fn is_field(&self, definition: &Definition, module: usize) -> bool {
        definition
            .annotation()
            .is_some_and(|annotation| !self.resolves_to(module, annotation, &CLASS_VARIABLES))
    }
}

/// The name of a file, without its directory.
fn file_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
}

/// Check whether a name is uppercase, as Python's `str.isupper`: it has a cased letter, and no
/// lowercase one.
fn is_uppercase(name: &str) -> bool {
    name.chars().any(char::is_uppercase) && !name.chars().any(char::is_lowercase)
}

/// Check whether a definition is at the top level of its module, in no class or function.
fn is_top_level(definition: &Definition) -> bool {
    definition.class.is_none() && definition.owner.is_none()
}
