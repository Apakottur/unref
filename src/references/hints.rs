//! What a module reveals about its values beyond the names it reads: the string keys it reads and the
//! values it reads whole, which are references, and the calls whose string arguments frameworks read
//! and what its functions return, which are hints for frameworks.

use ruff_python_ast::{self as ast, Expr, Stmt};

use crate::definitions::{Unwrap, annotation_element_names, annotation_names, dotted_name};

use super::dynamic_imports::string_pattern;
use super::{ClassString, ConfigObject, Implementer, Index, ScopeKind, Walker, WholeRead};

/// The methods of a mapping that read every key.
const WHOLE_METHODS: [&str; 3] = ["items", "keys", "values"];
/// A hint for frameworks: the last names of the functions and methods whose string arguments a
/// framework reads, which the walk keeps the calls of. They are Django's `include`, which names a
/// module of URLs, and `os.environ.setdefault`, which can set `DJANGO_SETTINGS_MODULE`. The rules of
/// Django, in `frameworks/django.rs`, check what each call resolves to.
const FRAMEWORK_STRING_CALLS: [&str; 2] = ["include", "setdefault"];
/// A hint for frameworks: the last names of the functions and methods that can change the settings of
/// Django by their keyword arguments, `override_settings`, `modify_settings` and `settings.configure`.
/// The rules of Django check what each call resolves to.
const SETTINGS_CALLS: [&str; 3] = ["override_settings", "modify_settings", "configure"];
/// A hint for frameworks: the method of Flask's config that reads the uppercase attributes of an
/// object, which the rules of Flask, in `frameworks/flask.rs`, check the instance of.
const CONFIG_FROM_OBJECT: &str = "from_object";
/// A hint for frameworks: the options of the classes of Django's admin whose strings name members of
/// the class or of its model, which the rules of Django, in `frameworks/django.rs`, check the class of.
const ADMIN_OPTIONS: [&str; 10] = [
    "list_display",
    "list_display_links",
    "readonly_fields",
    "fields",
    "list_filter",
    "search_fields",
    "actions",
    "prepopulated_fields",
    "raw_id_fields",
    "autocomplete_fields",
];
/// A hint for frameworks: the argument of a call that names a method of the class that the call is in,
/// as that of the filters of `django-filter` does, and the last name of a call that names such methods
/// by its first positional argument or by these arguments, as that of the `Method` field of
/// Marshmallow does. The rules of Django, in `frameworks/django.rs`, check the class, and those of
/// Marshmallow, in `frameworks/marshmallow.rs`, the call.
const METHOD_ARGUMENT: &str = "method";
const METHOD_FIELD: &str = "Method";
const METHOD_FIELD_ARGUMENTS: [&str; 2] = ["serialize", "deserialize"];
/// A hint for frameworks: the class of Pydantic that validates a type given to it, whose TypedDicts the
/// rules of Pydantic, in `frameworks/pydantic.rs`, read whole.
const TYPE_ADAPTER: &str = "TypeAdapter";
/// A hint for frameworks: the last names of the class decorators and of the functions that declare
/// the interfaces of zope.interface that a class implements or provides, which the rules of
/// zope.interface, in `frameworks/zope_interface.rs`, check what each call resolves to.
const INTERFACE_DECORATORS: [&str; 3] = ["implementer", "implementer_only", "provider"];
const INTERFACE_FUNCTIONS: [&str; 2] = ["classImplements", "classImplementsOnly"];
/// A hint for frameworks: the method of an application of Celery that imports the modules of tasks,
/// which the rules of Celery, in `frameworks/celery.rs`, take as run.
pub(super) const AUTODISCOVER_TASKS: &str = "autodiscover_tasks";

impl Walker<'_, '_> {
    /// Add a call of a function or method whose string arguments frameworks read, with its leading
    /// positional arguments that are string literals, and the pattern of its first argument if it is
    /// a string with values in it, such as an f-string.
    pub(super) fn add_string_call(&mut self, call: &ast::ExprCall) {
        if self.symbols_only {
            return;
        }
        // The last name is checked first, as most calls are of other functions.
        let mut func = &*call.func;
        while let Expr::Call(inner) = func {
            func = &inner.func;
        }
        let last = match func {
            Expr::Name(name) => name.id.as_str(),
            Expr::Attribute(attribute) => attribute.attr.as_str(),
            _ => return,
        };
        if !FRAMEWORK_STRING_CALLS.contains(&last) {
            return;
        }
        let Some(called) = dotted_name(&call.func, Unwrap::Call) else {
            return;
        };
        let arguments = call
            .arguments
            .args
            .iter()
            .map_while(|argument| match argument {
                Expr::StringLiteral(literal) => Some(literal.value.to_str().to_string()),
                _ => None,
            })
            .collect();
        if let Some(pattern) = call.arguments.args.first().and_then(string_pattern) {
            self.hints.pattern_calls.insert((called.clone(), pattern));
        }
        self.hints.string_calls.insert((called, arguments));
    }

    /// Add a string literal that is a dotted name, if it is at the top level of the module.
    pub(super) fn add_dotted_string(&mut self, literal: &ast::ExprStringLiteral) {
        if self.symbols_only {
            return;
        }
        if self.owner.is_none() {
            let value = literal.value.to_str();
            if is_dotted_name(value) {
                (self.hints.dotted_strings).insert((self.setting.clone(), value.to_string()));
            }
        }
    }

    /// Add a call that can change the settings of Django, with the dotted names in the string literals
    /// of its keyword arguments, in lists and dictionaries among them, each with its keyword, and its
    /// keyword arguments that are string literals.
    pub(super) fn add_settings_call(&mut self, call: &ast::ExprCall) {
        if self.symbols_only {
            return;
        }
        let last = match &*call.func {
            Expr::Name(name) => name.id.as_str(),
            Expr::Attribute(attribute) => attribute.attr.as_str(),
            _ => return,
        };
        if !SETTINGS_CALLS.contains(&last) {
            return;
        }
        let Some(called) = dotted_name(&call.func, Unwrap::Call) else {
            return;
        };
        let mut strings = Vec::new();
        for keyword in &call.arguments.keywords {
            let mut found = Vec::new();
            dotted_strings(&keyword.value, &mut found);
            let setting = keyword.arg.as_ref().map_or("", |name| name.as_str());
            strings.extend(
                found
                    .into_iter()
                    .map(|string| (setting.to_string(), string)),
            );
            if let (Some(name), Expr::StringLiteral(literal)) = (&keyword.arg, &keyword.value) {
                let value = literal.value.to_str().to_string();
                (self.hints.string_keywords).insert((called.clone(), name.to_string(), value));
            }
        }
        if !strings.is_empty() {
            self.hints.settings_calls.insert((called, strings));
        }
    }

    /// Add a call of `config.from_object`, such as `app.config.from_object(Config)`, with its argument.
    pub(super) fn add_config_object(&mut self, call: &ast::ExprCall) {
        if self.symbols_only {
            return;
        }
        let Expr::Attribute(func) = &*call.func else {
            return;
        };
        if func.attr.as_str() != CONFIG_FROM_OBJECT
            || !matches!(&*func.value, Expr::Attribute(config) if config.attr.as_str() == "config")
        {
            return;
        }
        let ([argument], []) = (&*call.arguments.args, &*call.arguments.keywords) else {
            return;
        };
        let object = match argument {
            Expr::StringLiteral(literal) => {
                ConfigObject::String(literal.value.to_str().to_string())
            }
            argument => match dotted_name(argument, Unwrap::Subscript) {
                Some(name) => ConfigObject::Name(name),
                None => return,
            },
        };
        if let Some(called) = dotted_name(&call.func, Unwrap::Call) {
            self.hints
                .config_objects
                .insert((self.owner, called, object));
        }
    }

    /// Add a call of `TypeAdapter`, such as `TypeAdapter(Movie)`, with the types of its type.
    pub(super) fn add_type_adapter(&mut self, call: &ast::ExprCall) {
        if self.symbols_only {
            return;
        }
        let last = match &*call.func {
            Expr::Name(name) => name.id.as_str(),
            Expr::Attribute(attribute) => attribute.attr.as_str(),
            _ => return,
        };
        if last != TYPE_ADAPTER {
            return;
        }
        let Some(argument) = call.arguments.find_argument_value("type", 0) else {
            return;
        };
        let mut types = annotation_names(argument);
        types.extend(annotation_element_names(argument));
        if let Some(called) = dotted_name(&call.func, Unwrap::Call)
            && !types.is_empty()
        {
            self.hints.type_adapters.insert((self.owner, called, types));
        }
    }

    /// Add the decorators of a class that can declare the interfaces that it implements or provides,
    /// such as `@implementer(IClock)`.
    pub(super) fn add_interface_decorators(&mut self, class: Index, decorators: &[ast::Decorator]) {
        if self.symbols_only {
            return;
        }
        for decorator in decorators {
            if let Expr::Call(call) = &decorator.expression
                && let Some((called, interfaces)) = interface_call(call, &INTERFACE_DECORATORS)
            {
                (self.hints.interface_declarations).insert((
                    Implementer::Decorated(class),
                    called,
                    interfaces,
                ));
            }
        }
    }

    /// Add a call at the top level of the module that can declare the interfaces that a class
    /// implements, such as `classImplements(Clock, IClock)`.
    pub(super) fn add_interface_call(&mut self, call: &ast::ExprCall) {
        if self.symbols_only {
            return;
        }
        if self.owner.is_some() {
            return;
        }
        if let Some((called, mut names)) = interface_call(call, &INTERFACE_FUNCTIONS)
            && names.len() > 1
        {
            let class = names.remove(0);
            (self.hints.interface_declarations).insert((Implementer::Named(class), called, names));
        }
    }

    /// Add a variable that `with` binds to the result of calling a context manager, such as `stack`
    /// in `with ExitStack() as stack`, at the top level of the module or in a function.
    pub(super) fn add_with_call(&mut self, item: &ast::WithItem) {
        if self.symbols_only {
            return;
        }
        if let (Some(Expr::Name(target)), Expr::Call(call)) =
            (item.optional_vars.as_deref(), &item.context_expr)
            && self.scopes[self.binder].kind != ScopeKind::Class
            && let Some(called) = dotted_name(&call.func, Unwrap::Call)
        {
            self.hints
                .with_calls
                .entry((self.owner, target.id.to_string()))
                .or_default()
                .push(called);
        }
    }

    /// Add a variable that is assigned a list display, such as `handlers = []`, at the top level of
    /// the module or in a function.
    pub(super) fn add_list(&mut self, targets: &[Expr], value: Option<&Expr>) {
        if self.symbols_only {
            return;
        }
        if let ([Expr::Name(target)], Some(Expr::List(_))) = (targets, value)
            && self.scopes[self.binder].kind != ScopeKind::Class
        {
            self.hints.lists.insert((self.owner, target.id.to_string()));
        }
    }

    /// Add the strings that an assignment in a class body names members by: those of an option of
    /// Django's admin, in a tuple, list, set or dict, and those that a call names methods by.
    pub(super) fn add_class_strings(&mut self, targets: &[Expr], value: Option<&Expr>) {
        if self.symbols_only {
            return;
        }
        let ([Expr::Name(target)], Some(value)) = (targets, value) else {
            return;
        };
        let scope = &self.scopes[self.binder];
        let (ScopeKind::Class, Some(class)) = (scope.kind, scope.class) else {
            return;
        };
        if ADMIN_OPTIONS.contains(&target.id.as_str()) {
            let mut strings = Vec::new();
            container_strings(value, &mut strings);
            self.hints.class_strings.extend(
                strings
                    .into_iter()
                    .map(|string| (class, ClassString::AdminOption(string))),
            );
        }
        if let Expr::Call(call) = value {
            self.add_method_strings(class, call);
        }
    }

    /// Add the methods that a call names: by its `method` argument, as a filter of `django-filter`
    /// does, and, for a call whose last name is `Method`, as a `Method` field of Marshmallow, by its
    /// first positional argument or its `serialize` or `deserialize` argument.
    fn add_method_strings(&mut self, class: Index, call: &ast::ExprCall) {
        let arguments = &call.arguments;
        let is_method_field = match &*call.func {
            Expr::Name(name) => name.id.as_str() == METHOD_FIELD,
            Expr::Attribute(attribute) => attribute.attr.as_str() == METHOD_FIELD,
            _ => false,
        };
        let field_keywords: &[&str] = if is_method_field {
            &METHOD_FIELD_ARGUMENTS
        } else {
            &[]
        };
        let keywords = std::iter::once(&METHOD_ARGUMENT)
            .chain(field_keywords)
            .filter_map(|argument| arguments.find_keyword(argument))
            .map(|keyword| &keyword.value);
        let positional = arguments.args.first().filter(|_| is_method_field);
        for value in positional.into_iter().chain(keywords) {
            if let Expr::StringLiteral(literal) = value {
                let called = dotted_name(&call.func, Unwrap::Call).unwrap_or_default();
                let method = ClassString::Method(called, literal.value.to_str().to_string());
                self.hints.class_strings.insert((class, method));
            }
        }
    }

    /// Add the values that a call reads as a whole, `f(**value)` and `value.items()`, and those that
    /// it passes to a function, which reads them whole if it is from outside the project.
    pub(super) fn add_whole_reads(&mut self, call: &ast::ExprCall) {
        if self.symbols_only {
            return;
        }
        if let Expr::Attribute(func) = &*call.func
            && WHOLE_METHODS.contains(&func.attr.as_str())
            && call.arguments.is_empty()
        {
            self.add_whole_read(&func.value);
        }
        for keyword in &call.arguments.keywords {
            if keyword.arg.is_none() {
                self.add_whole_read(&keyword.value);
            }
        }
        // The name of the function is found only for a call that passes such a value, as few do.
        let mut reader: Option<Option<String>> = None;
        let passed = call.arguments.args.iter().chain(
            call.arguments
                .keywords
                .iter()
                .filter(|keyword| keyword.arg.is_some())
                .map(|keyword| &keyword.value),
        );
        for argument in passed {
            let types = self.value_types(argument, true);
            let attribute = self.instance_attribute(argument);
            if types.is_empty() && attribute.is_none() {
                continue;
            }
            if let Some(reader) = reader.get_or_insert_with(|| reader_name(&call.func)) {
                self.record_whole_read(types, attribute, Some(reader));
            }
        }
    }

    /// Add a read of a value as a whole by a loop, a mapping method or `**`.
    pub(super) fn add_whole_read(&mut self, value: &Expr) {
        if self.symbols_only {
            return;
        }
        if let Expr::Subscript(subscript) = value
            && let Expr::StringLiteral(key) = &*subscript.slice
        {
            for value in self.value_types(&subscript.value, false) {
                self.reads.whole_reads.insert(WholeRead {
                    owner: self.owner,
                    value,
                    key: Some(key.value.to_str().to_string()),
                    reader: None,
                    local_import: None,
                });
            }
            return;
        }
        self.record_whole_read(
            self.value_types(value, false),
            self.instance_attribute(value),
            None,
        );
    }

    /// Record the types already found for a whole read. An instance attribute gets its types
    /// once the class has been walked.
    fn record_whole_read(
        &mut self,
        types: Vec<String>,
        attribute: Option<(usize, String)>,
        reader: Option<&str>,
    ) {
        let local_import = reader
            .and_then(|reader| self.local_import(reader.split('.').next().unwrap_or(reader)))
            .cloned();
        let read = |value| WholeRead {
            owner: self.owner,
            value,
            reader: reader.map(str::to_string),
            key: None,
            local_import: local_import.clone(),
        };
        if let Some((class, attribute)) = attribute {
            self.scopes[class]
                .attribute_reads
                .push((attribute, read(String::new())));
        }
        for value in types {
            self.reads.whole_reads.insert(read(value));
        }
    }

    /// Add a value that the function the walker is in returns or yields, if it is the result of a call.
    pub(super) fn add_returned(&mut self, value: &Expr) {
        if self.symbols_only {
            return;
        }
        let calls = self.value_calls(value);
        if let Some(function) = self.owner
            && !calls.is_empty()
        {
            self.hints
                .returned_calls
                .entry(function)
                .or_default()
                .extend(calls);
        }
    }

    /// Get the dotted names of what a value is the result of calling, as they are written, if it is a
    /// call, a variable that is assigned one in the current scope, or `a if test else b` of them.
    pub(super) fn value_calls(&self, value: &Expr) -> Vec<String> {
        match value {
            Expr::Call(call) => dotted_name(&call.func, Unwrap::Call).into_iter().collect(),
            Expr::Name(name) => self.variable_calls(name.id.as_str()),
            Expr::If(choice) => {
                let mut calls = self.value_calls(&choice.body);
                calls.extend(self.value_calls(&choice.orelse));
                calls
            }
            _ => Vec::new(),
        }
    }

    /// Get the dotted names of what a value is the result of calling, as `value_calls` gets them, or of
    /// the classes that a variable or parameter that it is is annotated with, as they are written.
    /// Passing a container to a function can also read its elements.
    pub(super) fn value_types(&self, value: &Expr, passed: bool) -> Vec<String> {
        let mut types = self.value_calls(value);
        if let Expr::Name(name) = value
            && let Some(annotation) = self.variable_annotation(name.id.as_str())
        {
            types.extend_from_slice(&annotation.types);
            if passed {
                types.extend_from_slice(&annotation.elements);
            }
        }
        types
    }

    /// Add a read of a key, if it is a string literal.
    pub(super) fn add_key(&mut self, key: &Expr) {
        if self.symbols_only {
            return;
        }
        if let Expr::StringLiteral(literal) = key {
            self.reads
                .keys
                .insert((self.owner, literal.value.to_str().to_string()));
        }
    }
}

/// Get the dotted name of what a call calls as it is written, and the dotted names of its positional
/// arguments, if it calls a name whose last part is one of the given ones and has no other arguments.
fn interface_call(call: &ast::ExprCall, last_names: &[&str]) -> Option<(String, Vec<String>)> {
    let last = match &*call.func {
        Expr::Name(name) => name.id.as_str(),
        Expr::Attribute(attribute) => attribute.attr.as_str(),
        _ => return None,
    };
    if !last_names.contains(&last) || !call.arguments.keywords.is_empty() {
        return None;
    }
    let called = dotted_name(&call.func, Unwrap::Call)?;
    let names = call
        .arguments
        .args
        .iter()
        .map(|argument| dotted_name(argument, Unwrap::Subscript))
        .collect::<Option<Vec<_>>>()?;
    Some((called, names))
}

/// Collect the string literals of a value and of the tuples, lists, sets and dicts in it.
fn container_strings(value: &Expr, strings: &mut Vec<String>) {
    match value {
        Expr::StringLiteral(literal) => strings.push(literal.value.to_str().to_string()),
        Expr::Tuple(ast::ExprTuple { elts, .. })
        | Expr::List(ast::ExprList { elts, .. })
        | Expr::Set(ast::ExprSet { elts, .. }) => {
            for element in elts {
                container_strings(element, strings);
            }
        }
        Expr::Dict(dict) => {
            for item in dict {
                if let Some(key) = &item.key {
                    container_strings(key, strings);
                }
                container_strings(&item.value, strings);
            }
        }
        _ => {}
    }
}

/// Get the dotted name of a function that a value is passed to, as it is written, or of a method of an
/// instance made by calling a dotted name, such as `Session().post`.
fn reader_name(func: &Expr) -> Option<String> {
    if let Expr::Attribute(attribute) = func
        && let Expr::Call(call) = &*attribute.value
    {
        let class = dotted_name(&call.func, Unwrap::Subscript)?;
        return Some(format!("{class}().{}", attribute.attr));
    }
    dotted_name(func, Unwrap::Call)
}

/// Find the string literals that are dotted names in an expression, and in the elements, keys and
/// values of the lists, tuples, sets and dictionaries in it.
fn dotted_strings(expr: &Expr, strings: &mut Vec<String>) {
    match expr {
        Expr::StringLiteral(literal) => {
            let value = literal.value.to_str();
            if is_dotted_name(value) {
                strings.push(value.to_string());
            }
        }
        Expr::List(ast::ExprList { elts, .. })
        | Expr::Tuple(ast::ExprTuple { elts, .. })
        | Expr::Set(ast::ExprSet { elts, .. }) => {
            for element in elts {
                dotted_strings(element, strings);
            }
        }
        Expr::Dict(dict) => {
            for item in dict {
                if let Some(key) = &item.key {
                    dotted_strings(key, strings);
                }
                dotted_strings(&item.value, strings);
            }
        }
        _ => {}
    }
}

/// Check whether a string is a dotted name of two names or more, such as `app.middleware.Timing`.
fn is_dotted_name(value: &str) -> bool {
    value.contains('.')
        && value.split('.').all(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .is_some_and(|first| first == '_' || first.is_alphabetic())
                && chars.all(|char| char == '_' || char.is_alphanumeric())
        })
}

/// Find the name that a statement at the top level of a module assigns or changes: the name that its
/// first target, or the call of its expression, starts with, such as `LOGGING` for
/// `LOGGING["handlers"]["mail"] = {...}` and `MIDDLEWARE` for `MIDDLEWARE.append(...)`.
pub(super) fn setting_name(stmt: &Stmt) -> Option<String> {
    let mut expr = match stmt {
        Stmt::Assign(assign) => assign.targets.first()?,
        Stmt::AnnAssign(assign) => &*assign.target,
        Stmt::AugAssign(assign) => &*assign.target,
        Stmt::Expr(expr) => match &*expr.value {
            Expr::Call(call) => &*call.func,
            _ => return None,
        },
        _ => return None,
    };
    loop {
        expr = match expr {
            Expr::Name(name) => return Some(name.id.to_string()),
            Expr::Attribute(attribute) => &attribute.value,
            Expr::Subscript(subscript) => &subscript.value,
            _ => return None,
        };
    }
}
