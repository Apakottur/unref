//! The modules that a module imports by a string, as `importlib.import_module(name)` does.

use ruff_python_ast::name::Name;
use ruff_python_ast::{self as ast, Expr, Operator};

use crate::definitions::{Unwrap, dotted_name};
use crate::resolver::join;

use super::definitions::string_literals;
use super::{Binding, ModulePattern, NAME_GAP, Walker, simple_name};

/// What a call that imports a module by a string gives.
pub(super) enum StringImport {
    /// The module, written as for an `import` statement, with the number of leading dots.
    Exact(String, u32),
    /// Some module whose name matches the literal parts of the string, as for
    /// `import_module(f"plugins.{name}")`, or any module for a string with no literal part.
    Pattern(ModulePattern),
}

/// A function that imports a module by a string.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Loader {
    /// `importlib.import_module`.
    ImportModule,
    /// `__import__`.
    Import,
    /// `runpy.run_module`, which gives the names of the module rather than the module.
    RunModule,
}

/// A part of a string that is built by an f-string or by `+`.
enum Part<'a> {
    Literal(String),
    Value(&'a Expr),
}

impl Walker<'_, '_> {
    /// Find the module that a call gives, if it is `importlib.import_module(name)` or
    /// `__import__(name)`. `__import__` gives the top package of the module, or the module itself with
    /// a `fromlist`.
    pub(super) fn string_import(&self, value: &Expr) -> Option<StringImport> {
        let Expr::Call(call) = value else {
            return None;
        };
        let loader = self.loader(&call.func)?;
        if loader == Loader::RunModule {
            return None;
        }
        if loader == Loader::Import && call.arguments.find_argument_value("fromlist", 3).is_none() {
            return Some(match call.arguments.find_argument_value("name", 0)? {
                Expr::StringLiteral(literal) => {
                    StringImport::Exact(top_package(literal.value.to_str()).to_string(), 0)
                }
                _ => StringImport::Pattern(ModulePattern::any()),
            });
        }
        self.loaded_module(loader, &call.arguments)
    }

    /// Keep the modules that a call imports by a string, which runs them wherever the call is.
    pub(super) fn add_string_import(&mut self, call: &ast::ExprCall) {
        let Some(loader) = self.loader(&call.func) else {
            return;
        };
        match self.loaded_module(loader, &call.arguments) {
            Some(StringImport::Exact(module, level)) => {
                let module = Name::new(module);
                let mut add = |module: &str, name: Option<Name>| {
                    let binding = Binding {
                        module: Some(Name::new(module)),
                        level,
                        name,
                    };
                    self.references.string_imports.insert((self.owner, binding));
                };
                add(&module, None);
                if loader == Loader::Import {
                    // The top package runs even if the module is not found.
                    add(top_package(&module), None);
                    let names = call.arguments.find_argument_value("fromlist", 3);
                    for name in string_literals(names) {
                        add(&module, Some(name.into()));
                    }
                }
            }
            Some(StringImport::Pattern(pattern)) if pattern != ModulePattern::any() => {
                self.references
                    .pattern_imports
                    .insert((self.owner, pattern));
            }
            _ => {}
        }
    }

    /// Get the function that a call calls, if it imports a module by a string.
    fn loader(&self, function: &Expr) -> Option<Loader> {
        let (base, name) = simple_name(function)?;
        match (base, name) {
            ("" | "importlib", "import_module") => return Some(Loader::ImportModule),
            ("", "__import__") => return Some(Loader::Import),
            // Most calls are not of a function with one of these names.
            (_, "import_module" | "run_module") => {}
            ("", _) if self.loader_aliases.contains(name) => {}
            _ => return None,
        }
        let binding = self.import_of(if base.is_empty() { name } else { base })?;
        let module = binding.module.as_deref()?;
        let function = match &binding.name {
            Some(function) if base.is_empty() => function.as_str(),
            None if !base.is_empty() => name,
            _ => return None,
        };
        match (binding.level, module, function) {
            (0, "importlib", "import_module") => Some(Loader::ImportModule),
            (0, "runpy", "run_module") => Some(Loader::RunModule),
            _ => None,
        }
    }

    /// Find the module that a function that imports a module by a string imports.
    ///
    /// A string relative to a package, as in `import_module(".name", __package__)`, is relative to
    /// the module that holds the call, or to the package given as a string. So is a string that
    /// starts with `__name__` or `__package__`, as in `f"{__name__}.name"`, and one that starts with
    /// the `__name__` of an imported module is relative to that module. A string with values in it
    /// gives a module whose name matches its literal parts, in order.
    fn loaded_module(&self, loader: Loader, arguments: &ast::Arguments) -> Option<StringImport> {
        let name = match loader {
            Loader::RunModule => "mod_name",
            Loader::ImportModule | Loader::Import => "name",
        };
        let name = arguments.find_argument_value(name, 0)?;
        let package = (loader == Loader::ImportModule)
            .then(|| arguments.find_argument_value("package", 1))
            .flatten();
        let any = || Some(StringImport::Pattern(ModulePattern::any()));
        let mut parts = string_parts(name)
            .into_iter()
            .skip_while(|part| matches!(part, Part::Literal(literal) if literal.is_empty()))
            .peekable();
        // The module that a leading `__name__` stands for, as written with its leading dots. The
        // `__name__` of a module that is not imported is any name.
        let start = match parts.peek() {
            // Only a package has modules in it, so `__name__` is a package here.
            Some(Part::Value(Expr::Name(name)))
                if matches!(name.id.as_str(), "__name__" | "__package__") =>
            {
                Some((String::new(), 1))
            }
            Some(Part::Value(Expr::Attribute(attribute)))
                if attribute.attr.as_str() == "__name__" =>
            {
                dotted_name(&attribute.value, Unwrap::Call)
                    .and_then(|module| self.import_of(&module))
                    .map(|binding| {
                        let module = binding.module.as_deref().unwrap_or_default();
                        let name = binding.name.as_deref().unwrap_or_default();
                        (join(module, name), binding.level)
                    })
            }
            _ => None,
        };
        if start.is_some() {
            parts.next();
        }
        let start = start.unwrap_or_default();
        // The literal parts, between which the values stand.
        let mut literals = vec![String::new()];
        for part in parts {
            match part {
                Part::Literal(literal) => literals.last_mut()?.push_str(&literal),
                Part::Value(_) => literals.push(String::new()),
            }
        }
        let is_pattern = literals.len() > 1;
        let first = &literals[0];
        let (first, level) = match start {
            (module, 0) if module.is_empty() => {
                let dots = first.chars().take_while(|&char| char == '.').count();
                let rest = first[dots..].to_string();
                match (dots, package) {
                    (0, _) => (rest, 0),
                    (_, Some(Expr::Name(package)))
                        if matches!(package.id.as_str(), "__package__" | "__name__") =>
                    {
                        (rest, u32::try_from(dots).ok()?)
                    }
                    (1, Some(Expr::StringLiteral(package))) => {
                        (join_part(package.value.to_str(), &rest, is_pattern), 0)
                    }
                    // Relative to a package that is only known when the code runs.
                    _ => return any(),
                }
            }
            // The rest goes on from the module, as in `f"{__name__}.name"`.
            (module, level) => match first.strip_prefix('.') {
                Some(rest) => (join_part(&module, rest, is_pattern), level),
                None if first.is_empty() && is_pattern => (module, level),
                None => return any(),
            },
        };
        literals[0] = first;
        Some(if literals.len() == 1 {
            StringImport::Exact(literals.swap_remove(0), level)
        } else {
            StringImport::Pattern(ModulePattern {
                parts: literals,
                level,
            })
        })
    }

    /// Get what a name stands for if it is imported, in the function that the walker is in, one
    /// around it, or the module.
    pub(super) fn import_of(&self, name: &str) -> Option<&Binding> {
        self.local_import(name)
            .or_else(|| self.scopes[0].imports.get(name)?.first())
    }
}

/// Get the first part of the dotted name of a module.
fn top_package(module: &str) -> &str {
    module.split('.').next().unwrap_or(module)
}

/// Join a module and the start of the name of a module in it. In a pattern, an empty start keeps the
/// dot after the module, so that `plugins.` does not match `plugins_other`.
fn join_part(module: &str, start: &str, is_pattern: bool) -> String {
    if start.is_empty() && is_pattern && !module.is_empty() {
        [module, "."].concat()
    } else {
        join(module, start)
    }
}

/// Get the pattern of the modules that a string with values in it names, written as an absolute module,
/// as `f"{app}.urls"` names any module whose name ends with `.urls`. A string with no value in it, or
/// with no literal part, gives none.
pub(super) fn string_pattern(value: &Expr) -> Option<ModulePattern> {
    let mut literals = vec![String::new()];
    for part in string_parts(value) {
        match part {
            Part::Literal(literal) => literals.last_mut()?.push_str(&literal),
            Part::Value(_) => literals.push(String::new()),
        }
    }
    (literals.len() > 1 && literals.iter().any(|literal| !literal.is_empty())).then_some(
        ModulePattern {
            parts: literals,
            level: 0,
        },
    )
}

/// Get the name that a string with values in it stands for, as `f"visit_{kind}"` does: its literal
/// parts joined by `NAME_GAP`. A string with no value in it, or with no literal part, gives none.
pub(super) fn string_name(value: &Expr) -> Option<Name> {
    string_pattern(value)
        .map(|pattern| Name::new(pattern.parts.join(NAME_GAP.encode_utf8(&mut [0; 4]))))
}

/// Check whether a value can be a string built from parts, as `string_parts` splits it, without
/// splitting it.
pub(super) fn is_built_string(value: &Expr) -> bool {
    match value {
        Expr::FString(_) => true,
        Expr::BinOp(binary) => matches!(binary.op, Operator::Add | Operator::Mod),
        Expr::Call(call) => matches!(&*call.func, Expr::Attribute(func)
            if func.attr.as_str() == "format" && matches!(&*func.value, Expr::StringLiteral(_))),
        _ => false,
    }
}

/// Split a string into its parts, if it is built by an f-string, `+`, `%` or `str.format`, in
/// order.
fn string_parts(value: &Expr) -> Vec<Part<'_>> {
    match value {
        Expr::StringLiteral(literal) => vec![Part::Literal(literal.value.to_str().to_string())],
        Expr::FString(string) => string
            .value
            .elements()
            .map(|element| match element {
                ast::InterpolatedStringElement::Literal(literal) => {
                    Part::Literal(literal.to_string())
                }
                ast::InterpolatedStringElement::Interpolation(interpolation) => {
                    Part::Value(&interpolation.expression)
                }
            })
            .collect(),
        Expr::BinOp(binary) if binary.op == Operator::Add => {
            let mut parts = string_parts(&binary.left);
            parts.extend(string_parts(&binary.right));
            parts
        }
        Expr::BinOp(binary) if binary.op == Operator::Mod => match &*binary.left {
            Expr::StringLiteral(left) => {
                let mut segments = left.value.to_str().split('%');
                let mut parts = vec![Part::Literal(
                    segments.next().unwrap_or_default().to_string(),
                )];
                for (index, segment) in segments.enumerate() {
                    // Each value replaces a conversion, such as `%s` or `%(name)s`.
                    let named = segment
                        .strip_prefix('(')
                        .and_then(|segment| Some(segment.split_once(')')?.1));
                    let rest = named
                        .unwrap_or(segment)
                        .trim_start_matches(|char: char| !char.is_ascii_alphabetic())
                        .get(1..)
                        .unwrap_or_default();
                    let value = match &*binary.right {
                        Expr::Tuple(tuple) if named.is_none() => {
                            let mut values = tuple
                                .elts
                                .iter()
                                .take_while(|value| !value.is_starred_expr());
                            values.nth(index).unwrap_or(&binary.right)
                        }
                        right => right,
                    };
                    parts.extend([Part::Value(value), Part::Literal(rest.to_string())]);
                }
                parts
            }
            _ => vec![Part::Value(value)],
        },
        Expr::Call(call) => format_parts(value, call).unwrap_or_else(|| vec![Part::Value(value)]),
        _ => vec![Part::Value(value)],
    }
}

/// Split a string built by `str.format` into its parts, as `"visit_{}".format(kind)`, by its replacement
/// fields. The value of a field that is more than the name or the position of an argument is the
/// whole string.
fn format_parts<'a>(value: &'a Expr, call: &'a ast::ExprCall) -> Option<Vec<Part<'a>>> {
    let Expr::Attribute(func) = &*call.func else {
        return None;
    };
    let Expr::StringLiteral(template) = &*func.value else {
        return None;
    };
    if func.attr.as_str() != "format" {
        return None;
    }
    let mut parts = Vec::new();
    let mut position = 0;
    let mut literal = String::new();
    let mut chars = template.value.to_str().chars().peekable();
    while let Some(char) = chars.next() {
        match char {
            '{' | '}' if chars.peek() == Some(&char) => {
                chars.next();
                literal.push(char);
            }
            '{' => {
                let mut field = String::new();
                loop {
                    // A field that is not closed is not a template.
                    match chars.next()? {
                        '}' => break,
                        inner => field.push(inner),
                    }
                }
                let argument = if field.is_empty() {
                    position += 1;
                    call.arguments.find_positional(position - 1)
                } else if let Ok(index) = field.parse() {
                    call.arguments.find_positional(index)
                } else {
                    let keyword = call.arguments.find_keyword(&field);
                    keyword.map(|keyword| &keyword.value)
                };
                parts.extend([
                    Part::Literal(std::mem::take(&mut literal)),
                    Part::Value(argument.unwrap_or(value)),
                ]);
            }
            _ => literal.push(char),
        }
    }
    parts.push(Part::Literal(literal));
    Some(parts)
}
