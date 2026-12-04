//! Strawberry builds a GraphQL schema from the classes that its decorators make into types, whose
//! fields it reads, and calls the resolvers that its field decorators register. A class attribute set
//! to what a field function, such as `strawberry.field`, makes is a field without an annotation. An
//! enum that its decorator registers has all its members in the schema.

use crate::definitions::{Definition, Kind};

use super::decorators::Decorators;
use super::members::Dotted;
use super::{Context, Rules, Settings, has_any};

/// The decorators that make a class into a type of the schema, whose fields Strawberry reads.
const STRAWBERRY_TYPES: [&str; 16] = [
    "strawberry.type",
    "strawberry.input",
    "strawberry.interface",
    "strawberry.schema_directive",
    "strawberry.federation.type",
    "strawberry.federation.input",
    "strawberry.federation.interface",
    "strawberry.federation.interface_object",
    "strawberry.federation.schema_directive",
    "strawberry.pydantic.type",
    "strawberry.pydantic.input",
    "strawberry.pydantic.interface",
    "strawberry.experimental.pydantic.type",
    "strawberry.experimental.pydantic.input",
    "strawberry.experimental.pydantic.interface",
    "strawberry.experimental.pydantic.error_type",
];
/// The decorators that register a method as a resolver of a field, which also make a field when
/// called, as `strawberry` gives them out, and where they are defined.
const STRAWBERRY_RESOLVERS: [&str; 11] = [
    "strawberry.field",
    "strawberry.mutation",
    "strawberry.subscription",
    "strawberry.types.field.field",
    "strawberry.types.mutation.mutation",
    "strawberry.types.mutation.subscription",
    "strawberry.federation.field",
    "strawberry.federation.mutation",
    "strawberry.relay.connection",
    "strawberry.relay.node",
    "strawberry.pydantic.field",
];
/// The decorators that register an enum, with all its members.
const STRAWBERRY_ENUMS: [&str; 2] = ["strawberry.enum", "strawberry.federation.enum"];

/// The decorators that register a method as a resolver.
const STRAWBERRY_DECORATORS: &[Decorators] =
    &[Decorators::methods(Dotted::Is(&STRAWBERRY_RESOLVERS))];

/// The rules of Strawberry.
pub(super) struct Strawberry;

impl Rules for Strawberry {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self
    }

    fn decorators(&self) -> &'static [Decorators] {
        STRAWBERRY_DECORATORS
    }

    /// Check whether Strawberry reads a definition by itself.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        let Some(class) = context.class_name(definition, module) else {
            return false;
        };
        if definition.kind != Kind::Attribute {
            return false;
        }
        let decorators = context.hierarchy.decorators(module, class);
        has_any(&decorators, &STRAWBERRY_ENUMS)
            || (has_any(&decorators, &STRAWBERRY_TYPES)
                && (context.is_field(definition, module)
                    || definition.call.as_ref().is_some_and(|call| {
                        context.resolves_to(module, call, &STRAWBERRY_RESOLVERS)
                    })))
    }
}
