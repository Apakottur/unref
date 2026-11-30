//! Classes of the standard library whose code calls methods of their subclasses that they do not
//! define, by a name that it makes when it runs or by the protocol that it follows, or that are
//! builtin, with no Python source to read the methods that they define from, and the callables of
//! the standard library that keep and call the functions that they decorate.

use crate::definitions::{Definition, Kind};

use super::{Context, Rules, Settings, has_any};

/// `ast.NodeVisitor`, whose `visit` calls `visit_` and the name of the class of the node, and
/// `ast.NodeTransformer`, which inherits from it.
const NODE_VISITORS: [&str; 2] = ["ast.NodeVisitor", "ast.NodeTransformer"];
/// `http.server.BaseHTTPRequestHandler`, which calls `do_` and the method of the request, such as
/// `do_POST`.
const HTTP_HANDLERS: [&str; 1] = ["http.server.BaseHTTPRequestHandler"];
/// `cmd.Cmd`, which calls `do_`, `complete_` and `help_` and the name of the command.
const SHELLS: [&str; 1] = ["cmd.Cmd"];
/// The structures and unions of `ctypes`, which read these attributes of their subclasses when they
/// make them.
const STRUCTURES: [&str; 2] = ["ctypes.Structure", "ctypes.Union"];
const STRUCTURE_ATTRIBUTES: [&str; 5] =
    ["_align_", "_anonymous_", "_fields_", "_layout_", "_pack_"];
/// The finders of `importlib.abc`, whose `find_spec` the import system calls.
const FINDERS: [&str; 2] = [
    "importlib.abc.MetaPathFinder",
    "importlib.abc.PathEntryFinder",
];
/// The loaders of `importlib.abc`, whose `exec_module` the import system calls.
const LOADERS: [&str; 1] = ["importlib.abc.Loader"];

/// The builtin classes that projects subclass, with the public methods that they define. The `io`
/// classes are those of `_io`, which is builtin, and the `pickle` classes those of `_pickle`.
const BUILTIN_METHODS: [(&[&str], &[&str]); 12] = [
    (
        &["io.IOBase"],
        &[
            "close",
            "closed",
            "fileno",
            "flush",
            "isatty",
            "readable",
            "readline",
            "readlines",
            "seek",
            "seekable",
            "tell",
            "truncate",
            "writable",
            "writelines",
        ],
    ),
    (&["io.RawIOBase"], &["read", "readall", "readinto", "write"]),
    (
        &["io.BufferedIOBase"],
        &["detach", "read", "read1", "readinto", "readinto1", "write"],
    ),
    (
        &["io.TextIOBase"],
        &[
            "detach", "encoding", "errors", "newlines", "read", "readline", "write",
        ],
    ),
    (
        &["dict", "builtins.dict"],
        &[
            "clear",
            "copy",
            "fromkeys",
            "get",
            "items",
            "keys",
            "pop",
            "popitem",
            "setdefault",
            "update",
            "values",
        ],
    ),
    (
        &["list", "builtins.list"],
        &[
            "append", "clear", "copy", "count", "extend", "index", "insert", "pop", "remove",
            "reverse", "sort",
        ],
    ),
    (
        &["set", "builtins.set"],
        &[
            "add",
            "clear",
            "copy",
            "difference",
            "difference_update",
            "discard",
            "intersection",
            "intersection_update",
            "isdisjoint",
            "issubset",
            "issuperset",
            "pop",
            "remove",
            "symmetric_difference",
            "symmetric_difference_update",
            "union",
            "update",
        ],
    ),
    (
        &["int", "builtins.int"],
        &[
            "as_integer_ratio",
            "bit_count",
            "bit_length",
            "conjugate",
            "denominator",
            "from_bytes",
            "imag",
            "is_integer",
            "numerator",
            "real",
            "to_bytes",
        ],
    ),
    (
        &["str", "builtins.str"],
        &[
            "capitalize",
            "casefold",
            "center",
            "count",
            "encode",
            "endswith",
            "expandtabs",
            "find",
            "format",
            "format_map",
            "index",
            "isalnum",
            "isalpha",
            "isascii",
            "isdecimal",
            "isdigit",
            "isidentifier",
            "islower",
            "isnumeric",
            "isprintable",
            "isspace",
            "istitle",
            "isupper",
            "join",
            "ljust",
            "lower",
            "lstrip",
            "maketrans",
            "partition",
            "removeprefix",
            "removesuffix",
            "replace",
            "rfind",
            "rindex",
            "rjust",
            "rpartition",
            "rsplit",
            "rstrip",
            "split",
            "splitlines",
            "startswith",
            "strip",
            "swapcase",
            "title",
            "translate",
            "upper",
            "zfill",
        ],
    ),
    (&["tuple", "builtins.tuple"], &["count", "index"]),
    (
        &["pickle.Pickler"],
        &["clear_memo", "dump", "persistent_id"],
    ),
    (
        &["pickle.Unpickler"],
        &["find_class", "load", "persistent_load"],
    ),
];

/// The decorators that register a function to be called, as `atexit.register` does at exit.
const REGISTERS: [&str; 1] = ["atexit.register"];
/// The functions that dispatch a call to the functions that their `register` decorates.
const DISPATCHERS: [&str; 1] = ["functools.singledispatch"];
/// The exit stacks of `contextlib`, with their methods that keep a function to call when they close.
const EXIT_STACKS: [&str; 2] = ["contextlib.ExitStack", "contextlib.AsyncExitStack"];
const EXIT_STACK_METHODS: [&str; 3] = ["callback", "push", "push_async_callback"];
const LISTS: [&str; 2] = ["list", "builtins.list"];

/// The rules of the standard library.
pub(super) struct Stdlib;

impl Rules for Stdlib {
    fn new(_context: &Context, _settings: &Settings) -> Self {
        Self
    }

    /// Check whether a class of the standard library calls a method of a subclass by its name, or
    /// defines it as a builtin class, or reads an attribute of a subclass, or whether a callable of
    /// the standard library keeps a function that it decorates to call it.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        if definition.kind == Kind::Function {
            return context.is_decorated(definition, module, &REGISTERS)
                || definition
                    .decorators
                    .iter()
                    .any(|decorator| registers(context, definition, module, decorator));
        }
        let Some(class) = context.class_name(definition, module) else {
            return false;
        };
        let name = definition.name.as_str();
        if definition.kind == Kind::Attribute {
            return STRUCTURE_ATTRIBUTES.contains(&name)
                && context.inherits(module, class, &STRUCTURES);
        }
        if definition.kind != Kind::Method {
            return false;
        }
        if name.strip_prefix("do_").is_some_and(is_http_method)
            && context.inherits(module, class, &HTTP_HANDLERS)
        {
            return true;
        }
        let bases: &[&str] = if name.starts_with("visit_") {
            &NODE_VISITORS
        } else if ["do_", "complete_", "help_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            &SHELLS
        } else if name == "find_spec" {
            &FINDERS
        } else if name == "exec_module" {
            &LOADERS
        } else {
            return BUILTIN_METHODS.iter().any(|(bases, methods)| {
                methods.contains(&name) && context.inherits(module, class, bases)
            });
        };
        context.inherits(module, class, bases)
    }
}

/// Check whether a decorator of a function of a module registers it on an object that keeps it to
/// call: `register` of a `singledispatch` function, a method of an exit stack, or
/// `append` of a list. The exit stack or list is a variable of the module or of the function that
/// the decorated function is in.
fn registers(context: &Context, definition: &Definition, module: usize, decorator: &str) -> bool {
    let Some((object, method)) = decorator.rsplit_once('.') else {
        return false;
    };
    if method == "register" {
        let hierarchy = context.hierarchy;
        return hierarchy
            .resolve_in(module, &definition.qualified_name, object)
            .iter()
            .any(|name| has_any(&hierarchy.decorators_of(name), &DISPATCHERS));
    }
    let classes: &[&str] = if EXIT_STACK_METHODS.contains(&method) {
        &EXIT_STACKS
    } else if method == "append" {
        &LISTS
    } else {
        return false;
    };
    if object.contains('.') {
        return false;
    }
    let key = (definition.owner, object.to_string());
    let hints = context.files[module].hints;
    if method == "append" && hints.lists.contains(&key) {
        return true;
    }
    let mut calls: Vec<&str> = hints
        .with_calls
        .get(&key)
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    match definition.owner {
        Some(function) => calls.extend(
            hints
                .local_calls
                .get(&(function, key.1.clone()))
                .into_iter()
                .flatten()
                .map(String::as_str),
        ),
        None => calls.extend(
            context.files[module]
                .definitions
                .iter()
                .filter(|variable| {
                    variable.kind == Kind::Variable
                        && variable.owner.is_none()
                        && variable.name == object
                })
                .filter_map(|variable| variable.call.as_deref()),
        ),
    }
    calls
        .iter()
        .any(|call| context.resolves_to(module, call, classes))
}

/// Check whether a name is that of a method of HTTP as it can end the name of a method of Python:
/// uppercase, such as `POST` or `PATCH`.
fn is_http_method(name: &str) -> bool {
    name.starts_with(|char: char| char.is_ascii_uppercase())
        && name
            .chars()
            .all(|char| char.is_ascii_uppercase() || char.is_ascii_digit() || char == '_')
}
