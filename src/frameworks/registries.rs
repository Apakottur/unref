//! The objects whose decorators register what they decorate with a framework, such as `app` of
//! `@app.route`, and how the project gets hold of them.
//!
//! Such an object is an instance of one of some classes, such as an application or a router. The
//! frameworks share the ways it is found: a variable at the top level of a module, or a local variable
//! of a function, that is set to an instance of one of the classes or of a subclass of one, or to what
//! a factory makes, a function at the top level that returns or yields one; a parameter that is
//! annotated as one, or that pytest passes a fixture to that returns or yields one; `self` in a method
//! of a subclass of one; and the names that stand for one, such as `current_app`.

use rustc_hash::FxHashSet;

use crate::definitions::{Definition, Kind};
use crate::references::{Index, Owner};

use super::pytest::fixture_parameters;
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
pub(super) struct Registry {
    /// The classes, by their dotted names.
    classes: &'static [&'static str],
    /// The factories of instances, by their dotted names.
    factories: FxHashSet<String>,
    pub instances: Instances,
}

impl Registry {
    /// Find the instances of the given classes, by their dotted names, besides the variables at the
    /// top level of a module, which `variable_call` learns, with those that the given dotted names
    /// stand for.
    pub(super) fn new(context: &Context, classes: &'static [&'static str], named: &[&str]) -> Self {
        let factories = context.factories(classes, None);
        let makes = |module, call: &str| {
            context.resolves_to(module, call, classes)
                || context.calls_any(module, call, &factories)
        };
        let mut instances = Instances::named(named);
        instances.locals = context.local_calls(makes);
        instances
            .locals
            .extend(context.annotated_parameters(classes));
        instances.locals.extend(fixture_parameters(context, makes));
        instances.locals.extend(selves(context, classes));
        Self {
            classes,
            factories,
            instances,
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
        let is_instance = has_any(call.resolved(context, module), self.classes)
            || context.calls_any(module, call.written, &self.factories);
        if is_instance {
            let dotted = context.dotted_name(module, &variable.qualified_name);
            self.instances.variables.insert(dotted);
        }
        is_instance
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
        context.registers(definition, module, &self.instances, methods)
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
        context.decorated_by(definition, module, &self.instances, methods)
    }

    /// Check whether a name, as it is written in a function of a module or at its top level, is an
    /// instance.
    pub(super) fn holds(&self, context: &Context, module: usize, owner: Owner, name: &str) -> bool {
        let Instances { variables, locals } = &self.instances;
        owner.is_some_and(|function| locals.contains(&(module, function, name.to_string())))
            || variables.contains(&context.dotted_name(module, name))
            || context
                .hierarchy
                .resolve(module, name)
                .iter()
                .any(|resolved| variables.contains(resolved))
    }
}

/// Find the `self` parameters of the methods of the subclasses of the given classes, by their dotted
/// names.
fn selves(context: &Context, classes: &[&str]) -> FxHashSet<(usize, Index, String)> {
    let mut selves = FxHashSet::default();
    for (module, file) in context.files.iter().enumerate() {
        for (index, definition) in file.definitions.iter().enumerate() {
            let index = Index::new(index);
            let receiver = (index, "self".to_string());
            if definition.kind == Kind::Method
                && file.hints.parameters.contains(&receiver)
                && context
                    .class_name(definition, module)
                    .is_some_and(|class| context.inherits(module, class, classes))
            {
                selves.insert((module, receiver.0, receiver.1));
            }
        }
    }
    selves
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
        definition.kind.is_function() && self.decorated_by(definition, module, instances, methods)
    }

    /// Check whether a definition, a function or a class, has a decorator that is a method of one of
    /// the given instances, with a method of one of the given lists.
    fn decorated_by(
        &self,
        definition: &Definition,
        module: usize,
        instances: &Instances,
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
                && any_instance(decorator, &|instance| {
                    instances
                        .locals
                        .contains(&(module, function, instance.to_string()))
                })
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
                        instances
                            .variables
                            .contains(&self.dotted_name(matched, instance))
                    })
                })
            {
                return true;
            }
            for name in self.hierarchy.resolve(module, decorator).iter() {
                // An instance of the module itself is left as it is written, and is named by its
                // module.
                let registered = any_instance(name, &|instance| {
                    instances.variables.contains(instance)
                        || (name == decorator
                            && instances
                                .variables
                                .contains(&self.dotted_name(module, instance)))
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

    /// Find the parameters of the functions of the project that are annotated with one of the given
    /// classes, or with a subclass of one of them, given by their dotted names.
    fn annotated_parameters(&self, classes: &[&str]) -> FxHashSet<(usize, Index, String)> {
        let mut parameters = FxHashSet::default();
        for (module, file) in self.files.iter().enumerate() {
            for ((function, name), annotation) in &file.hints.annotated_parameters {
                if self.hierarchy.resolves_to(module, annotation, classes) {
                    parameters.insert((module, *function, name.clone()));
                }
            }
        }
        parameters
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
