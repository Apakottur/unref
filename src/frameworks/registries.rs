//! The objects whose decorators register what they decorate with a framework, such as `app` of
//! `@app.route`, and how the project gets hold of them.
//!
//! Such an object is an instance of one of some classes, such as an application or a router. The
//! frameworks share the ways it is found: a variable at the top level of a module, or a local variable
//! of a function, that is set to an instance of one of the classes or of a subclass of one, or to what
//! a factory makes, a function at the top level that returns or yields one; a parameter that is
//! annotated as one, or that pytest passes a fixture to that returns or yields one; `self` in a method
//! of a subclass of one; and the names that stand for one, such as `current_app`.

use std::cell::OnceCell;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::definitions::{Definition, Kind};
use crate::references::{Index, Owner};

use super::{Call, Context, has_any, is_top_level};

/// The instances of some classes, such as the applications of a web framework.
#[derive(Clone, Default)]
pub(super) struct Instances {
    /// The variables at the top level of a module, by their dotted names.
    pub variables: FxHashSet<String>,
    /// The local variables of functions, each by its module, its function, and its name.
    pub locals: FxHashSet<(usize, Index, String)>,
}

impl Instances {
    /// Get the instances that are named by the given dotted names, such as `flask.current_app`.
    pub(super) fn named(names: &[&str]) -> Self {
        Self {
            variables: names.iter().map(ToString::to_string).collect(),
            ..Self::default()
        }
    }
}

/// The instances of some classes, whose decorators register what they decorate with a framework.
///
/// The variables at the top level are learned in the pass over the definitions. A local variable or a
/// parameter is checked only when a decorator is a method of it, which is rare, so the project is not
/// searched for them all.
pub(super) struct Registry {
    /// The classes, by their dotted names.
    classes: &'static [&'static str],
    pub instances: Instances,
    /// The fixtures of pytest that return or yield an instance, by their names, which are found once,
    /// when a parameter is first checked.
    fixtures: OnceCell<FxHashSet<String>>,
}

impl Registry {
    /// Make the registry of the instances of the given classes, by their dotted names, with those
    /// that the given dotted names stand for.
    pub(super) fn new(classes: &'static [&'static str], named: &[&str]) -> Self {
        Self {
            classes,
            instances: Instances::named(named),
            fixtures: OnceCell::new(),
        }
    }

    /// Learn whether a variable of a module that is first assigned the result of a call is an
    /// instance, and return whether it is.
    pub(super) fn variable_call(
        &mut self,
        context: &Context,
        module: usize,
        variable: &Definition,
        call: &Call,
    ) -> bool {
        let resolved = call.resolved(context, module);
        let is_instance = has_any(resolved, self.classes)
            || self.is_factory(context, module, call.written, resolved.iter());
        if is_instance {
            let dotted = context.dotted_name(module, &variable.qualified_name);
            self.instances.variables.insert(dotted);
        }
        is_instance
    }

    /// Check whether a call of a module makes an instance: it calls one of the classes, or a factory.
    fn makes(&self, context: &Context, module: usize, call: &str) -> bool {
        let resolved = context.hierarchy.resolve(module, call);
        has_any(&resolved, self.classes) || self.is_factory(context, module, call, resolved.iter())
    }

    /// Check whether a call of a module, with the dotted names that it resolves to, calls a factory: a
    /// function at the top level of a module of the project that returns or yields an instance of one
    /// of the classes, or a local variable that is set to one.
    fn is_factory<'n>(
        &self,
        context: &Context,
        module: usize,
        call: &str,
        resolved: impl Iterator<Item = &'n String>,
    ) -> bool {
        let functions = context.returning_functions();
        functions
            .get(&context.dotted_name(module, call))
            .into_iter()
            .chain(resolved.filter_map(|name| functions.get(name)))
            .any(|&(other, function)| {
                context.files[other].hints.returned_calls[&function]
                    .iter()
                    .any(|returned| context.resolves_to(other, returned, self.classes))
            })
    }

    /// Check whether a local variable or a parameter of a function of a module is an instance: it is
    /// set to one, annotated as one, passed one by pytest as a fixture, or `self` in a method of a
    /// subclass of one of the classes.
    fn is_local(&self, context: &Context, module: usize, function: Index, name: &str) -> bool {
        let file = &context.files[module];
        let key = (function, name.to_string());
        if self
            .instances
            .locals
            .contains(&(module, function, key.1.clone()))
        {
            return true;
        }
        if let Some(calls) = file.hints.local_calls.get(&key)
            && calls.iter().any(|call| self.makes(context, module, call))
        {
            return true;
        }
        if let Some(annotation) = file.hints.annotated_parameters.get(&key)
            && context.resolves_to(module, annotation, self.classes)
        {
            return true;
        }
        if !file.hints.parameters.contains(&key) {
            return false;
        }
        let definition = &file.definitions[function.get()];
        if name == "self"
            && definition.kind == Kind::Method
            && context
                .class_name(definition, module)
                .is_some_and(|class| context.inherits(module, class, self.classes))
        {
            return true;
        }
        self.fixtures
            .get_or_init(|| {
                context
                    .fixtures()
                    .returning(context, |other, call| self.makes(context, other, call))
            })
            .contains(name)
            && context.fixtures().passes(module, function, name)
    }

    /// Check whether a definition is a function that a decorator of an instance registers, with a
    /// method of one of the given lists.
    pub(super) fn registers(
        &self,
        context: &Context,
        definition: &Definition,
        module: usize,
        methods: &[&[&str]],
    ) -> bool {
        definition.kind.is_function() && self.decorated_by(context, definition, module, methods)
    }

    /// Check whether a definition, a function or a class, has a decorator of an instance, with a
    /// method of one of the given lists.
    pub(super) fn decorated_by(
        &self,
        context: &Context,
        definition: &Definition,
        module: usize,
        methods: &[&[&str]],
    ) -> bool {
        context.decorated_by(
            definition,
            module,
            &self.instances.variables,
            &|function, name| self.is_local(context, module, function, name),
            methods,
        )
    }

    /// Check whether a name, as it is written in a function of a module or at its top level, is an
    /// instance.
    pub(super) fn holds(&self, context: &Context, module: usize, owner: Owner, name: &str) -> bool {
        let variables = &self.instances.variables;
        owner.is_some_and(|function| self.is_local(context, module, function, name))
            || variables.contains(&context.dotted_name(module, name))
            || context
                .hierarchy
                .resolve(module, name)
                .iter()
                .any(|resolved| variables.contains(resolved))
    }
}

/// Find the functions at the top level of the modules of the project that return or yield the result
/// of a call, or a local variable that is set to one, by their dotted names, each with its module and
/// its index.
pub(super) fn returning_functions(context: &Context) -> FxHashMap<String, (usize, Index)> {
    let mut functions = FxHashMap::default();
    for (module, file) in context.files.iter().enumerate() {
        for &index in file.hints.returned_calls.keys() {
            let definition = &file.definitions[index.get()];
            if definition.kind == Kind::Function && is_top_level(definition) {
                functions.insert(
                    context.dotted_name(module, &definition.name),
                    (module, index),
                );
            }
        }
    }
    functions
}

impl Context<'_> {
    /// Check whether a definition is a function that a decorator of one of the given instances, such
    /// as the applications of a web framework, registers, with a method of one of the given lists.
    pub(super) fn registers(
        &self,
        definition: &Definition,
        module: usize,
        instances: &Instances,
        methods: &[&[&str]],
    ) -> bool {
        definition.kind.is_function()
            && self.decorated_by(
                definition,
                module,
                &instances.variables,
                &|function, name| {
                    instances
                        .locals
                        .contains(&(module, function, name.to_string()))
                },
                methods,
            )
    }

    /// Check whether a definition, a function or a class, has a decorator that is a method of an
    /// instance, with a method of one of the given lists: of a variable at the top level, by its
    /// dotted name, or of a local variable or a parameter of the function that it is in, which
    /// `is_local` tells given the function and its name.
    fn decorated_by(
        &self,
        definition: &Definition,
        module: usize,
        variables: &FxHashSet<String>,
        is_local: &dyn Fn(Index, &str) -> bool,
        methods: &[&[&str]],
    ) -> bool {
        // Check the instance that a decorator is a method of, such as `app` for `app.route`. A method
        // can be that of an attribute of the instance, such as `cli.command`.
        let any_instance = |name: &str, check: &dyn Fn(&str) -> bool| {
            methods
                .iter()
                .flat_map(|methods| methods.iter())
                .filter_map(|method| name.strip_suffix(method)?.strip_suffix('.'))
                .any(check)
        };
        for decorator in &definition.decorators {
            // A local variable or a parameter of the function that the definition is in hides a name
            // of the module, so it is looked for as it is written.
            if let Some(function) = definition.owner
                && any_instance(decorator, &|instance| is_local(function, instance))
            {
                return true;
            }
            // A method of an instance of some module whose name matches a pattern, such as
            // `module.app.get` after `module = import_module(f"apps.{name}")`.
            if let Some(function) = definition.owner
                && let Some((root, rest)) = decorator.split_once('.')
                && let Some(pattern) = self.files[module]
                    .hints
                    .local_patterns
                    .get(&(function, root.to_string()))
                && self.pattern_modules(module, pattern).any(|matched| {
                    any_instance(rest, &|instance| {
                        variables.contains(&self.dotted_name(matched, instance))
                    })
                })
            {
                return true;
            }
            for name in self.hierarchy.resolve(module, decorator).iter() {
                // An instance of the module itself is left as it is written, and is named by its
                // module.
                let registered = any_instance(name, &|instance| {
                    variables.contains(instance)
                        || (name == decorator
                            && variables.contains(&self.dotted_name(module, instance)))
                });
                if registered {
                    return true;
                }
            }
        }
        false
    }

    /// Get the groups of commands of a CLI, such as Click's: the given groups, with the functions that
    /// a decorator makes into a group, as `makes_group` tells from the groups found so far, until no
    /// more are found.
    pub(super) fn groups(
        &self,
        mut groups: Instances,
        makes_group: impl Fn(&Definition, usize, &Instances) -> bool,
    ) -> Instances {
        loop {
            let mut found = Instances::default();
            for (module, file) in self.files.iter().enumerate() {
                for definition in file.definitions {
                    if definition.kind != Kind::Function
                        || !makes_group(definition, module, &groups)
                    {
                        continue;
                    }
                    let name = definition.name.clone();
                    match definition.owner {
                        None => found.variables.insert(self.dotted_name(module, &name)),
                        Some(function) => found.locals.insert((module, function, name)),
                    };
                }
            }
            let count = groups.variables.len() + groups.locals.len();
            groups.variables.extend(found.variables);
            groups.locals.extend(found.locals);
            if groups.variables.len() + groups.locals.len() == count {
                return groups;
            }
        }
    }

    /// Find the local variables of the functions of the project that are set to an instance of one of
    /// the given classes, or of a subclass of one of them, given by their dotted names.
    fn local_instances(&self, classes: &[&str]) -> FxHashSet<(usize, Index, String)> {
        self.local_calls(|module, call| self.hierarchy.resolves_to(module, call, classes))
    }

    /// Find the local variables of the functions of the project that are set to a call that `makes`
    /// tells makes an instance, given the module it is in.
    fn local_calls(
        &self,
        makes: impl Fn(usize, &str) -> bool,
    ) -> FxHashSet<(usize, Index, String)> {
        let mut instances = FxHashSet::default();
        for (module, file) in self.files.iter().enumerate() {
            for ((function, name), called) in &file.hints.local_calls {
                if called.iter().any(|call| makes(module, call)) {
                    instances.insert((module, *function, name.clone()));
                }
            }
        }
        instances
    }

    /// Find the factories of the given classes, by their dotted names: the functions at the top level
    /// of a module that return or yield an instance of one of them, or a local variable that is set
    /// to one. With `names`, only the functions with one of the names, which are also factories when
    /// they only set a local variable to an instance.
    pub(super) fn factories(&self, classes: &[&str], names: Option<&[&str]>) -> FxHashSet<String> {
        let local = names.map(|_| {
            self.local_instances(classes)
                .into_iter()
                .map(|(module, function, _)| (module, function))
                .collect::<FxHashSet<_>>()
        });
        let mut factories = FxHashSet::default();
        for (module, file) in self.files.iter().enumerate() {
            for (index, definition) in file.definitions.iter().enumerate() {
                let index = Index::new(index);
                if definition.kind == Kind::Function
                    && is_top_level(definition)
                    && names.is_none_or(|names| names.contains(&definition.name.as_str()))
                    && (local
                        .as_ref()
                        .is_some_and(|local| local.contains(&(module, index)))
                        || file.hints.returned_calls.get(&index).is_some_and(|calls| {
                            calls
                                .iter()
                                .any(|call| self.resolves_to(module, call, classes))
                        }))
                {
                    factories.insert(self.dotted_name(module, &definition.name));
                }
            }
        }
        factories
    }

    /// Check whether a call of a module calls one of the given functions, by their dotted names.
    pub(super) fn calls_any(
        &self,
        module: usize,
        call: &str,
        functions: &FxHashSet<String>,
    ) -> bool {
        functions.contains(&self.dotted_name(module, call))
            || self
                .hierarchy
                .resolve(module, call)
                .iter()
                .any(|name| functions.contains(name))
    }
}
