//! The reads of names and of chains of attributes, and what calls refer to.

use ruff_python_ast::name::Name;
use ruff_python_ast::visitor::{Visitor, walk_expr};
use ruff_python_ast::{self as ast, Expr, ExprContext};

use crate::definitions::{Unwrap, dotted_name, setter_key};
use crate::resolver::join;

use super::dynamic_imports::string_name;
use super::scopes::ScopeKind;
use super::type_strings::type_arguments;
use super::{Index, NAME_GAP, Read, Receiver, Walker};

/// The methods of a mapping that read a key, given as their first argument.
const KEY_METHODS: [&str; 3] = ["get", "pop", "setdefault"];
/// The methods of the namespace of the module that read or write a name of it by its key, rather than
/// read every name of it.
const NAMESPACE_KEY_METHODS: [&str; 4] = ["get", "pop", "setdefault", "update"];
/// The last names of the functions that change or check an object passed to them, rather than pass
/// it on: `setattr`, `monkeypatch.setattr`, `mock.patch.object`, `importlib.reload` and the like.
const PATCHERS: [&str; 7] = [
    "setattr",
    "delattr",
    "getattr",
    "hasattr",
    "object",
    "reload",
    "isinstance",
];
/// The functions that read an attribute named by their second argument, as `value.name` does.
const ATTRIBUTE_READERS: [&str; 3] = ["getattr", "hasattr", "object.__getattribute__"];
/// The functions that make a callable that reads the attributes named by their arguments from any
/// object.
const ATTRIBUTE_GETTERS: [&str; 4] = [
    "operator.attrgetter",
    "attrgetter",
    "operator.methodcaller",
    "methodcaller",
];

impl<'a> Walker<'_, '_> {
    /// Add a read of a name, or of a chain of attributes that starts with one.
    ///
    /// In a class body, a name that the body has bound so far is read from the class: it is a
    /// reference to the attributes, methods and classes of that name in the class, and to nothing else.
    /// Python reads a name of a class body that is not bound yet from the code around the class, so
    /// that read is passed on.
    ///
    /// `called` is the attribute read from the result of calling the chain, as in `Class().name`.
    pub(super) fn add_read(
        &mut self,
        root: &Name,
        attributes: Vec<Name>,
        called: Option<Name>,
        passed: bool,
    ) {
        let reads_object = !self.in_signature;
        self.push_read(root, attributes, called, passed, reads_object);
    }

    /// Add an assignment to an attribute, or a `del` of it, as `value.name = ...` or `del
    /// value.name`. It reads the setter key of the name from the chain before it, which only a
    /// setter or deleter of a property is matched by, and does not read the object.
    pub(super) fn add_write(&mut self, attribute: &'a ast::ExprAttribute) {
        let (base, mut attributes) = attribute_chain(attribute);
        if let Some(last) = attributes.last_mut() {
            *last = setter_key(last);
        }
        match base {
            Expr::Name(name) => self.push_read(&name.id, attributes, None, false, false),
            _ => self.add_attributes(attributes.pop()),
        }
    }

    fn push_read(
        &mut self,
        root: &Name,
        attributes: Vec<Name>,
        called: Option<Name>,
        passed: bool,
        reads_object: bool,
    ) {
        if self.symbols_only {
            return;
        }
        let scope = &self.scopes[self.scope];
        if scope.kind == ScopeKind::Class
            && scope.bound.contains(root.as_str())
            && !scope.global_names.contains(root.as_str())
            && !scope.imports.contains_key(root.as_str())
        {
            let owner = self.owner;
            let members = scope.members.get(root.as_str()).into_iter().flatten();
            self.references
                .local_reads
                .extend(members.map(|&index| (owner, index)));
            self.add_attributes(attributes.into_iter().chain(called));
            return;
        }
        let read = Read {
            owner: self.owner,
            root: root.clone(),
            attributes,
            reads_object,
            called,
            passed,
        };
        let scope = self.scope;
        self.scopes[scope].reads.push(read);
    }

    /// Add the read of a chain of attributes of an expression, such as `name` and `other` of
    /// `value.name.other`, and what the expression itself reads.
    ///
    /// `passed` is whether the value of the chain is passed on, as for [`Read`].
    pub(super) fn visit_attributes(
        &mut self,
        base: &'a Expr,
        mut attributes: Vec<Name>,
        passed: bool,
    ) {
        match base {
            // Whether the chain starts with an imported name is known when the scope ends.
            Expr::Name(name) => self.add_read(&name.id, attributes, None, passed),
            Expr::Call(call) => {
                let first = attributes.remove(0);
                self.add_attributes(attributes);
                if let Some(class) = self.super_class(call) {
                    self.references
                        .members
                        .insert((self.owner, Receiver::Super(class), first));
                    walk_expr(self, base);
                } else {
                    self.visit_call(call, Some(first));
                }
            }
            _ => {
                self.add_attributes(attributes);
                self.visit_expr(base);
            }
        }
    }

    /// Check whether an expression is the namespace of the module: `globals()`, or `vars()` or
    /// `locals()` at the top level of the module, where they are the same.
    pub(super) fn is_module_namespace(&self, expr: &Expr) -> bool {
        matches!(expr, Expr::Call(call) if self.is_module_namespace_call(call))
    }

    /// Check whether a call gets the namespace of the module, as for `is_module_namespace`.
    fn is_module_namespace_call(&self, call: &ast::ExprCall) -> bool {
        let Expr::Name(func) = &*call.func else {
            return false;
        };
        call.arguments.is_empty()
            && match func.id.as_str() {
                "globals" => true,
                "vars" | "locals" => self.scopes[self.scope].kind == ScopeKind::Module,
                _ => false,
            }
    }

    /// Check whether a call is of a builtin with no arguments, by a name that no scope around the call
    /// binds and the module does not define.
    fn is_builtin_call(&self, call: &ast::ExprCall, builtin: &str) -> bool {
        let Expr::Name(func) = &*call.func else {
            return false;
        };
        if func.id.as_str() != builtin || !call.arguments.is_empty() {
            return false;
        }
        let mut scope = Some(self.scope);
        while let Some(index) = scope {
            let found = &self.scopes[index];
            if found.bound.contains(builtin) || found.parameters.contains(builtin) {
                return false;
            }
            scope = found
                .comprehension_parent
                .or(found.function_parent)
                .or(found.outer);
        }
        !self.definitions.iter().any(|definition| {
            definition.name == builtin
                && definition.class.is_none()
                && definition.function.is_none()
        })
    }

    /// Add a read of a name of the module itself, by a string literal that is looked up in its
    /// namespace. The read skips the scopes in between, since the namespace holds no local variable.
    pub(super) fn add_module_read(&mut self, key: &Expr) {
        if self.symbols_only {
            return;
        }
        let Some(root) = self.name_of(key) else {
            return;
        };
        self.scopes[0].reads.push(Read {
            owner: self.owner,
            root,
            attributes: Vec::new(),
            reads_object: true,
            called: None,
            passed: false,
        });
    }

    /// Walk an expression whose value is passed on: given to a function, assigned, put in a container,
    /// or returned. A name or a chain of attributes is read as passed on.
    pub(super) fn visit_passed(&mut self, value: &'a Expr) {
        match value {
            Expr::Name(name) if name.ctx == ExprContext::Load => {
                self.add_read(&name.id, Vec::new(), None, true);
            }
            Expr::Attribute(attribute) if attribute.ctx == ExprContext::Load => {
                let (base, attributes) = attribute_chain(attribute);
                self.visit_attributes(base, attributes, true);
            }
            _ => {
                if self.is_own_module(value) {
                    self.references.passed_self.insert(self.owner);
                }
                self.visit_expr(value);
            }
        }
    }

    /// Check whether an expression is the module itself, as `sys.modules[__name__]`.
    fn is_own_module(&self, value: &Expr) -> bool {
        let Expr::Subscript(subscript) = value else {
            return false;
        };
        let is_name =
            matches!(&*subscript.slice, Expr::Name(name) if name.id.as_str() == "__name__");
        is_name
            && dotted_name(&subscript.value, Unwrap::Call)
                .and_then(|written| {
                    let (module, rest) = written.split_once('.').unwrap_or((&written, ""));
                    let binding = self.import_of(module)?;
                    let source = match &binding.name {
                        Some(name) => join(binding.module.as_deref()?, name),
                        None => binding.module.clone()?,
                    };
                    Some(join(&source, rest) == "sys.modules")
                })
                .unwrap_or(false)
    }

    /// Add the names that are read as attributes of an object whose class is not known.
    pub(super) fn add_attributes(&mut self, names: impl IntoIterator<Item = Name>) {
        if self.symbols_only {
            return;
        }
        let owner = self.owner;
        self.references
            .attributes
            .extend(names.into_iter().map(|name| (owner, name)));
    }

    /// Add what a call refers to.
    ///
    /// `called` is the attribute read from its result, as in `Class().name`. It is read from the
    /// class when what is called is a name, or a chain of attributes that starts with one.
    pub(super) fn visit_call(&mut self, call: &'a ast::ExprCall, called: Option<Name>) {
        self.add_string_import(call);
        // The namespace of the module, other than to look up a key in it, reads every name of it.
        if self.is_module_namespace_call(call) {
            self.references.namespace_reads.insert(self.owner);
        } else if self.is_builtin_call(call, "locals") {
            let (scope, owner) = (self.scope, self.owner);
            if self.scopes[scope].kind == ScopeKind::Function {
                self.scopes[scope].locals_reader = Some(owner);
            }
        }
        // A key method of the namespace reads or writes a name by its key.
        let is_namespace_key = matches!(&*call.func, Expr::Attribute(func)
            if NAMESPACE_KEY_METHODS.contains(&func.attr.as_str())
                && self.is_module_namespace(&func.value));
        // A read of a string key by a method of a mapping (`value.get("name")`).
        if let Expr::Attribute(func) = &*call.func
            && KEY_METHODS.contains(&func.attr.as_str())
            && let Some(first) = call.arguments.args.first()
        {
            self.add_key(first);
            if func.attr.as_str() == "get" {
                self.add_dict_read(&func.value, first);
            }
            // `globals().get("name")` reads the name from the module.
            if self.is_module_namespace(&func.value) {
                self.add_module_read(first);
            }
        }
        // What is called by its dotted name, but not the result of a call, as in `attrgetter("a")()`.
        let dotted = matches!(&*call.func, Expr::Name(_) | Expr::Attribute(_))
            .then(|| dotted_name(&call.func, Unwrap::Call))
            .flatten();
        // `attrgetter("name")` and `methodcaller("name")` read `name` of any object, and
        // `attrgetter("first.second")` reads `first`, then `second`.
        if let Some(dotted) = &dotted
            && ATTRIBUTE_GETTERS.contains(&dotted.as_str())
        {
            let names: Vec<_> = call
                .arguments
                .args
                .iter()
                .filter_map(|argument| self.attribute_name_of(argument))
                .flat_map(|name| {
                    // The parts of a chain that holds a value are not known.
                    if name.contains(NAME_GAP) {
                        return if name.contains('.') {
                            Vec::new()
                        } else {
                            vec![name]
                        };
                    }
                    name.split('.').map(Name::new).collect()
                })
                .collect();
            self.add_attributes(names);
        }
        // `getattr(value, "name")`, `hasattr(value, "name")` and
        // `object.__getattribute__(value, "name")` read `value.name`.
        if let Some(dotted) = &dotted
            && ATTRIBUTE_READERS.contains(&dotted.as_str())
            && call.arguments.keywords.is_empty()
            && let [value, key, rest @ ..] = &*call.arguments.args
            && let Some(name) = self.attribute_name_of(key)
        {
            self.visit_expr(&call.func);
            self.visit_expr(key);
            let (base, mut attributes) = match value {
                Expr::Attribute(attribute) => attribute_chain(attribute),
                value => (value, Vec::new()),
            };
            attributes.push(name);
            attributes.extend(called);
            self.visit_attributes(base, attributes, false);
            for argument in rest {
                self.visit_expr(argument);
            }
            return;
        }
        self.add_whole_reads(call);
        self.add_string_call(call);
        self.add_type_adapter(call);
        self.add_settings_call(call);
        self.add_config_object(call);
        self.add_interface_call(call);
        let (base, attributes) = match &*call.func {
            Expr::Attribute(func) => attribute_chain(func),
            func => (func, Vec::new()),
        };
        if let Expr::Name(name) = base {
            self.add_read(&name.id, attributes, called, false);
        } else {
            self.add_attributes(called);
            if !is_namespace_key {
                self.visit_expr(&call.func);
            }
        }
        if PATCHERS.contains(&last_name(&call.func)) {
            self.visit_arguments(&call.arguments);
        } else {
            let arguments = &call.arguments;
            let values = arguments
                .args
                .iter()
                .chain(arguments.keywords.iter().map(|keyword| &keyword.value));
            // `__import__` reads only the name of the package from the namespace given to it.
            let is_import = matches!(&*call.func, Expr::Name(func) if func.id == "__import__");
            for value in values {
                if is_import && self.is_module_namespace(value) {
                    continue;
                }
                self.visit_passed(value);
            }
        }
        for argument in type_arguments(call) {
            self.visit_type_strings(argument);
        }
    }

    /// Add the read of a string literal looked up in the `__dict__` of a value, as `value.name`.
    pub(super) fn add_dict_read(&mut self, mapping: &'a Expr, key: &Expr) {
        if self.symbols_only {
            return;
        }
        if let Expr::Attribute(mapping) = mapping
            && mapping.attr.as_str() == "__dict__"
            && let Some(name) = self.attribute_name_of(key)
        {
            let (base, mut attributes) = attribute_chain(mapping);
            attributes.pop();
            attributes.push(name);
            self.visit_attributes(base, attributes, false);
        }
    }

    /// Get the name that a string reads: a string literal, or one built from literal parts and values,
    /// as `string_name` gives it, or a local variable of the function last assigned one.
    fn name_of(&mut self, value: &Expr) -> Option<Name> {
        let name = match value {
            Expr::StringLiteral(literal) => return Some(Name::new(literal.value.to_str())),
            Expr::Name(name) => self.scopes[self.binder]
                .string_names
                .get(name.id.as_str())
                .cloned(),
            value => string_name(value),
        };
        self.references.has_name_patterns |= name.is_some();
        name
    }

    /// Get the name of an attribute that a string reads, as `name_of` does. A name built with fewer
    /// than three literal characters, as `f"a{name}"` or `f"{prefix}_{name}"`, would match too many
    /// attributes, and gives none.
    fn attribute_name_of(&mut self, value: &Expr) -> Option<Name> {
        self.name_of(value).filter(|name| {
            !name.contains(NAME_GAP) || name.chars().filter(|&char| char != NAME_GAP).count() >= 3
        })
    }

    /// Get the class whose base classes a call of `super` reads from: `super()` in a method, or
    /// `super(Class, self)` in a method of `Class`.
    fn super_class(&self, call: &ast::ExprCall) -> Option<Index> {
        let Expr::Name(func) = &*call.func else {
            return None;
        };
        let scope = &self.scopes[self.scope];
        let class = scope.class?;
        // Only the body of a method has an instance.
        if func.id.as_str() != "super" || scope.instance.is_none() {
            return None;
        }
        let arguments = &call.arguments;
        let plain = match (arguments.args.as_ref(), arguments.keywords.is_empty()) {
            ([], true) => true,
            ([Expr::Name(first), Expr::Name(second)], true) => {
                self.definitions[class.get()].name == first.id.as_str()
                    && scope.instance.as_deref() == Some(second.id.as_str())
            }
            _ => false,
        };
        plain.then_some(class)
    }
}

/// Get the last name of what a call calls, such as `setattr` of `monkeypatch.setattr`, or an empty
/// string.
fn last_name(func: &Expr) -> &str {
    match func {
        Expr::Name(name) => name.id.as_str(),
        Expr::Attribute(attribute) => attribute.attr.as_str(),
        _ => "",
    }
}

/// Split a chain of attributes, such as `package.module.name`, into what it starts with and its
/// attributes in order.
pub(super) fn attribute_chain(attribute: &ast::ExprAttribute) -> (&Expr, Vec<Name>) {
    let mut attributes = vec![attribute.attr.id.clone()];
    let mut node = &*attribute.value;
    while let Expr::Attribute(inner) = node {
        attributes.push(inner.attr.id.clone());
        node = &inner.value;
    }
    attributes.reverse();
    (node, attributes)
}
