//! The members of the subclasses of some classes that a framework reads or calls by their names, such
//! as the `get` method of a view, or the `ready` method of an `AppConfig` of Django.
//!
//! Each framework gives them as a table of [`Members`], and the tables of the frameworks that apply
//! are joined into one [`MemberIndex`], which finds the rules for a definition by its name.

use rustc_hash::FxHashMap;

use crate::definitions::{Definition, Kind};

use super::Context;

/// Classes that a class can inherit from.
pub(super) enum Base {
    /// One of the classes, by their dotted names.
    Is(&'static [&'static str]),
    /// A class of a package whose name ends with one of the ends, such as `Serializer` in
    /// `rest_framework`.
    Ends(&'static str, &'static [&'static str]),
}

/// The names of some members.
pub(super) enum Names {
    /// One of the names.
    Are(&'static [&'static str]),
    /// A name that starts with one of the prefixes.
    Start(&'static [&'static str]),
    /// A name that a function tells.
    Match(fn(&str) -> bool),
}

/// The members of a kind, with some names, of the classes that inherit from one of some bases.
pub(super) struct Members {
    kind: Kind,
    names: Names,
    bases: &'static [Base],
}

impl Members {
    /// The methods with some names of the classes that inherit from one of some bases.
    pub(super) const fn methods(names: Names, bases: &'static [Base]) -> Self {
        Self {
            kind: Kind::Method,
            names,
            bases,
        }
    }

    /// The attributes with some names of the classes that inherit from one of some bases.
    pub(super) const fn attributes(names: Names, bases: &'static [Base]) -> Self {
        Self {
            kind: Kind::Attribute,
            names,
            bases,
        }
    }
}

impl Base {
    /// Check whether a class of a module inherits from this base.
    fn of(&self, context: &Context, module: usize, class: &str) -> bool {
        match self {
            Base::Is(names) => context.inherits(module, class, names),
            Base::Ends(package, ends) => context.inherits_end(module, class, package, ends),
        }
    }
}

impl Names {
    /// Check whether a name is one of these names, as a name that is not looked up by itself.
    fn matches(&self, name: &str) -> bool {
        match self {
            Names::Are(names) => names.contains(&name),
            Names::Start(prefixes) => prefixes.iter().any(|prefix| name.starts_with(prefix)),
            Names::Match(matches) => matches(name),
        }
    }
}

/// The members of the frameworks that apply, found by their names.
#[derive(Default)]
pub(super) struct MemberIndex {
    /// The members that are given by their names, by each name.
    named: FxHashMap<&'static str, Vec<&'static Members>>,
    /// The members that are given by a prefix or a function.
    matched: Vec<&'static Members>,
}

impl MemberIndex {
    /// Add the members of a framework.
    pub(super) fn add(&mut self, members: &'static [Members]) {
        for member in members {
            match member.names {
                Names::Are(names) => {
                    for name in names {
                        self.named.entry(name).or_default().push(member);
                    }
                }
                Names::Start(_) | Names::Match(_) => self.matched.push(member),
            }
        }
    }

    /// Check whether a framework reads or calls a definition of a module, as a member of its class.
    pub(super) fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        let name = definition.name.as_str();
        let named = self.named.get(name).into_iter().flatten();
        let matched = self
            .matched
            .iter()
            .filter(|member| member.names.matches(name));
        let mut members = named
            .chain(matched)
            .filter(|member| member.kind == definition.kind)
            .peekable();
        if members.peek().is_none() {
            return false;
        }
        let Some(class) = context.class_name(definition, module) else {
            return false;
        };
        members.any(|member| {
            member
                .bases
                .iter()
                .any(|base| base.of(context, module, class))
        })
    }
}
