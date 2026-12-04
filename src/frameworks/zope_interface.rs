//! zope.interface lets a class declare the interfaces that it implements, with `@implementer`,
//! `@implementer_only` or `classImplements`, or that the class itself provides, with `@provider`.
//! Code outside the project reads the members that such an interface names on the objects that
//! provide it, as it does those of a base class, so an interface from outside the project counts as a
//! base class from outside it: a member of the class or of its subclasses that has the name of a
//! member of the interface, or of an interface that it extends, is used. The members of an interface
//! of the project are used by what reads them, as those of a base class of the project are.
//!
//! zope.interface also calls the invariants of an interface, which `@invariant` gives, when it
//! validates an object.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::definitions::{Definition, Kind};
use crate::references::Implementer;

use super::decorators::Decorators;
use super::members::Dotted;
use super::{Context, Rules, Settings};

/// The class decorators that declare the interfaces that a class implements or provides.
const DECORATORS: [&str; 6] = [
    "zope.interface.implementer",
    "zope.interface.implementer_only",
    "zope.interface.provider",
    "zope.interface.declarations.implementer",
    "zope.interface.declarations.implementer_only",
    "zope.interface.declarations.provider",
];
/// The functions that declare the interfaces that the class that they are given first implements.
const FUNCTIONS: [&str; 4] = [
    "zope.interface.classImplements",
    "zope.interface.classImplementsOnly",
    "zope.interface.declarations.classImplements",
    "zope.interface.declarations.classImplementsOnly",
];
const INVARIANTS: &[Decorators] = &[Decorators::methods(Dotted::Is(&[
    "zope.interface.invariant",
    "zope.interface.interface.invariant",
]))];

/// The rules of zope.interface.
pub(super) struct ZopeInterface {
    /// The names of the members of the interfaces outside the project that each class declares, by
    /// the dotted name of the class.
    members: FxHashMap<String, FxHashSet<String>>,
}

impl Rules for ZopeInterface {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self {
            members: FxHashMap::default(),
        }
    }

    fn file(&mut self, context: &Context, module: usize) {
        let definitions = context.files[module].definitions;
        for (implementer, called, interfaces) in &context.files[module].hints.interface_declarations
        {
            let (class, declarers): (&str, &[&str]) = match implementer {
                Implementer::Decorated(index) => {
                    (&definitions[index.get()].qualified_name, &DECORATORS)
                }
                // Only a class of the module is followed, by its name.
                Implementer::Named(name) => match definitions
                    .iter()
                    .find(|class| class.kind == Kind::Class && &class.qualified_name == name)
                {
                    Some(class) => (&class.qualified_name, &FUNCTIONS),
                    None => continue,
                },
            };
            let hierarchy = context.hierarchy;
            if !hierarchy
                .resolve_in(module, class, called)
                .iter()
                .any(|name| declarers.contains(&name.as_str()))
            {
                continue;
            }
            let resolver = hierarchy.resolver();
            let members = self
                .members
                .entry(context.dotted_name(module, class))
                .or_default();
            for interface in interfaces {
                // The interface, and those that it extends, each by the dotted names of the class.
                for name in hierarchy.resolve_in(module, class, interface).iter() {
                    for (file, symbol) in resolver.locate(name) {
                        if !resolver.is_project(file)
                            && let Some(names) = resolver.module(file).members.get(&symbol)
                        {
                            members.extend(names.iter().cloned());
                        }
                    }
                }
            }
        }
    }

    fn decorators(&self) -> &'static [Decorators] {
        INVARIANTS
    }

    /// Check whether a definition of a module is a member of a class that declares an interface
    /// outside the project, or whose base classes do, that names it.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        if self.members.is_empty() || !matches!(definition.kind, Kind::Method | Kind::Attribute) {
            return false;
        }
        let Some(class) = context.class_name(definition, module) else {
            return false;
        };
        let names_it = |class: &str| {
            self.members
                .get(class)
                .is_some_and(|names| names.contains(&definition.name))
        };
        names_it(&context.dotted_name(module, class))
            || context
                .hierarchy
                .ancestors(module, class)
                .iter()
                .any(|ancestor| names_it(ancestor))
    }
}
