//! The members of the subclasses of some classes that a framework reads or calls by their names, such
//! as the `get` method of a view, or the `ready` method of an `AppConfig` of Django.
//!
//! Each framework gives them as a table of [`Members`], and the tables of the frameworks that apply
//! are joined into one [`MemberIndex`], which finds the rules for a definition by its name. An inner
//! class that a framework reads, such as the `Meta` class of a model of Django, is a member, and its
//! attributes are used with it.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::definitions::{Definition, Kind};

use super::{Context, has_any, has_end};

/// Some classes or functions outside the project, by their dotted names.
pub(super) enum Dotted {
    /// One of the names.
    Is(&'static [&'static str]),
    /// A name in a package that ends with one of the ends, such as `Serializer` in
    /// `rest_framework`, for `rest_framework.serializers.ModelSerializer`. An end that starts with a
    /// dot ends the name at a dot, such as `.Column` in `sqlalchemy`.
    Ends(&'static str, &'static [&'static str]),
    /// A name in a package, such as `marshmallow.fields.String` in `marshmallow.fields`.
    In(&'static str),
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
    bases: &'static [Dotted],
}

impl Members {
    /// The methods with some names of the classes that inherit from one of some bases.
    pub(super) const fn methods(names: Names, bases: &'static [Dotted]) -> Self {
        Self {
            kind: Kind::Method,
            names,
            bases,
        }
    }

    /// The inner classes with some names of the classes that inherit from one of some bases, with
    /// their attributes, which the outer class reads.
    pub(super) const fn inner(names: &'static [&'static str], bases: &'static [Dotted]) -> Self {
        Self {
            kind: Kind::Class,
            names: Names::Are(names),
            bases,
        }
    }

    /// The attributes with some names of the classes that inherit from one of some bases.
    pub(super) const fn attributes(names: Names, bases: &'static [Dotted]) -> Self {
        Self {
            kind: Kind::Attribute,
            names,
            bases,
        }
    }
}

impl Dotted {
    /// Check whether one of the dotted names of something is one of these names.
    pub(super) fn matches(&self, names: &FxHashSet<String>) -> bool {
        match self {
            Dotted::Is(wanted) => has_any(names, wanted),
            Dotted::Ends(package, ends) => has_end(names, package, ends),
            Dotted::In(package) => has_end(names, package, &[""]),
        }
    }

    /// Check whether an expression of a module resolves to one of these names.
    pub(super) fn resolves(&self, context: &Context, module: usize, expression: &str) -> bool {
        self.matches(&context.hierarchy.resolve(module, expression))
    }

    /// Check whether a class of a module inherits from one of these classes.
    fn inherited(&self, context: &Context, module: usize, class: &str) -> bool {
        self.matches(&context.hierarchy.ancestors(module, class))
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
    /// The inner classes, by each name.
    inner: FxHashMap<&'static str, Vec<&'static Members>>,
}

impl MemberIndex {
    /// Add the members of a framework.
    pub(super) fn add(&mut self, members: &'static [Members]) {
        for member in members {
            match member.names {
                Names::Are(names) => {
                    for name in names {
                        self.named.entry(name).or_default().push(member);
                        if member.kind == Kind::Class {
                            self.inner.entry(name).or_default().push(member);
                        }
                    }
                }
                Names::Start(_) | Names::Match(_) => self.matched.push(member),
            }
        }
    }

    /// Check whether a framework reads or calls a definition of a module, as a member of its class.
    pub(super) fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        let Some(class) = context.class_name(definition, module) else {
            return false;
        };
        let name = definition.name.as_str();
        let named = self.named.get(name).into_iter().flatten();
        let matched = self
            .matched
            .iter()
            .filter(|member| member.names.matches(name));
        let inherited = |member: &&Members, class: &str| {
            member
                .bases
                .iter()
                .any(|base| base.inherited(context, module, class))
        };
        if named
            .chain(matched)
            .any(|member| member.kind == definition.kind && inherited(member, class))
        {
            return true;
        }
        // An attribute of an inner class that the outer class reads, such as an option of `Meta`.
        definition.kind == Kind::Attribute
            && class.rsplit_once('.').is_some_and(|(outer, inner)| {
                self.inner
                    .get(inner)
                    .into_iter()
                    .flatten()
                    .any(|member| inherited(member, outer))
            })
    }
}
