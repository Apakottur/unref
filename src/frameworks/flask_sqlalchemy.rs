//! Flask-SQLAlchemy gives the base class of the models of an extension, a `SQLAlchemy`, as its `Model`
//! attribute, such as `db.Model`, which SQLAlchemy maps as it does a declarative base: the attributes
//! of the models that inherit from it, and of the classes, such as mixins, that they inherit from, are
//! mapped as the rules of SQLAlchemy tell. So are those of the subclasses of Flask-SQLAlchemy's
//! `Model`, which an extension can be given as its `model_class`. An extension also gives out the names
//! of `sqlalchemy` and `sqlalchemy.orm`, so a column can be `db.Column`, a relationship
//! `db.relationship`, and a decorator `db.validates` or `db.event.listens_for`. Flask-SQLAlchemy reads
//! the `query_class` attribute of a model, the class of its `query`.
//!
//! An extension is a variable at the top level of a module that is set to a `SQLAlchemy`, an instance
//! of a subclass of it, or what a factory makes.

use rustc_hash::FxHashSet;

use crate::definitions::{Definition, Kind};

use super::members::Dotted;
use super::registries::Registry;
use super::sqlalchemy::{
    SQLALCHEMY, SQLALCHEMY_ANNOTATIONS, SQLALCHEMY_CONSTRUCTS, SQLALCHEMY_DECORATORS,
    mapped_classes,
};
use super::{Call, Context, Rules, Settings};

/// The class of the extensions, as `flask_sqlalchemy` gives it out, and where Flask-SQLAlchemy 3
/// defines it.
const FLASK_SQLALCHEMY_EXTENSIONS: [&str; 2] = [
    "flask_sqlalchemy.SQLAlchemy",
    "flask_sqlalchemy.extension.SQLAlchemy",
];
/// The class that the base class of the models of an extension inherits from by default, as
/// Flask-SQLAlchemy 2 gives it out, and where it is defined.
const FLASK_SQLALCHEMY_MODELS: Dotted =
    Dotted::Is(&["flask_sqlalchemy.Model", "flask_sqlalchemy.model.Model"]);
/// The attribute of an extension that is the base class of its models.
const FLASK_SQLALCHEMY_MODEL: &str = "Model";
/// The attribute of a model that Flask-SQLAlchemy reads.
const FLASK_SQLALCHEMY_QUERY_CLASS: &str = "query_class";

/// The rules of Flask-SQLAlchemy.
pub(super) struct FlaskSqlalchemy {
    /// The extensions.
    extensions: Registry,
    /// The classes of the project, each by its module and its name in the module.
    classes: Vec<(usize, String)>,
    /// The models, and the classes that they inherit from, such as mixins, by their dotted names.
    mapped_classes: FxHashSet<String>,
}

impl Rules for FlaskSqlalchemy {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self {
            extensions: Registry::new(&FLASK_SQLALCHEMY_EXTENSIONS, &[]),
            classes: Vec::new(),
            mapped_classes: FxHashSet::default(),
        }
    }

    fn class(&mut self, _context: &Context, module: usize, class: &Definition) {
        self.classes.push((module, class.qualified_name.clone()));
    }

    fn variable_call(
        &mut self,
        context: &Context,
        module: usize,
        variable: &Definition,
        call: &Call,
    ) {
        self.extensions
            .variable_call(context, module, variable, call);
    }

    fn finish(&mut self, context: &Context) {
        let variables = &self.extensions.instances.variables;
        if variables.is_empty() {
            return;
        }
        let made: FxHashSet<String> = variables
            .iter()
            .map(|extension| [extension, ".", FLASK_SQLALCHEMY_MODEL].concat())
            .collect();
        self.mapped_classes =
            mapped_classes(context, &self.classes, &FLASK_SQLALCHEMY_MODELS, &made);
    }

    /// Check whether Flask-SQLAlchemy, or SQLAlchemy through it, maps, reads or calls a definition by
    /// itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        if self.extensions.instances.variables.is_empty() {
            return false;
        }
        if definition.kind.is_function() {
            return definition.decorators.iter().any(|decorator| {
                self.gives_out(context, module, decorator, &SQLALCHEMY_DECORATORS)
            });
        }
        if definition.kind != Kind::Attribute {
            return false;
        }
        let Some(class) = context.class_name(definition, module) else {
            return false;
        };
        let is = |written: &Option<String>, names: &Dotted| {
            written.as_ref().is_some_and(|written| {
                names.resolves(context, module, written)
                    || self.gives_out(context, module, written, names)
            })
        };
        self.mapped_classes
            .contains(&context.dotted_name(module, class))
            && (definition.name == FLASK_SQLALCHEMY_QUERY_CLASS
                || is(&definition.annotation, &SQLALCHEMY_ANNOTATIONS)
                || is(&definition.call, &SQLALCHEMY_CONSTRUCTS))
    }
}

impl FlaskSqlalchemy {
    /// Check whether a dotted name, as it is written in a module, is one of some names of SQLAlchemy
    /// that an extension gives out, such as `db.Column` for `sqlalchemy.Column`.
    fn gives_out(&self, context: &Context, module: usize, written: &str, names: &Dotted) -> bool {
        written.match_indices('.').any(|(index, _)| {
            self.extensions
                .holds(context, module, None, &written[..index])
                && names.matches(&FxHashSet::from_iter([
                    [SQLALCHEMY, &written[index..]].concat()
                ]))
        })
    }
}
