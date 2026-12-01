//! The decorators that register what they decorate with a framework, which then calls or reads it,
//! such as `pytest.fixture` or `celery.shared_task`.
//!
//! Each framework gives them as a table of [`Decorators`], and the tables of the frameworks that apply
//! are joined into one [`DecoratorIndex`]. A decorator with arguments that is applied by hand, as in
//! `check = field_validator("name")(check)`, registers the variable or attribute that it is assigned
//! to as it does a function or a method.

use rustc_hash::FxHashMap;

use crate::definitions::{Definition, Kind};

use super::members::Dotted;
use super::{Context, Framework};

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
    named: FxHashMap<&'static str, Vec<(Framework, &'static Decorators)>>,
    /// The decorators that are given by the ends of their names.
    ends: Vec<(Framework, &'static Decorators)>,
}

impl DecoratorIndex {
    /// Add the decorators of a framework.
    pub(super) fn add(&mut self, framework: Framework, decorators: &'static [Decorators]) {
        for entry in decorators {
            match entry.decorators {
                Dotted::Is(names) => {
                    for name in names {
                        self.named.entry(name).or_default().push((framework, entry));
                    }
                }
                Dotted::Ends(..) => self.ends.push((framework, entry)),
            }
        }
    }

    /// Get the framework whose decorator registers a definition of a module: a function or a method
    /// that it decorates, or a variable or an attribute that it wraps by hand.
    pub(super) fn user(
        &self,
        context: &Context,
        definition: &Definition,
        module: usize,
    ) -> Option<Framework> {
        let kind = definition.kind;
        if kind.is_function() {
            definition
                .decorators
                .iter()
                .find_map(|decorator| self.registrar(context, module, decorator, kind))
        } else if matches!(kind, Kind::Variable | Kind::Attribute) {
            definition
                .wrapped_by
                .as_ref()
                .and_then(|decorator| self.registrar(context, module, decorator, kind))
        } else {
            None
        }
    }

    /// Get the framework whose decorator, as it is written in a module, registers a definition of a
    /// kind.
    fn registrar(
        &self,
        context: &Context,
        module: usize,
        decorator: &str,
        kind: Kind,
    ) -> Option<Framework> {
        let names = context.hierarchy.resolve(module, decorator);
        names
            .iter()
            .find_map(|name| {
                self.named
                    .get(name.as_str())
                    .into_iter()
                    .flatten()
                    .find(|(_, entry)| entry.registers(kind))
            })
            .or_else(|| {
                self.ends
                    .iter()
                    .find(|(_, entry)| entry.registers(kind) && entry.decorators.matches(&names))
            })
            .map(|(framework, _)| *framework)
    }
}
