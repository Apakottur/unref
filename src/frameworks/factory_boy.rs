//! The metaclass of a factory of factory_boy, a subclass of `Factory` such as a
//! `DjangoModelFactory`, reads its declarations: each attribute whose name does not start with `_`,
//! which it passes to the model. It reads the options of the inner `Meta` class, and raises an error
//! for any other attribute, and the parameters and traits of the inner `Params` class. A decorator
//! such as `post_generation` or `lazy_attribute` makes a declaration of the method that it decorates.
//! A factory calls its hooks, such as `_create`.

use crate::definitions::Definition;

use super::decorators::Decorators;
use super::members::{Dotted, Members, Names};
use super::{Context, Rules, Settings};

/// The factories: the classes of the package whose names end with `Factory`, such as
/// `factory.django.DjangoModelFactory`.
const FACTORIES: Dotted = Dotted::Ends("factory", &["Factory"]);
/// The inner classes of a factory that its metaclass reads.
const FACTORY_INNER_CLASSES: [&str; 2] = ["Meta", "Params"];
/// The hooks of a factory that it calls.
const FACTORY_HOOKS: [&str; 5] = [
    "_create",
    "_build",
    "_adjust_kwargs",
    "_after_postgeneration",
    "_setup_next_sequence",
];
/// The members of a factory that its metaclass reads or that it calls.
const FACTORY_MEMBERS: &[Members] = &[
    Members::attributes(Names::Match(is_declaration), &[FACTORIES]),
    Members::inner(&FACTORY_INNER_CLASSES, &[FACTORIES]),
    Members::methods(Names::Are(&FACTORY_HOOKS), &[FACTORIES]),
];

/// The decorators that make a declaration of a method, as `factory` gives them out, and where they
/// are defined.
const FACTORY_DECLARATIONS: [&str; 10] = [
    "factory.post_generation",
    "factory.lazy_attribute",
    "factory.lazy_attribute_sequence",
    "factory.sequence",
    "factory.iterator",
    "factory.helpers.post_generation",
    "factory.helpers.lazy_attribute",
    "factory.helpers.lazy_attribute_sequence",
    "factory.helpers.sequence",
    "factory.helpers.iterator",
];
const FACTORY_DECORATORS: &[Decorators] = &[Decorators::methods(Dotted::Is(&FACTORY_DECLARATIONS))];

/// Check whether the name of an attribute of a factory is that of a declaration.
fn is_declaration(name: &str) -> bool {
    !name.starts_with('_')
}

/// The rules of factory_boy.
pub(super) struct FactoryBoy;

impl Rules for FactoryBoy {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self
    }

    fn members(&self) -> &'static [Members] {
        FACTORY_MEMBERS
    }

    fn decorators(&self) -> &'static [Decorators] {
        FACTORY_DECORATORS
    }

    /// factory_boy uses nothing besides the members and what the decorators register.
    fn uses(&self, _context: &Context, _definition: &Definition, _module: usize) -> bool {
        false
    }
}
