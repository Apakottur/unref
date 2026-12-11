//! The decorators that register what they decorate with a framework, which then calls or reads it,
//! such as `pytest.fixture` or `celery.shared_task`.
//!
//! Each framework gives them as a table of [`Decorators`], and the tables of the frameworks that apply
//! are joined into one [`DecoratorIndex`]. A decorator with arguments that is applied by hand, as in
//! `check = field_validator("name")(check)`, registers the variable or attribute that it is assigned
//! to as it does a function or a method.

use rustc_hash::FxHashMap;

use crate::definitions::{Definition, Kind};

use super::Context;
use super::members::Dotted;

/// Decorators that register the functions or the methods that they decorate.
pub(super) struct Decorators {
    /// Whether they register only methods, as they do something only in a class.
    methods_only: bool,
    decorators: Dotted,
}

impl Decorators {
    /// Decorators that register the functions and the methods that they decorate.
    pub(super) const fn functions(decorators: Dotted) -> Self {
        Self {
            methods_only: false,
            decorators,
        }
    }

    /// Decorators that register the methods that they decorate.
    pub(super) const fn methods(decorators: Dotted) -> Self {
        Self {
            methods_only: true,
            decorators,
        }
    }

    /// Check whether these decorators register a definition of a kind, a variable or attribute that
    /// a decorator wraps by hand being taken as a function or a method.
    fn registers(&self, kind: Kind) -> bool {
        match kind {
            Kind::Method | Kind::Attribute => true,
            Kind::Function | Kind::Variable => !self.methods_only,
            Kind::Class => false,
        }
    }
}

/// The decorators of the frameworks that apply, found by their dotted names.
#[derive(Default)]
pub(super) struct DecoratorIndex {
    /// The decorators that are given by their dotted names, by each name.
    named: FxHashMap<&'static str, Vec<&'static Decorators>>,
    /// The decorators that are given by the ends of their names, or by their package.
    ends: Vec<&'static Decorators>,
}

impl DecoratorIndex {
    /// Add the decorators of a framework.
    pub(super) fn add(&mut self, decorators: &'static [Decorators]) {
        for entry in decorators {
            match entry.decorators {
                Dotted::Is(names) => {
                    for name in names {
                        self.named.entry(name).or_default().push(entry);
                    }
                }
                Dotted::Ends(..) | Dotted::In(_) => self.ends.push(entry),
            }
        }
    }

    /// Check whether a decorator of a framework registers a definition of a module: a function or a
    /// method that it decorates, or a variable or an attribute that it wraps by hand.
    pub(super) fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        let kind = definition.kind;
        if kind.is_function() {
            definition
                .decorators
                .iter()
                .any(|decorator| self.registers(context, module, decorator, kind))
        } else if matches!(kind, Kind::Variable | Kind::Attribute) {
            definition
                .wrapped_by
                .as_ref()
                .is_some_and(|decorator| self.registers(context, module, decorator, kind))
        } else {
            false
        }
    }

    /// Check whether a decorator, as it is written in a module, registers a definition of a kind.
    fn registers(&self, context: &Context, module: usize, decorator: &str, kind: Kind) -> bool {
        let names = context.hierarchy.resolve(module, decorator);
        names.iter().any(|name| {
            self.named
                .get(name.as_str())
                .into_iter()
                .flatten()
                .any(|entry| entry.registers(kind))
        }) || self
            .ends
            .iter()
            .any(|entry| entry.registers(kind) && entry.decorators.matches(&names))
    }
}
