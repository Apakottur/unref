//! The metaclass of a schema of Marshmallow, a subclass of `Schema`, reads its fields: the attributes
//! set to an instance of a field class, such as `fields.String()`, or to what a function at the top
//! level that returns one makes, in the schema and in the classes that it inherits from, such as
//! mixins. A schema reads its inner `Meta` class, or the one of a class that it inherits from, whose
//! attributes are its options. It calls the methods that the decorators of Marshmallow register, such
//! as `pre_load` and `validates`, and the methods that a `Method` field names, such as
//! `fields.Method("get_name")`, which the schema has, from the class of the field or from a class that
//! inherits from it or that it inherits from. It reads the class attributes and calls the methods of a
//! schema that configure it, such as `error_messages` and `handle_error`, and calls the methods of a
//! field class that serialize and deserialize a value.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::definitions::{Definition, Kind};
use crate::references::ClassString;

use super::decorators::Decorators;
use super::members::{Dotted, Members, Names};
use super::{Context, Rules, Settings};

/// `Schema`, as `marshmallow` gives it out, and where it is defined.
const MARSHMALLOW_SCHEMAS: Dotted =
    Dotted::Is(&["marshmallow.Schema", "marshmallow.schema.Schema"]);
/// The field classes: every class of the module, such as `marshmallow.fields.String`.
const MARSHMALLOW_FIELDS: Dotted = Dotted::Ends("marshmallow.fields", &[""]);
/// The field that calls the methods of its schema that it names.
const MARSHMALLOW_METHOD_FIELD: [&str; 1] = ["marshmallow.fields.Method"];
/// The inner class of a schema, or of a class that it inherits from, that holds its options.
const MARSHMALLOW_META: &str = "Meta";
/// The decorators that register a method of a schema, as `marshmallow` gives them out, and where they
/// are defined.
const MARSHMALLOW_DECORATORS: &[Decorators] = &[Decorators::methods(Dotted::Ends(
    "marshmallow",
    &[
        ".pre_load",
        ".post_load",
        ".pre_dump",
        ".post_dump",
        ".validates",
        ".validates_schema",
    ],
))];
/// The members of a schema and of a field class that Marshmallow reads and calls.
const MARSHMALLOW_MEMBERS: &[Members] = &[
    Members::attributes(
        Names::Are(&[
            "OPTIONS_CLASS",
            "TYPE_MAPPING",
            "error_messages",
            "set_class",
            "dict_class",
        ]),
        &[MARSHMALLOW_SCHEMAS],
    ),
    Members::methods(
        Names::Are(&["handle_error", "get_attribute", "on_bind_field"]),
        &[MARSHMALLOW_SCHEMAS],
    ),
    Members::attributes(
        Names::Are(&["default_error_messages"]),
        &[MARSHMALLOW_FIELDS],
    ),
    Members::methods(
        Names::Are(&["_serialize", "_deserialize"]),
        &[MARSHMALLOW_FIELDS],
    ),
];

/// The rules of Marshmallow.
#[derive(Default)]
pub(super) struct Marshmallow {
    /// The classes of the project, each by its module and its name in the module.
    classes: Vec<(usize, String)>,
    /// The methods that a `Method` field names, by their names, each with the classes that such a
    /// field is in, by their modules and their names in the modules.
    field_methods: FxHashMap<String, Vec<(usize, String)>>,
    /// The schemas, and the classes that they inherit from, such as mixins, by their dotted names.
    schema_classes: FxHashSet<String>,
    /// The functions at the top level that return a field, by their dotted names.
    field_factories: FxHashSet<String>,
}

impl Rules for Marshmallow {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self::default()
    }

    fn file(&mut self, context: &Context, module: usize) {
        let file = &context.files[module];
        for (class, string) in &file.hints.class_strings {
            if let ClassString::MethodField(called, method) = string
                && context.resolves_to(module, called, &MARSHMALLOW_METHOD_FIELD)
            {
                let class = file.definitions[class.get()].qualified_name.clone();
                (self.field_methods.entry(method.clone()).or_default()).push((module, class));
            }
        }
    }

    fn class(&mut self, _context: &Context, module: usize, class: &Definition) {
        self.classes.push((module, class.qualified_name.clone()));
    }

    fn finish(&mut self, context: &Context) {
        for (module, name) in &self.classes {
            let ancestors = context.hierarchy.ancestors(*module, name);
            if MARSHMALLOW_SCHEMAS.matches(&ancestors) {
                self.schema_classes
                    .insert(context.dotted_name(*module, name));
                self.schema_classes.extend(ancestors.iter().cloned());
            }
        }
        if self.schema_classes.is_empty() {
            return;
        }
        let functions = context.returning_functions();
        self.field_factories = functions
            .iter()
            .filter(|(_, (other, function))| {
                context.files[*other].hints.returned_calls[function]
                    .iter()
                    .any(|call| MARSHMALLOW_FIELDS.resolves(context, *other, call))
            })
            .map(|(name, _)| name.clone())
            .collect();
    }

    fn members(&self) -> &'static [Members] {
        MARSHMALLOW_MEMBERS
    }

    fn decorators(&self) -> &'static [Decorators] {
        MARSHMALLOW_DECORATORS
    }

    /// Check whether Marshmallow reads or calls a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        if self.schema_classes.is_empty() {
            return false;
        }
        let Some(class) = context.class_name(definition, module) else {
            return false;
        };
        match definition.kind {
            Kind::Attribute => {
                (self.is_schema_class(context, module, class)
                    && self.is_field(context, module, definition))
                    || class.rsplit_once('.').is_some_and(|(outer, inner)| {
                        inner == MARSHMALLOW_META && self.is_schema_class(context, module, outer)
                    })
            }
            Kind::Method => self.is_field_method(context, module, class, &definition.name),
            Kind::Class => {
                definition.name == MARSHMALLOW_META && self.is_schema_class(context, module, class)
            }
            _ => false,
        }
    }
}

impl Marshmallow {
    /// Check whether a class of a module is a schema, or a class that a schema inherits from.
    fn is_schema_class(&self, context: &Context, module: usize, class: &str) -> bool {
        self.schema_classes
            .contains(&context.dotted_name(module, class))
    }

    /// Check whether an attribute of a module is set to a field: an instance of a field class, or what
    /// a function that returns one makes.
    fn is_field(&self, context: &Context, module: usize, attribute: &Definition) -> bool {
        attribute.call.as_ref().is_some_and(|call| {
            MARSHMALLOW_FIELDS.resolves(context, module, call)
                || context.calls_any(module, call, &self.field_factories)
        })
    }

    /// Check whether a method of a class of a module is one that a `Method` field names: the field is
    /// in the class, or in a class that inherits from it or that it inherits from.
    fn is_field_method(&self, context: &Context, module: usize, class: &str, name: &str) -> bool {
        let Some(fields) = self.field_methods.get(name) else {
            return false;
        };
        let dotted = context.dotted_name(module, class);
        fields.iter().any(|(other, named)| {
            (*other == module && named == class)
                || context.inherits(*other, named, &[dotted.as_str()])
                || context.inherits(module, class, &[&context.dotted_name(*other, named)])
        })
    }
}
