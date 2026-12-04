//! Classes of the standard library whose code calls methods of their subclasses that they do not
//! define, by a name that it makes when it runs or by the protocol that it follows, or that are
//! builtin, with no Python source to read the methods that they define from, and the callables of
//! the standard library that keep and call the functions that they decorate.

use crate::definitions::{Definition, Kind};

use super::decorators::Decorators;
use super::members::{Dotted, Members, Names};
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

/// The members of the subclasses that the standard library calls and reads, followed by the builtin
/// classes that projects subclass, with the public methods that they define. The `io` classes are
/// those of `_io`, which is builtin, and the `pickle` classes those of `_pickle`.
const STDLIB_MEMBERS: &[Members] = &[
    Members::methods(Names::Start(&["visit_"]), &[Dotted::Is(&NODE_VISITORS)]),
    Members::methods(Names::Match(is_http_handler), &[Dotted::Is(&HTTP_HANDLERS)]),
    Members::methods(
        Names::Start(&["do_", "complete_", "help_"]),
        &[Dotted::Is(&SHELLS)],
    ),
    Members::attributes(
        Names::Are(&STRUCTURE_ATTRIBUTES),
        &[Dotted::Is(&STRUCTURES)],
    ),
    Members::methods(Names::Are(&["find_spec"]), &[Dotted::Is(&FINDERS)]),
    Members::methods(Names::Are(&["exec_module"]), &[Dotted::Is(&LOADERS)]),
    Members::methods(
        Names::Are(&[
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
        ]),
        &[Dotted::Is(&["io.IOBase"])],
    ),
    Members::methods(
        Names::Are(&["read", "readall", "readinto", "write"]),
        &[Dotted::Is(&["io.RawIOBase"])],
    ),
    Members::methods(
        Names::Are(&["detach", "read", "read1", "readinto", "readinto1", "write"]),
        &[Dotted::Is(&["io.BufferedIOBase"])],
    ),
    Members::methods(
        Names::Are(&[
            "detach", "encoding", "errors", "newlines", "read", "readline", "write",
        ]),
        &[Dotted::Is(&["io.TextIOBase"])],
    ),
    Members::methods(
        Names::Are(&[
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
        ]),
        &[Dotted::Is(&["dict", "builtins.dict"])],
    ),
    Members::methods(
        Names::Are(&[
            "append", "clear", "copy", "count", "extend", "index", "insert", "pop", "remove",
            "reverse", "sort",
        ]),
        &[Dotted::Is(&["list", "builtins.list"])],
    ),
    Members::methods(
        Names::Are(&[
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
        ]),
        &[Dotted::Is(&["set", "builtins.set"])],
    ),
    Members::methods(
        Names::Are(&[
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
        ]),
        &[Dotted::Is(&["int", "builtins.int"])],
    ),
    Members::methods(
        Names::Are(&[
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
        ]),
        &[Dotted::Is(&["str", "builtins.str"])],
    ),
    Members::methods(
        Names::Are(&["count", "index"]),
        &[Dotted::Is(&["tuple", "builtins.tuple"])],
    ),
    Members::methods(
        Names::Are(&["clear_memo", "dump", "persistent_id"]),
        &[Dotted::Is(&["pickle.Pickler"])],
    ),
    Members::methods(
        Names::Are(&["find_class", "load", "persistent_load"]),
        &[Dotted::Is(&["pickle.Unpickler"])],
    ),
];

/// The decorators that register a function to be called, as `atexit.register` does at exit.
const REGISTERS: &[Decorators] = &[Decorators::functions(Dotted::Is(&["atexit.register"]))];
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

    fn members(&self) -> &'static [Members] {
        STDLIB_MEMBERS
    }

    fn decorators(&self) -> &'static [Decorators] {
        REGISTERS
    }

    /// Check whether an object of the standard library keeps a function that it decorates to call it.
    fn uses(&self, context: &Context, definition: &Definition, module: usize) -> bool {
        definition.kind == Kind::Function
            && definition
                .decorators
                .iter()
                .any(|decorator| registers(context, definition, module, decorator))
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

/// Check whether a name is that of a method that `BaseHTTPRequestHandler` calls: `do_` and the method
/// of the request, such as `do_POST`.
fn is_http_handler(name: &str) -> bool {
    name.strip_prefix("do_").is_some_and(is_http_method)
}

/// Check whether a name is that of a method of HTTP as it can end the name of a method of Python:
/// uppercase, such as `POST` or `PATCH`.
fn is_http_method(name: &str) -> bool {
    name.starts_with(|char: char| char.is_ascii_uppercase())
        && name
            .chars()
            .all(|char| char.is_ascii_uppercase() || char.is_ascii_digit() || char == '_')
}
