//! What a Python module defines.

use ruff_python_ast::name::Name;
use ruff_python_ast::{self as ast, Decorator, Expr};
use serde::{Deserialize, Serialize};

use crate::models::Rule;
use crate::references::{Index, Owner};

/// What is defined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum Kind {
    Function,
    Class,
    Method,
    Variable,
    Attribute,
}

impl Kind {
    /// The rule of the finding of a definition of this kind that is unused, such as `unused-function`.
    pub(crate) fn code(self) -> Rule {
        match self {
            Kind::Function => Rule::UnusedFunction,
            Kind::Class => Rule::UnusedClass,
            Kind::Method => Rule::UnusedMethod,
            Kind::Variable => Rule::UnusedVariable,
            Kind::Attribute => Rule::UnusedAttribute,
        }
    }

    /// Whether the definition has code of its own that runs when it is called.
    pub(crate) fn is_function(self) -> bool {
        matches!(self, Kind::Function | Kind::Method)
    }
}

/// Something that a Python module defines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Definition {
    /// The line of the name of the definition in the file, starting at 1.
    pub line: u32,
    /// The column of the name of the definition in its line, in characters, starting at 1.
    pub column: u32,
    /// What is defined.
    pub kind: Kind,
    /// The name of the definition.
    pub name: String,
    /// The name of the definition in its module, such as `Outer.Inner` for a nested class, and
    /// `function.<locals>.Local` for a class that is defined in a function.
    pub qualified_name: String,
    /// The dotted names of the decorators of the definition, such as `app.command`, without their
    /// arguments. A decorator that is not a dotted name is left out.
    pub decorators: Box<[String]>,
    /// The class that the definition is in, or None if it is not in a class. Classes of one name in
    /// the module, such as the two of an `if` and its `else`, are one class, the first of them, with
    /// the base classes, decorators and members of each.
    pub class: Option<Index>,
    /// For a function or a class that is defined in a function and not in a class of it, that
    /// function, or None otherwise. One that the function declares `global` is defined in the module.
    pub function: Option<Index>,
    /// The function that the definition is in, or None if it is not in a function. A class in a
    /// function is in it, and so are the methods of the class.
    pub owner: Owner,
    /// For a class that has the name in the module of a class before it, that first class, which it
    /// is one class with, or None otherwise.
    pub merged_into: Option<Index>,
    /// For a class, the dotted names of its base classes as they are written, without their type
    /// arguments. A base class that is not a dotted name is left out.
    pub bases: Box<[String]>,
    /// For a class, whether one of its base classes is not a dotted name, such as a call that makes
    /// one, so that what it inherits from is not known.
    pub other_bases: bool,
    /// For a class, the dotted name of its metaclass as it is written in `metaclass=`, or None if it
    /// does not give one, or gives one that is not a dotted name.
    pub metaclass: Option<String>,
    /// For a variable or a class attribute, whether it is first assigned by its name in an unpacking,
    /// such as `second` in `first, second = pair()`, where Python needs a name to bind.
    pub unpacked: bool,
    /// Only assignments with information for the frameworks need this space.
    pub assignment: Option<Box<Assignment>>,
}

/// What a framework can learn from the first assignment to a variable or attribute.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Assignment {
    /// For a variable or an attribute that is first assigned with an annotation, the dotted name of
    /// the annotation as it is written, without its type arguments, such as `ClassVar` for
    /// `ClassVar[int]`. An empty string if the annotation is not a dotted name, such as `int | None`,
    /// and None if there is no annotation.
    pub annotation: Option<String>,
    /// For a variable or an attribute that is first assigned the result of a call, the dotted name of
    /// what it calls as it is written, such as `mapped_column` for `mapped_column(Integer)`, or None
    /// if the value is not a call of a dotted name.
    pub call: Option<String>,
    /// For a variable or an attribute that is first assigned a string literal, its value, such as
    /// `project.urls` for `ROOT_URLCONF = "project.urls"`.
    pub string: Option<String>,
    /// For a variable or an attribute that is first assigned a function that a decorator with
    /// arguments wraps by hand, the dotted name of the decorator as it is written, such as
    /// `field_validator` for `field_validator("name")(check)`.
    pub wrapped_by: Option<String>,
}

/// Definition content independent of source positions and definition indices.
/// Indices are compared separately for whole-file reuse and interface fingerprints.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct DefinitionContent<'a> {
    kind: &'a Kind,
    name: &'a String,
    qualified_name: &'a String,
    decorators: &'a [String],
    bases: &'a [String],
    other_bases: &'a bool,
    metaclass: &'a Option<String>,
    unpacked: &'a bool,
    assignment: &'a Option<Box<Assignment>>,
}

impl Definition {
    pub(crate) fn content(&self) -> DefinitionContent<'_> {
        let Self {
            line: _,
            column: _,
            kind,
            name,
            qualified_name,
            decorators,
            class: _,
            function: _,
            owner: _,
            merged_into: _,
            bases,
            other_bases,
            metaclass,
            unpacked,
            assignment,
        } = self;
        DefinitionContent {
            kind,
            name,
            qualified_name,
            decorators,
            bases,
            other_bases,
            metaclass,
            unpacked,
            assignment,
        }
    }

    /// Relationships use file-local indices, whose order remains significant.
    pub(crate) fn relationships(&self) -> [Option<Index>; 4] {
        [self.class, self.function, self.owner, self.merged_into]
    }

    pub(crate) fn annotation(&self) -> Option<&str> {
        self.assignment.as_ref()?.annotation.as_deref()
    }

    pub(crate) fn call(&self) -> Option<&str> {
        self.assignment.as_ref()?.call.as_deref()
    }

    pub(crate) fn string(&self) -> Option<&str> {
        self.assignment.as_ref()?.string.as_deref()
    }

    pub(crate) fn wrapped_by(&self) -> Option<&str> {
        self.assignment.as_ref()?.wrapped_by.as_deref()
    }

    /// The names that read this class member, including the key for a write to a property.
    pub(crate) fn member_names(&self) -> impl Iterator<Item = Name> {
        std::iter::once(Name::new(&self.name))
            .chain(self.is_setter().then(|| setter_key(&self.name)))
    }

    /// Whether the definition is the setter or the deleter of a property, as `@name.setter` makes
    /// one, which an assignment to the attribute or a `del` of it calls.
    fn is_setter(&self) -> bool {
        self.kind == Kind::Method
            && self.decorators.iter().any(|decorator| {
                decorator
                    .strip_prefix(self.name.as_str())
                    .is_some_and(|rest| matches!(rest, ".setter" | ".deleter"))
            })
    }
}

/// The name that an assignment to an attribute, or a `del` of it, reads, which only the setters and
/// deleters of properties of that name are matched by. It is not a name of Python, so that it reads
/// nothing else.
pub(crate) fn setter_key(name: &str) -> Name {
    Name::concat(&[name, "="])
}

/// The name of the attribute that a setter key is for, or None for another name.
pub(crate) fn property_name(key: &str) -> Option<&str> {
    key.strip_suffix('=')
}

/// What is between the name of a function and the name of what is defined in it, as in the
/// qualified name that Python gives it.
pub(crate) const LOCALS: &str = ".<locals>.";

/// The kind of expression that the outer end of a dotted name is unwrapped from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unwrap {
    /// A decorator or what a call calls, such as `app.command` for `@app.command("name")`.
    Call,
    /// A base class or an annotation, such as `pydantic.BaseModel` for `pydantic.BaseModel[int]`.
    Subscript,
}

/// Get the dotted names of the decorators of a class or function.
pub(crate) fn decorator_names(decorators: &[Decorator]) -> Box<[String]> {
    decorators
        .iter()
        .filter_map(|decorator| dotted_name(&decorator.expression, Unwrap::Call))
        .collect()
}

/// Get the dotted name of an annotation, without its type arguments, such as `ClassVar` for
/// `ClassVar[int]`, also when the annotation is quoted. An empty string if it is not a dotted name.
pub(crate) fn annotation_name(annotation: &Expr) -> String {
    if let Expr::StringLiteral(literal) = annotation {
        return match ruff_python_parser::parse_expression(literal.value.to_str().trim()) {
            Ok(parsed) => dotted_name(parsed.expr(), Unwrap::Subscript).unwrap_or_default(),
            Err(_) => String::new(),
        };
    }
    dotted_name(annotation, Unwrap::Subscript).unwrap_or_default()
}

/// The last part of the names of the forms that wrap the type of an annotation in their first type
/// argument.
const WRAPPERS: &[&str] = &["Annotated", "NotRequired", "ReadOnly", "Required", "Unpack"];

/// Get the type that an annotation wraps in one of `WRAPPERS`, such as `Model` for
/// `NotRequired[Model]`.
fn wrapped(annotation: &Expr) -> Option<&Expr> {
    let Expr::Subscript(subscript) = annotation else {
        return None;
    };
    let name = dotted_name(&subscript.value, Unwrap::Subscript)?;
    if !WRAPPERS.contains(&name.rsplit('.').next().unwrap_or_default()) {
        return None;
    }
    match &*subscript.slice {
        Expr::Tuple(tuple) => tuple.elts.first(),
        other => Some(other),
    }
}

/// Get the dotted names of an annotation, one for each side of a union: `Model | None`,
/// `Optional[Model]` or `Union[Model, Other]`, as written, through the forms of `WRAPPERS`. A string
/// annotation is parsed.
pub(crate) fn annotation_names(annotation: &Expr) -> Vec<String> {
    if let Expr::StringLiteral(literal) = annotation {
        return match ruff_python_parser::parse_expression(literal.value.to_str().trim()) {
            Ok(parsed) => annotation_names(parsed.expr()),
            Err(_) => Vec::new(),
        };
    }
    if let Some(inner) = wrapped(annotation) {
        return annotation_names(inner);
    }
    match annotation {
        Expr::BinOp(union) if union.op == ast::Operator::BitOr => {
            let mut names = annotation_names(&union.left);
            names.extend(annotation_names(&union.right));
            names
        }
        Expr::Subscript(subscript)
            if dotted_name(&subscript.value, Unwrap::Subscript).is_some_and(|name| {
                matches!(name.rsplit('.').next(), Some("Optional" | "Union"))
            }) =>
        {
            match &*subscript.slice {
                Expr::Tuple(tuple) => tuple.iter().flat_map(annotation_names).collect(),
                other => annotation_names(other),
            }
        }
        _ => dotted_name(annotation, Unwrap::Subscript)
            .into_iter()
            .collect(),
    }
}

/// The last part of the names of the containers whose type arguments are the types of their
/// elements, keys or values.
const CONTAINERS: &[&str] = &[
    "AbstractSet",
    "Collection",
    "DefaultDict",
    "Dict",
    "FrozenSet",
    "Iterable",
    "List",
    "Mapping",
    "MutableMapping",
    "MutableSequence",
    "MutableSet",
    "OrderedDict",
    "Sequence",
    "Set",
    "Tuple",
    "defaultdict",
    "dict",
    "frozenset",
    "list",
    "set",
    "tuple",
];

/// Get the dotted names of the element types of a container annotation, as `annotation_names` gets
/// them, such as `Info` for `dict[str, Info]`, `list[Info] | None` or `list[list[Info]]`.
pub(crate) fn annotation_element_names(annotation: &Expr) -> Vec<String> {
    if let Expr::StringLiteral(literal) = annotation {
        return match ruff_python_parser::parse_expression(literal.value.to_str().trim()) {
            Ok(parsed) => annotation_element_names(parsed.expr()),
            Err(_) => Vec::new(),
        };
    }
    if let Some(inner) = wrapped(annotation) {
        return annotation_element_names(inner);
    }
    match annotation {
        Expr::BinOp(union) if union.op == ast::Operator::BitOr => {
            let mut names = annotation_element_names(&union.left);
            names.extend(annotation_element_names(&union.right));
            names
        }
        Expr::Subscript(subscript) => {
            let Some(name) = dotted_name(&subscript.value, Unwrap::Subscript) else {
                return Vec::new();
            };
            let name = name.rsplit('.').next().unwrap_or_default();
            let arguments = match &*subscript.slice {
                Expr::Tuple(tuple) => tuple.elts.iter().collect(),
                other => vec![other],
            };
            if matches!(name, "Optional" | "Union") {
                arguments
                    .into_iter()
                    .flat_map(annotation_element_names)
                    .collect()
            } else if CONTAINERS.contains(&name) {
                arguments
                    .into_iter()
                    .flat_map(|argument| {
                        let mut names = annotation_names(argument);
                        names.extend(annotation_element_names(argument));
                        names
                    })
                    .collect()
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

/// Get the dotted name of an expression, such as a decorator, a base class, an annotation or what a
/// call calls.
///
/// Only the outer call or subscript is unwrapped, so `@app().route` and `@registry["x"].route` are not
/// dotted names.
///
/// Returns None if the expression is not a dotted name, for example `@decorators[0]` or `make_base()`.
pub(crate) fn dotted_name(expression: &Expr, unwrap: Unwrap) -> Option<String> {
    let expression = match (expression, unwrap) {
        (Expr::Call(call), Unwrap::Call) => &*call.func,
        (Expr::Subscript(subscript), Unwrap::Subscript) => &*subscript.value,
        _ => expression,
    };
    let mut name = String::with_capacity(dotted_name_length(expression)?);
    push_dotted_name(expression, &mut name);
    Some(name)
}

/// The length of the dotted name of an expression, to allocate it once, or None if it is not one.
fn dotted_name_length(expression: &Expr) -> Option<usize> {
    match expression {
        Expr::Name(root) => Some(root.id.len()),
        Expr::Attribute(attribute) => {
            Some(dotted_name_length(&attribute.value)? + 1 + attribute.attr.len())
        }
        _ => None,
    }
}

/// Add the dotted name of an expression to the end of a string, which is built in place since many
/// calls and assignments are checked.
///
/// Returns false if the expression is not a dotted name.
fn push_dotted_name(expression: &Expr, name: &mut String) -> bool {
    match expression {
        Expr::Name(root) => {
            name.push_str(root.id.as_str());
            true
        }
        Expr::Attribute(attribute) => {
            if !push_dotted_name(&attribute.value, name) {
                return false;
            }
            name.push('.');
            name.push_str(attribute.attr.as_str());
            true
        }
        _ => false,
    }
}
