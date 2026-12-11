//! SQLAlchemy maps the attributes of its declarative models: the subclasses of
//! `sqlalchemy.orm.DeclarativeBase`, `DeclarativeBaseNoMeta` or `MappedAsDataclass`, of a class
//! that `declarative_base()` makes or that `as_declarative()` decorates, the classes that the
//! `mapped` or `mapped_as_dataclass` decorator of a `registry()` maps, and the classes, such as
//! mixins, that they inherit from. It reads the columns of the subclasses of `TypedColumns` alike.
//! An attribute is mapped when its annotation is `Mapped` or `Named`, or its value is a call of a
//! construct such as `mapped_column`, `Column` or `relationship`. SQLAlchemy calls the functions
//! that `event.listens_for`, `validates`, `reconstructor`, `declared_attr` and `compiles` register.

use rustc_hash::FxHashSet;

use crate::definitions::{Definition, Kind};

use super::decorators::Decorators;
use super::members::Dotted;
use super::{Call, Context, Rules, Settings};

/// SQLAlchemy's names are matched anywhere under `sqlalchemy`, by their end from a dot, as it gives
/// most of them out from several modules, such as `sqlalchemy.Column` and `sqlalchemy.schema.Column`.
const SQLALCHEMY: &str = "sqlalchemy";
/// The base classes of declarative models, and of classes of typed columns.
const SQLALCHEMY_BASES: Dotted = Dotted::Ends(
    SQLALCHEMY,
    &[
        ".DeclarativeBase",
        ".DeclarativeBaseNoMeta",
        ".MappedAsDataclass",
        ".TypedColumns",
    ],
);
/// The function that makes a base class of declarative models, and the decorator that makes one.
const SQLALCHEMY_BASE_FUNCTIONS: Dotted = Dotted::Ends(SQLALCHEMY, &[".declarative_base"]);
const SQLALCHEMY_BASE_DECORATORS: Dotted = Dotted::Ends(SQLALCHEMY, &[".as_declarative"]);
/// The class of registries, and the methods of a registry that map the classes they decorate.
const SQLALCHEMY_REGISTRIES: Dotted = Dotted::Ends(SQLALCHEMY, &[".registry"]);
const SQLALCHEMY_REGISTRY_DECORATORS: [&str; 2] = ["mapped", "mapped_as_dataclass"];
/// The annotations and constructs of mapped attributes, by the ends of their names.
pub(super) const MAPPED_ANNOTATIONS: &[&str] =
    &[".Mapped", ".WriteOnlyMapped", ".DynamicMapped", ".Named"];
pub(super) const MAPPED_CONSTRUCTS: &[&str] = &[
    ".Column",
    ".mapped_column",
    ".relationship",
    ".column_property",
    ".composite",
    ".synonym",
    ".deferred",
    ".query_expression",
    ".dynamic_loader",
];
const SQLALCHEMY_ANNOTATIONS: Dotted = Dotted::Ends(SQLALCHEMY, MAPPED_ANNOTATIONS);
const SQLALCHEMY_CONSTRUCTS: Dotted = Dotted::Ends(SQLALCHEMY, MAPPED_CONSTRUCTS);
/// The decorators that register a function with SQLAlchemy, by the ends of their names.
pub(super) const REGISTERING_DECORATORS: &[&str] = &[
    ".compiles",
    ".listens_for",
    ".validates",
    ".reconstructor",
    ".declared_attr",
    ".declared_attr.directive",
    ".declared_attr.cascading",
];
const SQLALCHEMY_DECORATORS: Dotted = Dotted::Ends(SQLALCHEMY, REGISTERING_DECORATORS);

/// The decorators that register a function or a method with SQLAlchemy.
const SQLALCHEMY_FUNCTIONS: &[Decorators] = &[Decorators::functions(SQLALCHEMY_DECORATORS)];

/// The rules of SQLAlchemy.
#[derive(Default)]
pub(super) struct Sqlalchemy {
    /// The classes of the project, each by its module and its name in the module.
    classes: Vec<(usize, String)>,
    /// The base classes that the project makes with SQLAlchemy's function or decorator, by their
    /// dotted names.
    made: FxHashSet<String>,
    /// The registries that the project makes, by their dotted names.
    registries: FxHashSet<String>,
    /// The declarative models, and the classes that they inherit from, such as mixins, by their
    /// dotted names.
    mapped_classes: FxHashSet<String>,
}

impl Rules for Sqlalchemy {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self::default()
    }

    fn class(&mut self, context: &Context, module: usize, class: &Definition) {
        let name = &class.qualified_name;
        if SQLALCHEMY_BASE_DECORATORS.matches(&context.hierarchy.decorators(module, name)) {
            self.made.insert(context.dotted_name(module, name));
        }
        self.classes.push((module, name.clone()));
    }

    fn variable_call(
        &mut self,
        context: &Context,
        module: usize,
        variable: &Definition,
        call: &Call,
    ) {
        if SQLALCHEMY_BASE_FUNCTIONS.matches(call.resolved(context, module)) {
            self.made
                .insert(context.dotted_name(module, &variable.qualified_name));
        }
        if SQLALCHEMY_REGISTRIES.matches(call.resolved(context, module)) {
            self.registries
                .insert(context.dotted_name(module, &variable.qualified_name));
        }
    }

    fn finish(&mut self, context: &Context) {
        for (module, name) in &self.classes {
            let decorators = context.hierarchy.decorators(*module, name);
            let registered = decorators.iter().any(|decorator| {
                decorator
                    .rsplit_once('.')
                    .is_some_and(|(registry, method)| {
                        SQLALCHEMY_REGISTRY_DECORATORS.contains(&method)
                            && self.registries.contains(registry)
                    })
            });
            if registered {
                self.made.insert(context.dotted_name(*module, name));
            }
        }
        self.mapped_classes = mapped_classes(context, &self.classes, &SQLALCHEMY_BASES, &self.made);
    }

    fn decorators(&self) -> &'static [Decorators] {
        SQLALCHEMY_FUNCTIONS
    }

    /// Check whether SQLAlchemy maps a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        let Some(class) = context.class_name(definition, module) else {
            return false;
        };
        if definition.kind != Kind::Attribute {
            return false;
        }
        self.mapped_classes
            .contains(&context.dotted_name(module, class))
            && is_mapped(context, module, definition)
    }
}

/// Check whether an attribute of a class of a module is mapped as SQLAlchemy gives out its names:
/// its annotation is `Mapped` or `Named`, or its value is a call of a construct such as `Column`.
pub(super) fn is_mapped(context: &Context, module: usize, attribute: &Definition) -> bool {
    attribute
        .annotation
        .as_ref()
        .is_some_and(|annotation| SQLALCHEMY_ANNOTATIONS.resolves(context, module, annotation))
        || attribute
            .call
            .as_ref()
            .is_some_and(|call| SQLALCHEMY_CONSTRUCTS.resolves(context, module, call))
}

/// Get the dotted names of the declarative models, the classes that inherit from one of some base
/// classes outside the project or from a base class that the project makes, and of the classes that
/// they inherit from, given the classes of the project.
pub(super) fn mapped_classes(
    context: &Context,
    classes: &[(usize, String)],
    bases: &Dotted,
    made: &FxHashSet<String>,
) -> FxHashSet<String> {
    // A variable that a class inherits from in its own module, or an attribute of one, such as
    // `db.Model`, is among its base classes as it is written.
    let mut models = made.clone();
    for (module, name) in classes {
        let ancestors = context.hierarchy.ancestors(*module, name);
        let inherits_made = !made.is_empty()
            && ancestors.iter().any(|ancestor| {
                made.contains(ancestor) || made.contains(&context.dotted_name(*module, ancestor))
            });
        if bases.matches(&ancestors) || inherits_made {
            models.insert(context.dotted_name(*module, name));
        }
    }

    // A model can inherit from a model of another module, whose base class is known only there.
    let mut mapped = models.clone();
    for (module, name) in classes {
        let ancestors = context.hierarchy.ancestors(*module, name);
        let dotted = context.dotted_name(*module, name);
        if models.contains(&dotted) || ancestors.iter().any(|ancestor| models.contains(ancestor)) {
            mapped.insert(dotted);
            mapped.extend(ancestors.iter().cloned());
        }
    }
    mapped
}
